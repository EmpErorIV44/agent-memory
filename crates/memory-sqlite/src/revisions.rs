//! Authorization boundary for durable source history. SQLite stores no revision data.

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{params, OptionalExtension};

use crate::{Revision, RevisionDocument, Store, WriteResult};

impl Store {
    /// Resolve an explicitly registered source only after checking current project rights.
    /// Keep unknown projects/sources and inaccessible sources indistinguishable.
    fn revision_source_root(&self, project: &str, source_id: i64, write: bool) -> Result<String> {
        self.connection
            .query_row(
                "SELECT s.root_path FROM sources s JOIN project_sources ps ON ps.source_id=s.id JOIN projects p ON p.id=ps.project_id WHERE s.id=?1 AND p.name=?2 AND ps.can_read=1 AND (?3=0 OR ps.can_write=1)",
                params![source_id, project, write],
                |row| row.get(0),
            )
            .optional()?
            .context("source not found or access denied")
    }

    /// List durable revisions in chronological order within one currently readable source.
    pub fn list_revisions(
        &self,
        project: &str,
        source_id: i64,
        path: &str,
    ) -> Result<Vec<Revision>> {
        let root = self.revision_source_root(project, source_id, false)?;
        memory_core::list_revisions(Path::new(&root), path)
    }

    /// Traverse only completed operations within this project and readable source.
    /// Keep the original path and timestamp on every snapshot. Sequence bounds
    /// separate successive occupants of a path, including moves back to it.
    pub fn revision_history(
        &self,
        project: &str,
        source_id: i64,
        path: &str,
        follow_renames: bool,
    ) -> Result<(Vec<String>, Vec<Revision>)> {
        let current = self.list_revisions(project, source_id, path)?;
        let operations = self.rename_operations(project, source_id)?;
        let mut previous = Vec::new();
        let mut segments = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut name = path;
        let mut revisions = current;

        loop {
            let mut start = 0;
            let mut incoming = None;
            for op in operations.iter().filter(|op| op.complete) {
                if op.from == name {
                    if let Some(end) = op.source_end(&revisions) {
                        if end < revisions.len() && end > start {
                            start = end;
                            incoming = None;
                        }
                    }
                } else if op.to == name {
                    if let Some(index) = op.destination_index(&revisions) {
                        if index >= start {
                            start = index;
                            incoming = Some(op);
                        }
                    }
                }
            }
            if !follow_renames {
                if let Some(op) = incoming {
                    previous.push(op.from.clone());
                }
                return Ok((previous, revisions));
            }

            segments.push(revisions.split_off(start));
            let Some(op) = incoming else { break };
            anyhow::ensure!(seen.insert(&op.operation_id), "cyclic rename journal");
            name = &op.from;
            previous.push(name.to_string());
            revisions = self.list_revisions(project, source_id, name)?;
            let end = op
                .source_end(&revisions)
                .context("rename source revision unavailable")?;
            revisions.truncate(end);
        }
        Ok((previous, segments.into_iter().rev().flatten().collect()))
    }

    /// Read the complete historical document; guessed IDs never bypass the source scope.
    pub fn get_revision(
        &self,
        project: &str,
        source_id: i64,
        path: &str,
        revision_id: &str,
    ) -> Result<Option<RevisionDocument>> {
        let root = self.revision_source_root(project, source_id, false)?;
        memory_core::get_revision(Path::new(&root), path, revision_id)
    }

    /// Restore a historical full document through the normal guarded write pipeline.
    /// Current source write permission and exact current-file hash are required.
    /// Restoration appends a revision; the source history is never truncated.
    pub fn restore_revision(
        &mut self,
        project: &str,
        source_id: i64,
        path: &str,
        revision_id: &str,
        expected_hash: &str,
    ) -> Result<WriteResult> {
        self.restore_revision_with_renames(
            project,
            source_id,
            path,
            revision_id,
            expected_hash,
            false,
        )
    }

    /// Allow an earlier path only when its revision belongs to this lineage.
    pub fn restore_revision_with_renames(
        &mut self,
        project: &str,
        source_id: i64,
        path: &str,
        revision_id: &str,
        expected_hash: &str,
        follow_renames: bool,
    ) -> Result<WriteResult> {
        let root = self.revision_source_root(project, source_id, true)?;
        let original = if follow_renames {
            self.revision_history(project, source_id, path, true)?
                .1
                .into_iter()
                .find(|revision| revision.id == revision_id)
                .context("revision not found in rename history")?
                .path
        } else {
            path.to_owned()
        };
        let historical = memory_core::get_revision(Path::new(&root), &original, revision_id)?
            .context("revision not found or inaccessible")?;
        // Recheck current SQL permissions in Store::write. Its compare-and-update guard
        // also detects an intervening writer after the historical read releases its lock.
        self.write(
            project,
            source_id,
            path,
            &historical.content,
            Some(expected_hash),
        )
    }
}

// Older (v0.8.1) journals recorded the operation start in nanoseconds in
// their nonce. Prefer exact sequence boundaries for all newer operations.
impl crate::RenameOperation {
    fn source_end(&self, revisions: &[Revision]) -> Option<usize> {
        let end = if let Some((end, _)) = self.boundaries {
            end
        } else {
            let start = self.started_ms?;
            let before = revisions.partition_point(|r| r.created_at < start);
            // Prefer a confirmed pre-move snapshot, even if a later note
            // reused this path and has exactly the same bytes.
            if revisions[..before]
                .last()
                .is_some_and(|r| r.content_hash == self.source_hash)
            {
                before
            } else {
                // An external edit can cause finish_move_markdown to record a
                // baseline just after starting the operation.
                before
                    + revisions[before..]
                        .iter()
                        .position(|r| r.content_hash == self.source_hash)?
                    + 1
            }
        };
        revisions
            .get(end.checked_sub(1)?)
            .filter(|r| r.content_hash == self.source_hash)
            .map(|_| end)
    }

    fn destination_index(&self, revisions: &[Revision]) -> Option<usize> {
        if let Some((_, start)) = self.boundaries {
            let index = start.checked_sub(1)?;
            return revisions
                .get(index)
                .filter(|r| r.content_hash == self.destination_hash)
                .map(|_| index);
        }
        let start = self.started_ms?;
        revisions
            .iter()
            .position(|r| r.created_at >= start && r.content_hash == self.destination_hash)
    }
}
