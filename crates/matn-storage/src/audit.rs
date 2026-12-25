//! Append-only audit trail — port of `repos.AuditRepo`.
//!
//! `entry_hash` chains the previous entry hash, so silent deletion or
//! re-ordering is detectable (REQ-AUD-01). The hash is computed over
//! the *stored* (sealed) row: with no keyring attached the seal is the
//! identity, so the payload is the plain fields. When the vault is
//! configured but locked, only `LOCKED_SAFE_ACTIONS` may be recorded,
//! with a blanked detail — verification must work precisely then.
//!
//! Column classification (crypto port, Phase 1.5 step 4): `audit_log`
//! detail is sealed at rest when a keyring is attached; the chain
//! stays verifiable from disk either way.

use crate::error::{Result, StorageError};
use crate::utcnow;
use matn_domain::chain::{audit_entry_hash, AuditEntry, GENESIS};
use rusqlite::{params, Connection, OptionalExtension};

/// Actions that may be recorded while the vault is locked (canonical
/// list in `crate::classify`).
pub use crate::classify::LOCKED_SAFE_ACTIONS;

pub const LOCKED_MESSAGE: &str =
    "لا يمكن تسجيل حدث في السجل والخزنة مقفلة (لا يُكتب نص في عمود مختوم)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultState {
    /// No keyring / vault unlocked: details are stored as given.
    Open,
    /// Keyring configured but locked: safe actions only, detail blanked.
    Locked,
}

