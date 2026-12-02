use anyhow::Result;
use memory_sqlite::{ContextOptions, Store};
use serde_json::{json, Value};
use std::fs;

fn note(id: &str, project: &str, kind: &str, status: &str, relations: Value, body: &str) -> String {
    let metadata = json!({"memory":{"id":id,"project":project,"kind":kind,"status":status,"summary":format!("Claim {id}"),"relations":relations}});
    format!("---\n{metadata}\n---\n# Knowledge\n{body}\n")
}

#[test]
fn explicit_diagnostics_deduplicate_pairs_and_find_cycles_without_mutation() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("notes");
    fs::create_dir(&root)?;
    let rows = [
        (
            "a",
            "accepted",
            json!([{"kind":"contradicts","target":"b"},{"kind":"supersedes","target":"b"},{"kind":"depends_on","target":"c"}]),
        ),
        (
            "b",
            "accepted",
            json!([{"kind":"contradicts","target":"a"},{"kind":"supersedes","target":"a"}]),
        ),
        (
            "c",
            "planned",
            json!([{"kind":"depends_on","target":"a"},{"kind":"contradicts","target":"retired"},{"kind":"contradicts","target":"hidden"}]),
        ),
        ("retired", "deprecated", json!([])),
    ];
    let mut store = Store::open(&temp.path().join("db"))?;
    store.create_project("demo")?;
    store.create_project("foreign")?;
    for (id, status, edges) in rows {
        fs::write(
            root.join(format!("{id}.md")),
            note(id, "demo", "decision", status, edges, "authentication"),
        )?;
    }
    fs::write(
        root.join("foreign.md"),
        note("hidden", "foreign", "fact", "accepted", json!([]), "secret"),
    )?;
    store.add_source("demo", &root)?;
    store.add_source("foreign", &root)?;
    store.index("demo")?;
    store.index("foreign")?;
    let before = fs::read(root.join("a.md"))?;
    let report = store.contradiction_diagnostics("demo")?;
    assert_eq!(report["issue_count"], 5);
    let issues = report["issues"].as_array().unwrap();
    assert!(issues.contains(&json!({"kind":"active_contradiction","memory_ids":["a","b"]})));
    assert!(issues.contains(&json!({"kind":"dependency_cycle","memory_ids":["a","c"]})));
    assert!(issues.contains(&json!({"kind":"supersession_cycle","memory_ids":["a","b"]})));
    assert!(!serde_json::to_string(&report)?.contains("hidden"));
    assert_eq!(fs::read(root.join("a.md"))?, before);
    assert_eq!(
        store.get_memory("demo", "a")?.unwrap().memory.status,
        memory_core::MemoryStatus::Accepted
    );
    assert!(store.contradiction_diagnostics("missing").is_err());
    Ok(())
}

