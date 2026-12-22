# Reversible deletion

Use `memory_delete` with `project`, `source_id` and a source-relative Markdown
`path` to preview one deletion. This is available to readers. Inspect the full
document by its `content_hash` before deciding to remove it. The preview returns
incoming Markdown and wiki links in that source and incoming Memory ID relations
in the readable project. Self references disappear with the note. If `blocked`
is true, redirect references with guarded edits and preview again. This command
never edits the destination article.

Apply only an explicitly authorized deletion by repeating the request with the
reviewed `plan_hash` as `expected_plan_hash`. The MCP owner must enable both
`--allow-write` and `--allow-delete` and the project needs write access to the
source. Check `memory_runtime_info.allow_delete` for the current process.
The `verified` write policy alone cannot enable deletion.

For the CLI, preview and then pass the reviewed hash and permission together.

```sh
agent-memory delete --project demo --source-id 1 --path old.md
agent-memory delete --project demo --source-id 1 --path old.md \
  --expected-plan-hash "$PLAN_HASH" --allow-delete
agent-memory restore-deleted --project demo --source-id 1 --path old.md \
  --revision-id "$REVISION_ID"
```

Apply refreshes links under the source writer lock and checks the reviewed
content hash again before unlinking. External editors do not share that lock.
Only notes that pass the normal create validation can be removed. A verified
snapshot stays in `.agent-memory-history/` outside the Markdown index. Include
it in backups. This operation does not securely erase data.

If `deleted` is true, retain the returned `revision_id`. A `sync_error` means
the directory sync failed after removal. If `indexed` is false, inspect
`index_error` and refresh the index without retrying deletion. A successful
refresh makes the removal visible in `memory_changes`.

To recover a missing path, call `memory_restore_deleted` with the same project,
source and path plus `revision_id`. A lost revision ID can be found through
`memory_history` at that path. This is an ordinary authorized create-only write
of the exact snapshot including frontmatter. It never overwrites a file. For an
occupied path use the existing guarded restore flow with the current file hash.

On an opted-in MCP source, the existing Git after-write option also applies to
successful deletions and restorations. Check the separate `git_sync` result.
A Git failure does not undo a local operation.
