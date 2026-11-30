use std::{fs, path::Path, process::Command};

use anyhow::{ensure, Context, Result};
use memory_sqlite::Store;
use rmcp::{
    model::{CallToolRequestParams, CallToolResult},
    service::RunningService,
    transport::TokioChildProcess,
    Peer, RoleClient, ServiceExt,
};
use serde_json::{json, Value};

async fn start(
    database: &Path,
    allow_write: bool,
    evidence_mapping: Option<String>,
) -> Result<RunningService<RoleClient, ()>> {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_agent-memory"));
    command.arg("--database").arg(database).args([
        "mcp",
        "--project",
        "demo",
        "--project",
        "other",
    ]);
    if allow_write {
        command.arg("--allow-write");
    }
    if let Some(mapping) = evidence_mapping {
        command.args(["--evidence-repository", &mapping]);
    }
    Ok(().serve(TokioChildProcess::new(command)?).await?)
}

async fn call(client: &Peer<RoleClient>, name: &str, args: Value) -> Result<CallToolResult> {
    Ok(client
        .call_tool(
            CallToolRequestParams::new(name.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await?)
}

async fn value(client: &Peer<RoleClient>, name: &str, args: Value) -> Result<Value> {
    let response = call(client, name, args).await?;
    ensure!(response.is_error != Some(true), "{name}: {response:?}");
    response
        .structured_content
        .context("missing structured content")
}

async fn selection(client: &Peer<RoleClient>, tool: &str, task: &str) -> Result<Value> {
    let request = match tool {
        "memory_context" => json!({"project":"demo","task":task,"max_tokens":4000}),
        "memory_bootstrap" => json!({"project":"demo","task":task,"max_bytes":4096}),
        _ => unreachable!(),
    };
    let result = value(client, tool, request).await?;
    let (budget, reported_size) = if tool == "memory_context" {
        (4000, "estimated_tokens")
    } else {
        (4096, "used_bytes")
    };
    let bytes = serde_json::to_vec(&result)?.len();
    assert!(bytes <= budget, "{result}");
    assert_eq!(result[reported_size], bytes);
    Ok(result)
}

fn task_entry<'a>(result: &'a Value, tool: &str, path: &str) -> Result<&'a Value> {
    let entries = if tool == "memory_bootstrap" {
        &result["context"]["entries"]
    } else {
        &result["entries"]
    };
    entries
        .as_array()
        .context("missing context entries")?
        .iter()
        .find(|entry| entry["path"] == path)
        .with_context(|| format!("no {path} in {tool}: {result}"))
}

