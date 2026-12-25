//! Migration runner — faithful port of `db.Database.migrate`.
//!
//! Rules (identical to the reference):
//! * pending-only: apply `NNNN_*.sql` where `NNNN > baseline`, in order
//!   (a baseline that fails to parse counts as 0);
//! * foreign keys are OFF while scripts run (table rebuilds), then an
//!   explicit `PRAGMA foreign_key_check` must pass — a migration is
//!   never trusted blindly;
//! * each applied step stamps `migration.NNNN.applied_at` in `meta`;
//! * `schema_version` is upserted only after the whole run succeeds;
//! * already at version → no-op.

use crate::error::{Result, StorageError};
use crate::{utcnow, MIGRATIONS, SCHEMA_VERSION};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

pub const SCHEMA_VERSION_STR: &str = "8";

/// Open (creating parent dirs) with the application pragmas and migrate.
pub fn open_db(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| StorageError::Message(e.to_string()))?;
        }
    }
    let conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA foreign_keys = ON")?;
    conn.execute_batch("PRAGMA journal_mode = WAL")?;
    conn.execute_batch("PRAGMA synchronous = FULL")?;
    migrate(&conn)?;
    Ok(conn)
}

/// In-memory database (tests).
pub fn open_memory() -> Result<Connection> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys = ON")?;
    migrate(&conn)?;
    Ok(conn)
}

fn meta_value(conn: &Connection, key: &str) -> Result<Option<String>> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='meta')",
        [],
        |r| r.get(0),
    )?;
    if !exists {
        return Ok(None);
    }
    Ok(conn
        .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
            r.get::<_, Option<String>>(0)
        })
        .optional()?
        .flatten())
}

fn meta_upsert(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO meta(key, value) VALUES(?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

pub fn current_version(conn: &Connection) -> Result<Option<String>> {
    meta_value(conn, "schema_version")
}

pub fn migrate(conn: &Connection) -> Result<()> {
    let current = meta_value(conn, "schema_version")?;
    if current.as_deref() == Some(SCHEMA_VERSION_STR) {
        return Ok(());
    }
    let baseline: u32 = current.as_deref().and_then(|s| s.parse().ok()).unwrap_or(0);

    conn.execute_batch("PRAGMA foreign_keys = OFF")?;
    let run = (|| -> Result<()> {
        for (prefix, sql) in MIGRATIONS {
            let number: u32 = prefix.parse().unwrap_or(0);
            if number > baseline {
                conn.execute_batch(sql)?;
                meta_upsert(
                    conn,
                    &format!("migration.{number:04}.applied_at"),
                    &utcnow(),
                )?;
            }
        }
        // Explicit integrity gate after the rebuilds.
        let mut stmt = conn.prepare("PRAGMA foreign_key_check")?;
        let problems: Vec<String> = stmt
            .query_map([], |row| {
                Ok(format!(
                    "{{'table': '{}', 'rowid': {}, 'parent': '{}', 'fkid': {}}}",
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1).unwrap_or(0),
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3).unwrap_or(0),
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        if !problems.is_empty() {
            let shown: Vec<String> = problems.iter().take(3).cloned().collect();
            return Err(StorageError::ForeignKeyCheck(shown.join(", ")));
        }
        Ok(())
    })();
    conn.execute_batch("PRAGMA foreign_keys = ON")?;
    run?;

    meta_upsert(conn, "schema_version", SCHEMA_VERSION_STR)?;
    debug_assert_eq!(SCHEMA_VERSION, 8);
    Ok(())
}

/// `PRAGMA quick_check` result ("ok" expected) — run at startup like the
/// reference does after migrating.
pub fn quick_check(conn: &Connection) -> Result<String> {
    Ok(conn.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fresh_memory_db_migrates_to_v8() {
        let conn = open_memory().unwrap();
        assert_eq!(current_version(&conn).unwrap().as_deref(), Some("8"));
        assert_eq!(quick_check(&conn).unwrap(), "ok");

        // Core tables from the carried-over DDL exist.
        for table in [
            "meta",
            "office",
            "depot",
            "acte",
            "brouillon",
            "attestation",
            "audit_log",
            "numbering_head",
            "person",
        ] {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name=?1",
                    params![table],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "missing table {table}");
        }

        // Re-running migrate is a no-op at the current version.
        migrate(&conn).unwrap();

        // Migration stamps were recorded for every step.
        for n in 1..=8u32 {
            let v = meta_value(&conn, &format!("migration.{n:04}.applied_at")).unwrap();
            assert!(v.is_some(), "migration {n:04} stamp missing");
        }
    }
}
