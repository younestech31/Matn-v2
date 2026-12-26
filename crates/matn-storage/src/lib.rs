//! SQLite storage layer for Matn (`rusqlite`, bundled SQLite).
//!
//! The schema is carried over from the reference engine (`db.py`,
//! `SCHEMA_VERSION = "8"`, migrations `0001`–`0008` in `migrations/`):
//! behavior and invariants are preserved, the driver changes to Rust.
//!
//! Migration runner rules (reference `db.py`, kept identical):
//! * files named `NNNN_*.sql` apply in order when `NNNN > current version`
//!   (pending-only; already-applied steps are skipped);
//! * foreign keys are disabled while a migration rebuilds a table, then
//!   `PRAGMA foreign_key_check` must pass before the step is recorded;
//! * the app connection runs WAL journaling + `synchronous = FULL`.
//!
//! Implemented (v1, over `rusqlite` bundled): the migration runner
//! (`migrate`), the append-only audit repository with locked-vault
//! rules (`audit`), the per-year numbering-chain head (`numbering`),
//! the full repository layer mirroring `repos.py` (`repos` — drafts,
//! depots/documents, actes, persons/vehicles, attestations, generated
//! files, working copies, office/settings), the encryption-at-rest
//! classification inventory (`classify`, ported from `crypto.py`),
//! and a minimal JSON value for settings blobs (`json`).
//! Encryption at rest is implemented in `crypto` (AES-256-GCM,
//! byte-compatible `CE1` blobs, PBKDF2 keyring, `CEB1` backup
//! containers; reference ADR-011/016). Repository rows still carry
//! plain values at this layer — sealing hooks (`crypto::seal_cell` /
//! `open_cell`) are applied by the service layer above the repos.
//! See `docs/STORAGE-DESIGN-AR.md`.

pub mod audit;
pub mod classify;
pub mod crypto;
pub mod error;
pub mod json;
pub mod migrate;
pub mod numbering;
pub mod repos;
pub mod system_secrets;
pub mod time;
pub mod vault;

pub use audit::{
    append as audit_append, append_with_keyring as audit_append_with_keyring,
    append_with_vault as audit_append_with_vault, entries as audit_entries,
    for_entity as audit_for_entity, verify_chain as audit_verify_chain, VaultState,
};
pub use error::{Result as StorageResult, StorageError};
pub use migrate::{migrate, open_db, open_memory, quick_check};
pub use time::utcnow;

/// Current schema version of the carried-over DDL (migrations 0001–0008).
pub const SCHEMA_VERSION: u32 = 8;

/// Migration DDL shipped with the crate, in apply order.
pub const MIGRATIONS: [(&str, &str); 8] = [
    ("0001", include_str!("../migrations/0001_init.sql")),
    ("0002", include_str!("../migrations/0002_persons.sql")),
    (
        "0003",
        include_str!("../migrations/0003_integrity_and_versions.sql"),
    ),
    (
        "0004",
        include_str!("../migrations/0004_archive_seal_and_numbering_head.sql"),
    ),
    ("0005", include_str!("../migrations/0005_followup.sql")),
    (
        "0006",
        include_str!("../migrations/0006_deed_workflow_redesign.sql"),
    ),
    (
        "0007",
        include_str!("../migrations/0007_working_copy_records.sql"),
    ),
    (
        "0008",
        include_str!("../migrations/0008_office_template_pin.sql"),
    ),
];

/// Connection pragmas for the application handle (WAL + full sync).
pub const APP_PRAGMAS: [(&str, &str); 3] = [
    ("journal_mode", "WAL"),
    ("synchronous", "FULL"),
    ("foreign_keys", "ON"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_set_is_complete_and_ordered() {
        assert_eq!(MIGRATIONS.len(), SCHEMA_VERSION as usize);
        for (i, (prefix, sql)) in MIGRATIONS.iter().enumerate() {
            assert_eq!(prefix.parse::<u32>().unwrap(), i as u32 + 1);
            assert!(
                !sql.trim().is_empty(),
                "migration {prefix} must not be empty"
            );
        }
        // Spot-check the load-bearing invariants of the carried-over schema.
        let all: String = MIGRATIONS
            .iter()
            .map(|(_, s)| *s)
            .collect::<Vec<_>>()
            .join("\n");
        assert!(all.contains("CREATE TABLE IF NOT EXISTS audit_log") || all.contains("audit_log"));
        assert!(all.contains("numbering_head"));
    }
}
