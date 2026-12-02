# Emergency login code consumption

An emergency login code is marked consumed in the same transaction as sign-in. Issuing new codes invalidates any unused codes from the previous batch.

Implementation record: `ConsumeRecoveryCode` in `src/auth/recovery_code.rs`.
