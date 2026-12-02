# Dead-letter queue replay

An operator may resubmit a dead-letter message only after recording the cause of
the original failure. The replay keeps the original delivery ID so a consumer
can apply its existing deduplication check.
