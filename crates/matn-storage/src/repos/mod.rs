//! Repository layer — the only place that talks to SQLite (reference
//! `repos.py`), over typed row structs mirroring the final v8 schema.
//!
//! Encryption note: in the reference, `Database.insert/update/upsert`
//! seal classified columns when the keyring is unlocked (and refuse
//! writes while locked). This v1 port has no keyring yet — values are
//! stored plain; the classification in `crate::classify` drives the
//! crypto step (Phase 1.5 step 4) without reshaping these APIs.

pub mod actes;
pub mod depots;
pub mod drafts;
pub mod misc;
pub mod persons;

use rusqlite::Row;

/// TEXT column as String (NULL/missing → "").
pub(crate) fn txt(row: &Row<'_>, col: &str) -> rusqlite::Result<String> {
    Ok(row.get::<_, Option<String>>(col)?.unwrap_or_default())
}

/// Nullable TEXT column.
pub(crate) fn opt_txt(row: &Row<'_>, col: &str) -> rusqlite::Result<Option<String>> {
    row.get(col)
}

/// INTEGER column as i64 (NULL → 0).
pub(crate) fn num(row: &Row<'_>, col: &str) -> rusqlite::Result<i64> {
    Ok(row.get::<_, Option<i64>>(col)?.unwrap_or(0))
}

/// Nullable INTEGER column.
pub(crate) fn opt_num(row: &Row<'_>, col: &str) -> rusqlite::Result<Option<i64>> {
    row.get(col)
}

/// REAL column as f64 (NULL → 0.0).
pub(crate) fn flt(row: &Row<'_>, col: &str) -> rusqlite::Result<f64> {
    Ok(row.get::<_, Option<f64>>(col)?.unwrap_or(0.0))
}
