use anyhow::{ensure, Result};
use memory_sqlite::Store;
use rmcp::{
    model::{CallToolRequestParams, CallToolResult},
    transport::TokioChildProcess,
    Peer, RoleClient, ServiceExt,
};
use serde_json::{json, Value};
use std::{fs, path::Path, process::Command};

async fn call(client: &Peer<RoleClient>, tool: &str, args: Value) -> Result<CallToolResult> {
    Ok(client
        .call_tool(
            CallToolRequestParams::new(tool.to_owned())
                .with_arguments(args.as_object().unwrap().clone()),
        )
        .await?)
}

async fn value(client: &Peer<RoleClient>, tool: &str, args: Value) -> Result<Value> {
    let response = call(client, tool, args).await?;
    ensure!(response.is_error != Some(true), "{response:?}");
    Ok(response.structured_content.unwrap())
}

async fn start(
    db: &Path,
    coordination: bool,
) -> Result<rmcp::service::RunningService<RoleClient, ()>> {
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_agent-memory"));
    command
        .arg("--database")
        .arg(db)
        .args(["mcp", "--project", "demo"]);
    if coordination {
        command.arg("--allow-coordination");
    }
    Ok(().serve(TokioChildProcess::new(command)?).await?)
}

fn cli(db: &Path, args: &[&str]) -> Result<Value> {
    let output = Command::new(env!("CARGO_BIN_EXE_agent-memory"))
        .arg("--database")
        .arg(db)
        .args(args)
        .output()?;
    ensure!(output.status.success(), "{output:?}");
    Ok(serde_json::from_slice(&output.stdout)?)
}

fn setup(root: &Path) -> Result<std::path::PathBuf> {
    let notes = root.join("notes");
    fs::create_dir(&notes)?;
    let db = root.join("db");
    let store = Store::open(&db)?;
    store.create_project("demo")?;
    store.create_project("private")?;
    // Operational coordination does not require permission to change notes.
    store.register_source("demo", &notes, false)?;
    Ok(db)
}

