use crate::{SearchHit, Store};
use anyhow::{ensure, Context, Result};
use memory_core::{MemoryKind, MemoryStatus};
use rusqlite::{params, Connection, Transaction};
use rust_stemmers::{Algorithm, Stemmer};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

type MatchedTerms = (BTreeSet<String>, BTreeSet<String>);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    #[default]
    Fts,
    Natural,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SearchOptions {
    pub kind: Option<MemoryKind>,
    pub status: Option<MemoryStatus>,
    /// None honors owner configuration. An explicit status always takes precedence.
    pub include_archive: Option<bool>,
    pub group_by_document: bool,
    /// Maximum returned lexical hits, from 1 through 50.
    pub limit: usize,
    /// Treat the whole query as one FTS5 phrase, rather than an expression.
    pub literal: bool,
    pub mode: SearchMode,
    /// Attach actual ranking diagnostics without changing selection.
    pub explain: bool,
    /// Minimum normalized document word coverage in natural mode (0..=1).
    pub min_coverage: Option<f64>,
}

impl Default for SearchOptions {
    fn default() -> Self {
        Self {
            kind: None,
            status: None,
            include_archive: None,
            group_by_document: false,
            limit: 50,
            literal: false,
            mode: SearchMode::Fts,
            explain: false,
            min_coverage: None,
        }
    }
}

impl SearchOptions {
    pub fn from_filters(kind: Option<&str>, status: Option<&str>) -> Result<Self> {
        Ok(Self {
            kind: kind
                .map(|v| serde_json::from_value(serde_json::Value::String(v.into())))
                .transpose()?,
            status: status
                .map(|v| serde_json::from_value(serde_json::Value::String(v.into())))
                .transpose()?,
            ..Self::default()
        })
    }
}

fn enum_string<T: Serialize>(value: &Option<T>) -> Result<Option<String>> {
    value
        .as_ref()
        .map(|v| {
            Ok(serde_json::to_value(v)?
                .as_str()
                .expect("enum string")
                .to_owned())
        })
        .transpose()
}

/// Preserve punctuation, FTS operators and English; normalize Russian words only.
pub(crate) fn russian(text: &str) -> String {
    let stemmer = Stemmer::create(Algorithm::Russian);
    let mut result = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, result: &mut String| {
        if word.chars().any(|c| matches!(c, '\u{0400}'..='\u{04ff}')) {
            result.push_str(&stemmer.stem(&word.to_lowercase().replace('ё', "е")));
        } else {
            result.push_str(word);
        }
        word.clear();
    };
    for c in text.chars() {
        if c.is_alphanumeric() {
            word.push(c);
        } else {
            flush(&mut word, &mut result);
            result.push(c);
        }
    }
    flush(&mut word, &mut result);
    result
}

// Preserve lexical prefix semantics for Russian prefix queries.
fn has_russian_prefix(query: &str) -> bool {
    query.char_indices().any(|(i, c)| {
        c == '*'
            && query[..i]
                .trim_end_matches('"')
                .rsplit(|v: char| !v.is_alphanumeric())
                .next()
                .is_some_and(|word| word.chars().any(|v| matches!(v, '\u{0400}'..='\u{04ff}')))
    })
}

