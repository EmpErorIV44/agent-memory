use memory_sqlite::Store;
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn doctor(db: &Path, project: &str) -> (bool, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_agent-memory"))
        .arg("--database")
        .arg(db)
        .args(["doctor", "--project", project])
        .output()
        .unwrap();
    doctor_report(output)
}

fn doctor_vault(db: &Path, vault: &Path) -> (bool, Value) {
    let output = Command::new(env!("CARGO_BIN_EXE_agent-memory"))
        .arg("--database")
        .arg(db)
        .args(["doctor", "--vault"])
        .arg(vault)
        .output()
        .unwrap();
    doctor_report(output)
}

fn doctor_report(output: Output) -> (bool, Value) {
    let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "{error}: stdout={} stderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.success(), report)
}

#[test]
fn doctor_vault_scans_obsidian_notes_without_opening_sqlite() {
    let temp = tempfile::tempdir().unwrap();
    let vault = temp.path().join("Example vault");
    fs::create_dir(&vault).unwrap();
    let references = [
        ("note.md", "# Ordinary note\n"),
        (
            "Kanban.md",
            "---\nkanban-plugin: board\ncreated: 2026-11-13T21:54\nupdated: 2026-11-13T21:54:00\n---\n# Board\n",
        ),
        (
            "broken.md",
            "---\ncreated: [unfinished\n---\n# Broken YAML\n",
        ),
        (
            "memory.md",
            "---\nmemory:\n  id: claim\n  project: demo\n  kind: fact\n  status: accepted\n  summary: Example claim\n---\n# Memory\n",
        ),
        (
            "invalid-memory.md",
            "---\nmemory: invalid\n---\n# Invalid Memory\n",
        ),
    ];
    for (name, content) in references {
        fs::write(vault.join(name), content).unwrap();
    }
    let missing = temp.path().join("missing.sqlite");
    let (ok, report) = doctor_vault(&missing, &vault);
    assert!(ok, "{report}");
    assert_eq!(report["healthy"], true);
    assert_eq!(report["summary"]["markdown_files"], 5);
    assert_eq!(report["summary"]["searchable_files"], 5);
    assert_eq!(report["summary"]["metadata_warning_files"], 2);
    assert_eq!(report["summary"]["projected_memory_files"], 1);
    let checks = report["checks"].as_array().unwrap();
    assert!(checks.iter().any(|check| {
        check["status"] == "warning"
            && check["path"] == "broken.md"
            && check["field"] == "frontmatter"
            && check["message"]
                .as_str()
                .is_some_and(|message| !message.is_empty())
    }));
    assert!(!checks.iter().any(|check| check["path"] == "Kanban.md"));
    let files = report["files"].as_array().unwrap();
    for (path, memory) in [
        ("Kanban.md", "absent"),
        ("memory.md", "valid"),
        ("invalid-memory.md", "unavailable"),
    ] {
        assert!(files.iter().any(|file| file["path"] == path
            && file["searchable"] == true
            && file["memory"] == memory));
    }
    assert!(!missing.exists());

    let corrupt_db = temp.path().join("corrupt.sqlite");
    fs::write(&corrupt_db, b"not a database").unwrap();
    assert!(doctor_vault(&corrupt_db, &vault).0);
    assert_eq!(fs::read(&corrupt_db).unwrap(), b"not a database");
    for (name, content) in references {
        assert_eq!(fs::read_to_string(vault.join(name)).unwrap(), content);
    }
}

#[test]
fn doctor_vault_reports_blocking_duplicate_ids_and_rejects_project_mode() {
    let temp = tempfile::tempdir().unwrap();
    let vault = temp.path().join("vault");
    fs::create_dir(&vault).unwrap();
    fs::write(vault.join("first.md"), "---\nid: same\n---\n# First\n").unwrap();
    fs::write(vault.join("second.md"), "---\nid: same\n---\n# Second\n").unwrap();
    let missing = temp.path().join("missing.sqlite");
    let (ok, report) = doctor_vault(&missing, &vault);
    assert!(!ok, "{report}");
    assert_eq!(report["healthy"], false);
    assert!(report["checks"].as_array().unwrap().iter().any(|check| {
        check["status"] == "error"
            && check["path"] == "second.md"
            && check["first_path"] == "first.md"
            && check["id"] == "same"
    }));
    assert!(!missing.exists());

    let output = Command::new(env!("CARGO_BIN_EXE_agent-memory"))
        .arg("--database")
        .arg(&missing)
        .args(["doctor", "--project", "demo", "--vault"])
        .arg(&vault)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot be used with"));
    assert!(!missing.exists());
}

