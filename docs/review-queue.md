# Stale knowledge review queue

## Manual document reviews

Flag any indexed Markdown document in a writable project source, including notes
without a structured `memory` block. Use its source ID and source-relative path.

```sh
agent-memory review mark --project demo --source-id 1 --path decisions/architecture.md \
  --reason 'Check the IPC section against the implementation'
agent-memory review list --project demo
agent-memory review resolve --project demo --review-id 1 --outcome updated \
  --expected-hash "$reviewed_sha256" --result 'Documented the implemented Unix socket'
agent-memory review list --project demo --include-resolved
```

MCP offers `memory_review_mark`, `memory_review_list`, and
`memory_review_resolve` with the corresponding snake_case parameters. Marking and
resolving require `--allow-write` and write access to the original source. Lists
require read access. Reasons and results accept 1–2048 UTF-8 bytes after trimming.
Each document can have one open review per project.

Choose `updated` after changing the original document, `confirmed` after verifying
the existing document, or `replaced` with a readable, different replacement.
Pass the replacement as `replacement: {"source_id":1,"path":"new.md"}` in MCP or
as `--replacement-source-id 1 --replacement-path new.md` in CLI. The record
captures the marked and resolved content hashes and preserves the review result.
Markdown edits use the existing write workflow.

Supply the full-document SHA-256 of the version you actually checked as
`expected_hash` in MCP or `--expected-hash` in CLI. For `replaced`, use the hash
of the replacement. If the content changed, reread it and decide whether to
close the review against the new version. Retrying an identical successful
request returns the recorded result for that version.

Bootstrap and task context show warnings for selected notes with open manual
reviews or changed or missing local Git evidence. Closing a manual review removes
its warning. Git warnings reflect current evidence and can persist after closing
a manual review. The existing byte limits still apply to both responses.

If a previously reviewed document changes, selected context entries show
`changed_after_review` with the review ID, outcome and resolution time. For
`replaced` this applies to the replacement document. The warning is advisory
and can be followed up with a new manual review.

Manual reviews use SQLite schema v11. They persist across sessions using the same
database and stay local to that database. Markdown sync and a portable restore
do not transfer them. Manual flags identify documents by source and path.

## Git evidence reviews

The review queue collects active Memory records whose local Git Evidence has
changed or disappeared. It is derived on demand from readable Markdown and
current working-tree bytes. It does not declare a claim false, change knowledge
status, or persist a separate queue.

## CLI and MCP

Configure project-scoped evidence repositories as described in
[Git Evidence](git-evidence.md), then run:

```sh
agent-memory --database memory.sqlite review-queue --project demo \
  --evidence-repository demo:code=/absolute/path/to/code
```

Add `--include-unknown` to also include records whose Git references could not be
checked. For MCP, launch the server with the same owner-controlled mappings:

```sh
agent-memory --database memory.sqlite mcp --project demo \
  --evidence-repository demo:code=/absolute/path/to/code
```

Call `memory_review_queue` with `{"project":"demo"}` or
`{"project":"demo","include_unknown":true}`. Writes do not need to be enabled.
Both interfaces refresh the project index before deriving the report.

## Selection and response

Only readable Memory records belonging to the requested project are considered.
`deprecated` and `superseded` records are excluded; `planned`, `implemented`, and
`accepted` records are eligible. Ordinary Markdown without a structured `memory`
block does not enter the queue.

Evidence qualifies for queue selection only when its kind is `file` or `commit`
and its reference starts with `git:`. Legacy file paths, manual decisions, test
commands, and URLs do not cause unknown entries. Supported references and their
security checks follow the [Git Evidence contract](git-evidence.md).

The report contains:

- `project`, `local_only: true`, and `include_unknown`.
- `scanned_count`: all eligible readable Memory records examined, including
  records without Git evidence.
- `unknown_count`: eligible records with at least one unknown Git evidence
  result, whether or not `include_unknown` is enabled. A record with both changed
  and unknown evidence contributes to this count and appears in the default queue.
- `entries`: records with any `changed` or `missing` Git evidence; unknown-only
  records are added when requested. Entries follow Memory ID order.

Each entry contains `memory` (the complete structured MemoryRecord, including
source coordinates and full-document `content_hash`), `reasons` (any of `changed`,
`missing`, `unknown`, in that order), and `verification` (the complete evidence
report, including baseline/current blob IDs where available). The verification
report also contains its own full-document hash. No code content is returned.
An unchanged commit reference means only that the commit exists locally; it
does not by itself detect later edits to files.

There is no result limit or pagination: each request checks the entire eligible
project. Existing per-file and per-Git-command limits still apply. Large projects
or many Git references can therefore take time. The report is not an atomic
snapshot of all notes and working files; another editor can change them during
or after a request.

## Reviewing a result

Read the full current note using the returned source coordinates and hash.
Inspect the reported evidence and decide whether the note still holds, needs
updated evidence, or should be revised or retired. Apply the normal write policy
and full-document hash guard to any update; the report itself grants no write
permission. A fresh queue request recomputes results, so restoring original file
bytes can remove an entry without changing Markdown.

No background checks, fetch/pull, tests, or URL requests are triggered. Knowledge
statuses are never changed automatically. Missing mappings, unavailable commits,
unsafe paths, and check failures remain `unknown`, rather than proof of stale or
false knowledge. Without authorized repository mappings, Git evidence is counted
as unknown and appears only when explicitly requested.
