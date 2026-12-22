use anyhow::Result;
use memory_sqlite::{SearchHit, SearchOptions, Store};
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone)]
pub(crate) struct ConfiguredSemantic {
    model_dir: Option<PathBuf>,
    instance: Arc<Mutex<Option<SemanticProvider>>>,
}

impl ConfiguredSemantic {
    pub(crate) fn new(model_dir: Option<PathBuf>) -> Self {
        Self {
            model_dir,
            instance: Arc::new(Mutex::new(None)),
        }
    }

    pub(crate) fn get(&self) -> Result<SemanticProvider> {
        let mut instance = self
            .instance
            .lock()
            .map_err(|_| anyhow::anyhow!("local E5 initialization is unavailable"))?;
        if let Some(instance) = instance.as_ref() {
            return Ok(instance.clone());
        }
        let model = SemanticProvider::load(self.model_dir.as_deref())?;
        *instance = Some(model.clone());
        Ok(model)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SemanticMode {
    Semantic,
    Hybrid,
}

#[derive(Serialize)]
pub(crate) struct SemanticSearch {
    pub(crate) hits: Vec<SearchHit>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    replacements: Vec<serde_json::Value>,
    semantic: CacheReport,
}

#[derive(Serialize)]
struct CacheReport {
    model_key: String,
    cache_hits: usize,
    cache_misses: usize,
    cached_vectors_written: usize,
}

#[derive(Clone)]
pub(crate) struct SemanticProvider {
    #[cfg(feature = "semantic")]
    session: Arc<Mutex<fastembed::TextEmbedding>>,
    #[cfg(feature = "semantic")]
    model_key: String,
}

#[cfg(not(feature = "semantic"))]
impl SemanticProvider {
    pub(crate) fn load(_model_dir: Option<&Path>) -> Result<Self> {
        anyhow::bail!("local semantic search requires a binary built with --features semantic; then run model install e5-small or configure --model-dir / --semantic-model-dir")
    }

    pub(crate) fn probe(&self) -> Result<usize> {
        anyhow::bail!("local semantic search requires a binary built with --features semantic")
    }

    pub(crate) fn search(
        &self,
        _store: &mut Store,
        _project: &str,
        _query: &str,
        _options: &SearchOptions,
        _mode: SemanticMode,
        _limit: usize,
    ) -> Result<SemanticSearch> {
        anyhow::bail!("local semantic search requires a binary built with --features semantic")
    }
}

#[cfg(feature = "semantic")]
impl SemanticProvider {
    pub(crate) fn load(model_dir: Option<&Path>) -> Result<Self> {
        use anyhow::{ensure, Context};
        use fastembed::UserDefinedEmbeddingModel;
        use fastembed::{InitOptionsUserDefined, Pooling, TextEmbedding, TokenizerFiles};
        let installed = model_dir
            .is_none()
            .then(crate::model_install::require_installed)
            .transpose()?;
        let model_dir = model_dir
            .or_else(|| installed.as_ref().map(|status| status.path.as_path()))
            .context("missing local E5 model directory")?;
        let runtime = match std::env::var_os("ORT_DYLIB_PATH") {
            Some(runtime) => PathBuf::from(runtime),
            None => match installed
                .as_ref()
                .and_then(|status| status.runtime_path.clone())
            {
                Some(runtime) => runtime,
                None => crate::model_install::installed_runtime()?,
            },
        };
        ensure!(runtime.is_absolute(), "ORT_DYLIB_PATH must be absolute");
        ort::init_from(&runtime)
            .map_err(|error| anyhow::anyhow!("load ONNX Runtime: {error}"))?
            .commit();

        let mut artifact_hashes = Vec::new();
        let mut read = |name: &str| -> Result<Vec<u8>> {
            let path = model_dir.join(name);
            let body = std::fs::read(&path)
                .with_context(|| format!("read local E5 artifact {}", path.display()))?;
            artifact_hashes.push(memory_core::content_hash(&body));
            Ok(body)
        };
        let tokenizer = TokenizerFiles {
            tokenizer_file: read("tokenizer.json")?,
            config_file: read("config.json")?,
            special_tokens_map_file: read("special_tokens_map.json")?,
            tokenizer_config_file: read("tokenizer_config.json")?,
        };
        let graph = read("model.onnx")?;
        let artifacts = memory_core::content_hash(artifact_hashes.join(":").as_bytes());
        let session = TextEmbedding::try_new_from_user_defined(
            UserDefinedEmbeddingModel::new(graph, tokenizer).with_pooling(Pooling::Mean),
            InitOptionsUserDefined::new().with_max_length(512),
        )
        .context("initialize local multilingual E5-small ONNX model")?;
        Ok(Self {
            session: Arc::new(Mutex::new(session)),
            model_key: format!("multilingual-e5-small:fastembed-5.8.1:mean:512:v1:{artifacts}"),
        })
    }

    pub(crate) fn probe(&self) -> Result<usize> {
        Ok(self.embed(&["query: E5 model status".to_owned()])?[0].len())
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        use anyhow::{ensure, Context};

        let mut session = self.session.lock().map_err(|_| {
            anyhow::anyhow!("local E5 session is unavailable after an inference error")
        })?;
        let vectors = session
            .embed(texts, Some(32))
            .context("embed text with the local multilingual E5-small model")?;
        ensure!(
            vectors.len() == texts.len() && vectors.iter().all(|vector| vector.len() == 384),
            "multilingual E5-small must return one 384-dimensional vector per input"
        );
        Ok(vectors)
    }

    pub(crate) fn search(
        &self,
        store: &mut Store,
        project: &str,
        query: &str,
        options: &SearchOptions,
        mode: SemanticMode,
        limit: usize,
    ) -> Result<SemanticSearch> {
        use anyhow::ensure;
        use memory_sqlite::{reciprocal_rank_fusion_with_grouping, SearchMode};
        use serde_json::json;

        ensure!(!query.trim().is_empty(), "query must not be empty");
        ensure!((1..=50).contains(&limit), "limit must be within 1..50");
        ensure!(!options.literal, "literal is only supported by FTS search");
        ensure!(
            options.min_coverage.is_none(),
            "min_coverage is only supported by natural search"
        );
        let query_vector = self.embed(&[format!("query: {query}")])?.remove(0);
        let mut report = CacheReport {
            model_key: self.model_key.clone(),
            cache_hits: 0,
            cache_misses: 0,
            cached_vectors_written: 0,
        };
        for batch in store.semantic_candidates(project, options)?.chunks(32) {
            let mut missing = Vec::new();
            for candidate in batch {
                if store
                    .semantic_cached(project, &self.model_key, candidate)?
                    .is_some()
                {
                    report.cache_hits += 1;
                } else {
                    missing.push(candidate);
                }
            }
            report.cache_misses += missing.len();
            if missing.is_empty() {
                continue;
            }
            let inputs: Vec<_> = missing
                .iter()
                .map(|candidate| format!("passage: {}", candidate.input))
                .collect();
            for (candidate, vector) in missing.into_iter().zip(self.embed(&inputs)?) {
                if store.semantic_cache(project, &self.model_key, candidate, &vector)? {
                    report.cached_vectors_written += 1;
                }
            }
        }
        let semantic = store.semantic_search(project, &self.model_key, &query_vector, options)?;
        let hits = match mode {
            SemanticMode::Semantic => semantic
                .into_iter()
                .take(limit)
                .map(|mut entry| {
                    if options.explain {
                        entry.hit.explanation = Some(json!({
                            "mode": "semantic",
                            "cosine_similarity": entry.similarity,
                        }));
                    }
                    entry.hit
                })
                .collect(),
            SemanticMode::Hybrid => {
                let lexical_options = SearchOptions {
                    limit: 50,
                    mode: SearchMode::Natural,
                    ..options.clone()
                };
                let lexical = store.search_filtered(project, query, &lexical_options)?;
                reciprocal_rank_fusion_with_grouping(lexical, semantic, options.group_by_document)
                    .into_iter()
                    .take(limit)
                    .map(|mut entry| {
                        if options.explain {
                            entry.hit.explanation = Some(json!({
                                "mode": "hybrid",
                                "rrf_score": entry.score,
                                "lexical_rank": entry.lexical_rank,
                                "semantic_rank": entry.semantic_rank,
                                "lexical": entry.hit.explanation.take(),
                            }));
                        }
                        entry.hit
                    })
                    .collect()
            }
        };
        Ok(SemanticSearch {
            hits,
            replacements: store.search_replacements(project, query, options)?,
            semantic: report,
        })
    }
}
