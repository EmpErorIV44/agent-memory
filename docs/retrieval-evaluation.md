# Synthetic retrieval evaluation

The frozen fictional notes and judgments in `tests/retrieval/en` and
`tests/retrieval/ru` measure retrieval quality independently of the production
knowledge base. Dataset authors choose expected documents before running the
retriever. Do not adjust labels to make the current implementation pass; review
an incorrect label with its rationale and record the reason for a revision.

Build the current CLI, then run:

```sh
cargo build -p agent-memory --locked -j 1
python3 scripts/evaluate-retrieval.py --output /tmp/retrieval-baseline.json
python3 -m unittest discover -s tests -p 'test_evaluate_retrieval.py'
```

`--binary PATH` selects another build. `--fixtures PATH` selects a suite parent
containing `NAME/cases.json` and `NAME/notes/`. Projects are named `bench-NAME`.
Only Markdown under each `notes/` directory enters its source. The runner copies
sources into a temporary directory and registers them read-only in a new temporary
SQLite database using a temporary owner configuration. It does not read or modify
the configured project memory database, call MCP, or synchronize Git.

`--output PATH.json` writes a detailed JSON report and companion Markdown report.
Without it the complete report is printed. SHA256 fingerprints of the binary and
all suite inputs (`cases.json`, suite README, and note files), plus the CLI version,
are captured before evaluation. Root report artifacts are excluded from input hashes. Reports
contain expected labels, ordered document paths, missing expected paths, forbidden
returns, errors, and context omission/truncation/budget diagnostics. Keep local
reports under `/tmp`, or explicitly retain a reviewed baseline as a project artifact.

## Cases and metrics

Each suite's `cases.json` is an array of objects with `id`, `mode` (`search` or
`context`), `query`, `relevant`, `forbidden`, `category`, and `rationale`. Label
paths are relative to that suite's `notes/`. Search cases optionally specify
`kind`, `status`, and `literal`. Context cases optionally specify `max_tokens`
(default 4000). Context queries are task text; search queries retain FTS5 semantics
unless `literal` is true.

Search requests 50 chunks, then deduplicates document paths in first-hit order
before computing recall@5, recall@10, and reciprocal rank. This is document recall
within the returned chunk window, not an exhaustive corpus ranking. Context recall
uses all returned document entries. Both report full recall and judged precision
(number of labeled relevant returned documents divided by all returned documents).
Labels may be incomplete: an unlabeled return can still be useful, so judged
precision is a diagnostic rather than proof of irrelevance. Context excerpts are
not equivalent to full document recall; truncation is reported separately.

A positive search case passes when all labeled relevant documents appear in its
first ten unique documents; a positive context case passes when all appear anywhere
in its returned entries. Any forbidden document fails the case. Empty `relevant`
is a negative case and requires no returned documents; its recall and reciprocal
rank are null, excluded from aggregate means. A missing relevant note is a measured
quality gap, not automatically an implementation bug, especially for paraphrases
outside the documented lexical search contract or tight context budgets.

Exit 0 means measurement completed, including measured quality gaps. Exit 2 means
an invalid fixture, failed CLI invocation, malformed result, or budget diagnostic
failure; case-level errors remain in the report. Every returned path and full-document
hash must match a note in the selected suite, so same-named documents cannot hide
project leakage. Context budget validation checks both the reported estimate and
the independently serialized compact JSON UTF-8 byte length. Optional `--fail-on-miss` returns
1 for quality gaps if there are no operational errors. No retrieval implementation
is changed by this tool.

## Comparing natural queries

Run the same frozen suites with `--search-mode natural` and a separate output
path. Only non-literal search cases use natural mode; explicitly labeled literal
phrase cases retain their phrase contract. Context cases remain unchanged.
The report records `search_mode`; compare input hashes, complete ordered rankings,
judged precision, forbidden returns, recall and operational errors with an FTS run
of the same binary. Do not edit fixtures or labels to improve a score.

## Coverage threshold experiment

```sh
python3 scripts/benchmark-search-coverage.py --output /tmp/agent-memory-coverage
```

This runs unchanged RU/EN labels and the separate `tests/retrieval-noise` corpus
with natural mode at no threshold, 0, 0.5, 0.6 and 1. Each report retains fixture
and binary hashes. Compare recall, ranked paths, judged precision, forbidden
returns and negative violations. The noise corpus includes a common-word false
positive, a partial-match negative and a complete lexical collision that coverage
cannot reject. A successful script exit establishes operational success only.
No automatic production threshold follows from these small synthetic datasets.

Individual runs accept `--search-mode natural --min-coverage 0.6` on
`scripts/evaluate-retrieval.py`. Literal cases and context remain unchanged.

## Comparing all four search modes

Build the optional semantic feature and provide the local model directory and
ONNX Runtime described in the [semantic search setup](semantic-search.md).
The benchmark uses that explicit model and a separate disposable database for
each mode.

```sh
cargo build -p agent-memory --features semantic --release --locked -j 1
python3 scripts/benchmark-search-modes.py --binary target/release/agent-memory \
  --model-dir /path/to/local/model --output /tmp/search-modes.json
```