/// Incremental combined projections: no foreign project's summary enters a row.
pub(crate) fn index_morphology(tx: &Transaction<'_>) -> Result<()> {
    let existing = {
        let mut query =
            tx.prepare("SELECT rowid,project_id,chunk_id,fingerprint FROM search_exact_fts")?;
        let rows = query.query_map([], |r| {
            Ok((
                (r.get::<_, i64>(1)?, r.get::<_, i64>(2)?),
                (r.get::<_, i64>(0)?, r.get::<_, String>(3)?),
            ))
        })?;
        rows.collect::<rusqlite::Result<HashMap<_, _>>>()?
    };
    let documents = {
        let mut query = tx.prepare("SELECT ps.project_id,c.id,c.heading,c.body,d.title,d.relative_path,coalesce(d.stable_id,''),coalesce(m.memory_id,''),coalesce(m.summary,'') FROM document_chunks c JOIN documents d ON d.id=c.document_id JOIN project_sources ps ON ps.source_id=d.source_id AND ps.can_read=1 LEFT JOIN memories m ON m.document_id=d.id AND m.project_id=ps.project_id ORDER BY ps.project_id,c.id")?;
        let rows = query.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                (2..9)
                    .map(|i| r.get::<_, String>(i))
                    .collect::<rusqlite::Result<Vec<_>>>()?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut retained = HashSet::new();
    for (project, chunk, fields) in documents {
        retained.insert((project, chunk));
        let fingerprint = memory_core::content_hash(serde_json::to_string(&fields)?.as_bytes());
        let previous = existing.get(&(project, chunk));
        if previous.is_some_and(|(_, old)| old == &fingerprint) {
            continue;
        }
        if let Some((rowid, _)) = previous {
            tx.execute("DELETE FROM search_exact_fts WHERE rowid=?1", [rowid])?;
            tx.execute("DELETE FROM search_russian_fts WHERE rowid=?1", [rowid])?;
        }
        tx.execute("INSERT INTO search_exact_fts(heading,body,title,path,stable_id,memory_id,summary,project_id,chunk_id,fingerprint) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)", params![fields[0],fields[1],fields[2],fields[3],fields[4],fields[5],fields[6],project,chunk,fingerprint])?;
        let rowid = tx.last_insert_rowid();
        let normalized: Vec<_> = fields.iter().map(|field| russian(field)).collect();
        tx.execute("INSERT INTO search_russian_fts(rowid,heading,body,title,path,stable_id,memory_id,summary,project_id,chunk_id,fingerprint) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)", params![rowid,normalized[0],normalized[1],normalized[2],normalized[3],normalized[4],normalized[5],normalized[6],project,chunk,fingerprint])?;
    }
    for (key, (rowid, _)) in existing {
        if !retained.contains(&key) {
            tx.execute("DELETE FROM search_exact_fts WHERE rowid=?1", [rowid])?;
            tx.execute("DELETE FROM search_russian_fts WHERE rowid=?1", [rowid])?;
        }
    }
    Ok(())
}

pub(crate) fn search(
    connection: &Connection,
    project_id: i64,
    query: &str,
) -> Result<Vec<SearchHit>> {
    search_filtered(connection, project_id, query, &SearchOptions::default())
}

pub(crate) fn search_filtered(
    connection: &Connection,
    project_id: i64,
    query: &str,
    options: &SearchOptions,
) -> Result<Vec<SearchHit>> {
    search_with_diagnostics(connection, project_id, query, options, &mut Vec::new())
}

pub(crate) fn search_with_diagnostics(
    connection: &Connection,
    project_id: i64,
    query: &str,
    options: &SearchOptions,
    rejected: &mut Vec<serde_json::Value>,
) -> Result<Vec<SearchHit>> {
    if let Some(minimum) = options.min_coverage {
        ensure!(
            options.mode == SearchMode::Natural,
            "min_coverage requires natural mode"
        );
        ensure!(
            minimum.is_finite() && (0.0..=1.0).contains(&minimum),
            "min_coverage must be finite and between 0 and 1"
        );
    }
    ensure!(
        (1..=50).contains(&options.limit),
        "Search limit must be between 1 and 50"
    );
    ensure!(
        !(options.literal && options.mode == SearchMode::Natural),
        "natural mode cannot be combined with literal"
    );
    if options.mode == SearchMode::Natural {
        return search_natural(connection, project_id, query, options, rejected, None);
    }
    let mut hits = search_ranked(connection, project_id, query, options)?;
    if options.group_by_document {
        let mut seen = HashSet::new();
        hits.retain(|hit| seen.insert(hit.document_id));
    }
    hits.truncate(options.limit);
    if options.explain {
        for (rank, hit) in hits.iter_mut().enumerate() {
            let explanation = hit.explanation.as_mut().expect("lexical diagnostics");
            explanation["returned_rank"] = serde_json::json!(rank + 1);
            let expression = if options.literal {
                format!("\"{}\"", query.replace('"', "\"\""))
            } else {
                query.to_owned()
            };
            explanation["evaluated_expression"] = serde_json::json!(expression);
            explanation["normalized_expression"] = serde_json::json!(russian(&expression));
        }
    }
    Ok(hits)
}

fn search_ranked(
    connection: &Connection,
    project_id: i64,
    query: &str,
    options: &SearchOptions,
) -> Result<Vec<SearchHit>> {
    let literal_query;
    let query = if options.literal {
        literal_query = format!("\"{}\"", query.replace('"', "\"\""));
        literal_query.as_str()
    } else {
        query
    };
    // Evaluate the original expression (or explicitly quoted phrase) first so
    // normalization never hides malformed syntax. Never retry a changed query.
    let mut statement = connection.prepare("SELECT chunk_id,bm25(search_exact_fts,6.0,1.0,8.0,3.0,4.0,4.0,5.0) FROM search_exact_fts WHERE search_exact_fts MATCH ?1 AND project_id=?2")?;
    let exact = (|| -> rusqlite::Result<HashMap<i64, f64>> {
        let rows = statement.query_map(params![query, project_id], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
        })?;
        rows.collect::<rusqlite::Result<HashMap<_, _>>>()
    })()
    .with_context(|| "Unable to evaluate search query")
    .map_err(|error| {
        let is_query_syntax = error.chain().any(|cause| {
            matches!(cause.downcast_ref::<rusqlite::Error>(),
                Some(rusqlite::Error::SqliteFailure(_, Some(message)))
                    if message.starts_with("fts5: syntax error")
                        || message.starts_with("fts5: unterminated string")
                        || message.starts_with("unterminated string")
                        || message.starts_with("no such column:")
                        || message.starts_with("expected integer, got "))
        });
        if is_query_syntax {
            error.context("Invalid FTS5 search expression. Double-quote literal terms containing punctuation, for example \"Co-Authored-By\", and double embedded quotes. Use literal=true in MCP or --literal in CLI to search the whole input as a phrase.")
        } else {
            error
        }
    })?;
    let kind = enum_string(&options.kind)?;
    let status = enum_string(&options.status)?;
    // Only the full normalized expression determines eligibility, including NOT.
    // Exact matches affect ordering: OR-ing exact/stem would bypass exclusions.
    let mut statement = connection.prepare("SELECT d.relative_path,c.heading,c.body,c.start_line,c.end_line,c.id,d.id,d.source_id,d.content_hash,d.stable_id,bm25(search_russian_fts,6.0,1.0,8.0,3.0,4.0,4.0,5.0),d.title,m.status,m.memory_id FROM search_russian_fts JOIN document_chunks c ON c.id=search_russian_fts.chunk_id JOIN documents d ON d.id=c.document_id LEFT JOIN memories m ON m.document_id=d.id AND m.project_id=?2 WHERE search_russian_fts MATCH ?1 AND search_russian_fts.project_id=?2 AND EXISTS(SELECT 1 FROM project_sources ps WHERE ps.project_id=?2 AND ps.source_id=d.source_id AND ps.can_read=1) AND (?3 IS NULL OR m.kind=?3) AND (?4 IS NULL OR m.status=?4)
        AND (?4 IS NOT NULL OR coalesce(?5,(SELECT NOT search_current_only FROM projects WHERE id=?2))
             OR m.status IS NULL OR m.status NOT IN ('deprecated','superseded'))")?;
    let rows = statement.query_map(
        params![
            russian(query),
            project_id,
            kind,
            status,
            options.include_archive
        ],
        |row| {
            Ok((
                SearchHit {
                    title: row.get(11)?,
                    status: row.get(12)?,
                    memory_id: row.get(13)?,
                    stable_id: row.get(9)?,
                    path: row.get(0)?,
                    heading: row.get(1)?,
                    body: row.get(2)?,
                    start_line: row.get::<_, i64>(3)? as usize,
                    end_line: row.get::<_, i64>(4)? as usize,
                    chunk_id: row.get(5)?,
                    document_id: row.get(6)?,
                    source_id: row.get(7)?,
                    content_hash: row.get(8)?,
                    explanation: None,
                },
                row.get::<_, f64>(10)?,
            ))
        },
    )?;
    let mut hits = rows.collect::<rusqlite::Result<Vec<_>>>()?;
    if !options.literal && has_russian_prefix(query) {
        hits.retain(|(hit, _)| exact.contains_key(&hit.chunk_id));
    }
    hits.sort_by(|(a, ascore), (b, bscore)| {
        let ae = exact.get(&a.chunk_id);
        let be = exact.get(&b.chunk_id);
        be.is_some()
            .cmp(&ae.is_some())
            .then_with(|| ae.unwrap_or(ascore).total_cmp(be.unwrap_or(bscore)))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.start_line.cmp(&b.start_line))
    });
    Ok(hits.into_iter().enumerate().map(|(rank, (mut hit, score))| {
        if options.explain {
            let exact_score = exact.get(&hit.chunk_id);
            hit.explanation = Some(serde_json::json!({
                "mode": "fts",
                "exact_expression_match": exact_score.is_some(),
                "bm25": exact_score.copied().unwrap_or(score),
                "bm25_source": if exact_score.is_some() { "exact" } else { "russian" },
                "lexical_rank_before_limit": rank + 1,
                "ranking_order": ["exact_expression_match_desc", "bm25_asc", "path_asc", "start_line_asc"],
                "match_scope": "indexed_heading_body_title_path_ids_summary",
                "scope": "returned_hits_only"
            }));
        }
        hit
    }).collect())
}

