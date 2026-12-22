use anyhow::Result;
use memory_sqlite::Store;
use std::fs;

const OLD: &str = "---\nid: old-note\ncreated: 2026-12-07\nmemory:\n  id: old\n  project: demo\n  kind: decision\n  status: accepted\n  summary: Old note\n---\n# Начало\nuniquearchivemarker\n";

#[test]
fn deletion_archives_external_edits_and_restore_is_create_only() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("notes");
    fs::create_dir_all(root.join("archive"))?;
    let mut store = Store::open(&tmp.path().join("index.db"))?;
    store.create_project("demo")?;
    let source = store.register_source("demo", &root, true)?;
    let path = "archive/old.md";
    let live = root.join(path);
    store.write("demo", source, path, "# Original", None)?;
    fs::write(&live, OLD)?;
    fs::write(root.join("current.md"), "# Current")?;
    let cursor = store.changes("demo", None)?.cursor;
    let preview = store.delete_preview("demo", source, path)?;
    assert!(!preview.blocked);
    let deleted = store.delete_apply("demo", source, path, &preview.plan_hash)?;
    assert!(deleted.deleted && deleted.indexed && deleted.sync_error.is_none());
    assert!(!live.exists());
    assert_eq!(fs::read_to_string(root.join("current.md"))?, "# Current");
    assert!(store.search("demo", "uniquearchivemarker")?.is_empty());
    assert!(store.list_memories("demo")?.is_empty());
    let changes = store.changes("demo", Some(&cursor))?.changes;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].kind, "deleted");
    assert_eq!(changes[0].path, path);
    assert_eq!(
        store
            .get_revision("demo", source, path, &deleted.revision_id)?
            .unwrap()
            .content,
        OLD
    );
    fs::write(&live, "# Unrelated")?;
    assert!(store
        .restore_deleted("demo", source, path, &deleted.revision_id)
        .is_err());
    assert_eq!(fs::read_to_string(&live)?, "# Unrelated");
    fs::remove_file(&live)?;
    let restored = store.restore_deleted("demo", source, path, &deleted.revision_id)?;
    assert!(restored.indexed);
    assert_eq!(fs::read_to_string(live)?, OLD);
    assert_eq!(store.list_memories("demo")?.len(), 1);
    Ok(())
}

#[test]
fn stale_plans_links_relations_and_revocation_block_delete() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("notes");
    fs::create_dir(&root)?;
    let mut store = Store::open(&tmp.path().join("index.db"))?;
    store.create_project("demo")?;
    let source = store.register_source("demo", &root, true)?;
    let path = "old.md";
    let live = root.join(path);
    fs::write(&live, OLD)?;
    let preview = store.delete_preview("demo", source, path)?;
    fs::write(&live, format!("{OLD}New edit"))?;
    assert!(store
        .delete_apply("demo", source, path, &preview.plan_hash)
        .is_err());
    fs::write(&live, OLD)?;
    let origin = root.join("other.md");
    fs::write(&origin, "# Example\n[old](old.md#heading)")?;
    assert!(store
        .delete_apply("demo", source, path, &preview.plan_hash)
        .is_err());
    let linked = store.delete_preview("demo", source, path)?;
    assert!(linked.blocked);
    assert_eq!(linked.incoming[0].source.path, "other.md");
    assert!(store
        .delete_apply("demo", source, path, &linked.plan_hash)
        .is_err());
    fs::write(&origin,"---\nmemory:\n  id: other\n  project: demo\n  kind: decision\n  status: accepted\n  summary: Other\n  relations: [{kind: depends_on, target: old}]\n---\n# Other\n")?;
    let related = store.delete_preview("demo", source, path)?;
    assert_eq!(related.incoming_relations[0]["memory_id"], "other");
    assert!(store
        .delete_apply("demo", source, path, &related.plan_hash)
        .is_err());
    fs::remove_file(&origin)?;
    store.register_source("demo", &root, false)?;
    assert!(store
        .delete_apply("demo", source, path, &preview.plan_hash)
        .is_err());
    assert_eq!(fs::read_to_string(live)?, OLD);
    Ok(())
}

#[test]
fn failed_archival_preserves_the_live_file() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("notes");
    fs::create_dir(&root)?;
    let mut store = Store::open(&tmp.path().join("index.db"))?;
    store.create_project("demo")?;
    let source = store.register_source("demo", &root, true)?;
    let live = root.join("old.md");
    fs::write(&live, OLD)?;
    let preview = store.delete_preview("demo", source, "old.md")?;
    fs::write(root.join(".agent-memory-history"), "not a directory")?;
    assert!(store
        .delete_apply("demo", source, "old.md", &preview.plan_hash)
        .is_err());
    assert_eq!(fs::read_to_string(live)?, OLD);
    Ok(())
}

#[test]
fn merge_redirects_backlinks_before_independent_stub_cleanup() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let root = tmp.path().join("notes");
    fs::create_dir_all(root.join("archive"))?;
    let mut store = Store::open(&tmp.path().join("index.db"))?;
    store.create_project("demo")?;
    let source = store.register_source("demo", &root, true)?;
    let path = "archive/old.md";
    fs::write(root.join(path), OLD)?;
    fs::write(root.join("prod.md"), "# Production\nNot deployed\n")?;
    fs::write(root.join("current.md"), "# Current\n")?;
    fs::write(
        root.join("links.md"),
        "# External\n[development](archive/old.md) and [[prod]]\n",
    )?;
    assert!(store.delete_preview("demo", source, path)?.blocked);
    let sources = [path.to_string(), "prod.md".to_string()];
    let merged = "# Current\nDevelopment: uniquearchivemarker\nProduction: Not deployed\n";
    let plan = store.merge("demo", source, "current.md", &sources, merged, None)?;
    let result = store.merge(
        "demo",
        source,
        "current.md",
        &sources,
        merged,
        plan["plan_hash"].as_str(),
    )?;
    assert_eq!(result["complete"], true);
    for old in &sources {
        let preview = store.delete_preview("demo", source, old)?;
        assert!(!preview.blocked);
        assert!(
            store
                .delete_apply("demo", source, old, &preview.plan_hash)?
                .indexed
        );
    }
    assert_eq!(fs::read_to_string(root.join("current.md"))?, merged);
    let links = store.document_links("demo", source, "current.md")?.unwrap();
    assert_eq!(links.incoming.len(), 2);
    assert!(links
        .incoming
        .iter()
        .all(|link| link.source.path == "links.md"));
    Ok(())
}
