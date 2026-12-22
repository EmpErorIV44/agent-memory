//! Guarded removal of a single note. The snapshot lives in source history, outside SQLite.
use crate::{LinkRecord, Store, WriteResult};
use anyhow::{ensure, Context, Result};
use memory_core::SourceWriter;
use rusqlite::{params, Transaction, TransactionBehavior};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct DeletePlan {
    pub project: String,
    pub source_id: i64,
    pub path: String,
    pub content_hash: String,
    pub incoming: Vec<LinkRecord>,
    pub incoming_relations: Vec<serde_json::Value>,
    pub blocked: bool,
    pub plan_hash: String,
}

#[derive(Debug, Serialize)]
pub struct DeleteResult {
    pub source_id: i64,
    pub path: String,
    pub content_hash: String,
    pub deleted: bool,
    pub revision_id: String,
    pub sync_error: Option<String>,
    pub indexed: bool,
    pub index_error: Option<String>,
}

impl Store {
    fn deletion_plan(
        &self,
        project: &str,
        source_id: i64,
        path: &str,
        root: &Path,
    ) -> Result<DeletePlan> {
        let content = memory_core::read_markdown(root, path)?;
        SourceWriter::validate(path, &content, &memory_core::WriteMode::Create)?;
        let content_hash = memory_core::content_hash(content.as_bytes());
        let mut incoming = self
            .document_links(project, source_id, path)?
            .context("document not found or inaccessible")?
            .incoming;
        incoming.retain(|link| link.source.path != path || link.source.source_id != source_id);
        let mut incoming_relations = Vec::new();
        if let Some(memory) = memory_core::parse_metadata(&content)?.memory {
            ensure!(
                memory.project == project,
                "memory.project must match the authorized delete project"
            );
            let mut query = self.connection.prepare(
                "SELECT d.source_id,d.relative_path,r.memory_id,r.kind
                 FROM memory_relations r JOIN memories m USING(project_id,memory_id)
                 JOIN documents d ON d.id=m.document_id
                 JOIN project_sources ps ON ps.project_id=r.project_id AND ps.source_id=d.source_id
                 WHERE r.project_id=?1 AND r.target_memory_id=?2 AND r.memory_id<>?2 AND ps.can_read=1
                 ORDER BY d.source_id,d.relative_path,r.ordinal")?;
            let rows = query.query_map(params![self.project_id(project)?, memory.id], |r| {
                Ok(
                    serde_json::json!({"source_id":r.get::<_,i64>(0)?,"path":r.get::<_,String>(1)?,
                    "memory_id":r.get::<_,String>(2)?,"kind":r.get::<_,String>(3)?}),
                )
            })?;
            incoming_relations = rows.collect::<rusqlite::Result<_>>()?;
        }
        let mut plan = DeletePlan {
            project: project.into(),
            source_id,
            path: path.into(),
            content_hash,
            blocked: !incoming.is_empty() || !incoming_relations.is_empty(),
            incoming,
            incoming_relations,
            plan_hash: String::new(),
        };
        plan.plan_hash = memory_core::content_hash(&serde_json::to_vec(&plan)?);
        Ok(plan)
    }

    pub fn delete_preview(
        &mut self,
        project: &str,
        source_id: i64,
        path: &str,
    ) -> Result<DeletePlan> {
        self.index(project)?;
        let source = self
            .sources(project)?
            .into_iter()
            .find(|s| s.source_id == source_id)
            .context("source not found or inaccessible")?;
        self.deletion_plan(project, source_id, path, Path::new(&source.root_path))
    }

    /// Callers must explicitly enable deletion separately from ordinary write authorization.
    pub fn delete_apply(
        &mut self,
        project: &str,
        source_id: i64,
        path: &str,
        expected_plan_hash: &str,
    ) -> Result<DeleteResult> {
        // Hold both SQL permissions and the source lock while rebuilding backlinks and archiving.
        let tx = Transaction::new_unchecked(&self.connection, TransactionBehavior::Immediate)?;
        let source = self
            .sources(project)?
            .into_iter()
            .find(|s| s.source_id == source_id && s.can_write)
            .context("source not found or write access denied")?;
        let root = Path::new(&source.root_path);
        let writer = SourceWriter::open(root)?;
        Self::index_visible_sources(&tx, self.project_id(project)?)?;
        let plan = self.deletion_plan(project, source_id, path, root)?;
        ensure!(
            plan.plan_hash == expected_plan_hash,
            "delete conflict: plan changed; review a fresh preview"
        );
        ensure!(
            !plan.blocked,
            "delete blocked by incoming links or relations; redirect them and preview again"
        );
        let (revision, sync_error) = writer.delete(path, &plan.content_hash)?;
        let refresh = tx
            .commit()
            .map_err(anyhow::Error::from)
            .and_then(|_| self.index(project));
        Ok(DeleteResult {
            source_id,
            path: path.into(),
            content_hash: plan.content_hash,
            deleted: true,
            revision_id: revision.id,
            sync_error,
            indexed: refresh.is_ok(),
            index_error: refresh.err().map(|e| format!("{e:#}")),
        })
    }

    /// No update mode. Even if a concurrent writer recreates the path, publication fails closed.
    pub fn restore_deleted(
        &mut self,
        project: &str,
        source_id: i64,
        path: &str,
        revision_id: &str,
    ) -> Result<WriteResult> {
        let revision = self
            .get_revision(project, source_id, path, revision_id)?
            .context("revision not found or inaccessible")?;
        self.index(project)?;
        self.write(project, source_id, path, &revision.content, None)
    }
}
