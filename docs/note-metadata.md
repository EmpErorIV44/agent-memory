# Note dates and tags

## Write structured knowledge

Use `memory_write_knowledge` when saving a decision, constraint, fact or
verified implementation. It builds valid YAML frontmatter from separate fields.
New notes require topic tags, a display title, a stable ID, kind, status,
summary and Markdown body. The server sets the project and dates.

```json
{
  "project": "demo",
  "source_id": 1,
  "path": "decisions/local-index.md",
  "stable_id": "local-index",
  "title": "Keep a local search index",
  "tags": ["search", "sqlite"],
  "kind": "decision",
  "status": "accepted",
  "summary": "Use a rebuildable SQLite index for Markdown.",
  "body": "# Decision\n\nRebuild the search index from the Markdown sources."
}
```

For an update, read the current note and pass its full-document SHA-256 as
`expected_hash`. Omit fields you want to retain, including existing tags.
IDs are stable across updates. The structured writer preserves unrelated
frontmatter values and may normalize YAML formatting. The normal MCP write
policy, project permissions, revision history and index reporting apply.

The CLI equivalent is `agent-memory memory write-knowledge --project demo
--source-id 1 --path decisions/local-index.md --edit-file edit.json`. The JSON
file contains the edit fields from `stable_id` through `body`. Pass
`--expected-hash` on updates. Use the regular Markdown writer when you want
to supply the complete note.

Optional root-level frontmatter records authored note metadata:

```yaml
---
id: doc-search-design
title: Search design
created: 2026-11-01
updated: 2026-11-02
tags: [architecture, search]
---
# Search design

Project knowledge belongs here.
```

`created` and `updated` accept `YYYY-MM-DD` and Obsidian local date-time values
(`YYYY-MM-DDTHH:MM` or `YYYY-MM-DDTHH:MM:SS`). The date must be a valid
Gregorian day in years 0001 through 9999. Values may be quoted or plain YAML
scalars and are returned as authored, including the time. When both exist,
the calendar day of `created` must not be later than that of `updated`.
These dates describe the note, not when SQLite indexed it, when the
filesystem last changed, or whether its claims were verified.

`tags` is an optional list of up to 64 unique strings. Each tag must be nonempty,
without surrounding whitespace or control characters, and at most 128 UTF-8
bytes. Matching is case-sensitive. A missing list defaults to empty. Unknown
root-level frontmatter fields remain supported; dates and tags do not change
source access permissions or logical Memory status.

## Metadata warnings

Indexing and full-document reads keep the text and valid fields when a note
has invalid metadata, so typos in Obsidian properties do not block search.
An invalid `memory` block or unreadable frontmatter prevents structured Memory
projection. Invalid tags also prevent projection because they can affect recall
tier. These notes are available to explicit search but excluded from automatic
task excerpts until their classification is readable. Authoring operations
continue to validate metadata strictly, including source-wide batch and rename
validation.

The `index` command prints warning details on stderr. `doctor --project`
reports current source warnings without updating SQLite, and bootstrap reports
indexed warnings within its byte budget. Fixing the source clears the
warning on the next check or refresh.

## Reading and indexing

Structured Memory list/get responses include `created`, `updated`, and `tags`
from the source document alongside the logical Memory. Full-document reads
include the same fields plus the optional authored `title`, parsed from the
exact hash-verified Markdown returned in `content`. Dates absent from the note
are returned as `null`; absent tags are returned as `[]`. A full-document read
never returns an unfiltered duplicate `memory` block as a metadata object.

Memory list/get remain index-only operations. Schema v7 adds rebuildable
`authored_created`, `authored_updated`, and `tags_json` document columns. After
upgrading an existing database, run `index` to populate them; normal MCP refreshes
also do this. Unchanged notes are backfilled without rewriting Markdown or
changing document identity. Rebuilding from source recreates the projection.
Before that first refresh, old indexed rows have null dates and empty tags.

Search results retain their existing shape. An authored `title` participates in
title search, falling back to the first chunk heading when absent. Dates and
tags are exposed as metadata; date-range filters and tag search are not currently
implemented. Ordinary frontmatter-free notes remain valid.

## Optional date stamping

Ordinary writes preserve the supplied content without adding or changing dates.
Opt-in stamped writes can add creation/update dates and maintain the update date
while preserving the original creation date. See the CLI and MCP write options
for other write arguments. Enable stamping with CLI `write --stamp-metadata` or
MCP `memory_write` field `"stamp_metadata": true` (default `false`). New notes
receive missing creation/update dates; updating a legacy note without `created`
does not invent its historical creation date. Stamp dates use the server's current UTC calendar date;
explicit authored dates are independent of filesystem timestamps. Stamping does
not verify a note's evidence or grant write permissions. The regular source
permissions, full-document hash guard, revision history, and write policy apply.

Prefer descriptive filenames such as `search-design.md`; dates belong in
frontmatter. This is a naming recommendation, not a restriction on existing
date-prefixed notes. Renaming a note should preserve its `id` and `memory.id`.