#[test]
fn doctor_vault_returns_json_on_scan_failure() {
    let temp = tempfile::tempdir().unwrap();
    let vault = temp.path().join("vault");
    let db = temp.path().join("unused.sqlite");
    let (ok, missing) = doctor_vault(&db, &vault);
    assert!(!ok, "{missing}");
    assert_eq!(missing["healthy"], false);
    assert!(missing["summary"].is_null());
    assert_eq!(missing["checks"][0]["name"], "vault_scan");

    fs::create_dir(&vault).unwrap();
    fs::write(vault.join("invalid.md"), b"\xff").unwrap();
    let (ok, invalid) = doctor_vault(&db, &vault);
    assert!(!ok, "{invalid}");
    assert_eq!(invalid["healthy"], false);
    assert!(invalid["summary"].is_null());
    assert_eq!(invalid["checks"][0]["status"], "error");
    assert!(!db.exists());
}

#[test]
fn doctor_vault_checks_memory_ids_within_their_declared_project() {
    let temp = tempfile::tempdir().unwrap();
    let vault = temp.path().join("vault");
    fs::create_dir(&vault).unwrap();
    let note = |project| {
        format!("---\nmemory:\n  id: shared\n  project: {project}\n  kind: fact\n  status: accepted\n  summary: Example claim\n---\n# Memory\n")
    };
    fs::write(vault.join("first.md"), note("demo")).unwrap();
    fs::write(vault.join("second.md"), note("other")).unwrap();
    let missing = temp.path().join("missing.sqlite");
    assert!(doctor_vault(&missing, &vault).0);

    fs::write(vault.join("third.md"), note("demo")).unwrap();
    let (ok, report) = doctor_vault(&missing, &vault);
    assert!(!ok, "{report}");
    assert!(report["checks"].as_array().unwrap().iter().any(|check| {
        check["status"] == "error"
            && matches!(check["path"].as_str(), Some("first.md" | "third.md"))
            && check["id"] == "shared"
    }));
}

#[test]
fn doctor_never_creates_or_migrates_database() {
    let temp = tempfile::tempdir().unwrap();
    let missing = temp.path().join("missing.sqlite");
    let (ok, report) = doctor(&missing, "demo");
    assert!(!ok);
    assert_eq!(report["healthy"], false);
    assert!(!missing.exists());
    let old = temp.path().join("old.sqlite");
    let connection = rusqlite::Connection::open(&old).unwrap();
    connection.execute_batch("PRAGMA user_version=3;").unwrap();
    drop(connection);
    let before = fs::read(&old).unwrap();
    assert!(!doctor(&old, "demo").0);
    assert_eq!(fs::read(&old).unwrap(), before);
    let corrupt = temp.path().join("corrupt.sqlite");
    fs::write(&corrupt, b"not SQLite").unwrap();
    assert!(!doctor(&corrupt, "demo").0);
    let incomplete = temp.path().join("incomplete.sqlite");
    let connection = rusqlite::Connection::open(&incomplete).unwrap();
    connection.execute_batch(&format!("PRAGMA user_version={}; CREATE TABLE projects(id INTEGER PRIMARY KEY, name TEXT); INSERT INTO projects VALUES(1,'demo');", memory_sqlite::SCHEMA_VERSION)).unwrap();
    drop(connection);
    let (ok, report) = doctor(&incomplete, "demo");
    assert!(!ok);
    assert!(report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|check| check["name"] == "sources" && check["status"] == "error"));
}