#[test]
fn context_quotes_task_deduplicates_bounds_unicode_and_excludes_retired_records() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("notes");
    fs::create_dir(&root)?;
    for (id, kind, status, edges, body) in [
        (
            "rule",
            "constraint",
            "accepted",
            json!([]),
            "Always preserve source files.".into(),
        ),
        (
            "auth",
            "decision",
            "accepted",
            json!([{"kind":"depends_on","target":"related"}]),
            "аутентификация Co-Authored-By apps/foo.md".into(),
        ),
        (
            "related",
            "implementation",
            "implemented",
            json!([]),
            "Auxiliary mechanism".into(),
        ),
        (
            "old",
            "decision",
            "superseded",
            json!([]),
            "аутентификация old".into(),
        ),
        (
            "large",
            "fact",
            "accepted",
            json!([]),
            "аутентификация Ж".repeat(2000),
        ),
    ] {
        fs::write(
            root.join(format!("{id}.md")),
            note(id, "demo", kind, status, edges, &body),
        )?;
    }
    let mut store = Store::open(&temp.path().join("db"))?;
    store.create_project("demo")?;
    store.add_source("demo", &root)?;
    store.index("demo")?;
    // Punctuation and operator words must be accepted as plain text.
    store.task_context("demo", "Co-Authored-By apps/foo.md OR \"", 16000)?;
    let report = store.task_context("demo", "аутентификация", 16000)?;
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries[0]["reason"], "accepted_constraint");
    assert!(entries.iter().any(|r| r["path"] == "auth.md"));
    assert!(entries
        .iter()
        .any(|r| r["path"] == "related.md" && r["reason"] == "related_memory"));
    assert!(!entries.iter().any(|r| r["path"] == "old.md"));
    let paths: std::collections::HashSet<_> = entries
        .iter()
        .map(|r| r["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths.len(), entries.len());
    for budget in [512, 1024, 4000, 16000, 32768] {
        let report = store.task_context("demo", "аутентификация", budget)?;
        let size = serde_json::to_vec(&report)?.len();
        assert!(size <= budget, "{size} > {budget}");
        assert_eq!(report["estimated_tokens"], size);
    }
    assert_eq!(
        store.task_context("demo", "unmatchedword", 16000)?["entries"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    for task in ["", "   "] {
        assert!(store.task_context("demo", task, 4000).is_err());
    }
    for budget in [0, 511, 32769] {
        assert!(store.task_context("demo", "task", budget).is_err());
    }
    assert!(store.task_context("demo", &"x".repeat(8193), 4000).is_err());
    assert!(store.task_context("unknown", "task", 4000).is_err());
    Ok(())
}

#[test]
fn context_rechecks_source_permissions_and_skips_foreign_shared_memories() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let shared = temp.path().join("shared");
    let private = temp.path().join("private");
    fs::create_dir(&shared)?;
    fs::create_dir(&private)?;
    fs::write(
        shared.join("foreign.md"),
        note(
            "foreign",
            "other",
            "constraint",
            "accepted",
            json!([]),
            "uniquetopic secret",
        ),
    )?;
    fs::write(shared.join("plain.md"), "# Plain\nuniquetopic public\n")?;
    fs::write(
        private.join("private.md"),
        note(
            "private",
            "demo",
            "constraint",
            "accepted",
            json!([]),
            &"uniquetopic Ж".repeat(4000),
        ),
    )?;
    let db = temp.path().join("db");
    let mut store = Store::open(&db)?;
    store.create_project("demo")?;
    store.create_project("other")?;
    store.add_source("demo", &shared)?;
    store.add_source("other", &shared)?;
    let private_id = store.register_source("demo", &private, false)?;
    store.index("demo")?;
    store.index("other")?;
    let report = store.task_context("demo", "uniquetopic", 1600)?;
    let entries = report["entries"].as_array().unwrap();
    assert!(entries
        .iter()
        .any(|r| r["path"] == "private.md" && r["excerpt_truncated"] == true));
    assert!(!entries.iter().any(|r| r["path"] == "foreign.md"));
    rusqlite::Connection::open(&db)?.execute(
        "UPDATE project_sources SET can_read=0 WHERE source_id=?1",
        [private_id],
    )?;
    let report = store.task_context("demo", "uniquetopic", 4000)?;
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["path"], "plain.md");
    assert_eq!(
        store.contradiction_diagnostics("demo")?["records"],
        json!([])
    );
    Ok(())
}

#[test]
fn hybrid_seeds_preserve_rank_and_expand_readable_active_relations_by_depth() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("notes");
    fs::create_dir(&root)?;
    for (id, status, edges, body) in [
        (
            "seed",
            "accepted",
            json!([{"kind":"depends_on","target":"first"},{"kind":"depends_on","target":"retired"}]),
            "vectorseed",
        ),
        ("other", "accepted", json!([]), "secondseed literalneedle"),
        (
            "first",
            "accepted",
            json!([{"kind":"depends_on","target":"seed"}]),
            "intermediate",
        ),
        (
            "second",
            "implemented",
            json!([{"kind":"relates_to","target":"first"}]),
            "incoming edge",
        ),
        (
            "third",
            "accepted",
            json!([{"kind":"relates_to","target":"second"}]),
            "three hops",
        ),
        (
            "retired",
            "superseded",
            json!([{"kind":"depends_on","target":"disconnected"}]),
            "retired bridge",
        ),
        (
            "disconnected",
            "accepted",
            json!([]),
            "behind retired bridge",
        ),
    ] {
        fs::write(
            root.join(format!("{id}.md")),
            note(id, "demo", "fact", status, edges, body),
        )?;
    }
    let mut store = Store::open(&temp.path().join("db"))?;
    store.create_project("demo")?;
    store.add_source("demo", &root)?;
    store.index("demo")?;

    let mut hits = store.search("demo", "vectorseed")?;
    assert_eq!(hits[0].path, "seed.md");
    hits.extend(store.search("demo", "secondseed")?);
    let options = |depth, explain, max_tokens| ContextOptions {
        hybrid_hits: Some(hits.clone()),
        relation_depth: depth,
        explain,
        max_tokens,
    };
    let mut review =
        |_: &Store, _: i64, path: &str, _: &str, _: Option<&memory_sqlite::MemoryRecord>| {
            Ok(if path == "second.md" {
                vec![json!({"kind":"manual","reason":"check"})]
            } else {
                vec![]
            })
        };
    let run = |depth, explain, max_tokens, review: &mut _| {
        store.task_context_with_options(
            "demo",
            "literalneedle",
            options(depth, explain, max_tokens),
            review,
        )
    };
    let report = run(3, false, 5000, &mut review)?;
    assert_eq!(report["retrieval_mode"], "hybrid");
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(
        entries
            .iter()
            .map(|entry| entry["path"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["seed.md", "other.md", "first.md", "second.md", "third.md"]
    );
    assert_eq!(
        (
            entries[2]["relation_depth"].as_u64(),
            entries[3]["relation_depth"].as_u64(),
            entries[4]["relation_depth"].as_u64()
        ),
        (Some(1), Some(2), Some(3))
    );
    assert_eq!(entries[3]["review_warnings"][0]["kind"], "manual");
    let explained = run(3, true, 5000, &mut review)?;
    assert_eq!(explained["context"], report);
    assert_eq!(
        explained["explanation"]["candidates"][0]["task_match"]["hybrid_rank"],
        1
    );
    assert_eq!(
        run(0, false, 5000, &mut review)?["entries"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let small = run(3, false, 512, &mut review)?;
    assert!(serde_json::to_vec(&small)?.len() <= 512);
    assert!(run(4, false, 5000, &mut review).is_err());
    Ok(())
}

#[test]
fn deeper_expansion_reports_fanout_limit_separately_from_response_budget() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("notes");
    fs::create_dir(&root)?;
    fs::write(
        root.join("seed.md"),
        note(
            "seed",
            "demo",
            "fact",
            "accepted",
            json!([]),
            "uniqueanchor",
        ),
    )?;
    for n in 0..51 {
        let id = format!("relation-{n:02}");
        fs::write(
            root.join(format!("{id}.md")),
            note(
                &id,
                "demo",
                "fact",
                "accepted",
                json!([{"kind":"relates_to","target":"seed"}]),
                "Related note",
            ),
        )?;
    }
    let mut store = Store::open(&temp.path().join("db"))?;
    store.create_project("demo")?;
    store.add_source("demo", &root)?;
    store.index("demo")?;
    let expanded = store.task_context_with_options(
        "demo",
        "uniqueanchor",
        ContextOptions {
            max_tokens: 32768,
            relation_depth: 2,
            ..ContextOptions::default()
        },
        &mut |_, _, _, _, _| Ok(vec![]),
    )?;
    assert_eq!(expanded["relation_truncated"], true);
    assert_eq!(expanded["omitted_count"], 0);
    assert_eq!(expanded["entries"].as_array().unwrap().len(), 51);
    let one_hop = store.task_context("demo", "uniqueanchor", 32768)?;
    assert_eq!(one_hop["entries"].as_array().unwrap().len(), 52);
    assert!(one_hop.get("relation_truncated").is_none());
    Ok(())
}

#[test]
fn supersession_conflicts_follow_historical_intermediates() -> Result<()> {
    let temp = tempfile::tempdir()?;
    for (id, status, edges) in [
        ("a", "accepted", json!([{"kind":"supersedes","target":"b"}])),
        (
            "b",
            "superseded",
            json!([{"kind":"supersedes","target":"c"}]),
        ),
        ("c", "accepted", json!([])),
    ] {
        fs::write(
            temp.path().join(format!("{id}.md")),
            note(id, "demo", "decision", status, edges, "chain"),
        )?;
    }
    let mut store = Store::open(&temp.path().join("db"))?;
    store.create_project("demo")?;
    store.add_source("demo", temp.path())?;
    store.index("demo")?;
    let report = store.contradiction_diagnostics("demo")?;
    assert_eq!(
        report["issues"],
        json!([{"kind":"active_supersession_chain","memory_ids":["a","c"],"relation_path":["a","b","c"]}])
    );
    Ok(())
}
