//! Merge a structured edit into a complete, standalone Markdown note.
use crate::{
    metadata::{note_parts, render_note},
    parse_metadata, prepare_note_metadata, Evidence, Memory, MemoryKind, MemoryStatus, Relation,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_yaml_ng::{Mapping, Value};

/// Omitted fields preserve prior values on update.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeEdit {
    pub stable_id: Option<String>,
    pub memory_id: Option<String>,
    pub title: Option<String>,
    pub tags: Option<Vec<String>>,
    pub kind: Option<MemoryKind>,
    pub status: Option<MemoryStatus>,
    pub summary: Option<String>,
    pub evidence: Option<Vec<Evidence>>,
    pub relations: Option<Vec<Relation>>,
    pub body: Option<String>,
}

fn merge_id<'a>(
    prior: Option<&'a str>,
    requested: Option<&'a str>,
    field: &str,
) -> Result<Option<&'a str>> {
    if let (Some(prior), Some(requested)) = (prior, requested) {
        ensure!(prior == requested, "{field} cannot be changed");
    }
    Ok(prior.or(requested))
}

fn put(fields: &mut Mapping, field: &str, value: impl Serialize) -> Result<()> {
    fields.insert(Value::String(field.into()), serde_yaml_ng::to_value(value)?);
    Ok(())
}

fn thematic_tag(tag: &str) -> bool {
    if tag.starts_with("recall/") || tag.starts_with("recall:") {
        return false;
    }
    let label = tag
        .strip_prefix("topic/")
        .or_else(|| tag.strip_prefix("topic:"))
        .unwrap_or(tag);
    !matches!(tag, "preference" | "preferences") && label.chars().any(char::is_alphanumeric)
}

/// Build Markdown for a new or existing logical Memory, preserving unknown
/// frontmatter values and the original body unless the caller supplies a body.
pub fn prepare_knowledge_edit(
    project: &str,
    edit: &KnowledgeEdit,
    existing: Option<&str>,
    today: &str,
) -> Result<String> {
    let prior = parse_metadata(existing.unwrap_or_default())?;
    let (mut fields, old_body) = note_parts(existing.unwrap_or_default())?;
    let previous = prior.memory.as_ref();
    let creating_memory = previous.is_none();
    if let Some(previous) = previous {
        ensure!(
            previous.project == project,
            "existing memory.project must match the authorized write project"
        );
    }

    let stable_id = merge_id(
        prior.stable_id.as_deref(),
        edit.stable_id.as_deref(),
        "document.id",
    )?;
    if creating_memory {
        ensure!(
            stable_id.is_some(),
            "stable_id is required for new knowledge"
        );
        edit.title
            .as_ref()
            .or(prior.title.as_ref())
            .context("title is required for new knowledge")?;
    }
    if creating_memory || edit.tags.is_some() {
        let tags = edit.tags.as_ref().unwrap_or(&prior.tags);
        ensure!(
            tags.iter().any(|tag| thematic_tag(tag)),
            "tags must include at least one thematic tag"
        );
    }
    let memory_id = merge_id(
        previous.map(|memory| memory.id.as_str()),
        edit.memory_id.as_deref(),
        "memory.id",
    )?
    .or(stable_id)
    .context("memory_id is required for new knowledge without a document.id")?;
    let memory = Memory {
        id: memory_id.into(),
        project: project.into(),
        kind: edit
            .kind
            .or_else(|| previous.map(|memory| memory.kind))
            .context("kind is required for new knowledge")?,
        status: edit
            .status
            .or_else(|| previous.map(|memory| memory.status))
            .context("status is required for new knowledge")?,
        summary: edit
            .summary
            .clone()
            .or_else(|| previous.map(|memory| memory.summary.clone()))
            .context("summary is required for new knowledge")?,
        evidence: edit
            .evidence
            .clone()
            .or_else(|| previous.map(|memory| memory.evidence.clone()))
            .unwrap_or_default(),
        relations: edit
            .relations
            .clone()
            .or_else(|| previous.map(|memory| memory.relations.clone()))
            .unwrap_or_default(),
    };
    memory.validate()?;

    if let Some(stable_id) = edit.stable_id.as_deref() {
        put(&mut fields, "id", stable_id)?;
    }
    if let Some(title) = &edit.title {
        put(&mut fields, "title", title)?;
    }
    if let Some(tags) = &edit.tags {
        put(&mut fields, "tags", tags)?;
    }
    if previous != Some(&memory) {
        let mut memory_fields = fields
            .get("memory")
            .and_then(Value::as_mapping)
            .cloned()
            .unwrap_or_default();
        put(&mut memory_fields, "id", &memory.id)?;
        put(&mut memory_fields, "project", &memory.project)?;
        put(&mut memory_fields, "kind", memory.kind)?;
        put(&mut memory_fields, "status", memory.status)?;
        put(&mut memory_fields, "summary", &memory.summary)?;
        if edit.evidence.is_some() {
            put(&mut memory_fields, "evidence", &memory.evidence)?;
        }
        if edit.relations.is_some() {
            put(&mut memory_fields, "relations", &memory.relations)?;
        }
        put(&mut fields, "memory", memory_fields)?;
    }

    let style = existing.or(edit.body.as_deref()).unwrap_or_default();
    let mut body = edit.body.as_deref().unwrap_or(old_body);
    if existing.is_none() {
        body = body.strip_prefix('\u{feff}').unwrap_or(body);
        ensure!(
            !body.trim().is_empty(),
            "body is required for new documents"
        );
    }
    let content = render_note(&fields, body, style)?;
    prepare_note_metadata(&content, existing, today)
}

/// Keep the original identity and evidence so semantic references still resolve.
pub fn merge_redirect(original: &str, destination: &str) -> Result<String> {
    let metadata = parse_metadata(original)?;
    let (mut fields, _) = note_parts(original)?;
    let body = format!("[Merged article]({destination})\n");
    if let Some(mut memory) = metadata.memory {
        memory.status = MemoryStatus::Superseded;
        memory.summary = "Merged into the linked article.".into();
        put(&mut fields, "memory", memory)?;
    }
    if fields.is_empty() {
        return Ok(body);
    }
    render_note(&fields, &body, original)
}
