use anyhow::Result;
use memory_sqlite::{SearchMode, SearchOptions, Store};
use serde_json::json;
use std::fs;

#[test]
fn current_search_and_suggestions_are_project_scoped_and_advisory() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let notes = tmp.path().join("notes");
    fs::create_dir(&notes)?;
    let db = tmp.path().join("db");
    let mut store = Store::open(&db)?;
    for project in ["demo", "other"] {
        store.create_project(project)?;
        store.add_source(project, &notes)?;
    }
    let note = |id: &str, status: &str, extra: &str, body: &str| {
        format!("---\ntitle: Second upgrade\nmemory:\n  id: {id}\n  project: demo\n  kind: implementation\n  status: {status}\n  summary: Second upgrade\n{extra}---\n{body}\n")
    };
    let current = note(
        "new",
        "implemented",
        "  relations:\n    - kind: supersedes\n      target: old-decision\n",
        "# Second dev\nupgrade 7.4 dev\n## Second notes\nSecond 7.4 verified in dev only",
    );
    fs::write(notes.join("new.md"), &current)?;
    fs::write(
        notes.join("old.md"),
        note(
            "old-decision",
            "superseded",
            "",
            "# Second\nupgrade 7.4 prod",
        ),
    )?;
    fs::write(
        notes.join("stub.md"),
        note("stub", "superseded", "", "[Merged article](new.md)"),
    )?;
    fs::write(
        notes.join("arch.md"),
        note("obsolete", "deprecated", "", "# Second\nupgrade 7.4 prod"),
    )?;
    fs::write(notes.join("plain.md"), "# Plain\nSecond")?;
    fs::write(notes.join("unrelated.md"), "# Other\nprod preprod")?;
    let mut cfg = store.export_config()?;
    cfg.projects[0].search_current_only = true;
    store.rebuild_config(&cfg)?;
    assert_eq!(store.export_config()?, cfg);
    let mut options = SearchOptions {
        group_by_document: true,
        limit: 2,
        ..Default::default()
    };
    for mode in [SearchMode::Fts, SearchMode::Natural] {
        options.mode = mode;
        let hits = store.search_filtered("demo", "Second", &options)?;
        assert_eq!(hits.len(), 2);
        assert!(hits
            .iter()
            .any(|h| h.path == "plain.md" && h.status.is_none()));
        assert!(hits
            .iter()
            .any(|h| h.title == "Second upgrade" && h.status.as_deref() == Some("implemented")));
        options.limit = 50;
        options.include_archive = Some(true);
        assert_eq!(store.search_filtered("demo", "Second", &options)?.len(), 5);
        options.include_archive = None;
    }
    assert!(store
        .search("other", "Second")?
        .iter()
        .all(|hit| hit.status.is_none() && hit.memory_id.is_none()));
    assert_eq!(
        store
            .search_filtered(
                "demo",
                "Second",
                &SearchOptions::from_filters(None, Some("deprecated"))?
            )?
            .len(),
        1
    );
    for id in ["old-decision", "stub"] {
        let report = store.search_report(
            "demo",
            id,
            &SearchOptions {
                literal: true,
                ..Default::default()
            },
        )?;
        assert_eq!(report["replacements"][0]["path"], "new.md", "{report}");
        assert!(store
            .search_report(
                "other",
                id,
                &SearchOptions {
                    literal: true,
                    ..Default::default()
                }
            )?
            .get("replacements")
            .is_none());
    }
    let report = store.write_preflight("demo", "Second upgrade 7.4 prod")?;
    let suggestions = report["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1);
    assert_eq!(suggestions[0]["path"], "new.md");
    assert_eq!(suggestions[0]["reason"], "shared_topic_terms");
    let hit = &suggestions[0];
    assert_eq!(
        store
            .get_document_by_path(
                "demo",
                hit["source_id"].as_i64().unwrap(),
                "new.md",
                hit["content_hash"].as_str().unwrap()
            )?
            .unwrap()
            .content,
        current
    );
    assert_eq!(
        store.write_preflight("demo", "prod preprod")?["suggestions"],
        json!([])
    );
    assert!(store.write_preflight("demo", " ").is_err());
    Ok(())
}

#[test]
fn suggested_article_can_be_merged_and_cleaned_up_reversibly() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let notes = tmp.path().join("notes");
    fs::create_dir(&notes)?;
    let mut store = Store::open(&tmp.path().join("db"))?;
    store.create_project("demo")?;
    let source = store.register_source("demo", &notes, true)?;
    let dev = "---\nmemory:\n  id: second-dev\n  project: demo\n  kind: implementation\n  status: implemented\n  summary: Second upgrade 7.4 dev\n---\n# Second upgrade 7.4\nRendered in dev.\n";
    fs::write(notes.join("dev.md"), dev)?;
    fs::write(notes.join("second.md"), "# Second\n")?;
    fs::write(notes.join("index.md"), "[[dev]]\n")?;
    store.index("demo")?;
    let preflight = store.write_preflight("demo", "Second upgrade 7.4 prod")?;
    assert_eq!(preflight["suggestions"][0]["path"], "dev.md");
    assert!(store.delete_preview("demo", source, "dev.md")?.blocked);
    let text = "# Second upgrade 7.4\nRendered in dev. Prod unverified.\n";
    let inputs = ["dev.md".to_owned()];
    let preview = store.merge("demo", source, "second.md", &inputs, text, None)?;
    let applied = store.merge(
        "demo",
        source,
        "second.md",
        &inputs,
        text,
        preview["plan_hash"].as_str(),
    )?;
    assert_eq!(applied["complete"], true);
    let stub = fs::read_to_string(notes.join("dev.md"))?;
    let report = store.search_report(
        "demo",
        "second-dev",
        &SearchOptions {
            literal: true,
            include_archive: Some(false),
            ..Default::default()
        },
    )?;
    assert_eq!(report["replacements"][0]["path"], "second.md");
    let delete = store.delete_preview("demo", source, "dev.md")?;
    assert!(!delete.blocked);
    let result = store.delete_apply("demo", source, "dev.md", &delete.plan_hash)?;
    assert!(result.deleted && result.indexed);
    assert_eq!(
        fs::read_to_string(notes.join("index.md"))?,
        "[[second.md]]\n"
    );
    store.restore_deleted("demo", source, "dev.md", &result.revision_id)?;
    assert_eq!(fs::read_to_string(notes.join("dev.md"))?, stub);
    assert_eq!(fs::read_to_string(notes.join("second.md"))?, text);
    Ok(())
}
