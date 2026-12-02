//! Markdown source models, independent of storage and transport.
mod edits;
mod operations;
pub use operations::{
    finish_operation, list_operations, markdown_hash, operation_complete, read_operation,
    save_operation,
};
mod history;
mod knowledge;
pub use edits::{finish_move_markdown, move_markdown};
pub mod links;
mod metadata;
mod write;
use anyhow::{Context, Result};
use cap_std::fs::Dir;
pub use history::{get_revision, list_revisions, PublishedWriteError, Revision, RevisionDocument};
pub use knowledge::{prepare_knowledge_edit, KnowledgeEdit};
pub use links::{extract_links, rewrite_links, DocumentLink};
pub use metadata::{
    current_date_utc, parse_metadata, parse_metadata_for_read, prepare_note_metadata,
    validate_document_id, validate_note_date, DocumentMetadata, Evidence, EvidenceKind, Memory,
    MemoryKind, MemoryStatus, MetadataWarning, ReadMetadata, Relation, RelationKind,
};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use sha2::{Digest, Sha256};
use std::{io::Read, path::Path};
pub use write::{read_markdown, write_markdown, SourceWriter, WriteMode};

pub fn content_hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

#[derive(Debug, Clone)]
pub struct Chunk {
    pub heading: String,
    pub body: String,
    pub start_line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone)]
pub struct Document {
    pub relative_path: String,
    pub stable_id: Option<String>,
    pub title: Option<String>,
    pub created: Option<String>,
    pub updated: Option<String>,
    pub tags: Vec<String>,
    pub memory: Option<Memory>,
    pub metadata_warnings: Vec<MetadataWarning>,
    pub baseline_metadata_incomplete: bool,
    pub baseline_metadata_project: Option<String>,
    pub content_hash: String,
    pub byte_size: u64,
    pub file_mtime_ns: i64,
    pub chunks: Vec<Chunk>,
    pub links: Vec<DocumentLink>,
}

/// Read registered Markdown files recursively. Symbolic links are never followed.
/// A failed read aborts the scan, so callers cannot mistake partial scans for deletions.
pub fn read_source(root: &Path) -> Result<Vec<Document>> {
    read_source_with(root, |text| {
        Ok(ReadMetadata {
            metadata: parse_metadata(text)?,
            ..ReadMetadata::default()
        })
    })
}

/// Read Markdown for indexing, preserving text from notes with invalid metadata.
/// Filesystem and UTF-8 errors still abort the scan.
pub fn read_source_for_index(root: &Path) -> Result<Vec<Document>> {
    read_source_with(root, |text| Ok(parse_metadata_for_read(text)))
}

fn read_source_with(
    root: &Path,
    parse: impl Copy + Fn(&str) -> Result<ReadMetadata>,
) -> Result<Vec<Document>> {
    let directory = write::open_root(root).context("open registered source directory")?;
    let mut documents = Vec::new();
    visit(&directory, Path::new(""), &mut documents, parse)?;
    documents.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    Ok(documents)
}