#[tokio::test]
async fn ordinary_markdown_review_is_shared_across_mcp_processes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let notes = temp.path().join("notes");
    let readonly = temp.path().join("readonly");
    fs::create_dir(&notes)?;
    fs::create_dir(&readonly)?;
    let note = notes.join("architecture.md");
    let successor = notes.join("new-adr.md");
    let original = "# Socketbridge\nIPC is planned.\n";
    let corrected = "# Socketbridge\nIPC uses an implemented Unix socket.\n";
    let replacement_content = "# Followupbridge\nFollow-up decision\n";
    fs::write(&note, original)?;
    fs::write(&successor, replacement_content)?;
    fs::write(readonly.join("readonly.md"), "# Read-only note\n")?;
    let database = temp.path().join("memory.sqlite");
    let store = Store::open(&database)?;
    store.create_project("demo")?;
    store.create_project("other")?;
    let source = store.register_source("demo", &notes, true)?;
    let readonly_source = store.register_source("demo", &readonly, false)?;
    drop(store);

    let author = start(&database, true, None).await?;
    let observer = start(&database, false, None).await?;
    let observer_tools = observer.list_all_tools().await?;
    assert!(observer_tools
        .iter()
        .any(|tool| tool.name == "memory_review_list"));
    for name in ["memory_review_mark", "memory_review_resolve"] {
        assert!(observer_tools.iter().all(|tool| tool.name != name));
    }
    let args = json!({
        "project":"demo","source_id":source,"path":"architecture.md",
        "reason":"Verify the IPC description"
    });
    for invalid in [
        json!({"project":"demo","source_id":readonly_source,"path":"readonly.md","reason":"verify"}),
        json!({"project":"other","source_id":source,"path":"architecture.md","reason":"verify"}),
    ] {
        assert_eq!(
            call(&author, "memory_review_mark", invalid).await?.is_error,
            Some(true)
        );
    }
    let marked = value(&author, "memory_review_mark", args).await?;
    let id = marked["review_id"].as_i64().context("missing review ID")?;
    assert_eq!(fs::read_to_string(&note)?, original);
    author.cancel().await?;
    for tool in ["memory_context", "memory_bootstrap"] {
        let report = selection(&observer, tool, "Socketbridge").await?;
        let entry = task_entry(&report, tool, "architecture.md")?;
        let warnings = entry["review_warnings"]
            .as_array()
            .context("missing warning")?;
        assert!(warnings.iter().any(|warning| {
            warning["kind"] == "manual" && warning["reason"] == "Verify the IPC description"
        }));
    }
    let reviewer = start(&database, true, None).await?;
    let resolve_tool = reviewer
        .list_all_tools()
        .await?
        .into_iter()
        .find(|tool| tool.name == "memory_review_resolve")
        .context("missing resolve tool")?;
    assert!(resolve_tool.input_schema["required"]
        .as_array()
        .context("missing required parameters")?
        .contains(&json!("expected_hash")));
    let original_hash = &marked["marked_hash"];
    let mut update = json!({
        "project":"demo","review_id":id,"outcome":"updated",
        "result":"Checked the implementation and corrected the ADR","expected_hash":original_hash
    });
    assert_eq!(
        call(&reviewer, "memory_review_resolve", update.clone())
            .await?
            .is_error,
        Some(true),
        "a document must change before closing its review as updated"
    );
    assert_eq!(
        call(
            &reviewer,
            "memory_review_resolve",
            json!({"project":"demo","review_id":id,"outcome":"replaced","result":"Missing destination","expected_hash":original_hash})
        )
        .await?
        .is_error,
        Some(true)
    );
    fs::write(&note, corrected)?;
    let pending = selection(&reviewer, "memory_context", "Socketbridge").await?;
    let pending_entry = task_entry(&pending, "memory_context", "architecture.md")?;
    assert!(pending_entry["review_warnings"].is_array());
    assert_eq!(
        call(&reviewer, "memory_review_resolve", update.clone())
            .await?
            .is_error,
        Some(true),
        "an update after the observed original hash must invalidate the old hash"
    );
    update["expected_hash"] = pending_entry["content_hash"].clone();
    let closed = value(&reviewer, "memory_review_resolve", update.clone()).await?;
    assert_eq!(closed["resolution"]["outcome"], "updated");
    assert_eq!(
        closed["resolution"]["resolved_hash"],
        pending_entry["content_hash"]
    );
    assert_eq!(
        value(&reviewer, "memory_review_resolve", update).await?,
        closed
    );
    for (outcome, replacement) in [
        ("confirmed", None),
        (
            "replaced",
            Some(json!({"source_id":source,"path":"new-adr.md"})),
        ),
    ] {
        let new_mark = value(
            &reviewer,
            "memory_review_mark",
            json!({
                "project":"demo","source_id":source,"path":"architecture.md",
                "reason":"Follow up on the ADR"
            }),
        )
        .await?;
        assert!(
            new_mark["review_id"]
                .as_i64()
                .context("missing review ID")?
                > id
        );
        let (path, task, current_content, stale_hash) = if replacement.is_some() {
            (
                "new-adr.md",
                "Followupbridge",
                replacement_content,
                &new_mark["marked_hash"],
            )
        } else {
            ("architecture.md", "Socketbridge", corrected, original_hash)
        };
        let mut resolve = json!({
            "project":"demo","review_id":new_mark["review_id"],"outcome":outcome,
            "result":"Verified the documentary record","replacement":replacement,
            "expected_hash":stale_hash
        });
        assert_eq!(
            call(&reviewer, "memory_review_resolve", resolve.clone())
                .await?
                .is_error,
            Some(true),
            "{outcome} must verify the hash of the selected document"
        );
        let report = selection(&reviewer, "memory_context", task).await?;
        let target = task_entry(&report, "memory_context", path)?;
        resolve["expected_hash"] = target["content_hash"].clone();
        let resolved = value(&reviewer, "memory_review_resolve", resolve).await?;
        assert_eq!(resolved["resolution"]["outcome"], outcome);
        assert_eq!(
            resolved["resolution"]["resolved_hash"],
            target["content_hash"]
        );
        assert_eq!(
            resolved["resolution"]["replacement"],
            replacement.unwrap_or(Value::Null)
        );
        let checked_path = notes.join(path);
        let changed_content = format!("{current_content}Changed after review.\n");
        fs::write(&checked_path, &changed_content)?;
        for tool in ["memory_context", "memory_bootstrap"] {
            let report = selection(&observer, tool, task).await?;
            let entry = task_entry(&report, tool, path)?;
            let warnings = entry["review_warnings"]
                .as_array()
                .context("missing changed-after-review warning")?;
            assert!(warnings.iter().any(|warning| {
                warning["kind"] == "changed_after_review"
                    && warning["outcome"] == outcome
                    && warning["review_id"] == new_mark["review_id"]
            }));
        }
        let open = value(&observer, "memory_review_list", json!({"project":"demo"})).await?;
        assert_eq!(open["entries"], json!([]));
        if outcome == "confirmed" {
            let followup = value(
                &reviewer,
                "memory_review_mark",
                json!({"project":"demo","source_id":source,"path":path,"reason":"Check the newer version"}),
            )
            .await?;
            value(
                &reviewer,
                "memory_review_resolve",
                json!({
                    "project":"demo","review_id":followup["review_id"],"outcome":"confirmed",
                    "result":"Verified the changed version","expected_hash":followup["marked_hash"]
                }),
            )
            .await?;
            for tool in ["memory_context", "memory_bootstrap"] {
                let report = selection(&observer, tool, task).await?;
                assert!(task_entry(&report, tool, path)?["review_warnings"].is_null());
            }
        } else {
            fs::write(checked_path, current_content)?;
        }
    }
    reviewer.cancel().await?;
    observer.cancel().await?;

    let next = start(&database, false, None).await?;
    for tool in ["memory_context", "memory_bootstrap"] {
        let report = selection(&next, tool, "Socketbridge").await?;
        let entry = task_entry(&report, tool, "architecture.md")?;
        assert!(entry["review_warnings"].is_null());
        assert!(entry["excerpt"]
            .as_str()
            .unwrap()
            .contains("implemented Unix socket"));
    }
    let open = value(&next, "memory_review_list", json!({"project":"demo"})).await?;
    assert_eq!(open["entries"], json!([]));
    let history = value(
        &next,
        "memory_review_list",
        json!({"project":"demo","include_resolved":true}),
    )
    .await?;
    assert_eq!(history["entries"].as_array().unwrap().len(), 4);
    assert_eq!(
        history["entries"][0]["resolution"]["result"],
        "Checked the implementation and corrected the ADR"
    );
    assert_eq!(
        fs::read_to_string(&note)?,
        format!("{corrected}Changed after review.\n")
    );
    next.cancel().await?;
    Ok(())
}

fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()?;
    ensure!(output.status.success(), "{args:?}: {output:?}");
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

#[tokio::test]
async fn changed_and_missing_git_evidence_are_attached_to_selected_notes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let notes = temp.path().join("notes");
    let repo = temp.path().join("code");
    fs::create_dir(&notes)?;
    fs::create_dir(&repo)?;
    git(&repo, &["init", "-q"])?;
    fs::write(repo.join("evidence.txt"), "original\n")?;
    git(&repo, &["add", "evidence.txt"])?;
    git(
        &repo,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "baseline",
        ],
    )?;
    let commit = git(&repo, &["rev-parse", "HEAD"])?;
    let reference = format!("git:code@{commit}:evidence.txt");
    fs::write(
        notes.join("claim.md"),
        format!(
            "---\nmemory:\n  id: checksum\n  project: demo\n  kind: fact\n  status: accepted\n  summary: Checksumbridge\n  evidence:\n    - kind: file\n      reference: {reference}\n---\n# Checksumbridge\nFile claim\n"
        ),
    )?;
    let database = temp.path().join("memory.sqlite");
    let store = Store::open(&database)?;
    store.create_project("demo")?;
    store.create_project("other")?;
    store.register_source("demo", &notes, false)?;
    drop(store);
    let client = start(
        &database,
        false,
        Some(format!("demo:code={}", repo.display())),
    )
    .await?;
    for status in ["unchanged", "changed", "missing"] {
        match status {
            "changed" => fs::write(repo.join("evidence.txt"), "changed\n")?,
            "missing" => fs::remove_file(repo.join("evidence.txt"))?,
            _ => {}
        }
        for tool in ["memory_context", "memory_bootstrap"] {
            let report = selection(&client, tool, "Checksumbridge").await?;
            let entry = task_entry(&report, tool, "claim.md")?;
            if status == "unchanged" {
                assert!(entry["review_warnings"].is_null());
            } else {
                let warnings = entry["review_warnings"]
                    .as_array()
                    .context("missing Git warning")?;
                assert!(
                    warnings.iter().any(|warning| {
                        warning["kind"] == "git_evidence"
                            && warning["status"] == status
                            && warning["reference"] == reference
                    }),
                    "{tool}: {entry}"
                );
            }
        }
    }
    client.cancel().await?;
    Ok(())
}