Use `--modes fts natural` for a lexical-only baseline with no model. For the
four-way comparison, search queries and judgments stay fixed and context cases
are skipped. Literal cases continue to use FTS for every run. The report labels
their effective mode and provides a separate non-literal aggregate.

Use a separate run for the cross-language and exact-identifier fixtures.

```sh
python3 scripts/benchmark-search-modes.py --binary target/release/agent-memory \
  --fixtures tests/retrieval-cross-language \
  --model-dir /path/to/local/model --output /tmp/search-cross-language.json
```

These fixtures include Russian-to-English and English-to-Russian queries,
verbatim file paths, and exact symbols. The report separates these in its
category slices.

The JSON report includes language, category, and language/category slices.
Each reports recall@5/@10, reciprocal rank, forbidden and negative returns,
judged precision, and nDCG@5/@10. nDCG uses binary gains for existing fixtures.
A case can supply an optional `relevance_grades` mapping from relevant file paths
to integer grades 1 through 5, with grade 1 for ungraded relevant paths.
Negative cases do not contribute to ranking means. Keep new grades independent
of search output.

Each search is invoked twice. The report verifies identical document rankings
and shows median and nearest-rank p95 CLI wall time for the first call and
immediate repeat. This includes CLI process startup and model initialization.
The database is reused across cases within a mode, so a first call here means
the first attempt for that query and can already use cached corpus vectors.
Semantic diagnostics report cache hits, misses, and vector writes for both
phases. These measures describe local CLI behaviour with the selected model
and are specific to the hardware and fixture corpus.

The runner checks binary, fixture and local model file identities across the
matrix. A ranking mismatch on repeat or a failed CLI call is an operational
error. An exit status of 0 means the comparison ran successfully. Quality
gaps, including negative returns on the synthetic fixtures, remain visible
in the report.

### Expanded MCP comparison

```sh
python3 scripts/benchmark-search-modes.py --binary target/release/agent-memory \
  --fixtures tests/retrieval-expanded --model-dir /path/to/local/model \
  --transport mcp --min-cases 100 --fts-plain --output /tmp/retrieval-expanded.json
```

The expanded suite uses 112 unique queries over 20 synthetic notes. Each mode
handles all 112 queries with one persistent MCP server and a fresh database.
Each query is repeated once and startup is timed separately. The headline
excludes 20 literal file-path controls. The 92 remaining queries include 80
positive cases and 12 negative cases. With `--fts-plain`, FTS quotes the words
of each query individually, retaining implicit AND. Without it, raw FTS rejected
10 queries with syntax errors involving punctuation.

| Mode | Recall@5 | MRR | nDCG@10 | Negative cases with returns |
| --- | ---: | ---: | ---: | ---: |
| FTS with quoted terms | .412 | .412 | .412 | 0/12 |
| Natural | .812 | .764 | .776 | 11/12 |
| Semantic | 1.000 | .937 | .953 | 12/12 |
| Hybrid | .988 | .931 | .948 | 12/12 |

Both model modes retrieved all 20 cross-language targets in the top five.
Natural found nine. All four modes found all 20 exact-symbol targets and all 20
fixed FTS file-path controls. The adjusted run had no operational errors and
the repeated document rankings matched. These results describe this synthetic
suite and do not establish production relevance or a similarity cutoff.

### CPU and memory with a larger synthetic corpus

An isolated WSL run on an AMD Ryzen 7 7800X3D with eight visible CPUs used the
FP32 E5 ONNX export and ONNX Runtime 1.23.2. There were two indexed chunks per
note. The first query started with an empty vector cache. OS caches were left
as they were. CPU time totals include all process threads. The warm median is
from eight hybrid calls with a populated cache.

| Notes / chunks | First hybrid wall time | First hybrid CPU time | Warm hybrid median / observed p95 | Warm CPU median | Resident RAM after warmup |
| --- | ---: | ---: | ---: | ---: | ---: |
| 100 / 200 | 3.19 s | 18.09 CPU-s | 25.7 / 27.1 ms | 135 ms | 1,202 MiB |
| 500 / 1,000 | 14.47 s | 76.20 CPU-s | 126.8 / 135.6 ms | 240 ms | 1,216 MiB |

Model-enabled MCP startup took 2.56–2.82 s and reached a 1,445 MiB peak RSS.
The FTS-only process used approximately 16–20 MiB resident RAM and returned
warm queries in 4.4 ms and 15.1 ms median on the two corpora respectively.

### No-answer test with E5 and a cross-encoder

The calibration split uses 92 non-literal cases from the expanded suite.
The independent `tests/retrieval-no-answer` split has 40 positive queries
and 40 same-topic queries whose requested fact is absent from the corpus.
Both methods score the same E5 shortlist, up to 10 chunks per query. The
held-out projects have five chunks each. A positive passes when every
judged relevant document is in the first five unique returned paths.
Any returned path on a negative counts as a false accept.

