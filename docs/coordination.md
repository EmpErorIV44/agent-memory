# Parallel session coordination

Sessions using the **same SQLite database** can advertise work before editing,
discover overlapping work and leave a short completion handoff. Registrations
are advisory operational state: they do not lock files, grant access, reserve Git
branches, prove a task is completed, or become Markdown knowledge.

## Enable and use

Launch each participating MCP client with its existing allowed projects and add
`--allow-coordination`:

```sh
agent-memory --database /absolute/path/memory.sqlite mcp \
  --project demo --allow-coordination
```

This independently enables `memory_work_register`, `memory_work_renew` and
`memory_work_finish`. It does not require or imply `--allow-write`; the Markdown
write policy is unchanged. `memory_work_list` is readable without this flag, but
every tool remains scoped to the server's explicitly allowed projects. Runtime
diagnostics report `allow_coordination` and the enabled tool list.

Register before starting work:

```json
{
  "project": "demo",
  "session": "auth-refactor",
  "task": "Update the token verification contract",
  "scopes": ["area:authentication", "repo:backend:src/auth"],
  "ttl_secs": 1800
}
```

The response contains `work`, an `owner_token`, `overlaps` and
`advisory_only: true`. Keep `work.work_id` and the token in the session context;
do not save the token in notes or share it with other agents. The database keeps
only its SHA-256 hash. Lists, overlap reports and bootstrap never return tokens.
The human-readable `session` label is not an identity or authorization mechanism.
Independent registrations may use the same label.

An immediate transaction serializes registrations across processes: when two
sessions register intersecting scopes concurrently, the later transaction sees
the earlier work. Both registrations succeed. This does not make subsequent code
edits transactional; the agents must coordinate their work after a warning.

Renew before the lease expires using `memory_work_renew`:

```json
{"project":"demo","work_id":"<returned id>","owner_token":"<returned token>","ttl_secs":1800}
```

Finish using `memory_work_finish`:

```json
{"project":"demo","work_id":"<returned id>","owner_token":"<returned token>","result":"Verification updated; reread the token contract before editing callers."}
```

An identical finish retry is safe. Finishing again with a different result is an
error. Expired work cannot be renewed or finished; register a new task instead.
The result is a short, unverified handoff, not a verified implementation note.
Retain durable knowledge separately through the normal Markdown write workflow.

## Scope matching

Declare 1..32 scopes per registration. They are trimmed, deduplicated and sorted.
There are two explicit, case-sensitive forms:

- `area:label`: exact label equality, e.g. `area:evidence`.
- `repo:alias:relative/path`: equal repository alias and equal or ancestor paths,
  e.g. `repo:backend:src/auth` overlaps `repo:backend:src/auth/token.rs` but not
  `repo:backend:src/authentication`. `repo:backend:.` covers the repository root.

Paths must use `/`, with no absolute paths, backslashes, empty segments, `.`
segments or `..`. No line numbers are stored. Repository aliases are logical
labels, not filesystem registrations, and never authorize opening a repository.
Agree on the aliases and area labels across sessions. The same alias in different
worktrees intentionally means the same logical repository; use distinct aliases
if the work must be treated separately. Scopes do not resolve symlinks, Git
renames, case-insensitive filesystem equivalence or semantic task similarity.
An `area:` scope does not automatically intersect a `repo:` scope.

## Observe other sessions

`memory_work_list` takes `project`, optional `include_inactive` (default false),
`limit` (default 20, 1..100), and `offset` (default 0). It returns `entries`,
`total_count`, `has_more`, `next_offset`, Unix-second `observed_at` and
`advisory_only`. Pages are ordered by `started_at, work_id`; follow pagination
when a complete list is needed. Each page is a consistent database snapshot,
but concurrent changes can shift entries between pages.

Bootstrap includes a bounded `coordination` overview of active work within its
existing whole-response byte budget, after required baseline and selected
preferences and before task excerpts. Inspect `status`, `total_count` and
`omitted_count`; use `memory_work_list` to read omitted work. Bootstrap does not
register a task or renew a lease.

Poll `memory_work_list` at task boundaries and before editing a shared area.
Use `include_inactive: true` to see recent completion handoffs and expired work.
There are no automatic push notifications or chat between agents; a client must
invoke the tools. Coordination does not replace the Markdown changes cursor.

## Lifetime and storage

- TTL is 60..86400 seconds, default 1800. Renewal resets expiry to current time
  plus the requested TTL. Status is derived from wall-clock Unix time; keep the
  machine clock accurate. There is no automatic background heartbeat.
- `active` means unfinished and strictly before expiry. At expiry it is
  `expired`; completion makes it `finished` immediately.
- Inactive work is visible for seven days after expiry/completion. Old rows are
  physically pruned on subsequent successful mutations in the same project.
- At most 200 active registrations per project; task and result are at most
  2048 UTF-8 bytes each, session labels 128 bytes and each scope 256 bytes.
- State is shared across MCP processes only through this database. Separate
  indexes and devices do not exchange registrations via Markdown or Git sync.
- State survives process restarts and in-place reindex/rebuild of retained
  projects. A fresh database or portable backup restore starts without work
  registrations. Deleting a project removes its registrations. Work state is
  disposable; SQLite is still not an archive of authored knowledge.

## CLI

```sh
agent-memory --database memory.sqlite work register --project demo \
  --session auth-refactor --task 'Update token verification' \
  --scope area:authentication --scope repo:backend:src/auth
agent-memory --database memory.sqlite work list --project demo --include-inactive
agent-memory --database memory.sqlite work renew --project demo \
  --work-id '<id>' --owner-token '<token>' --ttl-secs 1800
agent-memory --database memory.sqlite work finish --project demo \
  --work-id '<id>' --owner-token '<token>' --result 'Contract updated'
```

CLI commands are explicit local-owner operations; the MCP opt-in controls MCP
clients only. Treat capability tokens as private when using shell history or
process arguments.

## Upgrade

Coordination shipped in 0.6.0 with schema v10. Stop and update **all** MCP, daemon
and other database processes before opening a shared database with a newer schema.
Older binaries cannot open the upgraded schema. Restart clients and check
`memory_runtime_info` on each connection; merely replacing an installed binary
does not update a running process.
