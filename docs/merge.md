# Merge notes

Use `memory_merge` to consolidate existing notes in one writable source. Read
the complete target and inputs first. Supply the target's full final Markdown
as `content`, keeping its document and Memory IDs. Resolve conflicting claims
in the text yourself. For example, record the render check for dev and leave
prod unverified until there is evidence of deployment.

Preview with `project`, `source_id`, `target`, `sources` (an array of paths)
and `content`. For the CLI keep the draft outside the source directory.

```sh
agent-memory merge --project demo --source-id 1 --target second.md \
  --source env/dev.md --source env/prod.md --content-file /tmp/final.md
```

Compare `before` with every proposed edit, including the redirect stubs.
Review `relations_before` and `target_memory_after`. Semantic references keep
their original IDs so a dependency or contradiction is never silently reassigned.
The plan repairs resolved inbound Markdown, wiki and ID links within the source.
Check heading fragments yourself. Use target-relative paths in the draft.
Structured inputs become superseded redirects. Plain notes remain plain
redirects. See [deletion](deletion.md) for optional separate cleanup.

Repeat the same request with `expected_plan_hash` (CLI
`--expected-plan-hash`) from the preview. MCP requires write access. A change
to any planned edit invalidates the preview. The target is published first,
then referring notes, then redirects. The [batch](batch-writes.md) limits
of 50 edits and 4 MiB of final content include all link repairs.

If publication stops, inspect `operation_id`, `applied` and `error`. Use
`memory_batch_write_operations` and `memory_batch_write_resume` for recovery.
A completed journal is a receipt. If only indexing failed, refresh the index
without repeating the merge.
