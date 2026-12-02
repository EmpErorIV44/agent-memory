# Replaying dead-letter deliveries

Before replaying a failed delivery message, record why it originally failed. Replay preserves its original delivery ID for downstream duplicate detection.

Implementation record: `ReplayDeadLetterMessage` in `src/delivery/dead_letter_replay.rs`.