`scripts/benchmark-relevance-gate.py collect` records E5 scores and
candidate text. Its `compare` command selects each threshold on calibration
by minimizing false accepts while retaining at least 95% of each scorer's
ungated positive and cross-language successes. The second-stage scores
were produced locally with FastEmbed 5.8.1, ONNX Runtime 1.23.2, and
`cross-encoder/mmarco-mMiniLMv2-L12-H384-v1`, the quantized AVX2 export
(SHA-256 `6c2513767fb63d008a4377bef7a7a3555433d9436342bb53e35a3a72ffc52d4b`).
The cross-encoder sees the query and chunk text and returns a raw logit.

| Method | Calibration positive successes | Calibration false accepts | Held-out positive successes | Held-out false accepts |
| --- | ---: | ---: | ---: | ---: |
| E5 without threshold | 80/80 | 12/12 | 40/40 | 40/40 |
| E5 with threshold .79120 | 79/80 | 7/12 | 40/40 | 36/40 |
| E5 shortlist, cross-encoder with threshold −6.86329 | 79/80 | 2/12 | 40/40 | 40/40 |

All three recovered 10/10 held-out cross-language targets. Even a threshold
fitted retrospectively on the held-out set would leave 30 of the 40 negatives
with a result for this cross-encoder while retaining 38 of 40 positive cases.
That diagnostic uses the held-out labels and cannot estimate transfer.

On Ryzen 7 7800X3D in WSL, the standalone second stage used about 129 MiB of
model/tokenizer files and 673 MiB peak process RSS. With the model loaded,
scoring 10 pairs had about 38 ms median and 43 ms p95 wall latency and
300 ms median CPU time summed over threads. Scoring five pairs took about
17 ms median and 20 ms p95. These are second-stage measurements, separate from
the E5 process. Production integration was outside this experiment.

### Checking for an answer-bearing quote

`scripts/benchmark-answerability.py` sends the question and the same E5
shortlist to a loopback chat endpoint. The prompt asks for one verbatim
quote that answers the question, or explicit abstention. The harness
validates the returned candidate index and checks that the quote occurs
exactly in that passage. It keeps relevance labels out of the prompt.

```sh
python3 scripts/benchmark-answerability.py \
  --candidates /tmp/e5-candidates-holdout.json --model qwen25-15b-q4 \
  --endpoint http://127.0.0.1:18137/v1/chat/completions \
  --output /tmp/answerability-holdout.json
```

The test used Qwen2.5-1.5B-Instruct Q4_K_M with llama.cpp b12930, a 4096-token
context, CPU-only decoding and temperature zero. Model SHA-256:
`6a1a2eb6d15622bf3c96857206351ba97e1af16c30d7a74ee38970e434e9407e`.

On the 80 independent queries, the answerability check returned a valid quote
from the judged document for 28/40 positive queries, including 9/10
cross-language queries. It returned quotes for 17/40 negative queries.
There were three invalid quotes and no operational errors. The fixed E5
threshold found 40/40 positive targets in the top five and returned candidates
for 36/40 negative queries. An exact quote from a judged note still requires
checking that it supports the answer. For example, a quote about masking search
previews did not answer whether CSV exports use the same rule.

The same untuned prompt was also run on the 92 previously used calibration
queries. It cited a judged document for 25/80 positives and returned a quote
on 1/12 negatives. The E5 threshold scored 79/80 and 7/12 respectively.
Together the two runs covered 172 queries without an operational error.

The local verifier alone reached 2.85 GiB peak RSS during the held-out run
and 5.39 GiB by the end of the subsequent run. With up to five candidates,
held-out latency was 1.47 s median and 2.58 s p95 per question. With up to ten
candidates on the second split, it was 2.53 s median and 3.43 s p95. The separate
model lost too many positive targets to be a mandatory retrieval filter.

### Observed comparison

On 2026-12-03, both matrices ran in Ubuntu WSL with an optimized local build,
multilingual E5-small, and ONNX Runtime CPU 1.23.2. All 23 frozen cases and
all 8 cross-language and identifier cases completed in every mode. The
frozen comparison below excludes the four literal FTS controls.

| Mode | Recall@5 | MRR | nDCG@10 | Negative cases with results | Repeat CLI p95 |
| --- | ---: | ---: | ---: | ---: | ---: |
| FTS | 0.722 | 0.722 | 0.722 | 0 | 5.4 ms |
| Natural | 0.944 | 0.907 | 0.917 | 0 | 6.8 ms |
| Semantic | 1.000 | 0.972 | 0.979 | 1 | 2.93 s |
| Hybrid | 1.000 | 0.956 | 0.966 | 1 | 2.35 s |

Semantic and hybrid each retrieved every labeled document in all four
cross-language cases. Natural did so in one English-to-Russian case. FTS
and natural found every labeled document for both exact symbols, as did
semantic and hybrid. Both literal file-path controls passed in every mode.

In the frozen run, each vector mode wrote 36 embeddings across first
attempts. Immediate repeats reported 284 cache hits and zero misses or
writes per mode. These CLI timings include loading the model in every
process. A persistent MCP process loads it at startup, so its latency
requires a separate measurement.
