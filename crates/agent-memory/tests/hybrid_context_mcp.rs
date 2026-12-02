use std::{fs, path::Path};

use anyhow::{Context, Result};
use memory_sqlite::Store;
use rmcp::{
    model::{CallToolRequestParams, CallToolResult},
    service::RunningService,
    transport::TokioChildProcess,
    Peer, RoleClient, ServiceExt,
};
use serde_json::{json, Value};

const TASK: &str = "RotateCredential";
const BUDGET: usize = 6000;

fn fixture(parent: &Path) -> Result<std::path::PathBuf> {
    let notes = parent.join("notes");
    fs::create_dir(&notes)?;
    for (id, status, neighbor, body) in [
        (
            "rotation",
            "accepted",
            Some("policy"),
            "RotateCredential replaces an expiring key.",
        ),
        (
            "policy",
            "accepted",
            Some("audit"),
            "Supply both keys during the overlap window.",
        ),
        (
            "audit",
            "implemented",
            None,
            "Keep an event record of a completed transition.",
        ),
        (
            "retired",
            "superseded",
            None,
            "RotateCredential no longer skips the overlap window.",
        ),
    ] {
        let relations = neighbor
            .map(|target| vec![json!({"kind":"depends_on","target":target})])
            .unwrap_or_default();
        let metadata = json!({"memory":{
            "id":id, "project":"demo", "kind":"fact", "status":status,
            "summary":body, "relations":relations
        }});
        fs::write(
            notes.join(format!("{id}.md")),
            format!("---\n{metadata}\n---\n# {id}\n{body}\n"),
        )?;
    }
    let db = parent.join("memory.sqlite");
    let store = Store::open(&db)?;
    store.create_project("demo")?;
    store.register_source("demo", &notes, false)?;
    Ok(db)
}

async fn start(db: &Path, model: Option<&Path>) -> Result<RunningService<RoleClient, ()>> {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_agent-memory"));
    command
        .arg("--database")
        .arg(db)
        .env(
            "XDG_DATA_HOME",
            db.parent().context("test directory")?.join("xdg-data"),
        )
        .args(["mcp", "--project", "demo"]);
    if let Some(model) = model {
        command.arg("--semantic-model-dir").arg(model);
    }
    Ok(().serve(TokioChildProcess::new(command)?).await?)
}

async fn context(client: &Peer<RoleClient>, request: Value) -> Result<CallToolResult> {
    Ok(client
        .call_tool(
            CallToolRequestParams::new("memory_context")
                .with_arguments(request.as_object().context("context arguments")?.clone()),
        )
        .await?)
}

fn cli_context(db: &Path, mode: &str, depth: usize, model: Option<&Path>) -> Result<Value> {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_agent-memory"));
    command.arg("--database").arg(db).args([
        "context",
        "--project",
        "demo",
        "--mode",
        mode,
        "--relation-depth",
        &depth.to_string(),
        "--max-tokens",
        &BUDGET.to_string(),
        "--explain",
    ]);
    if let Some(model) = model {
        command.arg("--model-dir").arg(model);
    }
    let output = command.args(["--", TASK]).output()?;
    assert!(output.status.success(), "{output:?}");
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[tokio::test]
async fn lexical_depth_options_match_cli_and_require_owner_opt_in_for_hybrid() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = fixture(temp.path())?;
    let client = start(&db, None).await?;
    for (depth, expected_paths) in [
        (0, vec!["rotation.md"]),
        (1, vec!["rotation.md", "policy.md"]),
        (2, vec!["rotation.md", "policy.md", "audit.md"]),
    ] {
        let response = context(
            &client,
            json!({
                "project":"demo", "task":TASK, "relation_depth":depth,
                "max_tokens":BUDGET, "explain":true
            }),
        )
        .await?;
        assert_ne!(response.is_error, Some(true), "{response:?}");
        let report = response.structured_content.context("context report")?;
        assert_eq!(report, cli_context(&db, "lexical", depth, None)?);
        let paths: Vec<_> = report["context"]["entries"]
            .as_array()
            .context("context entries")?
            .iter()
            .map(|entry| entry["path"].as_str().unwrap())
            .collect();
        assert_eq!(paths, expected_paths);
        assert!(report["context"]["retrieval_mode"].is_null());
    }
    let refused = context(
        &client,
        json!({"project":"demo","task":TASK,"mode":"hybrid"}),
    )
    .await?;
    assert_eq!(refused.is_error, Some(true));
    assert!(serde_json::to_string(&refused)?.contains("model install e5-small"));
    client.cancel().await?;

    let missing_configured_model = temp.path().join("unavailable-model");
    let lazy = start(&db, Some(&missing_configured_model)).await?;
    let lexical = context(&lazy, json!({"project":"demo","task":TASK})).await?;
    assert_ne!(lexical.is_error, Some(true), "{lexical:?}");
    lazy.cancel().await?;
    Ok(())
}

#[cfg(feature = "semantic")]
#[tokio::test]
#[ignore = "requires AGENT_MEMORY_TEST_E5_MODEL_DIR and ORT_DYLIB_PATH pointing to local assets"]
async fn owner_configured_hybrid_context_matches_cli_and_preserves_lexical_default() -> Result<()> {
    let model = std::path::PathBuf::from(
        std::env::var_os("AGENT_MEMORY_TEST_E5_MODEL_DIR")
            .context("set AGENT_MEMORY_TEST_E5_MODEL_DIR to the local E5 model directory")?,
    );
    let temp = tempfile::tempdir()?;
    let db = fixture(temp.path())?;
    let client = start(&db, Some(&model)).await?;
    for mode in ["lexical", "hybrid"] {
        let mut request = json!({
            "project":"demo", "task":TASK, "relation_depth":0,
            "max_tokens":BUDGET, "explain":true
        });
        let selected_model = if mode == "hybrid" {
            request["mode"] = json!(mode);
            Some(model.as_path())
        } else {
            None
        };
        let response = context(&client, request).await?;
        assert_ne!(response.is_error, Some(true), "{response:?}");
        let report = response.structured_content.context("context report")?;
        assert_eq!(report, cli_context(&db, mode, 0, selected_model)?);
        let body = &report["context"];
        assert_eq!(body["entries"][0]["path"], "rotation.md");
        let actual_bytes = serde_json::to_vec(body)?.len();
        assert_eq!(body["estimated_tokens"], actual_bytes);
        assert!(actual_bytes <= BUDGET);
        let paths = body["entries"].as_array().context("context entries")?;
        if mode == "hybrid" {
            assert_eq!(body["retrieval_mode"], "hybrid");
            assert!(
                report["explanation"]["candidates"][0]["task_match"]["hybrid_rank"]
                    .as_u64()
                    .is_some_and(|rank| rank > 0)
            );
            assert!(paths.iter().any(|entry| entry["path"] == "policy.md"));
            assert!(paths.iter().all(|entry| entry["path"] != "retired.md"));
        } else {
            assert_eq!(paths.len(), 1);
            assert!(body["retrieval_mode"].is_null());
        }
    }
    client.cancel().await?;
    Ok(())
}