fn visit(
    directory: &Dir,
    relative: &Path,
    documents: &mut Vec<Document>,
    parse: impl Copy + Fn(&str) -> Result<ReadMetadata>,
) -> Result<()> {
    for entry in directory.entries().context("read source directory")? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let name = entry.file_name();
        if name == ".agent-memory-history" || name == ".agent-memory-operations" {
            continue;
        }
        let path = relative.join(&name);
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            let parent = directory.try_clone()?.into_std_file();
            let child = Dir::from_std_file(cap_primitives::fs::open_dir_nofollow(
                &parent,
                Path::new(&name),
            )?);
            visit(&child, &path, documents, parse)?;
        } else if file_type.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            // Resolve from the pinned directory capability, never from an ambient pathname.
            let mut file = directory
                .open(&name)
                .with_context(|| format!("read {}", path.display()))?;
            let metadata = file.metadata()?;
            anyhow::ensure!(metadata.is_file(), "Markdown source is not a regular file");
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            let text = std::str::from_utf8(&bytes)
                .with_context(|| format!("Markdown is not UTF-8: {}", path.display()))?;
            let ReadMetadata {
                metadata: document_metadata,
                warnings: metadata_warnings,
                baseline_metadata_incomplete,
                baseline_metadata_project,
            } = parse(text).with_context(|| format!("parse metadata: {}", path.display()))?;
            let modified = metadata
                .modified()?
                .duration_since(cap_std::time::SystemTime::from_std(std::time::UNIX_EPOCH))?;
            documents.push(Document {
                relative_path: path
                    .to_str()
                    .context("source path is not UTF-8")?
                    .replace('\\', "/"),
                stable_id: document_metadata.stable_id,
                title: document_metadata.title,
                created: document_metadata.created,
                updated: document_metadata.updated,
                tags: document_metadata.tags,
                memory: document_metadata.memory,
                metadata_warnings,
                baseline_metadata_incomplete,
                baseline_metadata_project,
                content_hash: content_hash(&bytes),
                byte_size: bytes.len() as u64,
                file_mtime_ns: modified
                    .as_nanos()
                    .try_into()
                    .context("file modification time overflow")?,
                chunks: chunk_markdown(text),
                links: extract_links(text),
            });
        }
    }
    Ok(())
}

/// Split at Markdown headings, preserving inclusive line numbers in the original file.
pub fn chunk_markdown(text: &str) -> Vec<Chunk> {
    let offset = frontmatter_end(text);
    let mut boundaries = vec![(offset, String::new())];
    let mut heading = None::<(usize, String)>;
    for (event, range) in Parser::new(&text[offset..]).into_offset_iter() {
        match event {
            Event::Start(Tag::Heading { .. }) => {
                heading = Some((offset + range.start, String::new()))
            }
            Event::Text(value) | Event::Code(value) => {
                if let Some((_, title)) = &mut heading {
                    title.push_str(&value);
                }
            }
            Event::SoftBreak | Event::HardBreak => {
                if let Some((_, title)) = &mut heading {
                    title.push(' ');
                }
            }
            Event::End(TagEnd::Heading(_)) => {
                if let Some(value) = heading.take() {
                    boundaries.push(value);
                }
            }
            _ => {}
        }
    }
    let mut chunks = Vec::new();
    for (i, (start, title)) in boundaries.iter().enumerate() {
        let end = boundaries.get(i + 1).map_or(text.len(), |next| next.0);
        let slice = &text[*start..end];
        let body = slice.trim();
        if body.is_empty() {
            continue;
        }
        let leading = slice.len() - slice.trim_start().len();
        let start_byte = start + leading;
        let end_byte = start_byte + body.len();
        chunks.push(Chunk {
            heading: title.clone(),
            body: body.to_owned(),
            start_line: 1 + text[..start_byte].bytes().filter(|b| *b == b'\n').count(),
            end_line: 1 + text[..end_byte].bytes().filter(|b| *b == b'\n').count(),
        });
    }
    chunks
}

fn frontmatter_end(text: &str) -> usize {
    metadata::frontmatter(text)
        .ok()
        .flatten()
        .map_or(0, |(_, end)| end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sections_retain_original_lines_and_skip_frontmatter_and_fenced_headings() {
        let text = "---\r\nid: example\r\n---\r\n\r\n# Архитектура\r\nOAuth2\r\n\r\n## Details\r\n```md\r\n# not a heading\r\n```\r\n";
        let chunks = chunk_markdown(text);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].heading, "Архитектура");
        assert_eq!((chunks[0].start_line, chunks[0].end_line), (5, 6));
        assert_eq!((chunks[1].start_line, chunks[1].end_line), (8, 11));
        assert!(!chunks
            .iter()
            .any(|chunk| chunk.body.contains("id: example")));
        for chunk in chunks {
            let lines: Vec<_> = text.lines().collect();
            assert_eq!(
                chunk.body.replace("\r\n", "\n"),
                lines[chunk.start_line - 1..chunk.end_line].join("\n")
            );
        }
    }
}
