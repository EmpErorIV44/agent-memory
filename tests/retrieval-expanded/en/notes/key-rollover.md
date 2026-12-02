# Client signing key rollover

The verifier accepts the old signing key for fifteen minutes after a successful rotation. Reject the old key after that overlap even if a client still holds a cached copy.

Implementation record: `RotateClientSigningKey` in `src/auth/client_key_rollover.rs`.