#[test]
fn doctor_checks_registered_sources_without_indexing_or_using_remote() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("notes");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("note.md"), "# Note\ncontent\n").unwrap();
    let db = temp.path().join("index.sqlite");
    {
        let store = Store::open(&db).unwrap();
        store.create_project("demo").unwrap();
        store.register_source("demo", &root, true).unwrap();
    }
    let before = fs::read(&db).unwrap();
    let (ok, report) = doctor(&db, "demo");
    assert!(ok, "{report}");
    assert_eq!(report["healthy"], true);
    assert_eq!(fs::read(&db).unwrap(), before);
    let connection = rusqlite::Connection::open(&db).unwrap();
    assert_eq!(
        connection
            .query_row("SELECT count(*) FROM documents", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
    drop(connection);
    assert!(!doctor(&db, "absent").0);
    fs::write(root.join("first.md"), "---\nid: duplicate\n---\n# First\n").unwrap();
    fs::write(
        root.join("second.md"),
        "---\nid: duplicate\n---\n# Second\n",
    )
    .unwrap();
    let (ok, report) = doctor(&db, "demo");
    assert!(!ok);
    assert!(report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|check| check["name"] == "source_identifiers" && check["status"] == "error"));
    fs::remove_file(root.join("second.md")).unwrap();
    fs::write(root.join("invalid.md"), [0xff]).unwrap();
    assert!(!doctor(&db, "demo").0);
    fs::remove_dir_all(&root).unwrap();
    assert!(!doctor(&db, "demo").0);
}

#[test]
fn doctor_reports_git_configuration_warnings_without_network() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("notes");
    fs::create_dir(&root).unwrap();
    assert!(Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["init", "-q"])
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .arg("-C")
        .arg(&root)
        .args([
            "remote",
            "add",
            "origin",
            "https://secret:password@example.invalid/never-contact.git"
        ])
        .status()
        .unwrap()
        .success());
    fs::write(root.join("note.md"), "# Note\n").unwrap();
    let db = temp.path().join("index.sqlite");
    let store = Store::open(&db).unwrap();
    store.create_project("demo").unwrap();
    store.add_source("demo", &root).unwrap();
    drop(store);
    let (ok, report) = doctor(&db, "demo");
    assert!(ok, "{report}");
    assert!(report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|check| check["name"] == "git_upstream" && check["status"] == "warning"));
    assert!(!report.to_string().contains("password"));
    assert!(!report.to_string().contains("example.invalid"));
}

#[test]
fn doctor_reports_current_metadata_warnings_without_changing_the_index() {
    let temp = tempfile::tempdir().unwrap();
    let notes = temp.path().join("notes");
    fs::create_dir(&notes).unwrap();
    let path = notes.join("board.md");
    let invalid = "---\ncreated: 2026-02-29\n---\n# Board\n";
    fs::write(&path, invalid).unwrap();
    let required_path = notes.join("required.md");
    fs::write(
        &required_path,
        "---\ntags: [recall/always]\nmemory: invalid\n---\n# Required\n",
    )
    .unwrap();
    let db = temp.path().join("index.sqlite");
    let store = Store::open(&db).unwrap();
    store.create_project("demo").unwrap();
    store.create_project("other").unwrap();
    let source = store.register_source("demo", &notes, true).unwrap();
    drop(store);

    let before = fs::read(&db).unwrap();
    let (ok, report) = doctor(&db, "demo");
    assert!(ok, "{report}");
    let warning = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["name"] == "source_metadata" && check["path"] == "board.md")
        .expect("metadata warning");
    assert_eq!(warning["status"], "warning");
    assert_eq!(warning["source_id"], source);
    assert_eq!(warning["path"], "board.md");
    assert_eq!(warning["field"], "created");
    assert!(!warning["message"].as_str().unwrap().is_empty());
    assert_eq!(warning["baseline_incomplete"], false);
    let required_warning = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["name"] == "source_metadata" && check["path"] == "required.md")
        .expect("required note warning");
    assert_eq!(required_warning["field"], "memory");
    assert_eq!(required_warning["baseline_incomplete"], true);
    assert_eq!(fs::read_to_string(&path).unwrap(), invalid);
    assert!(!doctor(&db, "other").1.to_string().contains("board.md"));

    fs::write(&path, "---\ncreated: 2024-02-29\n---\n# Board\n").unwrap();
    fs::write(&required_path, "# Standalone note\n").unwrap();
    let (ok, report) = doctor(&db, "demo");
    assert!(ok, "{report}");
    assert!(!report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|check| check["name"] == "source_metadata"));
    assert_eq!(fs::read(&db).unwrap(), before);
}
