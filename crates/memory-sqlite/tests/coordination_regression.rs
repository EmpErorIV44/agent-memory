use anyhow::{ensure, Result};
use memory_sqlite::Store;
use serde_json::{json, Value};
use std::sync::{Arc, Barrier};

fn register(store: &mut Store, project: &str, scopes: &[&str]) -> Result<Value> {
    store.work_register(
        project,
        "same-display-name",
        "Independent coordination regression",
        &scopes.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>(),
        1800,
    )
}

#[test]
fn concurrent_registrations_observe_overlap_without_losing_either_lease() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("memory.sqlite");
    Store::open(&db)?.create_project("demo")?;
    let barrier = Arc::new(Barrier::new(2));
    let threads = (0..2)
        .map(|_| {
            let path = db.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || -> Result<Value> {
                let mut store = Store::open(&path)?;
                barrier.wait();
                register(&mut store, "demo", &["area:evidence"])
            })
        })
        .collect::<Vec<_>>();
    let mut results = Vec::new();
    for thread in threads {
        results.push(thread.join().expect("coordination thread panicked")?);
    }
    assert_eq!(
        results
            .iter()
            .map(|r| r["overlaps"].as_array().unwrap().len())
            .sum::<usize>(),
        1,
        "the later transaction must see the earlier registration"
    );
    assert_ne!(results[0]["work"]["work_id"], results[1]["work"]["work_id"]);
    assert_ne!(results[0]["owner_token"], results[1]["owner_token"]);
    let listed = Store::open(&db)?.work_list("demo", false, 100, 0)?;
    assert_eq!(listed["total_count"], 2);
    assert_eq!(listed["entries"].as_array().unwrap().len(), 2);
    for result in &results {
        assert_eq!(result["advisory_only"], true);
        assert!(!listed
            .to_string()
            .contains(result["owner_token"].as_str().unwrap()));
    }
    Ok(())
}

#[test]
fn overlap_matches_namespace_and_path_segments_in_both_directions() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut store = Store::open(&temp.path().join("memory.sqlite"))?;
    store.create_project("demo")?;
    store.create_project("private")?;
    let first = register(&mut store, "demo", &["repo:code:src/auth", "area:evidence"])?;
    for scope in [
        "repo:code:src/auth/verify.rs",
        "repo:code:src",
        "area:evidence",
    ] {
        let next = register(&mut store, "demo", &[scope])?;
        assert!(
            next["overlaps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| { o["work"]["work_id"] == first["work"]["work_id"] }),
            "missing expected overlap for {scope}"
        );
    }
    for scope in [
        "repo:other:src/auth",
        "repo:code:src/authentication",
        "area:evidence-extra",
    ] {
        let next = register(&mut store, "demo", &[scope])?;
        assert!(
            !next["overlaps"]
                .as_array()
                .unwrap()
                .iter()
                .any(|o| { o["work"]["work_id"] == first["work"]["work_id"] }),
            "false overlap for {scope}"
        );
    }
    let root = register(&mut store, "demo", &["repo:code:."])?;
    assert!(root["overlaps"]
        .as_array()
        .unwrap()
        .iter()
        .any(|o| { o["work"]["work_id"] == first["work"]["work_id"] }));
    let private = register(&mut store, "private", &["repo:code:.", "area:evidence"])?;
    assert_eq!(private["overlaps"], json!([]));
    let listed = store.work_list("demo", true, 100, 0)?;
    assert!(!listed
        .to_string()
        .contains(private["work"]["work_id"].as_str().unwrap()));
    Ok(())
}

#[test]
fn ownership_survives_connections_and_completion_releases_advisory_scope() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("memory.sqlite");
    let mut creator = Store::open(&db)?;
    creator.create_project("demo")?;
    creator.create_project("private")?;
    let registered = register(&mut creator, "demo", &["area:evidence"])?;
    let id = registered["work"]["work_id"].as_str().unwrap();
    let token = registered["owner_token"].as_str().unwrap();
    drop(creator);
    let mut other = Store::open(&db)?;
    let wrong_token = "a".repeat(64);
    assert!(other.work_renew("demo", id, &wrong_token, 1800).is_err());
    assert!(other
        .work_finish("demo", id, &wrong_token, "fake completion")
        .is_err());
    assert!(other.work_renew("private", id, token, 1800).is_err());
    assert!(other
        .work_finish("private", id, token, "fake completion")
        .is_err());
    assert_eq!(other.work_list("demo", false, 100, 0)?["total_count"], 1);
    other.work_renew("demo", id, token, 3600)?;
    other.work_finish("demo", id, token, "Evidence contract updated; reread docs")?;
    assert!(other.work_renew("demo", id, token, 1800).is_err());
    assert_eq!(
        other.work_list("demo", false, 100, 0)?["entries"],
        json!([])
    );
    let all = other.work_list("demo", true, 100, 0)?;
    assert_eq!(all["entries"][0]["status"], "finished");
    assert_eq!(
        all["entries"][0]["result"],
        "Evidence contract updated; reread docs"
    );
    assert!(!all.to_string().contains(token));
    let later = register(&mut other, "demo", &["area:evidence"])?;
    assert_eq!(later["overlaps"], json!([]));
    Ok(())
}

