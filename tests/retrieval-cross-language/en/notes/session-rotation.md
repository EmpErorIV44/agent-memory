# Refresh token rotation

The first successful exchange immediately consumes the old refresh credential.
Reuse of a consumed credential revokes every refresh credential in that session
family and the browser must authenticate again.

The policy is enforced by `TokenRotationSchedule` in
`src/session/token_rotation.rs`.
