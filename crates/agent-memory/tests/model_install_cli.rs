use std::{fs, path::Path, process::Command};

use anyhow::Result;
use memory_sqlite::Store;
use serde_json::Value;

fn command(database: &Path, data: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_agent-memory"));
    command
        .arg("--database")
        .arg(database)
        .env("XDG_DATA_HOME", data);
    command
}

fn response(command: &mut Command) -> Result<Value> {
    let output = command.output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(serde_json::from_slice(&output.stdout)?)
}

#[test]
fn missing_model_status_and_lexical_search_do_not_install_assets() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let database = temp.path().join("index.sqlite");
    let data = temp.path().join("xdg-data");
    let status = response(command(&database, &data).args(["model", "status", "e5-small"]))?;
    assert_eq!(status["installed"], false);
    assert_eq!(status["model"], "e5-small");
    assert_eq!(status["feature_enabled"], cfg!(feature = "semantic"));
    assert!(status["invalid_files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|file| file == "model.onnx"));
    let probe =
        response(command(&database, &data).args(["model", "status", "e5-small", "--probe"]))?;
    assert_eq!(probe["installed"], false);
    assert_eq!(probe["probe"]["ok"], false);
    assert!(!database.exists());
    assert!(!data.exists());

    let notes = temp.path().join("notes");
    fs::create_dir(&notes)?;
    fs::write(notes.join("policy.md"), "# Rollovers\nRestorewindow.\n")?;
    let mut store = Store::open(&database)?;
    store.create_project("demo")?;
    store.register_source("demo", &notes, false)?;
    store.index("demo")?;
    drop(store);
    let search = response(command(&database, &data).args([
        "search",
        "--project",
        "demo",
        "--json",
        "Restorewindow",
    ]))?;
    assert_eq!(search["hits"][0]["path"], "policy.md");
    assert!(!data.exists());

    #[cfg(not(feature = "semantic"))]
    {
        let output = command(&database, &data)
            .args(["model", "install", "e5-small"])
            .output()?;
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("semantic"));
        assert!(!data.exists());
    }
    Ok(())
}

#[cfg(all(
    feature = "semantic",
    any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64")
    )
))]
#[test]
fn partial_install_is_reported_and_preserved_without_network_access() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let database = temp.path().join("index.sqlite");
    let data = temp.path().join("xdg-data");
    let target = data.join("agent-memory/models/e5-small");
    fs::create_dir_all(&target)?;
    fs::write(target.join("model.onnx"), b"incomplete local model")?;
    let status = response(command(&database, &data).args(["model", "status", "e5-small"]))?;
    assert_eq!(status["installed"], false);
    assert!(status["invalid_files"]
        .as_array()
        .unwrap()
        .iter()
        .any(|file| file == "model.onnx"));
    let failed = command(&database, &data)
        .args(["model", "install", "e5-small"])
        .output()?;
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("already exists"));
    assert_eq!(
        fs::read(target.join("model.onnx"))?,
        b"incomplete local model"
    );
    assert_eq!(fs::read_dir(&target)?.count(), 1);
    assert!(!database.exists());
    Ok(())
}