#[test]
fn work_pagination_and_validation_do_not_create_partial_registrations() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut store = Store::open(&temp.path().join("memory.sqlite"))?;
    store.create_project("demo")?;
    for ttl in [0, 59, 86401, u64::MAX] {
        assert!(store
            .work_register("demo", "session", "task", &["area:a".into()], ttl)
            .is_err());
    }
    for scopes in [
        vec!["repo:code:../secret"],
        vec!["repo:code:/absolute"],
        vec!["area:"],
    ] {
        let scopes = scopes.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(store
            .work_register("demo", "session", "task", &scopes, 1800)
            .is_err());
    }
    assert_eq!(store.work_list("demo", true, 100, 0)?["total_count"], 0);
    for _ in 0..3 {
        register(&mut store, "demo", &["area:evidence"])?;
    }
    let mut ids = Vec::new();
    for offset in 0..3 {
        let page = store.work_list("demo", false, 1, offset)?;
        assert_eq!(page["total_count"], 3);
        assert_eq!(page["has_more"], offset < 2);
        if offset < 2 {
            assert_eq!(page["next_offset"], offset + 1);
        }
        ids.push(page["entries"][0]["work_id"].as_str().unwrap().to_owned());
    }
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 3);
    assert!(store.work_list("demo", false, 0, 0).is_err());
    assert!(store.work_list("unknown", false, 100, 0).is_err());
    Ok(())
}

#[test]
fn schema_eight_upgrade_preserves_indexed_note_identity_and_search() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("memory.sqlite");
    let notes = temp.path().join("notes");
    std::fs::create_dir(&notes)?;
    std::fs::write(
        notes.join("note.md"),
        "---\nid: retained\n---\n# Note\ncoordinationmigrationmarker\n",
    )?;
    let mut store = Store::open(&db)?;
    store.create_project("demo")?;
    store.add_source("demo", &notes)?;
    store.index("demo")?;
    let before = store
        .search("demo", "coordinationmigrationmarker")?
        .remove(0);
    drop(store);
    let connection = rusqlite::Connection::open(&db)?;
    connection.execute_batch(
        "ALTER TABLE projects DROP COLUMN search_current_only; DROP TABLE manual_reviews; DROP TABLE index_metadata_warnings; DROP TABLE work_items; PRAGMA user_version=8;",
    )?;
    drop(connection);
    let mut store = Store::open(&db)?;
    let after = store
        .search("demo", "coordinationmigrationmarker")?
        .remove(0);
    assert_eq!(before.chunk_id, after.chunk_id);
    assert_eq!(before.document_id, after.document_id);
    assert_eq!(before.content_hash, after.content_hash);
    ensure!(store.work_list("demo", false, 100, 0)?["entries"] == json!([]));
    register(&mut store, "demo", &["area:evidence"])?;
    Ok(())
}

#[test]
fn expired_work_does_not_overlap_and_tokens_are_stored_only_as_hashes() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("memory.sqlite");
    let mut store = Store::open(&db)?;
    store.create_project("demo")?;
    let registered = register(&mut store, "demo", &["area:evidence"])?;
    let id = registered["work"]["work_id"].as_str().unwrap();
    let token = registered["owner_token"].as_str().unwrap();
    let connection = rusqlite::Connection::open(&db)?;
    let stored: String = connection.query_row(
        "SELECT owner_token_hash FROM work_items WHERE work_id=?1",
        [id],
        |r| r.get(0),
    )?;
    assert_ne!(stored, token);
    assert_eq!(stored, memory_core::content_hash(token.as_bytes()));
    connection.execute("UPDATE work_items SET expires_at=0 WHERE work_id=?1", [id])?;
    assert_eq!(store.work_list("demo", false, 100, 0)?["total_count"], 0);
    assert!(store.work_renew("demo", id, token, 1800).is_err());
    assert!(store.work_finish("demo", id, token, "Too late").is_err());
    let next = register(&mut store, "demo", &["area:evidence"])?;
    assert_eq!(next["overlaps"], json!([]));
    Ok(())
}

#[test]
fn rebuilding_an_index_preserves_live_work_but_a_new_database_starts_empty() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let db = temp.path().join("memory.sqlite");
    let notes = temp.path().join("notes");
    std::fs::create_dir(&notes)?;
    std::fs::write(notes.join("note.md"), "# Independent memory\n")?;
    let mut store = Store::open(&db)?;
    store.create_project("demo")?;
    store.add_source("demo", &notes)?;
    let registered = register(&mut store, "demo", &["area:evidence"])?;
    let config = store.export_config()?;
    store.rebuild_config(&config)?;
    assert_eq!(
        store.work_list("demo", false, 100, 0)?["entries"][0]["work_id"],
        registered["work"]["work_id"]
    );
    let mut rebuilt = Store::open(&temp.path().join("rebuilt.sqlite"))?;
    rebuilt.rebuild_config(&config)?;
    assert_eq!(
        rebuilt.work_list("demo", true, 100, 0)?["entries"],
        json!([])
    );
    assert_eq!(rebuilt.sources("demo")?.len(), 1);
    Ok(())
}
