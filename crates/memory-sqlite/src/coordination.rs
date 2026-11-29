//! Short-lived, advisory work leases shared by processes using one index.
//! This is operational state, never evidence, knowledge or a filesystem lock.
use crate::Store;
use anyhow::{ensure, Context, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Serialize;
use serde_json::{json, Value};
use std::{collections::BTreeSet, time::SystemTime};

const RETENTION: i64 = 7 * 86400;
const MAX_ACTIVE: i64 = 200;

#[derive(Clone, Debug, Serialize)]
struct Work {
    work_id: String,
    session: String,
    task: String,
    scopes: Vec<String>,
    status: String,
    started_at: i64,
    updated_at: i64,
    expires_at: i64,
    finished_at: Option<i64>,
    result: Option<String>,
}

fn now() -> Result<i64> {
    Ok(SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)?
        .as_secs()
        .try_into()?)
}

fn text(value: &str, name: &str, max: usize) -> Result<()> {
    ensure!(
        !value.trim().is_empty() && value.len() <= max && !value.contains('\0'),
        "{name} must contain 1..{max} UTF-8 bytes and no NUL"
    );
    Ok(())
}

fn ttl(value: u64) -> Result<i64> {
    ensure!((60..=86400).contains(&value), "ttl_secs must be 60..86400");
    Ok(value as i64)
}

fn scopes(values: &[String]) -> Result<Vec<String>> {
    ensure!((1..=32).contains(&values.len()), "provide 1..32 scopes");
    let mut normalized = BTreeSet::new();
    for value in values {
        let value = value.trim();
        text(value, "scope", 256)?;
        ensure!(
            !value.chars().any(char::is_control),
            "invalid scope control character"
        );
        if let Some(area) = value.strip_prefix("area:") {
            ensure!(
                !area.trim().is_empty() && area == area.trim(),
                "empty or padded area label"
            );
        } else {
            let (repo, path) = value
                .strip_prefix("repo:")
                .and_then(|rest| rest.split_once(':'))
                .context("scope must be area:label or repo:alias:relative/path")?;
            ensure!(
                !repo.is_empty()
                    && repo
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c)),
                "invalid repository scope alias"
            );
            ensure!(
                path == "."
                    || (!path.is_empty()
                        && !path.contains(['\\', ':'])
                        && path.split('/').all(|p| !p.is_empty() && p != "." && p != "..")),
                "repository scope path must be canonical, relative and use /; use . for the repository root"
            );
        }
        normalized.insert(value.to_owned());
    }
    Ok(normalized.into_iter().collect())
}

fn intersects(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    // Exact area labels are deliberately not inferred from task prose.
    match (repo_path(a), repo_path(b)) {
        (Some((ar, ap)), Some((br, bp))) if ar == br => {
            ap == "."
                || bp == "."
                || ap
                    .strip_prefix(bp)
                    .is_some_and(|tail| tail.starts_with('/'))
                || bp
                    .strip_prefix(ap)
                    .is_some_and(|tail| tail.starts_with('/'))
        }
        _ => false,
    }
}

fn repo_path(value: &str) -> Option<(&str, &str)> {
    value
        .strip_prefix("repo:")
        .and_then(|rest| rest.split_once(':'))
}

