use anyhow::Result;
use memory_sqlite::{ReviewDocument, ReviewOutcome, Store};
use rusqlite::{params, Connection};
use std::fs;

// Exercise the review store independently of the filesystem scanner.
fn seed_document(conn: &Connection, source_id: i64, path: &str, content: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO documents (source_id, relative_path, content_hash, file_mtime_ns, byte_size)
         VALUES (?1, ?2, ?3, 0, ?4)
         ON CONFLICT (source_id, relative_path)
         DO UPDATE SET content_hash=excluded.content_hash, byte_size=excluded.byte_size",
        params![
            source_id,
            path,
            memory_core::content_hash(content.as_bytes()),
            content.len() as i64
        ],
    )?;
    Ok(())
}

#[test]
fn review_lifecycle_is_shared_and_project_scoped() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("notes");
    fs::create_dir(&root)?;
    let database = temp.path().join("index.sqlite");
    let mut author = Store::open(&database)?;
    author.create_project("demo")?;
    author.create_project("other")?;
    let source_id = author.register_source("demo", &root, true)?;
    author.register_source("other", &root, false)?;
    let index = Connection::open(&database)?;
    seed_document(
        &index,
        source_id,
        "architecture.md",
        "# Architecture\nOriginal\n",
    )?;

    let mark = author.review_mark("demo", source_id, "architecture.md", "Review daemon.")?;
    let mut reviewer = Store::open(&database)?;
    assert_eq!(
        reviewer.open_review_mark("demo", source_id, "architecture.md")?,
        Some(mark.clone())
    );
    assert_eq!(
        reviewer.review_mark("demo", source_id, "architecture.md", "Review daemon.")?,
        mark
    );
    assert!(reviewer
        .review_mark("demo", source_id, "architecture.md", "Another reason.")
        .is_err());
    assert!(reviewer.review_marks("other", true)?.is_empty());
    assert!(reviewer
        .review_mark("other", source_id, "architecture.md", "Review daemon.")
        .is_err());
    assert!(reviewer
        .review_resolve(
            "other",
            mark.review_id,
            ReviewOutcome::Confirmed,
            "Checked.",
            None,
            &mark.marked_hash,
        )
        .is_err());
    assert!(reviewer
        .review_resolve(
            "demo",
            mark.review_id,
            ReviewOutcome::Updated,
            "Edited.",
            None,
            &mark.marked_hash,
        )
        .is_err());

    let updated = "# Architecture\nWith daemon\n";
    let updated_hash = memory_core::content_hash(updated.as_bytes());
    seed_document(&index, source_id, "architecture.md", updated)?;
    fs::write(root.join("architecture.md"), "# Concurrent edit\n")?;
    assert!(reviewer
        .review_resolve(
            "demo",
            mark.review_id,
            ReviewOutcome::Updated,
            "Edited.",
            None,
            &updated_hash,
        )
        .is_err());
    fs::write(root.join("architecture.md"), updated)?;
    let resolved = reviewer.review_resolve(
        "demo",
        mark.review_id,
        ReviewOutcome::Updated,
        "Edited.",
        None,
        &updated_hash,
    )?;
    assert_ne!(
        resolved.resolution.as_ref().unwrap().resolved_hash,
        mark.marked_hash
    );
    assert!(author.review_marks("demo", false)?.is_empty());
    assert_eq!(author.review_marks("demo", true)?, vec![resolved.clone()]);
    assert_eq!(
        author.review_resolve(
            "demo",
            mark.review_id,
            ReviewOutcome::Updated,
            "Edited.",
            None,
            &updated_hash,
        )?,
        resolved
    );
    assert!(author
        .review_resolve(
            "demo",
            mark.review_id,
            ReviewOutcome::Confirmed,
            "Checked.",
            None,
            &updated_hash,
        )
        .is_err());
    Ok(())
}

#[test]
fn replacement_must_be_distinct_and_readable() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path().join("notes");
    let private = temp.path().join("private");
    fs::create_dir(&root)?;
    fs::create_dir(&private)?;
    let database = temp.path().join("index.sqlite");
    let mut store = Store::open(&database)?;
    store.create_project("demo")?;
    store.create_project("private")?;
    let source_id = store.register_source("demo", &root, true)?;
    let private_id = store.register_source("private", &private, true)?;
    let index = Connection::open(&database)?;
    seed_document(&index, source_id, "original.md", "# Old\n")?;
    seed_document(&index, source_id, "new.md", "# New\n")?;
    seed_document(&index, private_id, "secret.md", "# Secret\n")?;
    let mark = store.review_mark("demo", source_id, "original.md", "Superseded.")?;
    for replacement in [
        None,
        Some(ReviewDocument {
            source_id,
            path: "original.md".into(),
        }),
        Some(ReviewDocument {
            source_id: private_id,
            path: "secret.md".into(),
        }),
    ] {
        assert!(store
            .review_resolve(
                "demo",
                mark.review_id,
                ReviewOutcome::Replaced,
                "Replaced.",
                replacement,
                &mark.marked_hash,
            )
            .is_err());
    }
    index.execute(
        "DELETE FROM documents WHERE source_id=?1 AND relative_path='original.md'",
        [source_id],
    )?;
    let replacement = ReviewDocument {
        source_id,
        path: "new.md".into(),
    };
    fs::write(root.join("new.md"), "# New\n")?;
    let resolved = store.review_resolve(
        "demo",
        mark.review_id,
        ReviewOutcome::Replaced,
        "Replaced.",
        Some(replacement.clone()),
        &memory_core::content_hash(b"# New\n"),
    )?;
    assert_eq!(resolved.resolution.unwrap().replacement, Some(replacement));
    Ok(())
}
