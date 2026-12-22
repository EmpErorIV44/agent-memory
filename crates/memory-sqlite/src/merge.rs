//! Author-resolved consolidation. The underlying batch owns publication and recovery.
use crate::{
    links::resolve,
    rename::{encode, relative},
    BatchEdit, Store,
};
use anyhow::{ensure, Context, Result};
use memory_core::{content_hash, parse_metadata, MemoryStatus};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

impl Store {
    pub fn merge(
        &mut self,
        project: &str,
        source_id: i64,
        target: &str,
        sources: &[String],
        content: &str,
        expected_plan_hash: Option<&str>,
    ) -> Result<Value> {
        let selected: BTreeSet<_> = sources.iter().map(String::as_str).collect();
        ensure!(
            (1..50).contains(&sources.len())
                && selected.len() == sources.len()
                && !selected.contains(target),
            "select 1..49 distinct source paths other than the target"
        );
        ensure!(
            !content.trim().is_empty() && content.len() <= 1024 * 1024,
            "provide the author-resolved final Markdown (up to 1 MiB)"
        );
        let source = self
            .sources(project)?
            .into_iter()
            .find(|s| s.source_id == source_id)
            .context("source unavailable")?;
        self.index(project)?;
        let docs = self.link_documents(source_id)?;
        let destination = docs
            .iter()
            .find(|d| d.path == target)
            .context("merge target must already exist")?;
        let retiring: BTreeSet<_> = docs
            .iter()
            .filter(|d| selected.contains(d.path.as_str()))
            .map(|d| d.document_id)
            .collect();
        ensure!(retiring.len() == selected.len(), "merge source not found");
        // Only these documents can have an inbound edge to an input. Avoid
        // opening and parsing the entire archive a second time after indexing.
        let mut affected = retiring.clone();
        affected.insert(destination.document_id);
        for path in &selected {
            let links = self
                .document_links(project, source_id, path)?
                .context("merge source links unavailable")?;
            affected.extend(
                links
                    .incoming
                    .into_iter()
                    .map(|link| link.source.document_id),
            );
        }
        ensure!(
            affected.len() <= 50,
            "merge exceeds the 50-edit batch limit"
        );
        let final_meta = parse_metadata(content)?;
        ensure!(
            !final_meta.memory.as_ref().is_some_and(|m| matches!(
                m.status,
                MemoryStatus::Superseded | MemoryStatus::Deprecated
            )),
            "merge target cannot be archived"
        );
        let mut edits = vec![];
        let mut original = BTreeMap::new();
        let mut redirects = vec![];
        let mut ids = BTreeSet::new();
        for doc in docs
            .iter()
            .filter(|doc| affected.contains(&doc.document_id))
        {
            let before = memory_core::read_markdown(Path::new(&source.root_path), &doc.path)?;
            ensure!(
                content_hash(before.as_bytes()) == doc.content_hash,
                "document changed during merge preview"
            );
            let is_target = doc.document_id == destination.document_id;
            let retire = retiring.contains(&doc.document_id);
            if is_target || retire {
                let meta = parse_metadata(&before)?;
                if is_target {
                    ensure!(
                        meta.stable_id == final_meta.stable_id
                            && meta.memory.as_ref().map(|m| &m.id)
                                == final_meta.memory.as_ref().map(|m| &m.id),
                        "preserve target document and Memory IDs"
                    );
                }
                if let Some(m) = meta.memory {
                    ids.insert(m.id);
                }
            }
            let after = if retire {
                memory_core::merge_redirect(&before, &encode(&relative(&doc.path, target)))?
            } else {
                let input = if is_target { content } else { &before };
                let bound = self
                    .document_links(project, source_id, &doc.path)?
                    .context("document links unavailable")?
                    .outgoing;
                let resolve_id = |raw: &str, kind: &str| {
                    resolve(doc, raw, kind, &docs).0.or_else(|| {
                        if is_target {
                            return None;
                        }
                        bound
                            .iter()
                            .find(|l| l.target == raw && l.kind == kind)?
                            .target_document
                            .as_ref()
                            .map(|d| d.document_id)
                    })
                };
                let rewritten = memory_core::rewrite_links(input, |raw, kind| {
                    let id = resolve_id(raw, kind)?;
                    if !retiring.contains(&id) {
                        return None;
                    }
                    let mut new = encode(&if kind == "wiki" {
                        target.to_owned()
                    } else {
                        relative(&doc.path, target)
                    });
                    if let Some((_, fragment)) = raw.split_once('#') {
                        new.push('#');
                        new.push_str(fragment);
                    }
                    redirects.push(json!({
                        "path": doc.path, "from": raw, "to": new, "kind": kind
                    }));
                    Some(new)
                });
                for link in memory_core::extract_links(&rewritten) {
                    let id = resolve_id(&link.target, &link.kind);
                    ensure!(
                        !id.is_some_and(|id| retiring.contains(&id)),
                        "unrepaired link in {}",
                        doc.path
                    );
                    if is_target {
                        ensure!(
                            id.is_some(),
                            "missing or ambiguous link in merged text: {}",
                            link.target
                        );
                    }
                }
                rewritten
            };
            if is_target || retire || after != before {
                original.insert(&doc.path, before);
                edits.push(BatchEdit {
                    path: doc.path.clone(),
                    content: after,
                    expected_hash: Some(doc.content_hash.clone()),
                });
            }
        }
        let mut relations = vec![];
        for record in self.list_memories(project)? {
            for relation in record.memory.relations {
                if ids.contains(&record.memory.id) || ids.contains(&relation.target) {
                    relations.push(json!({
                        "from": record.memory.id, "relation": relation,
                        "path": record.path, "source_id": record.source_id
                    }));
                }
            }
        }
        let mut batch = self.batch_preview(project, source_id, edits)?;
        // A partial operation must never retire an input before the new text is durable.
        batch.edits.sort_by_key(|e| {
            if e.path == target {
                0
            } else if selected.contains(e.path.as_str()) {
                2
            } else {
                1
            }
        });
        let mut plan = json!({
            "project": project,
            "source_id": source_id,
            "target": target,
            "redirect_stubs": selected,
            "before": original,
            "edits": batch.edits,
            "redirects": redirects,
            "relations_before": relations,
            "target_memory_after": final_meta.memory,
            "warning": concat!(
                "Review all evidence and contradictions. Sources become redirects ",
                "(structured notes: superseded). Semantic references to their IDs are retained. ",
                "Heading fragments are not validated. Resume partial results with memory_batch_write_resume."
            )
        });
        let hash = content_hash(&serde_json::to_vec(&plan)?);
        if let Some(expected) = expected_plan_hash {
            ensure!(
                hash == expected,
                "merge plan changed; review a fresh preview"
            );
            return Ok(serde_json::to_value(self.publish_merge(batch)?)?);
        }
        plan["plan_hash"] = json!(hash);
        Ok(plan)
    }
}
