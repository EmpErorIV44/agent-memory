use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

mod batch;
pub use batch::{BatchEdit, BatchPlan, BatchResult};
mod changes;
pub mod config;
mod context;
mod coordination;
mod deletion;
pub use deletion::{DeletePlan, DeleteResult};
mod discovery;
pub use discovery::{DocumentSelector, MemoryListOptions};
mod index;
mod links;
pub use changes::{Change, Changes};
pub use links::{DocumentLinks, LinkDocument, LinkRecord};
mod memories;
mod merge;
mod recall;
mod registry;
pub use recall::{RecallPlan, RecallRecord};
mod rename;
mod reviews;
mod revisions;
mod search_metadata;
mod semantic;
pub use context::{ContextOptions, MAX_CONTEXT_RELATION_DEPTH};
pub use memories::{MemoryRecord, MemorySummary, MemorySummaryMetadata};
pub use memory_core::{Revision, RevisionDocument};
pub use rename::{RenameEdit, RenameOperation, RenamePlan, RenameResult};
pub use reviews::{ReviewDocument, ReviewDrift, ReviewMark, ReviewOutcome, ReviewResolution};
pub use search_metadata::{SearchMode, SearchOptions};
pub use semantic::{
    reciprocal_rank_fusion, reciprocal_rank_fusion_with_grouping, HybridHit, SemanticCandidate,
    SemanticHit,
};

pub const SCHEMA_VERSION: i64 = 12;

pub struct Store {
    connection: Connection,
}

