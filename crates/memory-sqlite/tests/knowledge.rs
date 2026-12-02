use anyhow::Result;
use memory_core::{content_hash, parse_metadata, KnowledgeEdit, MemoryKind, MemoryStatus};
use memory_sqlite::Store;
use std::fs;

#[test]
fn guarded_merge_preserves_author_metadata_body_and_revisions() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let notes = temp.path().join("notes");
    fs::create_dir(&notes)?;
    let path = "design.md";
    let original = concat!(
        "\u{feff}---\r\n",
        "id: design-doc\r\n",
        "title: Design\r\n",
        "tags: [architecture, recall/always]\r\n",
        "created: 2020-01-01\r\n",
        "custom: {phase: review, choices: [one, two]}\r\n",
        "memory:\r\n",
        "  id: design-choice\r\n",
        "  project: demo\r\n",
        "  kind: decision\r\n",
        "  status: accepted\r\n",
        "  summary: The previous decision\r\n",
        "  evidence: [{kind: manual, reference: Owner approval}]\r\n",
        "---\r\n",
        "# Design\r\n",
        "Body stays byte-for-byte.\r\n",
    );
    fs::write(notes.join(path), original)?;
    let mut store = Store::open(&temp.path().join("index.sqlite"))?;
    store.create_project("demo")?;
    store.create_project("other")?;
    store.create_project("shared-writer")?;
    let source = store.register_source("demo", &notes, true)?;
    store.register_source("other", &notes, false)?;
    store.register_source("shared-writer", &notes, true)?;
    store.index("demo")?;
    let old_hash = content_hash(original.as_bytes());
    let edit = KnowledgeEdit {
        summary: Some("The checked decision".into()),
        ..KnowledgeEdit::default()
    };
    assert!(store
        .write_knowledge("other", source, path, &edit, Some(&old_hash))
        .is_err());
    assert!(store
        .write_knowledge("shared-writer", source, path, &edit, Some(&old_hash))
        .is_err());
    let saved = store.write_knowledge("demo", source, path, &edit, Some(&old_hash))?;
    assert!(saved.indexed);
    let updated = fs::read_to_string(notes.join(path))?;
    assert!(updated.starts_with("\u{feff}---\r\n"));
    assert!(updated.ends_with("# Design\r\nBody stays byte-for-byte.\r\n"));
    assert!(updated.contains("  phase: review\r\n"));
    assert!(updated.contains("  - two\r\n"));
    let parsed = parse_metadata(&updated)?;
    assert_eq!(parsed.stable_id.as_deref(), Some("design-doc"));
    assert_eq!(parsed.title.as_deref(), Some("Design"));
    assert_eq!(parsed.tags, ["architecture", "recall/always"]);
    assert_eq!(parsed.created.as_deref(), Some("2020-01-01"));
    assert!(parsed.updated.is_some());
    let memory = parsed.memory.unwrap();
    assert_eq!(memory.id, "design-choice");
    assert_eq!(memory.summary, "The checked decision");
    assert_eq!(memory.evidence[0].reference, "Owner approval");
    assert_ne!(saved.content_hash, old_hash);
    assert!(store
        .write_knowledge("demo", source, path, &edit, Some(&old_hash))
        .is_err());
    for identity_edit in [
        KnowledgeEdit {
            stable_id: Some("replace-doc-id".into()),
            ..KnowledgeEdit::default()
        },
        KnowledgeEdit {
            memory_id: Some("replace-memory-id".into()),
            ..KnowledgeEdit::default()
        },
    ] {
        assert!(store
            .write_knowledge(
                "demo",
                source,
                path,
                &identity_edit,
                Some(&saved.content_hash)
            )
            .is_err());
    }
    let same = store.write_knowledge("demo", source, path, &edit, Some(&saved.content_hash))?;
    assert_eq!(same.content_hash, saved.content_hash);
    assert_eq!(fs::read_to_string(notes.join(path))?, updated);
    assert_eq!(store.list_revisions("demo", source, path)?.len(), 2);
    Ok(())
}