fn row(row: &rusqlite::Row<'_>, observed_at: i64) -> rusqlite::Result<Work> {
    let expires_at: i64 = row.get(6)?;
    let finished_at: Option<i64> = row.get(7)?;
    let encoded: String = row.get(3)?;
    let scopes = serde_json::from_str(&encoded).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(3, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(Work {
        work_id: row.get(0)?,
        session: row.get(1)?,
        task: row.get(2)?,
        scopes,
        status: if finished_at.is_some() {
            "finished"
        } else if expires_at <= observed_at {
            "expired"
        } else {
            "active"
        }
        .to_owned(),
        started_at: row.get(4)?,
        updated_at: row.get(5)?,
        expires_at,
        finished_at,
        result: row.get(8)?,
    })
}

fn read(connection: &Connection, project: i64, id: &str, time: i64) -> Result<Work> {
    connection
        .query_row(
            "SELECT work_id,session,task,scopes_json,started_at,updated_at,expires_at,finished_at,result
             FROM work_items WHERE project_id=?1 AND work_id=?2",
            params![project, id],
            |r| row(r, time),
        )
        .context("work registration unavailable")
}

fn owner(connection: &Connection, project: i64, id: &str, token: &str) -> Result<()> {
    ensure!(
        token.len() == 64 && token.bytes().all(|c| c.is_ascii_hexdigit()),
        "invalid owner token"
    );
    let found: Option<String> = connection
        .query_row(
            "SELECT owner_token_hash FROM work_items WHERE project_id=?1 AND work_id=?2",
            params![project, id],
            |r| r.get(0),
        )
        .optional()?;
    ensure!(
        found.as_deref() == Some(memory_core::content_hash(token.as_bytes()).as_str()),
        "work registration unavailable or owner token does not match"
    );
    Ok(())
}

fn prune(connection: &Connection, project: i64, time: i64) -> Result<()> {
    connection.execute(
        "DELETE FROM work_items WHERE project_id=?1 AND coalesce(finished_at,expires_at)<=?2",
        params![project, time - RETENTION],
    )?;
    Ok(())
}

impl Store {
    /// Atomically advertise work and return all currently overlapping registrations.
    /// An overlap is advisory: it never prevents registering or editing anything.
    pub fn work_register(
        &mut self,
        project: &str,
        session: &str,
        task: &str,
        scopes: &[String],
        ttl_secs: u64,
    ) -> Result<Value> {
        self.work_register_at(project, session, task, scopes, ttl_secs, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn work_register_at(
        &mut self,
        project: &str,
        session: &str,
        task: &str,
        scope_values: &[String],
        ttl_secs: u64,
        time: Option<i64>,
    ) -> Result<Value> {
        text(session, "session", 128)?;
        text(task, "task", 2048)?;
        let scopes = scopes(scope_values)?;
        let ttl = ttl(ttl_secs)?;
        let project = self.project_id(project)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let time = time.map(Ok).unwrap_or_else(now)?;
        let expires_at = time.checked_add(ttl).context("expiry overflow")?;
        let mut query = tx.prepare(
            "SELECT work_id,session,task,scopes_json,started_at,updated_at,expires_at,finished_at,result
             FROM work_items WHERE project_id=?1 AND finished_at IS NULL AND expires_at>?2
             ORDER BY started_at,work_id",
        )?;
        let active = query
            .query_map(params![project, time], |r| row(r, time))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(query);
        ensure!(
            active.len() < MAX_ACTIVE as usize,
            "project has reached 200 active registrations; finish or let existing work expire"
        );
        let overlaps: Vec<_> = active
            .into_iter()
            .filter_map(|work| {
                let matching: Vec<_> = scopes
                    .iter()
                    .filter(|scope| work.scopes.iter().any(|other| intersects(scope, other)))
                    .cloned()
                    .collect();
                (!matching.is_empty()).then(|| json!({"work":work,"scopes":matching}))
            })
            .collect();
        let (id, token): (String, String) = tx.query_row(
            "SELECT lower(hex(randomblob(16))),lower(hex(randomblob(32)))",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        tx.execute(
            "INSERT INTO work_items(work_id,project_id,owner_token_hash,session,task,scopes_json,started_at,updated_at,expires_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?7,?8)",
            params![id,project,memory_core::content_hash(token.as_bytes()),session,task,serde_json::to_string(&scopes)?,time,expires_at],
        )?;
        let work = read(&tx, project, &id, time)?;
        prune(&tx, project, time)?;
        tx.commit()?;
        Ok(json!({"work":work,"owner_token":token,"overlaps":overlaps,"advisory_only":true}))
    }

    /// Renew only a live lease owned by the supplied capability token.
    pub fn work_renew(
        &mut self,
        project: &str,
        id: &str,
        token: &str,
        ttl_secs: u64,
    ) -> Result<Value> {
        self.work_renew_at(project, id, token, ttl_secs, None)
    }

    fn work_renew_at(
        &mut self,
        project: &str,
        id: &str,
        token: &str,
        ttl_secs: u64,
        time: Option<i64>,
    ) -> Result<Value> {
        let ttl = ttl(ttl_secs)?;
        let project = self.project_id(project)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let time = time.map(Ok).unwrap_or_else(now)?;
        let expires_at = time.checked_add(ttl).context("expiry overflow")?;
        owner(&tx, project, id, token)?;
        let current = read(&tx, project, id, time)?;
        ensure!(
            current.status == "active",
            "work is no longer active; register new work instead"
        );
        tx.execute(
            "UPDATE work_items SET updated_at=?1,expires_at=?2 WHERE project_id=?3 AND work_id=?4",
            params![time, expires_at, project, id],
        )?;
        let work = read(&tx, project, id, time)?;
        prune(&tx, project, time)?;
        tx.commit()?;
        Ok(json!({"work":work,"advisory_only":true}))
    }

    /// Complete live work with a short handoff. Identical retries are safe.
    pub fn work_finish(
        &mut self,
        project: &str,
        id: &str,
        token: &str,
        result: &str,
    ) -> Result<Value> {
        self.work_finish_at(project, id, token, result, None)
    }

    fn work_finish_at(
        &mut self,
        project: &str,
        id: &str,
        token: &str,
        result: &str,
        time: Option<i64>,
    ) -> Result<Value> {
        text(result, "result", 2048)?;
        let project = self.project_id(project)?;
        let tx = self
            .connection
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let time = time.map(Ok).unwrap_or_else(now)?;
        owner(&tx, project, id, token)?;
        let current = read(&tx, project, id, time)?;
        if current.status == "finished" {
            ensure!(
                current.result.as_deref() == Some(result),
                "work already finished with a different result"
            );
        } else {
            ensure!(
                current.status == "active",
                "work expired; register new work instead"
            );
            tx.execute("UPDATE work_items SET updated_at=?1,finished_at=?1,result=?2 WHERE project_id=?3 AND work_id=?4", params![time,result,project,id])?;
        }
        let work = read(&tx, project, id, time)?;
        prune(&tx, project, time)?;
        tx.commit()?;
        Ok(json!({"work":work,"advisory_only":true}))
    }

    /// Read one consistent, bounded snapshot. No indexing or mutation is performed.
    pub fn work_list(
        &self,
        project: &str,
        include_inactive: bool,
        limit: usize,
        offset: usize,
    ) -> Result<Value> {
        self.work_list_at(project, include_inactive, limit, offset, now()?)
    }

    fn work_list_at(
        &self,
        project: &str,
        include_inactive: bool,
        limit: usize,
        offset: usize,
        time: i64,
    ) -> Result<Value> {
        ensure!((1..=100).contains(&limit), "limit must be 1..100");
        let offset_sql = i64::try_from(offset).context("offset is too large")?;
        let project_id = self.project_id(project)?;
        let tx = self.connection.unchecked_transaction()?;
        let total: i64 = tx.query_row(
            "SELECT count(*) FROM work_items WHERE project_id=?1
             AND ((finished_at IS NULL AND expires_at>?2) OR (?3 AND coalesce(finished_at,expires_at)>?4))",
            params![project_id, time, include_inactive, time - RETENTION],
            |r| r.get(0),
        )?;
        let mut query = tx.prepare(
            "SELECT work_id,session,task,scopes_json,started_at,updated_at,expires_at,finished_at,result
             FROM work_items WHERE project_id=?1
             AND ((finished_at IS NULL AND expires_at>?2) OR (?3 AND coalesce(finished_at,expires_at)>?4))
             ORDER BY started_at,work_id LIMIT ?5 OFFSET ?6",
        )?;
        let entries = query
            .query_map(
                params![
                    project_id,
                    time,
                    include_inactive,
                    time - RETENTION,
                    limit as i64,
                    offset_sql
                ],
                |r| row(r, time),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(query);
        tx.commit()?;
        let next = offset.saturating_add(entries.len());
        let has_more = next < total as usize;
        Ok(
            json!({"project":project,"observed_at":time,"entries":entries,"total_count":total,"has_more":has_more,
            "next_offset":if has_more {Some(next)} else {None},"advisory_only":true}),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expiry_renew_finish_and_retention_are_explicit() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = Store::open(&dir.path().join("index"))?;
        store.create_project("demo")?;
        let first = store.work_register_at(
            "demo",
            "A",
            "task",
            &["area:evidence".into()],
            60,
            Some(1000),
        )?;
        let id = first["work"]["work_id"].as_str().unwrap();
        let token = first["owner_token"].as_str().unwrap();
        assert_eq!(
            store.work_list_at("demo", false, 10, 0, 1059)?["total_count"],
            1
        );
        assert_eq!(
            store.work_list_at("demo", false, 10, 0, 1060)?["total_count"],
            0
        );
        assert_eq!(
            store.work_list_at("demo", true, 10, 0, 1060)?["entries"][0]["status"],
            "expired"
        );
        assert!(store
            .work_renew_at("demo", id, token, 60, Some(1060))
            .is_err());
        assert!(store
            .work_finish_at("demo", id, token, "late", Some(1060))
            .is_err());
        store.work_renew_at("demo", id, token, 120, Some(1050))?;
        assert_eq!(
            store.work_list_at("demo", false, 10, 0, 1060)?["entries"][0]["expires_at"],
            1170
        );
        store.work_finish_at("demo", id, token, "done", Some(1100))?;
        store.work_finish_at("demo", id, token, "done", Some(1101))?;
        assert!(store
            .work_finish_at("demo", id, token, "different", Some(1101))
            .is_err());
        assert!(store
            .work_renew_at("demo", id, token, 60, Some(1101))
            .is_err());
        assert_eq!(
            store.work_list_at("demo", false, 10, 0, 1101)?["total_count"],
            0
        );
        assert_eq!(
            store.work_list_at("demo", true, 10, 0, 1101)?["entries"][0]["result"],
            "done"
        );
        assert_eq!(
            store.work_list_at("demo", true, 10, 0, 1100 + RETENTION)?["total_count"],
            0
        );
        store.work_register_at(
            "demo",
            "B",
            "later",
            &["area:other".into()],
            60,
            Some(1100 + RETENTION),
        )?;
        assert!(read(
            &store.connection,
            store.project_id("demo")?,
            id,
            1100 + RETENTION
        )
        .is_err());
        Ok(())
    }

    #[test]
    fn scope_boundaries_are_segment_based_and_validated() -> Result<()> {
        assert!(intersects("repo:code:src", "repo:code:src/a.rs"));
        assert!(intersects("repo:code:src/a.rs", "repo:code:src"));
        assert!(intersects("repo:code:.", "repo:code:src"));
        assert!(!intersects("repo:code:src", "repo:code:src-old/a.rs"));
        assert!(!intersects("repo:other:src", "repo:code:src"));
        assert!(!intersects("area:parser", "area:parser-new"));
        for invalid in [
            "plain",
            "area:",
            "repo::src",
            "repo:x:/src",
            "repo:x:../src",
            "repo:x:src/./a",
            "repo:x:src//a",
            "repo:x:C:/src",
            "repo:x:src\\a",
        ] {
            assert!(scopes(&[invalid.into()]).is_err(), "{invalid}");
        }
        assert_eq!(scopes(&["area:a".into(), " area:a ".into()])?, ["area:a"]);
        Ok(())
    }
}
