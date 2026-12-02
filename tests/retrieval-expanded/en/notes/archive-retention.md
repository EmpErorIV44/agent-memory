# Monthly archive retention

Daily snapshots expire after thirty days. The first snapshot of each calendar month is retained for two years as an audit anchor.

Implementation record: `RetainOpeningSnapshot` in `src/storage/monthly_snapshot.rs`.