#[test]
fn create_requires_thematic_metadata_and_refuses_duplicate_document_ids() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let notes = temp.path().join("notes");
    fs::create_dir(&notes)?;
    let mut store = Store::open(&temp.path().join("index.sqlite"))?;
    store.create_project("demo")?;
    let source = store.register_source("demo", &notes, true)?;
    let path = "guardrails.md";
    let mut edit = KnowledgeEdit {
        stable_id: Some("guardrails".into()),
        title: Some("Guardrails".into()),
        tags: Some(vec!["recall/always".into()]),
        kind: Some(MemoryKind::Constraint),
        status: Some(MemoryStatus::Accepted),
        summary: Some("Keep writes reproducible".into()),
        body: Some("# Guardrails\nBody.\n".into()),
        ..KnowledgeEdit::default()
    };
    assert!(store
        .write_knowledge("demo", source, path, &edit, None)
        .is_err());
    assert!(!notes.join(path).exists());
    edit.tags = Some(vec!["recall/always".into(), "architecture".into()]);
    let saved = store.write_knowledge("demo", source, path, &edit, None)?;
    assert!(saved.indexed);
    let stored = store.get_memory("demo", "guardrails")?.unwrap();
    assert_eq!(stored.memory.project, "demo");
    assert_eq!(stored.memory.status, MemoryStatus::Accepted);
    assert!(store
        .write_knowledge("demo", source, path, &edit, None)
        .is_err());
    edit.memory_id = Some("second-memory".into());
    assert!(store
        .write_knowledge("demo", source, "duplicate.md", &edit, None)
        .is_err());
    assert!(!notes.join("duplicate.md").exists());

    // An external edit in another registered source may not be in SQLite yet.
    let other = temp.path().join("other-source");
    fs::create_dir(&other)?;
    store.register_source("demo", &other, false)?;
    fs::write(
        other.join("external.md"),
        concat!(
            "---\nid: external-doc\nmemory:\n  id: external-memory\n",
            "  project: demo\n  kind: fact\n  status: accepted\n",
            "  summary: Added outside Agent Memory\n---\n# External note\n"
        ),
    )?;
    assert!(store.get_memory("demo", "external-memory")?.is_none());
    edit.stable_id = Some("new-doc".into());
    edit.memory_id = Some("external-memory".into());
    let error = store
        .write_knowledge("demo", source, "external-duplicate.md", &edit, None)
        .unwrap_err();
    assert!(error.to_string().contains("memory.id is already used"));
    assert!(!notes.join("external-duplicate.md").exists());

    fs::write(
        notes.join("external-doc.md"),
        "---\nid: sid\n---\n# External doc\n",
    )?;
    edit.stable_id = Some("sid".into());
    edit.memory_id = Some("new-memory".into());
    let error = store
        .write_knowledge("demo", source, "duplicate.md", &edit, None)
        .unwrap_err();
    assert!(error.to_string().contains("document.id is already used"));
    assert!(!notes.join("duplicate.md").exists());
    Ok(())
}

#[test]
fn promotion_preserves_existing_body_and_author_fields() -> Result<()> {
    let original =
        "---\ntitle: Existing vault note\ntags: [storage]\nvault: personal\n---\n# Body\n";
    let mut edit = KnowledgeEdit {
        kind: Some(MemoryKind::Fact),
        status: Some(MemoryStatus::Accepted),
        summary: Some("Existing documented fact".into()),
        ..KnowledgeEdit::default()
    };
    assert!(
        memory_core::prepare_knowledge_edit("demo", &edit, Some(original), "2026-11-30").is_err()
    );
    edit.stable_id = Some("existing-vault-note".into());
    let merged = memory_core::prepare_knowledge_edit("demo", &edit, Some(original), "2026-11-30")?;
    assert!(merged.contains("vault: personal\n"));
    assert!(merged.ends_with("---\n# Body\n"));
    let parsed = parse_metadata(&merged)?;
    assert_eq!(parsed.title.as_deref(), Some("Existing vault note"));
    assert_eq!(parsed.tags, ["storage"]);
    assert_eq!(parsed.updated.as_deref(), Some("2026-11-30"));
    assert!(parsed.created.is_none()); // No inferred original authoring date.
    assert_eq!(parsed.memory.unwrap().id, "existing-vault-note");
    Ok(())
}

#[test]
fn concurrent_structured_writes_cannot_publish_duplicate_memory_ids() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let notes = temp.path().join("notes");
    fs::create_dir(&notes)?;
    let database = temp.path().join("index.sqlite");
    let store = Store::open(&database)?;
    store.create_project("demo")?;
    let source = store.register_source("demo", &notes, true)?;
    let alpha_writer = Store::open(&database)?;
    let beta_writer = Store::open(&database)?;
    let barrier = std::sync::Barrier::new(2);
    let write = |mut writer: Store, path: &str, id: &str| {
        let edit = KnowledgeEdit {
            stable_id: Some(id.into()),
            memory_id: Some("shared-memory".into()),
            title: Some("Race fixture".into()),
            tags: Some(vec!["architecture".into()]),
            kind: Some(MemoryKind::Fact),
            status: Some(MemoryStatus::Accepted),
            summary: Some("A guarded write".into()),
            body: Some("# Race fixture\n".into()),
            ..KnowledgeEdit::default()
        };
        barrier.wait();
        writer.write_knowledge("demo", source, path, &edit, None)
    };
    let (alpha, beta) = std::thread::scope(|scope| {
        let alpha = scope.spawn(|| write(alpha_writer, "alpha.md", "alpha"));
        let beta = scope.spawn(|| write(beta_writer, "beta.md", "beta"));
        (alpha.join().unwrap(), beta.join().unwrap())
    });
    assert_ne!(alpha.is_ok(), beta.is_ok());
    assert_ne!(
        notes.join("alpha.md").exists(),
        notes.join("beta.md").exists()
    );
    let failure = alpha.err().or_else(|| beta.err()).unwrap();
    assert!(failure.to_string().contains("memory.id is already used"));
    Ok(())
}
