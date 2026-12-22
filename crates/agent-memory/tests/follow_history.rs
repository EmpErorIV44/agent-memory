use anyhow::Result;
use memory_sqlite::Store;
use rmcp::{model::CallToolRequestParams, transport::TokioChildProcess, ServiceExt};
use serde_json::{json, Value};
use std::{fs, process::Command};

#[tokio::test]
async fn cli_and_mcp_follow_completed_moves_and_restore_to_current_name() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("notes");
    fs::create_dir(&root)?;
    let db = temp.path().join("db");
    let mut store = Store::open(&db)?;
    store.create_project("demo")?;
    let source = store.register_source("demo", &root, true)?;
    let first = store.write("demo", source, "a.md", "# Before", None)?;
    let current = store.write("demo", source, "a.md", "# After", Some(&first.content_hash))?;
    let plan = store.rename_preview("demo", source, "a.md", "b.md")?;
    assert!(
        store
            .rename_apply("demo", source, "a.md", "b.md", &plan.plan_hash)?
            .complete
    );
    store.write("demo", source, "a.md", "# Unrelated", None)?;
    drop(store);
    let binary = env!("CARGO_BIN_EXE_agent-memory");
    let output = Command::new(binary)
        .arg("--database")
        .arg(&db)
        .args([
            "history",
            "list",
            "--project",
            "demo",
            "--source-id",
            &source.to_string(),
            "--path",
            "b.md",
            "--follow-renames",
        ])
        .output()?;
    assert!(output.status.success(), "{output:?}");
    let cli = serde_json::from_slice::<Value>(&output.stdout)?;
    assert_eq!(cli["previous_paths"], json!(["a.md"]));
    assert_eq!(cli["revisions"].as_array().unwrap().len(), 3);
    let mut command = tokio::process::Command::new(binary);
    command
        .arg("--database")
        .arg(&db)
        .args(["mcp", "--project", "demo", "--allow-write"]);
    let client = ().serve(TokioChildProcess::new(command)?).await?;
    let mut args = json!({"project":"demo","source_id":source,"path":"b.md"});
    for follow in [false, true] {
        args["follow_renames"] = json!(follow);
        let report = client
            .call_tool(
                CallToolRequestParams::new("memory_history")
                    .with_arguments(args.as_object().unwrap().clone()),
            )
            .await?
            .structured_content
            .unwrap();
        if follow {
            assert_eq!(report, cli);
        } else {
            assert_eq!(report["previous_paths"], json!(["a.md"]));
            assert_eq!(report["revisions"].as_array().unwrap().len(), 1);
        }
    }
    args["revision_id"] = cli["revisions"][0]["id"].clone();
    args["expected_hash"] = json!(current.content_hash);
    let restore = client
        .call_tool(
            CallToolRequestParams::new("memory_restore")
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await?;
    assert_ne!(restore.is_error, Some(true), "{restore:?}");
    assert_eq!(fs::read_to_string(root.join("a.md"))?, "# Unrelated");
    assert_eq!(fs::read_to_string(root.join("b.md"))?, "# Before");
    client.cancel().await?;
    Ok(())
}
