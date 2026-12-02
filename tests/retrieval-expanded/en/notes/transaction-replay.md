# Card charge idempotency

The charge endpoint returns the saved receipt when a merchant repeats the same operation key after a timeout. A different amount with the same key produces a conflict.

Implementation record: `ReplayChargeReceipt` in `src/billing/replay_charge.rs`.
