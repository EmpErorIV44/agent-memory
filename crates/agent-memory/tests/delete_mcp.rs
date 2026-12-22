use anyhow::Result;
use memory_sqlite::Store;
use rmcp::{
    model::{CallToolRequestParams, CallToolResult},
    transport::TokioChildProcess,
    Peer, RoleClient, ServiceExt,
};
use serde_json::{json, Value};
use std::{fs, path::Path};

async fn call(client: &Peer<RoleClient>, name: &str, args: Value) -> Result<CallToolResult> {
    Ok(client
        .call_tool(
            CallToolRequestParams::new(name.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await?)
}

fn launch(db: &Path, delete: bool) -> Result<TokioChildProcess> {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_agent-memory"));
    command.arg("--database").arg(db).args([
        "mcp",
        "--project",
        "demo",
        "--allow-write",
        "--write-policy",
        "verified",
    ]);
    if delete {
        command.arg("--allow-delete");
    }
    Ok(TokioChildProcess::new(command)?)
}

#[tokio::test]
async fn verified_writes_do_not_grant_delete_permission() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("memory.sqlite");
    let root = temp.path().join("notes");
    fs::create_dir(&root)?;
    let source = {
        let store = Store::open(&db)?;
        store.create_project("demo")?;
        store.register_source("demo", &root, true)?
    };
    fs::write(root.join("old.md"), "# Old")?;
    let mut args = json!({"project":"demo","source_id":source,"path":"old.md"});
    let ordinary = ().serve(launch(&db, false)?).await?;
    let preview = call(&ordinary, "memory_delete", args.clone())
        .await?
        .structured_content
        .unwrap();
    assert_eq!(preview["blocked"], false);
    args["expected_plan_hash"] = preview["plan_hash"].clone();
    assert_eq!(
        call(&ordinary, "memory_delete", args.clone())
            .await?
            .is_error,
        Some(true)
    );
    assert!(root.join("old.md").exists());
    ordinary.cancel().await?;

    let client = ().serve(launch(&db, true)?).await?;
    let runtime = call(&client, "memory_runtime_info", json!({"project":"demo"}))
        .await?
        .structured_content
        .unwrap();
    assert_eq!(runtime["allow_delete"], true);
    let result = call(&client, "memory_delete", args)
        .await?
        .structured_content
        .unwrap();
    assert_eq!(result["deleted"], true);
    assert_eq!(result["indexed"], true);
    assert!(!root.join("old.md").exists());
    let restore = json!({"project":"demo","source_id":source,"path":"old.md","revision_id":result["revision_id"]});
    let restored = call(&client, "memory_restore_deleted", restore.clone()).await?;
    assert_eq!(restored.structured_content.unwrap()["indexed"], true);
    assert_eq!(fs::read_to_string(root.join("old.md"))?, "# Old");
    assert_eq!(
        call(&client, "memory_restore_deleted", restore)
            .await?
            .is_error,
        Some(true)
    );
    client.cancel().await?;
    Ok(())
}

#[test]
fn cli_requires_both_guards_and_can_restore() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("memory.sqlite");
    let root = temp.path().join("notes");
    fs::create_dir(&root)?;
    let store = Store::open(&db)?;
    store.create_project("demo")?;
    let source = store.register_source("demo", &root, true)?.to_string();
    fs::write(root.join("old.md"), "# Old")?;
    let run = |command: &str, flags: &[&str]| {
        std::process::Command::new(env!("CARGO_BIN_EXE_agent-memory"))
            .arg("--database")
            .arg(&db)
            .args([
                command,
                "--project",
                "demo",
                "--source-id",
                &source,
                "--path",
                "old.md",
            ])
            .args(flags)
            .output()
    };
    let preview: Value = serde_json::from_slice(&run("delete", &[])?.stdout)?;
    let hash = preview["plan_hash"].as_str().unwrap();
    assert!(!run("delete", &["--expected-plan-hash", hash])?
        .status
        .success());
    assert!(!run("delete", &["--allow-delete"])?.status.success());
    assert!(root.join("old.md").exists());
    let delete: Value = serde_json::from_slice(
        &run("delete", &["--allow-delete", "--expected-plan-hash", hash])?.stdout,
    )?;
    assert!(!root.join("old.md").exists());
    assert!(run(
        "restore-deleted",
        &["--revision-id", delete["revision_id"].as_str().unwrap()]
    )?
    .status
    .success());
    assert_eq!(fs::read_to_string(root.join("old.md"))?, "# Old");
    Ok(())
}
