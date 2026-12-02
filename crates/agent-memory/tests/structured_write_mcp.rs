use std::{fs, path::Path};

use anyhow::{ensure, Context, Result};
use memory_sqlite::Store;
use rmcp::{
    model::{CallToolRequestParams, CallToolResult},
    service::RunningService,
    transport::TokioChildProcess,
    Peer, RoleClient, ServiceExt,
};
use serde_json::{json, Value};

const WRITE: &str = "memory_write_knowledge";

async fn connect(db: &Path, allow_write: bool) -> Result<RunningService<RoleClient, ()>> {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_agent-memory"));
    command
        .arg("--database")
        .arg(db)
        .args(["mcp", "--project", "demo", "--project", "other"]);
    if allow_write {
        command.arg("--allow-write");
    }
    Ok(().serve(TokioChildProcess::new(command)?).await?)
}

async fn call(client: &Peer<RoleClient>, tool: &str, args: Value) -> Result<CallToolResult> {
    Ok(client
        .call_tool(
            CallToolRequestParams::new(tool.to_owned())
                .with_arguments(args.as_object().context("MCP request object")?.clone()),
        )
        .await?)
}

async fn value(client: &Peer<RoleClient>, tool: &str, args: Value) -> Result<Value> {
    let result = call(client, tool, args).await?;
    ensure!(result.is_error != Some(true), "{tool}: {result:?}");
    result.structured_content.context("MCP result")
}

#[tokio::test]
async fn structured_create_update_and_hash_conflict_use_shared_mcp_history() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let notes = temp.path().join("notes");
    let readonly = temp.path().join("readonly");
    fs::create_dir(&notes)?;
    fs::create_dir(&readonly)?;
    let db = temp.path().join("index.sqlite");
    let store = Store::open(&db)?;
    store.create_project("demo")?;
    store.create_project("other")?;
    let source = store.register_source("demo", &notes, true)?;
    let readonly_source = store.register_source("demo", &readonly, false)?;
    drop(store);

    let writer = connect(&db, true).await?;
    let reader = connect(&db, false).await?;
    for (client, discoverable) in [(&writer, true), (&reader, false)] {
        assert_eq!(
            client
                .list_all_tools()
                .await?
                .iter()
                .any(|tool| tool.name == WRITE),
            discoverable
        );
    }
    let create = json!({
        "project":"demo", "source_id":source, "path":"rollover.md",
        "stable_id":"rollover-policy", "title":"Client key rollover",
        "tags":["credentials","память"], "kind":"decision", "status":"accepted",
        "summary":"Keep the previous signing key during the overlap.",
        "evidence":[{"kind":"manual","reference":"Review the verifier policy"}],
        "body":"# Key rollover\nThe old key remains valid during the overlap.\n"
    });
    let mut missing_topic = create.clone();
    missing_topic["tags"] = json!(["recall/always", "preference"]);
    for invalid in [
        json!({"project":"demo","source_id":source,"path":"incomplete.md","body":"# Draft\n"}),
        json!({"project":"demo","source_id":readonly_source,"path":"forbidden.md","stable_id":"forbidden","title":"Forbidden","tags":["policy"],"kind":"fact","status":"accepted","summary":"Blocked","body":"# Blocked\n"}),
        json!({"project":"other","source_id":source,"path":"foreign.md","stable_id":"foreign","title":"Foreign","tags":["policy"],"kind":"fact","status":"accepted","summary":"Blocked","body":"# Blocked\n"}),
        missing_topic,
    ] {
        assert_eq!(call(&writer, WRITE, invalid).await?.is_error, Some(true));
    }
    assert_eq!(fs::read_dir(&notes)?.count(), 0);
    assert_eq!(fs::read_dir(&readonly)?.count(), 0);
    let first = value(&writer, WRITE, create.clone()).await?;
    assert_eq!(first["indexed"], true);
    let initial_content = fs::read_to_string(notes.join("rollover.md"))?;
    let first_hash = &first["content_hash"];
    assert_eq!(
        first_hash,
        &memory_core::content_hash(initial_content.as_bytes())
    );
    let first_note = value(
        &reader,
        "memory_get",
        json!({"project":"demo","source_id":source,"path":"rollover.md","content_hash":first_hash}),
    )
    .await?;
    let document = &first_note["document"];
    assert_eq!(document["stable_id"], "rollover-policy");
    assert_eq!(document["title"], "Client key rollover");
    assert_eq!(document["tags"], create["tags"]);
    assert_eq!(document["created"].as_str().map(str::len), Some(10));
    assert_eq!(document["updated"], document["created"]);

    let record_args = json!({"project":"demo","memory_id":"rollover-policy"});
    let first_record = value(&reader, "memory_get_record", record_args.clone()).await?;
    assert_eq!(
        first_record["record"]["memory"]["evidence"],
        create["evidence"]
    );
    assert_eq!(first_record["record"]["memory"]["project"], "demo");
    assert_eq!(
        call(&writer, WRITE, create.clone()).await?.is_error,
        Some(true)
    );

    let update = json!({
        "project":"demo","source_id":source,"path":"rollover.md","expected_hash":first_hash,
        "summary":"Accept the previous signing key for fifteen minutes.",
        "body":"# Key rollover\nThe previous key expires after fifteen minutes.\n"
    });
    let second = value(&writer, WRITE, update.clone()).await?;
    assert_ne!(&second["content_hash"], first_hash);
    assert_eq!(second["indexed"], true);
    let revised = fs::read_to_string(notes.join("rollover.md"))?;
    assert!(revised.ends_with(update["body"].as_str().unwrap()));
    let new_record = value(&reader, "memory_get_record", record_args).await?;
    assert_eq!(new_record["record"]["created"], document["created"]);
    assert_eq!(new_record["record"]["tags"], create["tags"]);
    assert_eq!(new_record["record"]["memory"]["kind"], create["kind"]);
    assert_eq!(new_record["record"]["memory"]["status"], create["status"]);
    assert_eq!(new_record["record"]["memory"]["summary"], update["summary"]);
    assert_eq!(
        new_record["record"]["memory"]["evidence"],
        create["evidence"]
    );
    assert_eq!(call(&writer, WRITE, update).await?.is_error, Some(true));
    assert_eq!(fs::read_to_string(notes.join("rollover.md"))?, revised);

    let history = value(
        &reader,
        "memory_history",
        json!({"project":"demo","source_id":source,"path":"rollover.md"}),
    )
    .await?;
    let revisions = history["revisions"]
        .as_array()
        .context("history revisions")?;
    assert_eq!(revisions.len(), 2);
    assert_eq!(&revisions[0]["content_hash"], first_hash);
    assert_eq!(revisions[1]["content_hash"], second["content_hash"]);
    reader.cancel().await?;
    writer.cancel().await?;
    Ok(())
}