/// Safe word queries reuse project-scoped FTS eligibility and ranking. Per-word
/// matches count index tokens, including metadata, rather than substring matches.
fn search_natural(
    connection: &Connection,
    project_id: i64,
    query: &str,
    options: &SearchOptions,
    rejected: &mut Vec<serde_json::Value>,
    suggestions: Option<&mut Vec<serde_json::Value>>,
) -> Result<Vec<SearchHit>> {
    ensure!(
        query.len() <= 8192,
        "Natural query must be at most 8192 UTF-8 bytes"
    );
    let terms: std::collections::BTreeSet<String> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .map(str::to_lowercase)
        .collect();
    ensure!(
        terms.len() <= 128,
        "Natural query must contain at most 128 distinct words"
    );
    if terms.is_empty() {
        return Ok(Vec::new());
    }
    let expression = terms
        .iter()
        .map(|s| format!("\"{s}\""))
        .collect::<Vec<_>>()
        .join(" OR ");
    // Retrieve all eligible candidates before applying the public result limit.
    // The shared FTS helper deliberately has no SQL limit.
    let mut lexical = options.clone();
    lexical.mode = SearchMode::Fts;
    lexical.limit = 50;
    let mut hits = search_ranked(connection, project_id, &expression, &lexical)?;
    let mut coverage: HashMap<i64, (usize, usize)> = HashMap::new();
    let mut document_coverage: HashMap<i64, (usize, usize)> = HashMap::new();
    let mut normalized_terms = HashSet::new();
    let mut chunk_terms: HashMap<i64, MatchedTerms> = HashMap::new();
    let mut doc_terms = chunk_terms.clone();
    for term in terms {
        let quoted = format!("\"{term}\"");
        let normalized = russian(&quoted);
        for (sql, expression, exact) in [
            (
                "SELECT chunk_id,c.document_id FROM search_russian_fts JOIN document_chunks c ON c.id=search_russian_fts.chunk_id WHERE search_russian_fts MATCH ?1 AND project_id=?2",
                normalized.as_str(),
                false,
            ),
            (
                "SELECT chunk_id,c.document_id FROM search_exact_fts JOIN document_chunks c ON c.id=search_exact_fts.chunk_id WHERE search_exact_fts MATCH ?1 AND project_id=?2",
                quoted.as_str(),
                true,
            ),
        ] {
            if !exact && !normalized_terms.insert(expression.to_owned()) {
                continue;
            }
            let mut statement = connection.prepare(sql)?;
            let ids = statement.query_map(params![expression, project_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
            })?;
            let mut documents = HashSet::new();
            for id in ids {
                let (chunk_id, document_id) = id?;
                documents.insert(document_id);
                if options.explain {
                    for entry in [chunk_terms.entry(chunk_id).or_default(), doc_terms.entry(document_id).or_default()] {
                        if exact { entry.1.insert(term.clone()); }
                        else { entry.0.insert(expression.to_owned()); }
                    }
                }
                let counts = coverage.entry(chunk_id).or_default();
                if exact {
                    counts.1 += 1;
                } else {
                    counts.0 += 1;
                }
            }
            for document in documents {
                if suggestions.is_some() && !exact {
                    doc_terms.entry(document).or_default().0.insert(expression.to_owned());
                }
                let counts = document_coverage.entry(document).or_default();
                if exact {
                    counts.1 += 1;
                } else {
                    counts.0 += 1;
                }
            }
        }
    }
    // Stable sort retains exact/BM25/path ordering for equal coverage.
    hits.sort_by_key(|hit| {
        std::cmp::Reverse((
            document_coverage
                .get(&hit.document_id)
                .copied()
                .unwrap_or_default(),
            coverage.get(&hit.chunk_id).copied().unwrap_or_default(),
        ))
    });
    let mut seen = HashSet::new();
    hits.retain(|hit| seen.insert(hit.document_id));
    let total = normalized_terms.len();
    hits.retain(|hit| {
        let matched = document_coverage
            .get(&hit.document_id)
            .copied()
            .unwrap_or_default()
            .0;
        let ratio = matched as f64 / total as f64;
        let keep = options.min_coverage.is_none_or(|minimum| ratio >= minimum);
        if !keep && options.explain {
            rejected.push(serde_json::json!({
                "source_id": hit.source_id, "path": hit.path,
                "matched_words": matched, "query_words": total,
                "coverage": ratio, "min_coverage": options.min_coverage,
                "reason": "below_min_coverage"
            }));
        }
        keep
    });
    if let Some(suggestions) = suggestions {
        for hit in &hits {
            let Some((terms, _)) = doc_terms.get(&hit.document_id) else {
                continue;
            };
            // Environment names and version numbers alone are not a topic.
            if terms.len() < 2
                || !terms
                    .iter()
                    .any(|word| word.chars().any(char::is_alphabetic))
            {
                continue;
            }
            let matched: Vec<_> = terms.iter().map(|term| term.trim_matches('"')).collect();
            suggestions.push(serde_json::json!({
                "source_id":hit.source_id, "path":hit.path, "content_hash":hit.content_hash,
                "title":hit.title,"status":hit.status,"memory_id":hit.memory_id,
                "reason":"shared_topic_terms","normalized_terms":matched
            }));
            if suggestions.len() == 3 {
                break;
            }
        }
    }
    hits.truncate(options.limit);
    if options.explain {
        for (rank, hit) in hits.iter_mut().enumerate() {
            let explanation = hit.explanation.as_mut().expect("lexical diagnostics");
            explanation["mode"] = serde_json::json!("natural");
            if options.min_coverage.is_some() {
                explanation["coverage_filter"] = serde_json::json!({
                "min_coverage": options.min_coverage,
                "query_words": total,
                "matched_words": document_coverage.get(&hit.document_id).copied().unwrap_or_default().0,
                "coverage": document_coverage.get(&hit.document_id).copied().unwrap_or_default().0 as f64 / total as f64
                });
            }
            explanation["evaluated_expression"] = serde_json::json!(expression);
            explanation["normalized_expression"] = serde_json::json!(russian(&expression));
            explanation["returned_rank"] = serde_json::json!(rank + 1);
            explanation["ranking_order"] = serde_json::json!([
                "document_normalized_coverage_desc",
                "document_exact_coverage_desc",
                "chunk_normalized_coverage_desc",
                "chunk_exact_coverage_desc",
                "lexical_rank_before_limit_asc"
            ]);
            explanation["document_coverage"] = serde_json::json!(document_coverage
                .get(&hit.document_id)
                .copied()
                .unwrap_or_default());
            explanation["chunk_coverage"] =
                serde_json::json!(coverage.get(&hit.chunk_id).copied().unwrap_or_default());
            explanation["chunk_matched_terms"] = serde_json::json!(chunk_terms.get(&hit.chunk_id));
            explanation["document_matched_terms"] =
                serde_json::json!(doc_terms.get(&hit.document_id));
            explanation["coverage_format"] = serde_json::json!(["normalized", "exact"]);
            explanation["deduplicated_by_document"] = serde_json::json!(true);
        }
    }
    Ok(hits)
}

