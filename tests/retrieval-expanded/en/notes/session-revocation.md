# Browser session revocation

Replaying a previously exchanged refresh credential revokes every browser session in the same credential family. Sessions on other devices are unaffected.

Implementation record: `RevokeSessionFamily` in `src/auth/revoke_session_family.rs`.