#[tokio::test]
async fn two_clients_coordinate_with_explicit_optin_and_private_ownership() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = setup(temp.path())?;
    let read = start(&db, false).await?;
    let a = start(&db, true).await?;
    let b = start(&db, true).await?;
    let read_tools: Vec<_> = read
        .list_all_tools()
        .await?
        .into_iter()
        .map(|t| t.name.to_string())
        .collect();
    assert!(read_tools.iter().any(|t| t == "memory_work_list"));
    for name in [
        "memory_work_register",
        "memory_work_renew",
        "memory_work_finish",
    ] {
        assert!(!read_tools.iter().any(|t| t == name));
        assert!(a.list_all_tools().await?.iter().any(|t| t.name == name));
    }
    let info = value(&a, "memory_runtime_info", json!({"project":"demo"})).await?;
    assert_eq!(info["allow_coordination"], true);
    assert_eq!(info["allow_write"], false);
    let first = value(
        &a,
        "memory_work_register",
        json!({
            "project":"demo","session":"A","task":"Change evidence format",
            "scopes":["area:evidence","repo:code:src/evidence"],"ttl_secs":60
        }),
    )
    .await?;
    let id = first["work"]["work_id"].as_str().unwrap();
    let token = first["owner_token"].as_str().unwrap();
    assert_eq!(first["overlaps"], json!([]));
    let second = value(
        &b,
        "memory_work_register",
        json!({
            "project":"demo","session":"B","task":"Extend verifier",
            "scopes":["repo:code:src/evidence/verify.rs"],"ttl_secs":60
        }),
    )
    .await?;
    assert_eq!(second["overlaps"].as_array().unwrap().len(), 1);
    assert_eq!(second["overlaps"][0]["work"]["work_id"], id);
    assert_eq!(second["advisory_only"], true);
    let listed = value(
        &read,
        "memory_work_list",
        json!({"project":"demo","limit":1}),
    )
    .await?;
    assert_eq!(listed["total_count"], 2);
    assert_eq!(listed["has_more"], true);
    assert_eq!(listed["next_offset"], 1);
    assert!(!listed.to_string().contains(token));
    assert!(!second.to_string().contains(token));
    let forged = call(
        &b,
        "memory_work_renew",
        json!({
            "project":"demo","work_id":id,"owner_token":second["owner_token"]
        }),
    )
    .await?;
    assert_eq!(forged.is_error, Some(true));
    let renewed = value(
        &a,
        "memory_work_renew",
        json!({
            "project":"demo","work_id":id,"owner_token":token,"ttl_secs":120
        }),
    )
    .await?;
    assert!(
        renewed["work"]["expires_at"].as_i64().unwrap()
            > first["work"]["expires_at"].as_i64().unwrap()
    );
    let finished = cli(
        &db,
        &[
            "work",
            "finish",
            "--project",
            "demo",
            "--work-id",
            id,
            "--owner-token",
            token,
            "--result",
            "Format updated; reread evidence docs",
        ],
    )?;
    assert_eq!(finished["work"]["status"], "finished");
    assert_eq!(
        value(&b, "memory_work_list", json!({"project":"demo"})).await?["total_count"],
        1
    );
    let all = value(
        &b,
        "memory_work_list",
        json!({"project":"demo","include_inactive":true}),
    )
    .await?;
    assert!(all["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|w| w["result"] == "Format updated; reread evidence docs"));
    assert!(!all.to_string().contains(token));
    for (tool, args) in [
        ("memory_work_list", json!({"project":"private"})),
        (
            "memory_work_register",
            json!({"project":"private","session":"x","task":"x","scopes":["area:x"]}),
        ),
    ] {
        assert_eq!(call(&a, tool, args).await?.is_error, Some(true));
    }
    assert_eq!(
        call(&a, "memory_work_list", json!({"project":"demo","limit":0}))
            .await?
            .is_error,
        Some(true)
    );
    read.cancel().await?;
    a.cancel().await?;
    b.cancel().await?;
    let restarted = start(&db, false).await?;
    assert_eq!(
        value(
            &restarted,
            "memory_work_list",
            json!({"project":"demo","include_inactive":true})
        )
        .await?["total_count"],
        2
    );
    restarted.cancel().await?;
    assert_eq!(fs::read_dir(temp.path().join("notes"))?.count(), 0);
    Ok(())
}

#[tokio::test]
async fn bootstrap_preserves_baseline_and_reports_budgeted_work_without_tokens() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = setup(temp.path())?;
    let baseline = "---\nmemory:\n  id: core\n  project: demo\n  kind: constraint\n  status: accepted\n  summary: Required baseline\n---\n# Core\nKeep this complete.\n";
    fs::write(temp.path().join("notes/core.md"), baseline)?;
    let mut store = Store::open(&db)?;
    let mut tokens = Vec::new();
    for index in 0..25 {
        let registered = store.work_register(
            "demo",
            &format!("session{index}"),
            &"x".repeat(2048),
            &[format!("area:task{index}")],
            1800,
        )?;
        tokens.push(registered["owner_token"].as_str().unwrap().to_owned());
    }
    drop(store);
    let client = start(&db, false).await?;
    let report = value(
        &client,
        "memory_bootstrap",
        json!({"project":"demo","max_bytes":4096}),
    )
    .await?;
    assert_eq!(report["baseline_complete"], true);
    assert_eq!(report["baseline"][0]["document"]["content"], baseline);
    let bytes = serde_json::to_vec(&report)?.len();
    assert!(bytes <= 4096);
    assert_eq!(report["used_bytes"], bytes);
    assert_eq!(report["coordination"]["total_count"], 25);
    let entries = report["coordination"]["entries"].as_array().unwrap();
    assert_eq!(
        report["coordination"]["omitted_count"].as_u64().unwrap() + entries.len() as u64,
        25
    );
    assert!(report["coordination"]["omitted_count"].as_u64().unwrap() > 0);
    for entry in entries {
        assert_eq!(entry["task"].as_str().unwrap().len(), 2048);
        assert_eq!(entry["status"], "active");
    }
    let serialized = report.to_string();
    assert!(!serialized.contains("owner_token"));
    for token in tokens {
        assert!(!serialized.contains(&token));
    }
    client.cancel().await?;
    Ok(())
}

#[test]
fn cli_register_renew_list_and_finish_share_operational_state() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = setup(temp.path())?;
    let registered = cli(
        &db,
        &[
            "work",
            "register",
            "--project",
            "demo",
            "--session",
            "CLI",
            "--task",
            "CLI task",
            "--scope",
            "area:cli",
            "--ttl-secs",
            "60",
        ],
    )?;
    let id = registered["work"]["work_id"].as_str().unwrap();
    let token = registered["owner_token"].as_str().unwrap();
    let renewed = cli(
        &db,
        &[
            "work",
            "renew",
            "--project",
            "demo",
            "--work-id",
            id,
            "--owner-token",
            token,
            "--ttl-secs",
            "120",
        ],
    )?;
    assert!(
        renewed["work"]["expires_at"].as_i64().unwrap()
            > registered["work"]["expires_at"].as_i64().unwrap()
    );
    let list = cli(&db, &["work", "list", "--project", "demo"])?;
    assert_eq!(list["entries"][0]["work_id"], id);
    assert!(!list.to_string().contains(token));
    cli(
        &db,
        &[
            "work",
            "finish",
            "--project",
            "demo",
            "--work-id",
            id,
            "--owner-token",
            token,
            "--result",
            "done",
        ],
    )?;
    assert_eq!(
        cli(&db, &["work", "list", "--project", "demo"])?["entries"],
        json!([])
    );
    assert_eq!(
        cli(
            &db,
            &["work", "list", "--project", "demo", "--include-inactive"]
        )?["entries"][0]["result"],
        "done"
    );
    Ok(())
}
