# Restore compatibility and staged verification

Restore first verifies every archive member against the manifest in staging. A version mismatch prevents promotion of staged files to the serving directory.

Implementation record: `ValidateRestoreManifest` in `src/storage/restore_manifest.rs`.
