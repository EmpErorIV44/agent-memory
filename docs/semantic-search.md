# Local semantic search

Agent Memory can rank readable Markdown chunks with multilingual E5-small.
`semantic` ranks by cosine similarity. `hybrid` combines the natural-search
and semantic rankings using reciprocal rank fusion (k = 60). FTS remains the
default in CLI and MCP.

## Setup

Install the default model bundle on Linux x86-64 with glibc (including WSL) or
macOS Arm64 13.0 and newer. The installer uses `curl` to download about 505 MB
from the E5 and ONNX Runtime publishers.

```sh
agent-memory model install e5-small
agent-memory model status e5-small --probe
```

The files are written to
`${XDG_DATA_HOME:-$HOME/.local/share}/agent-memory/models/e5-small`.
The installer checks pinned SHA-256 hashes and publishes the complete bundle
with one directory rename. Running install again verifies and reuses an
existing valid bundle without a download. `model status` verifies the local
files and reports whether the platform and binary support the feature. Add
`--probe` to run a local test inference. Status runs offline.

The Linux x86-64 and macOS Arm64 release binaries include the optional feature.
Build from source with the semantic feature enabled.

```sh
cargo build --locked --release -p agent-memory --features semantic
```

### Manual setup

For an existing model directory, pass `--model-dir` to CLI or
`--semantic-model-dir` to MCP. An explicit `ORT_DYLIB_PATH` overrides the
installed ONNX Runtime.

Install a CPU build of [ONNX Runtime](https://onnxruntime.ai/) for your operating
system and architecture. The backend requires version 1.23 or a compatible
newer runtime. Set `ORT_DYLIB_PATH` to the absolute path of its shared library:

```sh
export ORT_DYLIB_PATH=/opt/onnxruntime/lib/libonnxruntime.so.1.23.2
```

On Linux x86-64 the [official CPU wheel](https://pypi.org/project/onnxruntime/1.23.2/#files)
also contains the library in `onnxruntime/capi/`. Extract the shared libraries
into a local directory and set `ORT_DYLIB_PATH` to the versioned runtime library.

Save these files from the
[multilingual-e5-small ONNX export](https://huggingface.co/intfloat/multilingual-e5-small/tree/614241f622f53c4eeff9890bdc4f31cfecc418b3/onnx)
in one directory on the machine running Agent Memory:

- `model.onnx`
- `tokenizer.json`
- `config.json`
- `special_tokens_map.json`
- `tokenizer_config.json`

Use the model graph with weights embedded in `model.onnx` and keep all files at
one model revision. The feature uses CPU inference with mean pooling, 512-token
truncation, and the E5 `query: ` and `passage: ` prefixes. FastEmbed is built
without Hugging Face Hub access. Agent Memory loads the local files when
semantic search is explicitly configured and does inference on the same
machine. Standard builds and lexical search require no model or ONNX Runtime.

## CLI and MCP

```sh
agent-memory --database /path/to/index.sqlite search --project demo \
  --mode semantic --limit 10 --json --explain \
  'как восстановить индекс из заметок'

agent-memory --database /path/to/index.sqlite search --project demo \
  --mode hybrid --limit 10 --json \
  'как восстановить индекс из заметок'

agent-memory --database /path/to/index.sqlite mcp --project demo
```

Search and context resolve the installed model only when explicitly called in a
semantic or hybrid mode. MCP initializes it on the first such request. When
using a custom runtime, pass `ORT_DYLIB_PATH` to the server process. An enabled
client can call `memory_search` with:

```json
{"project":"demo","mode":"hybrid","query":"как восстановить индекс из заметок","limit":10,"explain":true}
```

Both modes return source paths, line ranges, chunk IDs and full-document
hashes. They accept existing project, kind and status filters. `literal` and
`min_coverage` apply to FTS and natural search respectively. With `explain`,
semantic hits include cosine similarity, and hybrid hits include the score and
both input ranks where present. The ranks describe retrieval order.

To run the optional MCP smoke test with those same local artifacts:

```sh
AGENT_MEMORY_TEST_E5_MODEL_DIR=/path/to/e5-small \
  cargo test --locked -p agent-memory --features semantic --test semantic_mcp \
  -- --ignored
```

## Local vector cache

The first query embeds the currently visible matching chunks. Subsequent queries
reuse embeddings for the same project, model artifacts and indexed input.
The top-level `semantic` JSON object reports `model_key`, `cache_hits`,
`cache_misses` and `cached_vectors_written` for the request. Changing model
or tokenizer artifact bytes changes the key. A note edit invalidates affected
inputs as the index refreshes. Semantic and hybrid modes share the cache.
Recreating the SQLite index produces a cold cache. Its vectors are derived data
and can be regenerated from the authorized Markdown sources and model files.
