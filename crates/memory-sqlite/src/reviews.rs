use crate::Store;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewDocument {
    pub source_id: i64,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewOutcome {
    Updated,
    Confirmed,
    Replaced,
}

impl ReviewOutcome {
    fn as_str(self) -> &'static str {
        match self {
            Self::Updated => "updated",
            Self::Confirmed => "confirmed",
            Self::Replaced => "replaced",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewResolution {
    pub outcome: ReviewOutcome,
    pub result: String,
    pub resolved_at: i64,
    pub resolved_hash: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replacement: Option<ReviewDocument>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewMark {
    pub review_id: i64,
    pub source_id: i64,
    pub path: String,
    pub reason: String,
    pub marked_hash: String,
    pub marked_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resolution: Option<ReviewResolution>,
}

#[derive(Debug, Serialize)]
pub struct ReviewDrift {
    pub review_id: i64,
    pub outcome: String,
    pub resolved_at: i64,
}

// Recheck access at read time. A resolved review may reference a replacement
// that was readable when resolved but has since been detached from the project.
const SELECT_REVIEWS: &str = "
    SELECT r.review_id, r.source_id, r.path, r.reason, r.marked_hash, r.marked_at,
           r.outcome, r.result, r.resolved_at, r.resolved_hash,
           replacement.source_id,
           CASE WHEN replacement.source_id IS NOT NULL THEN r.replacement_path END
    FROM manual_reviews r
    JOIN project_sources original
      ON original.project_id=r.project_id AND original.source_id=r.source_id
      AND original.can_read=1
    LEFT JOIN project_sources replacement
      ON replacement.project_id=r.project_id AND replacement.source_id=r.replacement_source_id
      AND replacement.can_read=1
    WHERE r.project_id=?1 AND (?2 OR r.outcome IS NULL)
      AND (?3 IS NULL OR r.review_id=?3)
      AND (?4 IS NULL OR (r.source_id=?4 AND r.path=?5))
    ORDER BY r.review_id";

fn read_mark(row: &Row<'_>) -> rusqlite::Result<ReviewMark> {
    let resolution = match row.get::<_, Option<String>>(6)?.as_deref() {
        Some(outcome) => {
            let outcome = match outcome {
                "updated" => ReviewOutcome::Updated,
                "confirmed" => ReviewOutcome::Confirmed,
                "replaced" => ReviewOutcome::Replaced,
                _ => return Err(rusqlite::Error::InvalidQuery),
            };
            let replacement = match row.get::<_, Option<i64>>(10)? {
                Some(source_id) => Some(ReviewDocument {
                    source_id,
                    path: row.get(11)?,
                }),
                None => None,
            };
            Some(ReviewResolution {
                outcome,
                result: row.get(7)?,
                resolved_at: row.get(8)?,
                resolved_hash: row.get(9)?,
                replacement,
            })
        }
        None => None,
    };
    Ok(ReviewMark {
        review_id: row.get(0)?,
        source_id: row.get(1)?,
        path: row.get(2)?,
        reason: row.get(3)?,
        marked_hash: row.get(4)?,
        marked_at: row.get(5)?,
        resolution,
    })
}

fn by_id(connection: &Connection, project_id: i64, review_id: i64) -> Result<ReviewMark> {
    connection
        .query_row(
            SELECT_REVIEWS,
            params![project_id, true, review_id, None::<i64>, None::<&str>],
            read_mark,
        )
        .optional()?
        .context("review not found or access denied")
}

fn open_mark(
    connection: &Connection,
    project_id: i64,
    source_id: i64,
    path: &str,
) -> Result<Option<ReviewMark>> {
    Ok(connection
        .query_row(
            SELECT_REVIEWS,
            params![project_id, false, None::<i64>, source_id, path],
            read_mark,
        )
        .optional()?)
}

fn ensure_writable(connection: &Connection, project_id: i64, source_id: i64) -> Result<()> {
    ensure!(
        connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM project_sources
             WHERE project_id=?1 AND source_id=?2 AND can_read=1 AND can_write=1)",
            params![project_id, source_id],
            |row| row.get::<_, bool>(0),
        )?,
        "source not found or access denied"
    );
    Ok(())
}

fn document_hash(
    connection: &Connection,
    project_id: i64,
    source_id: i64,
    path: &str,
) -> Result<String> {
    connection
        .query_row(
            "SELECT d.content_hash FROM documents d
             JOIN project_sources ps ON ps.source_id=d.source_id
             WHERE ps.project_id=?1 AND ps.can_read=1 AND d.source_id=?2 AND d.relative_path=?3",
            params![project_id, source_id, path],
            |row| row.get(0),
        )
        .optional()?
        .context("document not found or access denied")
}

fn verify_reviewed_content(
    connection: &Connection,
    source_id: i64,
    path: &str,
    expected_hash: &str,
) -> Result<()> {
    let root: String = connection.query_row(
        "SELECT root_path FROM sources WHERE id=?1",
        [source_id],
        |row| row.get(0),
    )?;
    let content = memory_core::read_markdown(Path::new(&root), path)
        .context("reread the current review document before closing")?;
    ensure!(
        memory_core::content_hash(content.as_bytes()) == expected_hash,
        "review document changed; reread the current document and retry with its content hash"
    );
    Ok(())
}

fn review_text(text: &str) -> Result<&str> {
    let text = text.trim();
    ensure!(
        !text.is_empty() && text.len() <= 2048,
        "review text must contain 1 to 2048 UTF-8 bytes"
    );
    Ok(text)
}

impl Store {
    pub fn review_mark(
        &mut self,
        project: &str,
        source_id: i64,
        path: &str,
        reason: &str,
    ) -> Result<ReviewMark> {
        let reason = review_text(reason)?;
        let project_id = self.project_id(project)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        ensure_writable(&tx, project_id, source_id)?;
        let marked_hash = document_hash(&tx, project_id, source_id, path)?;
        if let Some(mark) = open_mark(&tx, project_id, source_id, path)? {
            ensure!(
                mark.reason == reason,
                "document already has open review {}",
                mark.review_id
            );
            return Ok(mark);
        }
        let review_id = tx.query_row(
            "INSERT INTO manual_reviews (project_id, source_id, path, reason, marked_hash)
             VALUES (?1, ?2, ?3, ?4, ?5) RETURNING review_id",
            params![project_id, source_id, path, reason, marked_hash],
            |row| row.get(0),
        )?;
        let mark = by_id(&tx, project_id, review_id)?;
        tx.commit()?;
        Ok(mark)
    }

    pub fn review_resolve(
        &mut self,
        project: &str,
        review_id: i64,
        outcome: ReviewOutcome,
        result: &str,
        replacement: Option<ReviewDocument>,
        expected_hash: &str,
    ) -> Result<ReviewMark> {
        let result = review_text(result)?;
        let project_id = self.project_id(project)?;
        ensure!(
            (outcome == ReviewOutcome::Replaced) == replacement.is_some(),
            "only a replaced outcome requires a replacement document"
        );
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mark = by_id(&tx, project_id, review_id)?;
        ensure_writable(&tx, project_id, mark.source_id)?;
        if let Some(resolution) = &mark.resolution {
            ensure!(
                resolution.outcome == outcome
                    && resolution.result == result
                    && resolution.replacement == replacement
                    && resolution.resolved_hash == expected_hash,
                "review was already resolved differently"
            );
            return Ok(mark);
        }
        let resolved_hash = if let Some(document) = &replacement {
            ensure!(
                document.source_id != mark.source_id || document.path != mark.path,
                "replacement must be a different document"
            );
            document_hash(&tx, project_id, document.source_id, &document.path)?
        } else {
            document_hash(&tx, project_id, mark.source_id, &mark.path)?
        };
        ensure!(
            outcome != ReviewOutcome::Updated || mark.marked_hash != resolved_hash,
            "updated outcome requires a document change"
        );
        ensure!(
            resolved_hash == expected_hash,
            "review document changed; reread the current document and retry with its content hash"
        );
        let (source_id, path) = replacement
            .as_ref()
            .map_or((mark.source_id, mark.path.as_str()), |document| {
                (document.source_id, document.path.as_str())
            });
        verify_reviewed_content(&tx, source_id, path, expected_hash)?;
        tx.execute(
            "UPDATE manual_reviews SET outcome=?1, result=?2, resolved_at=unixepoch(),
                    resolved_hash=?3, replacement_source_id=?4, replacement_path=?5
             WHERE project_id=?6 AND review_id=?7",
            params![
                outcome.as_str(),
                result,
                resolved_hash,
                replacement.as_ref().map(|document| document.source_id),
                replacement.as_ref().map(|document| &document.path),
                project_id,
                review_id,
            ],
        )?;
        let mark = by_id(&tx, project_id, review_id)?;
        tx.commit()?;
        Ok(mark)
    }

    pub fn review_marks(&self, project: &str, include_resolved: bool) -> Result<Vec<ReviewMark>> {
        let project_id = self.project_id(project)?;
        let mut statement = self.connection.prepare(SELECT_REVIEWS)?;
        let rows = statement.query_map(
            params![
                project_id,
                include_resolved,
                None::<i64>,
                None::<i64>,
                None::<&str>
            ],
            read_mark,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn open_review_mark(
        &self,
        project: &str,
        source_id: i64,
        path: &str,
    ) -> Result<Option<ReviewMark>> {
        open_mark(&self.connection, self.project_id(project)?, source_id, path)
    }

    /// Compare the selected version with the most recent closed review of that
    /// document, either directly or as the successor in a replacement review.
    pub fn review_drift(
        &self,
        project: &str,
        source_id: i64,
        path: &str,
        content_hash: &str,
    ) -> Result<Option<ReviewDrift>> {
        let project_id = self.project_id(project)?;
        Ok(self.connection.query_row(
            "SELECT review_id, outcome, resolved_at FROM (
                SELECT r.review_id, r.outcome, r.resolved_at, r.resolved_hash
                FROM manual_reviews r
                JOIN project_sources original ON original.project_id=r.project_id
                    AND original.source_id=r.source_id AND original.can_read=1
                JOIN project_sources selected ON selected.project_id=r.project_id
                    AND selected.source_id=?2 AND selected.can_read=1
                WHERE r.project_id=?1 AND (
                    (r.outcome IN ('updated', 'confirmed') AND r.source_id=?2 AND r.path=?3)
                    OR (r.outcome='replaced' AND r.replacement_source_id=?2 AND r.replacement_path=?3)
                )
                ORDER BY r.resolved_at DESC, r.review_id DESC LIMIT 1
             ) WHERE resolved_hash <> ?4",
            params![project_id, source_id, path, content_hash],
            |row| Ok(ReviewDrift {
                review_id: row.get(0)?,
                outcome: row.get(1)?,
                resolved_at: row.get(2)?,
            }),
        ).optional()?)
    }
}