impl Store {
    /// Advisory, read-only check. Never decides that two notes have the same meaning.
    pub fn write_preflight(&self, project: &str, topic: &str) -> Result<serde_json::Value> {
        let project_id = self.project_id(project)?;
        ensure!(
            !topic.trim().is_empty() && topic.len() <= 8192,
            "topic must be 1..8192 UTF-8 bytes"
        );
        let query = topic
            .to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|term| {
                !matches!(
                    *term,
                    "" | "dev"
                        | "development"
                        | "test"
                        | "testing"
                        | "qa"
                        | "stage"
                        | "staging"
                        | "preprod"
                        | "prod"
                        | "production"
                        | "uat"
                        | "sandbox"
                        | "прод"
                        | "дев"
                        | "тест"
                        | "среда"
                        | "для"
                        | "на"
                        | "в"
                        | "и"
                        | "the"
                        | "for"
                        | "in"
                )
            })
            .collect::<Vec<_>>()
            .join(" ");
        let options = SearchOptions {
            mode: SearchMode::Natural,
            include_archive: Some(false),
            limit: 3,
            ..Default::default()
        };
        let mut suggestions = Vec::new();
        search_natural(
            &self.connection,
            project_id,
            &query,
            &options,
            &mut Vec::new(),
            Some(&mut suggestions),
        )?;
        Ok(serde_json::json!({"suggestions":suggestions, "advisory":true}))
    }

    /// Exact archived IDs can point to readable successors even under current-only search.
    pub fn search_replacements(
        &self,
        project: &str,
        query: &str,
        options: &SearchOptions,
    ) -> Result<Vec<serde_json::Value>> {
        let project_id = self.project_id(project)?;
        let query = query.trim();
        let id = if options.literal {
            query
        } else {
            query
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(query)
        };
        let mut statement = self.connection.prepare(
            "WITH archived AS (
                 SELECT a.memory_id,a.document_id FROM memories a
                 JOIN documents old ON old.id=a.document_id
                 JOIN project_sources po ON po.source_id=old.source_id AND po.project_id=a.project_id AND po.can_read=1
                 WHERE a.project_id=?1 AND (a.memory_id=?2 OR old.stable_id=?2)
                   AND a.status IN ('superseded','deprecated') AND (?3 IS NULL OR a.kind=?3)
                   AND (?4 IS NULL OR a.status=?4)
             ), successors AS (
                 SELECT a.memory_id,b.document_id FROM archived a
                 JOIN memory_relations r ON r.project_id=?1 AND r.target_memory_id=a.memory_id AND r.kind='supersedes'
                 JOIN memories b ON b.project_id=r.project_id AND b.memory_id=r.memory_id
                 UNION
                 SELECT a.memory_id,l.target_document_id FROM archived a
                 JOIN document_links l ON l.document_id=a.document_id AND l.status='resolved' AND l.kind='markdown'
                 JOIN document_chunks c ON c.document_id=a.document_id AND l.start_line BETWEEN c.start_line AND c.end_line
                 WHERE instr(c.body,'[Merged article](')>0 AND (SELECT count(*) FROM document_links WHERE document_id=a.document_id)=1
             )
             SELECT s.memory_id,b.memory_id,d.source_id,d.relative_path,d.title,d.content_hash,b.status
             FROM successors s JOIN documents d ON d.id=s.document_id
             JOIN project_sources ps ON ps.source_id=d.source_id AND ps.project_id=?1 AND ps.can_read=1
             LEFT JOIN memories b ON b.project_id=?1 AND b.document_id=d.id
             ORDER BY b.memory_id,d.source_id,d.relative_path LIMIT ?5")?;
        let rows = statement.query_map(
            params![
                project_id,
                id,
                enum_string(&options.kind)?,
                enum_string(&options.status)?,
                i64::try_from(options.limit)?
            ],
            |row| {
                Ok(serde_json::json!({
                    "replaces":row.get::<_,String>(0)?, "memory_id":row.get::<_,Option<String>>(1)?,
                    "source_id":row.get::<_,i64>(2)?, "path":row.get::<_,String>(3)?,
                    "title":row.get::<_,String>(4)?, "content_hash":row.get::<_,String>(5)?,
                    "status":row.get::<_,Option<String>>(6)?
                }))
            },
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}