enum WriteContent<'a> {
    Exact(&'a str),
    Stamped(&'a str),
    Knowledge(&'a memory_core::KnowledgeEdit),
}

#[derive(Debug, serde::Serialize)]
pub struct SourceInfo {
    pub source_id: i64,
    pub root_path: String,
    pub can_write: bool,
}

#[derive(Debug, serde::Serialize)]
pub struct FullDocument {
    pub stable_id: Option<String>,
    pub source_id: i64,
    pub path: String,
    pub content_hash: String,
    pub content: String,
    pub created: Option<String>,
    pub updated: Option<String>,
    pub tags: Vec<String>,
    pub title: Option<String>,
}

/// A saved Markdown file may outlive a failed index update. Do not retry the write blindly.
#[derive(Debug, serde::Serialize)]
pub struct WriteResult {
    pub source_id: i64,
    pub path: String,
    pub content_hash: String,
    pub indexed: bool,
    pub index_error: Option<String>,
    /// The document was saved, but its durable journal needs finalization/recovery.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_error: Option<String>,
}

/// Counts committed document changes across the project's readable sources.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct IndexStats {
    pub added: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub deleted: usize,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SearchHit {
    pub title: String,
    pub status: Option<String>,
    pub memory_id: Option<String>,
    pub stable_id: Option<String>,
    pub chunk_id: i64,
    pub document_id: i64,
    pub source_id: i64,
    pub content_hash: String,
    pub path: String,
    pub heading: String,
    pub body: String,
    pub start_line: usize,
    pub end_line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explanation: Option<serde_json::Value>,
}

impl Store {
    /// Open an existing current-schema index without creating or migrating it.
    pub fn open_read_only(path: &Path) -> Result<Self> {
        let connection =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                .with_context(|| format!("open existing index read-only {}", path.display()))?;
        connection.busy_timeout(Duration::from_secs(5))?;
        let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        anyhow::ensure!(
            version == SCHEMA_VERSION,
            "backup requires index schema {SCHEMA_VERSION}; found {version}"
        );
        Ok(Self { connection })
    }

    pub fn open(path: &Path) -> Result<Self> {
        let mut connection =
            Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.execute_batch("PRAGMA foreign_keys = ON; PRAGMA journal_mode = WAL;")?;
        let version: i64 = connection.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version > SCHEMA_VERSION {
            bail!("unsupported database version {version}");
        }
        if version < SCHEMA_VERSION {
            // A second process can finish the migration while this one waits for the lock.
            // Recheck under BEGIN IMMEDIATE, and keep all DDL inside the RAII transaction.
            let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let current: i64 = tx.query_row("PRAGMA user_version", [], |row| row.get(0))?;
            anyhow::ensure!(
                current <= SCHEMA_VERSION,
                "unsupported database version {current}"
            );
            for (target, migration) in [
                (1, include_str!("../../../migrations/001_initial.sql")),
                (
                    2,
                    include_str!("../../../migrations/002_memory_projection.sql"),
                ),
                (
                    3,
                    include_str!("../../../migrations/003_search_metadata.sql"),
                ),
                (
                    4,
                    include_str!("../../../migrations/004_document_links.sql"),
                ),
                (
                    5,
                    include_str!("../../../migrations/005_project_changes.sql"),
                ),
                (
                    6,
                    include_str!("../../../migrations/006_russian_search.sql"),
                ),
                (7, include_str!("../../../migrations/007_note_metadata.sql")),
                (
                    8,
                    include_str!("../../../migrations/008_semantic_vectors.sql"),
                ),
                (
                    9,
                    include_str!("../../../migrations/009_work_coordination.sql"),
                ),
                (
                    10,
                    include_str!("../../../migrations/010_index_metadata_warnings.sql"),
                ),
                (
                    11,
                    include_str!("../../../migrations/011_manual_reviews.sql"),
                ),
                (
                    12,
                    include_str!("../../../migrations/012_search_defaults.sql"),
                ),
            ] {
                if current < target {
                    // SQL files remain executable standalone; omit their outer wrapper here.
                    let (_, body) = migration
                        .split_once("BEGIN IMMEDIATE;")
                        .expect("migration BEGIN");
                    let (body, _) = body.rsplit_once("COMMIT;").expect("migration COMMIT");
                    tx.execute_batch(body)?;
                }
            }
            search_metadata::index_morphology(&tx)?;
            tx.commit()?;
        }
        Ok(Self { connection })
    }

    pub fn create_project(&self, name: &str) -> Result<()> {
        memory_core::validate_document_id(name).context("invalid project name")?;
        let id = new_id(&self.connection, "projects")?;
        self.connection.execute(
            "INSERT INTO projects(id, name) VALUES (?1, ?2)",
            params![id, name],
        )?;
        Ok(())
    }

    fn project_id(&self, name: &str) -> Result<i64> {
        self.connection
            .query_row("SELECT id FROM projects WHERE name = ?1", [name], |r| {
                r.get(0)
            })
            .with_context(|| format!("unknown project: {name}"))
    }

    pub fn add_source(&self, project: &str, path: &Path) -> Result<()> {
        self.register_source(project, path, false).map(|_| ())
    }

    /// Owner-only registration: explicitly set the binding's write permission.
    pub fn register_source(&self, project: &str, path: &Path, writable: bool) -> Result<i64> {
        let project_id = self.project_id(project)?;
        let root = path
            .canonicalize()
            .with_context(|| format!("resolve {}", path.display()))?;
        if !root.is_dir() {
            bail!("source is not a directory: {}", root.display());
        }
        let root = root.to_str().context("source path must be UTF-8")?;
        let tx = self.connection.unchecked_transaction()?;
        let allocated = new_id(&tx, "sources")?;
        tx.execute(
            "INSERT INTO sources(id, root_path) VALUES (?1, ?2) ON CONFLICT(root_path) DO NOTHING",
            params![allocated, root],
        )?;
        let source_id: i64 = tx.query_row(
            "SELECT id FROM sources WHERE root_path = ?1",
            [root],
            |row| row.get(0),
        )?;
        tx.execute("INSERT INTO project_sources(project_id, source_id, can_write) VALUES (?1, ?2, ?3) ON CONFLICT(project_id, source_id) DO UPDATE SET can_write = excluded.can_write", params![project_id, source_id, writable])?;
        tx.commit()?;
        Ok(source_id)
    }

    pub fn sources(&self, project: &str) -> Result<Vec<SourceInfo>> {
        let project_id = self.project_id(project)?;
        let mut statement = self.connection.prepare("SELECT s.id, s.root_path, ps.can_write FROM sources s JOIN project_sources ps ON ps.source_id = s.id WHERE ps.project_id = ?1 AND ps.can_read = 1 ORDER BY s.id")?;
        let rows = statement.query_map([project_id], |row| {
            Ok(SourceInfo {
                source_id: row.get(0)?,
                root_path: row.get(1)?,
                can_write: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// File publication and SQLite cannot be one atomic transaction: Markdown is authoritative.
    pub fn write(
        &mut self,
        project: &str,
        source_id: i64,
        path: &str,
        content: &str,
        expected_hash: Option<&str>,
    ) -> Result<WriteResult> {
        self.write_inner(
            project,
            source_id,
            path,
            WriteContent::Exact(content),
            expected_hash,
        )
    }

    /// Explicitly maintain authored dates while retaining normal permission and hash guards.
    pub fn write_stamped(
        &mut self,
        project: &str,
        source_id: i64,
        path: &str,
        content: &str,
        expected_hash: Option<&str>,
    ) -> Result<WriteResult> {
        self.write_inner(
            project,
            source_id,
            path,
            WriteContent::Stamped(content),
            expected_hash,
        )
    }

    /// Create a structured note or merge a guarded edit into its current Markdown.
    pub fn write_knowledge(
        &mut self,
        project: &str,
        source_id: i64,
        path: &str,
        edit: &memory_core::KnowledgeEdit,
        expected_hash: Option<&str>,
    ) -> Result<WriteResult> {
        self.write_inner(
            project,
            source_id,
            path,
            WriteContent::Knowledge(edit),
            expected_hash,
        )
    }

    fn write_inner(
        &mut self,
        project: &str,
        source_id: i64,
        path: &str,
        content: WriteContent<'_>,
        expected_hash: Option<&str>,
    ) -> Result<WriteResult> {
        let project_id = self.project_id(project)?;
        // Serialize with permission changes and SQLite writers until file publication completes.
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let root: String = tx.query_row("SELECT s.root_path FROM sources s JOIN project_sources ps ON ps.source_id = s.id WHERE s.id = ?1 AND ps.project_id = ?2 AND ps.can_read = 1 AND ps.can_write = 1", params![source_id, project_id], |row| row.get(0)).optional()?.context("source not found or write access denied")?;
        let preflight_ids = matches!(content, WriteContent::Knowledge(_));
        let prepared;
        let content = if let WriteContent::Exact(content) = content {
            content
        } else {
            let existing = if let Some(hash) = expected_hash {
                let current = memory_core::read_markdown(Path::new(&root), path)?;
                anyhow::ensure!(
                    memory_core::content_hash(current.as_bytes()) == hash,
                    "write conflict: document changed"
                );
                Some(current)
            } else {
                None
            };
            let today = memory_core::current_date_utc()?;
            prepared = match content {
                WriteContent::Stamped(content) => {
                    memory_core::prepare_note_metadata(content, existing.as_deref(), &today)?
                }
                WriteContent::Knowledge(edit) => {
                    memory_core::prepare_knowledge_edit(project, edit, existing.as_deref(), &today)?
                }
                WriteContent::Exact(_) => unreachable!(),
            };
            prepared.as_str()
        };
        let metadata = memory_core::parse_metadata(content)?;
        if preflight_ids {
            // Refresh candidates after authorization and inside the same writer
            // transaction used for uniqueness checks and file publication.
            Self::index_visible_sources(&tx, project_id)?;
        }
        if let Some(memory) = &metadata.memory {
            anyhow::ensure!(
                memory.project == project,
                "memory.project must match the authorized write project"
            );
            let duplicate: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM memories m JOIN documents d ON d.id=m.document_id WHERE m.project_id=?1 AND m.memory_id=?2 AND NOT (d.source_id=?3 AND d.relative_path=?4))",
                params![project_id, memory.id, source_id, path], |row| row.get(0))?;
            anyhow::ensure!(!duplicate, "memory.id is already used in this project");
        }
        if let Some(stable_id) = &metadata.stable_id {
            let duplicate: bool = tx.query_row(
                "SELECT EXISTS (SELECT 1 FROM documents WHERE source_id=?1 AND stable_id=?2 AND relative_path<>?3)",
                params![source_id, stable_id, path], |row| row.get(0))?;
            anyhow::ensure!(!duplicate, "document.id is already used in this source");
        }
        let mode = match expected_hash {
            Some(expected_hash) => memory_core::WriteMode::Update { expected_hash },
            None => memory_core::WriteMode::Create,
        };
        let (content_hash, history_error) =
            match memory_core::write_markdown(Path::new(&root), path, content, mode) {
                Ok(content_hash) => (content_hash, None),
                Err(error) => {
                    if let Some(published) =
                        error.downcast_ref::<memory_core::PublishedWriteError>()
                    {
                        (published.content_hash.clone(), Some(published.to_string()))
                    } else {
                        return Err(error);
                    }
                }
            };
        let refresh = tx
            .commit()
            .map_err(anyhow::Error::from)
            .and_then(|_| self.index(project));
        Ok(WriteResult {
            source_id,
            path: path.to_owned(),
            content_hash,
            indexed: refresh.is_ok(),
            index_error: refresh.err().map(|error| format!("{error:#}")),
            history_error,
        })
    }

    /// Reconcile readable sources atomically; failed scans preserve the previous index.
    pub fn index(&mut self, project: &str) -> Result<IndexStats> {
        let project_id = self.project_id(project)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stats = Self::index_visible_sources(&tx, project_id)?;
        tx.commit()?;
        Ok(stats)
    }

    fn index_visible_sources(
        tx: &rusqlite::Transaction<'_>,
        project_id: i64,
    ) -> Result<IndexStats> {
        let sources = {
            let mut statement = tx.prepare("SELECT s.id, s.root_path FROM sources s JOIN project_sources ps ON ps.source_id = s.id WHERE ps.project_id = ?1 AND ps.can_read = 1 ORDER BY s.id")?;
            let rows = statement.query_map([project_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        index::index_sources(tx, &sources, Some(project_id))
    }

    pub fn search(&self, project: &str, query: &str) -> Result<Vec<SearchHit>> {
        search_metadata::search(&self.connection, self.project_id(project)?, query)
    }

    pub fn search_filtered(
        &self,
        project: &str,
        query: &str,
        options: &SearchOptions,
    ) -> Result<Vec<SearchHit>> {
        search_metadata::search_filtered(
            &self.connection,
            self.project_id(project)?,
            query,
            options,
        )
    }

    /// Search JSON payload, including threshold rejections even when no hits remain.
    pub fn search_report(
        &self,
        project: &str,
        query: &str,
        options: &SearchOptions,
    ) -> Result<serde_json::Value> {
        let mut rejected = Vec::new();
        let hits = search_metadata::search_with_diagnostics(
            &self.connection,
            self.project_id(project)?,
            query,
            options,
            &mut rejected,
        )?;
        let mut report = serde_json::json!({"hits": hits});
        let replacements = self.search_replacements(project, query, options)?;
        if !replacements.is_empty() {
            report["replacements"] = serde_json::json!(replacements);
        }
        if options.explain && options.min_coverage.is_some() {
            report["coverage_filter"] =
                serde_json::json!({"min_coverage": options.min_coverage, "rejected": rejected});
        }
        Ok(report)
    }

    pub fn get(
        &self,
        project: &str,
        chunk_id: i64,
        content_hash: &str,
    ) -> Result<Option<SearchHit>> {
        let project_id = self.project_id(project)?;
        Ok(self.connection.query_row(
            "SELECT d.relative_path, c.heading, c.body, c.start_line, c.end_line, c.id, d.id, d.source_id, d.content_hash, d.stable_id, d.title, m.status, m.memory_id FROM document_chunks c JOIN documents d ON d.id = c.document_id LEFT JOIN memories m ON m.document_id=d.id AND m.project_id=?3 WHERE c.id = ?1 AND d.content_hash = ?2 AND EXISTS (SELECT 1 FROM project_sources ps WHERE ps.source_id = d.source_id AND ps.project_id = ?3 AND ps.can_read = 1)",
            params![chunk_id, content_hash, project_id],
            |row| Ok(SearchHit {
                title: row.get(10)?, status: row.get(11)?, memory_id: row.get(12)?,
                stable_id: row.get(9)?,
                path: row.get(0)?, heading: row.get(1)?, body: row.get(2)?,
                start_line: row.get::<_, i64>(3)? as usize,
                end_line: row.get::<_, i64>(4)? as usize,
                chunk_id: row.get(5)?, document_id: row.get(6)?,
                source_id: row.get(7)?, content_hash: row.get(8)?,
                explanation: None,
            }),
        ).optional()?)
    }

    /// Full original Markdown (including frontmatter), authorized via the chunk scope.
    pub fn get_document(
        &self,
        project: &str,
        chunk_id: i64,
        content_hash: &str,
    ) -> Result<Option<FullDocument>> {
        let Some(hit) = self.get(project, chunk_id, content_hash)? else {
            return Ok(None);
        };
        self.get_document_by_path(project, hit.source_id, &hit.path, content_hash)
    }

    /// Full source Markdown authorized independently of search chunks, including empty documents.
    pub fn get_document_by_path(
        &self,
        project: &str,
        source_id: i64,
        path: &str,
        content_hash: &str,
    ) -> Result<Option<FullDocument>> {
        let project_id = self.project_id(project)?;
        let document: Option<(String, Option<String>)> = self.connection.query_row(
            "SELECT s.root_path, d.stable_id FROM documents d JOIN sources s ON s.id = d.source_id WHERE d.source_id = ?1 AND d.relative_path = ?2 AND d.content_hash = ?3 AND EXISTS (SELECT 1 FROM project_sources ps WHERE ps.source_id = d.source_id AND ps.project_id = ?4 AND ps.can_read = 1)",
            params![source_id, path, content_hash, project_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        let Some((root, stable_id)) = document else {
            return Ok(None);
        };
        let content = memory_core::read_markdown(Path::new(&root), path)?;
        anyhow::ensure!(
            memory_core::content_hash(content.as_bytes()) == content_hash,
            "document changed on disk; refresh memory_list or memory_search"
        );
        let metadata = memory_core::parse_metadata_for_read(&content).metadata;
        Ok(Some(FullDocument {
            stable_id,
            source_id,
            path: path.to_owned(),
            content_hash: content_hash.to_owned(),
            created: metadata.created,
            updated: metadata.updated,
            tags: metadata.tags,
            title: metadata.title,
            content,
        }))
    }
}

/// Allocate without reusing deleted IDs, including after an authoritative rebuild.
fn new_id(connection: &Connection, entity: &str) -> Result<i64> {
    Ok(connection.query_row(
        "UPDATE id_sequences SET next_id=next_id+1 WHERE entity=?1 RETURNING next_id-1",
        [entity],
        |row| row.get(0),
    )?)
}
