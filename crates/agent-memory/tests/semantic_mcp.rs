use anyhow::{Context, Result};
use memory_sqlite::Store;
use rmcp::{
    model::{CallToolRequestParams, CallToolResult},
    transport::TokioChildProcess,
    Peer, RoleClient, ServiceExt,
};
use serde_json::{json, Value};
use std::fs;

async fn call(client: &Peer<RoleClient>, args: Value) -> Result<CallToolResult> {
    Ok(client
        .call_tool(
            CallToolRequestParams::new("memory_search")
                .with_arguments(args.as_object().context("object arguments")?.clone()),
        )
        .await?)
}

#[tokio::test]
async fn default_search_retains_fts_constraints_without_any_embedding_provider() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let notes = temp.path().join("notes");
    let private = temp.path().join("private");
    fs::create_dir(&notes)?;
    fs::create_dir(&private)?;
    fs::write(notes.join("allowed.md"),"---\nmemory:\n  id: allowed\n  project: demo\n  kind: decision\n  status: accepted\n  summary: Authentication rules\n---\n# OAuth2\nUse access token credentials. Заметками управляют агенты.\n")?;
    fs::write(
        notes.join("excluded.md"),
        "# Other\nUse access extra token credentials forbidden.\n",
    )?;
    fs::write(notes.join("shared.md"),"---\nmemory:\n  id: foreign\n  project: other\n  kind: fact\n  status: accepted\n  summary: foreignsummarysentinel\n---\n# Shared\nA readable shared document.\n")?;
    fs::write(private.join("secret.md"), "# Secret\nprivatesourcemarker\n")?;
    let db = temp.path().join("memory.sqlite");
    let store = Store::open(&db)?;
    store.create_project("demo")?;
    store.create_project("other")?;
    store.register_source("demo", &notes, false)?;
    store.register_source("other", &notes, false)?;
    store.register_source("other", &private, false)?;
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_agent-memory"));
    command
        .env("XDG_DATA_HOME", temp.path().join("xdg-data"))
        .arg("--database")
        .arg(&db)
        .args(["mcp", "--project", "demo"]);
    let client = ().serve(TokioChildProcess::new(command)?).await?;
    for query in [
        "credentials NOT forbidden",
        "\"access token\"",
        "heading:OAuth2",
        "заметка",
    ] {
        let result = call(&client, json!({"project":"demo","query":query})).await?;
        assert_ne!(result.is_error, Some(true), "{query}: {result:?}");
        let content = result.structured_content.context("search results")?;
        let hits = content["hits"].as_array().context("hits")?;
        assert_eq!(hits.len(), 1, "{query}: {content}");
        assert_eq!(hits[0]["path"], "allowed.md");
        assert!(hits[0]["content_hash"]
            .as_str()
            .is_some_and(|h| h.len() == 64));
    }
    for query in ["foreignsummarysentinel", "privatesourcemarker"] {
        let result = call(&client, json!({"project":"demo","query":query})).await?;
        assert!(
            result.structured_content.context("isolated search")?["hits"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    let filtered = call(
        &client,
        json!({"project":"demo","query":"credentials","kind":"decision","status":"accepted"}),
    )
    .await?;
    assert_eq!(
        filtered.structured_content.unwrap()["hits"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let excluded = call(
        &client,
        json!({"project":"demo","query":"credentials","status":"deprecated"}),
    )
    .await?;
    assert!(excluded.structured_content.unwrap()["hits"]
        .as_array()
        .unwrap()
        .is_empty());
    let malformed = call(&client, json!({"project":"demo","query":"\""})).await?;
    assert_eq!(malformed.is_error, Some(true));
    for mode in ["semantic", "hybrid"] {
        let request = json!({"project":"demo","query":"credentials","mode":mode});
        let unavailable = call(&client, request.clone()).await?;
        assert_eq!(unavailable.is_error, Some(true));
        assert!(serde_json::to_string(&unavailable)?.contains("--semantic-model-dir"));
        let mut unauthorized_model = request;
        unauthorized_model["model_dir"] = json!("/client-selected-model");
        assert_eq!(
            call(&client, unauthorized_model).await?.is_error,
            Some(true)
        );
    }
    let denied = call(
        &client,
        json!({"project":"other","query":"privatesourcemarker"}),
    )
    .await?;
    assert_eq!(denied.is_error, Some(true));
    assert!(!notes.join(".agent-memory-history").exists());
    client.cancel().await?;
    Ok(())
}

#[cfg(feature = "semantic")]
#[tokio::test]
#[ignore = "requires a local E5 model and ONNX Runtime"]
async fn local_e5_hybrid_shares_project_cache_and_invalidates_edited_inputs() -> Result<()> {
    let model_dir = std::env::var_os("AGENT_MEMORY_TEST_E5_MODEL_DIR")
        .context("set AGENT_MEMORY_TEST_E5_MODEL_DIR to the local E5-small model directory")?;
    let temp = tempfile::tempdir()?;
    let notes = temp.path().join("notes");
    let private = temp.path().join("private");
    fs::create_dir(&notes)?;
    fs::create_dir(&private)?;
    fs::write(
        notes.join("allowed.md"),
        "# Index recovery\nRebuild SQLite using the Markdown source files.\n",
    )?;
    fs::write(
        private.join("secret.md"),
        "# Secret\nPrivate source files.\n",
    )?;
    let db = temp.path().join("memory.sqlite");
    let mut store = Store::open(&db)?;
    store.create_project("demo")?;
    store.create_project("other")?;
    store.register_source("demo", &notes, false)?;
    store.register_source("other", &private, false)?;
    store.index("other")?;

    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_agent-memory"));
    command
        .arg("--database")
        .arg(&db)
        .args(["mcp", "--project", "demo", "--semantic-model-dir"])
        .arg(model_dir);
    let client = ().serve(TokioChildProcess::new(command)?).await?;
    let search = |mode| {
        json!({
            "project":"demo", "mode":mode, "query":"как восстановить индекс из заметок",
            "explain":true
        })
    };
    let first = call(&client, search("semantic")).await?;
    assert_ne!(first.is_error, Some(true), "{first:?}");
    let first = first.structured_content.context("semantic response")?;
    assert_eq!(first["semantic"]["cache_hits"], 0);
    assert_eq!(first["semantic"]["cache_misses"], 1);
    assert_eq!(first["semantic"]["cached_vectors_written"], 1);
    assert_eq!(first["hits"][0]["path"], "allowed.md");
    assert_eq!(first["hits"].as_array().context("semantic hits")?.len(), 1);
    assert!(first["hits"][0]["explanation"]["cosine_similarity"].is_number());

    let warm = call(&client, search("hybrid")).await?;
    assert_ne!(warm.is_error, Some(true), "{warm:?}");
    let warm = warm.structured_content.context("hybrid response")?;
    assert_eq!(warm["semantic"]["cache_hits"], 1);
    assert_eq!(warm["semantic"]["cache_misses"], 0);
    assert_eq!(warm["hits"][0]["path"], "allowed.md");
    assert_eq!(
        warm["hits"][0]["content_hash"],
        first["hits"][0]["content_hash"]
    );
    assert!(warm["hits"][0]["explanation"]["rrf_score"].is_number());

    fs::write(
        notes.join("allowed.md"),
        "# Index recovery\nRebuild SQLite and verify its data with Markdown.\n",
    )?;
    let edited = call(&client, search("semantic")).await?;
    assert_ne!(edited.is_error, Some(true), "{edited:?}");
    let edited = edited
        .structured_content
        .context("edited semantic response")?;
    assert_eq!(edited["semantic"]["cache_misses"], 1);
    assert_eq!(edited["semantic"]["cached_vectors_written"], 1);
    assert_ne!(
        edited["hits"][0]["content_hash"],
        first["hits"][0]["content_hash"]
    );
    client.cancel().await?;
    Ok(())
}