#[tokio::test]
async fn structured_patch_keeps_legacy_properties_body_and_distinct_ids() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let notes = temp.path().join("notes");
    fs::create_dir(&notes)?;
    let path = notes.join("legacy.md");
    let body = "# Legacy\nPreserve this existing body.\n";
    let legacy = format!("---\nid: document-id\ncreated: '2000-02-29'\nupdated: '2000-03-01'\ntitle: Legacy title\ntags: [legacy]\ncustom:\n  lane: custom-lane\nmemory:\n  id: logical-id\n  project: demo\n  kind: fact\n  status: accepted\n  summary: Prior statement\n---\n{body}");
    fs::write(&path, &legacy)?;
    let db = temp.path().join("index.sqlite");
    let store = Store::open(&db)?;
    store.create_project("demo")?;
    store.create_project("other")?;
    let source = store.register_source("demo", &notes, true)?;
    assert_eq!(store.register_source("other", &notes, true)?, source);
    drop(store);

    let writer = connect(&db, true).await?;
    let request = json!({
        "project":"demo","source_id":source,"path":"legacy.md",
        "expected_hash":memory_core::content_hash(legacy.as_bytes()),
        "summary":"Revised statement"
    });
    let mut foreign_patch = request.clone();
    foreign_patch["project"] = json!("other");
    assert_eq!(
        call(&writer, WRITE, foreign_patch).await?.is_error,
        Some(true)
    );
    for (field, different) in [
        ("stable_id", "another-document"),
        ("memory_id", "another-memory"),
    ] {
        let mut invalid = request.clone();
        invalid[field] = json!(different);
        assert_eq!(call(&writer, WRITE, invalid).await?.is_error, Some(true));
        assert_eq!(fs::read_to_string(&path)?, legacy);
    }
    let updated = value(&writer, WRITE, request).await?;
    assert_eq!(updated["indexed"], true);
    let current = fs::read_to_string(&path)?;
    assert!(current.ends_with(body));
    assert!(current.contains("custom-lane"));
    let metadata = serde_json::to_value(memory_core::parse_metadata(&current)?)?;
    assert_eq!(metadata["id"], "document-id");
    assert_eq!(metadata["created"], "2000-02-29");
    assert_ne!(metadata["updated"], "2000-03-01");
    assert_eq!(metadata["memory"]["id"], "logical-id");
    assert_eq!(metadata["memory"]["summary"], "Revised statement");

    let input = temp.path().join("edit.json");
    fs::write(&input, r#"{"title":"Renamed legacy title"}"#)?;
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_agent-memory"))
        .arg("--database")
        .arg(&db)
        .args([
            "memory",
            "write-knowledge",
            "--project",
            "demo",
            "--source-id",
            &source.to_string(),
            "--path",
            "legacy.md",
            "--expected-hash",
            updated["content_hash"]
                .as_str()
                .context("current content hash")?,
            "--edit-file",
        ])
        .arg(input)
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let written: Value = serde_json::from_slice(&output.stdout)?;
    let from_mcp = value(
        &writer,
        "memory_get",
        json!({
            "project":"demo","source_id":source,"path":"legacy.md",
            "content_hash":written["content_hash"]
        }),
    )
    .await?;
    assert_eq!(from_mcp["document"]["title"], "Renamed legacy title");
    assert!(from_mcp["document"]["content"]
        .as_str()
        .unwrap()
        .ends_with(body));
    writer.cancel().await?;
    Ok(())
}