fn last_hash(conn: &Connection) -> Result<String> {
    Ok(conn
        .query_row(
            "SELECT entry_hash FROM audit_log ORDER BY id DESC LIMIT 1",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()?
        .unwrap_or_else(|| GENESIS.to_string()))
}

/// Append one audit entry; returns its row id.
///
/// `at` is generated with `utcnow()` inside — pass the timestamp through
/// the entry hash exactly as stored (computed here, in one place).
pub fn append(
    conn: &Connection,
    actor: &str,
    action: &str,
    entity: &str,
    entity_id: &str,
    detail: &str,
    req_ref: &str,
    vault: VaultState,
) -> Result<i64> {
    let prev = last_hash(conn)?;
    let at = utcnow();
    let (entity_owned, detail_owned);
    let (entity, detail) = match vault {
        VaultState::Locked => {
            if !LOCKED_SAFE_ACTIONS.contains(&action) {
                return Err(StorageError::Locked(LOCKED_MESSAGE.to_string()));
            }
            entity_owned = if entity.is_empty() {
                "locked-vault".to_string()
            } else {
                entity.to_string()
            };
            detail_owned = String::new();
            (entity_owned.as_str(), detail_owned.as_str())
        }
        VaultState::Open => (entity, detail),
    };
    let entry_hash = audit_entry_hash(
        &prev, &at, actor, action, entity, entity_id, detail, req_ref,
    );
    conn.execute(
        "INSERT INTO audit_log(at, actor, action, entity, entity_id, req_ref, detail, prev_hash, entry_hash) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![at, actor, action, entity, entity_id, req_ref, detail, prev, entry_hash],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Append with an explicit timestamp (tests / imported history).
pub fn append_at(
    conn: &Connection,
    at: &str,
    actor: &str,
    action: &str,
    entity: &str,
    entity_id: &str,
    detail: &str,
    req_ref: &str,
) -> Result<i64> {
    let prev = last_hash(conn)?;
    let entry_hash = audit_entry_hash(&prev, at, actor, action, entity, entity_id, detail, req_ref);
    conn.execute(
        "INSERT INTO audit_log(at, actor, action, entity, entity_id, req_ref, detail, prev_hash, entry_hash) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![at, actor, action, entity, entity_id, req_ref, detail, prev, entry_hash],
    )?;
    Ok(conn.last_insert_rowid())
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<AuditEntry> {
    Ok(AuditEntry {
        id: row.get("id")?,
        at: row.get("at")?,
        actor: row.get("actor")?,
        action: row.get("action")?,
        entity: row.get("entity")?,
        entity_id: row.get("entity_id")?,
        detail: row.get("detail")?,
        req_ref: row.get("req_ref")?,
        prev_hash: row.get("prev_hash")?,
        entry_hash: row.get("entry_hash")?,
    })
}

/// Most recent entries first (reference `entries`, default limit 200).
pub fn entries(conn: &Connection, limit: i64) -> Result<Vec<AuditEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, at, actor, action, entity, entity_id, req_ref, detail, prev_hash, entry_hash \
         FROM audit_log ORDER BY id DESC LIMIT ?1",
    )?;
    let rows = stmt
        .query_map(params![limit], row_to_entry)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Entries for one entity in chain order (reference `for_entity`).
pub fn for_entity(conn: &Connection, entity: &str, entity_id: &str) -> Result<Vec<AuditEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, at, actor, action, entity, entity_id, req_ref, detail, prev_hash, entry_hash \
         FROM audit_log WHERE entity = ?1 AND entity_id = ?2 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![entity, entity_id], row_to_entry)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// All entries in id order (chain verification input).
pub fn all_in_order(conn: &Connection) -> Result<Vec<AuditEntry>> {
    let mut stmt = conn.prepare(
        "SELECT id, at, actor, action, entity, entity_id, req_ref, detail, prev_hash, entry_hash \
         FROM audit_log ORDER BY id",
    )?;
    let rows = stmt
        .query_map([], row_to_entry)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Verify the on-disk chain exactly as stored (no decryption, no reveal).
pub fn verify_chain(conn: &Connection) -> Result<(bool, String)> {
    let entries = all_in_order(conn)?;
    Ok(matn_domain::chain::verify_audit_chain(&entries))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_memory;

    #[test]
    fn chain_append_and_verify() {
        let conn = open_memory().unwrap();
        append_at(
            &conn,
            "2026-01-01T00:00:00+00:00",
            "local",
            "state.transition",
            "depot",
            "7",
            "DRAFTED",
            "REQ-STATE-01",
        )
        .unwrap();
        append_at(
            &conn,
            "2026-01-01T00:01:00+00:00",
            "local",
            "acte.attest",
            "acte",
            "980",
            "اعتماد",
            "REQ-VER-01",
        )
        .unwrap();

        let (ok, msg) = verify_chain(&conn).unwrap();
        assert!(ok, "chain must verify: {msg}");

        let recent = entries(&conn, 1).unwrap();
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].action, "acte.attest");

        let mine = for_entity(&conn, "depot", "7").unwrap();
        assert_eq!(mine.len(), 1);
        assert_eq!(mine[0].detail, "DRAFTED");

        // Tamper detection: rewrite a detail behind the triggers' back is
        // blocked by the append-only trigger itself.
        let err = conn.execute("UPDATE audit_log SET detail = 'x' WHERE id = 1", []);
        assert!(err.is_err(), "append-only trigger must refuse UPDATE");
    }

    #[test]
    fn locked_vault_rules() {
        let conn = open_memory().unwrap();
        // Unsafe action refused while locked.
        let err = append(
            &conn,
            "local",
            "depot.create",
            "",
            "1",
            "detail",
            "",
            VaultState::Locked,
        )
        .unwrap_err();
        assert!(matches!(err, StorageError::Locked(_)));

        // Safe action recorded with blanked detail and default entity.
        let id = append(
            &conn,
            "local",
            "crypto.unlock_failed",
            "",
            "x",
            "سرّي",
            "",
            VaultState::Locked,
        )
        .unwrap();
        let rows = all_in_order(&conn).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, id);
        assert_eq!(rows[0].entity, "locked-vault");
        assert_eq!(rows[0].detail, "");
        assert!(verify_chain(&conn).unwrap().0);
    }
}
