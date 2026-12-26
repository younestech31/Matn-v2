//! Drafts, their variables, and text-snapshot revisions —
//! `BrouillonRepo` / `BrouillonVariableRepo` / `RevisionRepo`.
//!
//! Invariants kept: the current version is the newest non-superseded
//! row; opening a new revision freezes+supersedes the previous one
//! forever and copies its variable values; a frozen draft refuses
//! markdown saves (REQ-VER-01).

use super::{num, opt_num, opt_txt, txt};
use crate::error::{Result, StorageError};
use crate::utcnow;
use rusqlite::{params, Connection, OptionalExtension};

#[derive(Debug, Clone, PartialEq)]
pub struct BrouillonRow {
    pub id: i64,
    pub depot_id: i64,
    pub acte_id: Option<i64>,
    pub modele_id: Option<i64>,
    pub markdown: String,
    pub direction: String,
    pub frozen: i64,
    pub revision_no: i64,
    pub superseded_by: Option<i64>,
    pub reason: String,
    pub working_copy_fingerprint: String,
    pub working_copy_docx_sha: String,
    pub working_copy_at: String,
    pub created_at: String,
    pub updated_at: String,
}

const BROID_COLS: &str = "id, depot_id, acte_id, modele_id, markdown, direction, frozen, revision_no, \
    superseded_by, reason, working_copy_fingerprint, working_copy_docx_sha, working_copy_at, created_at, updated_at";

fn to_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<BrouillonRow> {
    Ok(BrouillonRow {
        id: row.get("id")?,
        depot_id: num(row, "depot_id")?,
        acte_id: opt_num(row, "acte_id")?,
        modele_id: opt_num(row, "modele_id")?,
        markdown: txt(row, "markdown")?,
        direction: txt(row, "direction")?,
        frozen: num(row, "frozen")?,
        revision_no: num(row, "revision_no")?,
        superseded_by: opt_num(row, "superseded_by")?,
        reason: txt(row, "reason")?,
        working_copy_fingerprint: txt(row, "working_copy_fingerprint")?,
        working_copy_docx_sha: txt(row, "working_copy_docx_sha")?,
        working_copy_at: txt(row, "working_copy_at")?,
        created_at: txt(row, "created_at")?,
        updated_at: txt(row, "updated_at")?,
    })
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<BrouillonRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {BROID_COLS} FROM brouillon WHERE id = ?1"),
            params![id],
            to_row,
        )
        .optional()?)
}

/// Current (non-superseded) draft of a depot — newest revision.
pub fn by_depot(conn: &Connection, depot_id: i64) -> Result<Option<BrouillonRow>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {BROID_COLS} FROM brouillon WHERE depot_id = ?1 AND superseded_by IS NULL \
                 ORDER BY revision_no DESC, id DESC LIMIT 1"
            ),
            params![depot_id],
            to_row,
        )
        .optional()?)
}

/// Current draft via acte id, falling back through the acte's depot.
pub fn by_acte(conn: &Connection, acte_id: i64) -> Result<Option<BrouillonRow>> {
    let direct = conn
        .query_row(
            &format!(
                "SELECT {BROID_COLS} FROM brouillon WHERE acte_id = ?1 AND superseded_by IS NULL \
                 ORDER BY revision_no DESC, id DESC LIMIT 1"
            ),
            params![acte_id],
            to_row,
        )
        .optional()?;
    if direct.is_some() {
        return Ok(direct);
    }
    let depot_id: Option<i64> = conn
        .query_row(
            "SELECT depot_id FROM acte WHERE id = ?1",
            params![acte_id],
            |r| r.get(0),
        )
        .optional()?;
    match depot_id {
        Some(d) => by_depot(conn, d),
        None => Ok(None),
    }
}

pub fn versions_by_depot(conn: &Connection, depot_id: i64) -> Result<Vec<BrouillonRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {BROID_COLS} FROM brouillon WHERE depot_id = ?1 ORDER BY revision_no, id"
    ))?;
    let rows = stmt
        .query_map(params![depot_id], to_row)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn latest_revision_by_depot(conn: &Connection, depot_id: i64) -> Result<i64> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(revision_no), 0) FROM brouillon WHERE depot_id = ?1",
        params![depot_id],
        |r| r.get::<_, i64>(0),
    )?)
}

fn insert(conn: &Connection, d: &BrouillonRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO brouillon(depot_id, acte_id, modele_id, markdown, direction, frozen, revision_no, \
         superseded_by, reason, working_copy_fingerprint, working_copy_docx_sha, working_copy_at, created_at, updated_at) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            d.depot_id, d.acte_id, d.modele_id, d.markdown, d.direction, d.frozen, d.revision_no,
            d.superseded_by, d.reason, d.working_copy_fingerprint, d.working_copy_docx_sha,
            d.working_copy_at, d.created_at, d.updated_at
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Return the current draft, creating revision 1 when none exists.
/// `acte_id` resolves through the acte row when not given.
pub fn ensure_by_depot(
    conn: &Connection,
    depot_id: i64,
    modele_id: Option<i64>,
    markdown: &str,
    direction: &str,
    acte_id: Option<i64>,
) -> Result<BrouillonRow> {
    if let Some(existing) = by_depot(conn, depot_id)? {
        return Ok(existing);
    }
    let acte_id = match acte_id {
        Some(a) => Some(a),
        None => conn
            .query_row(
                "SELECT id FROM acte WHERE depot_id = ?1",
                params![depot_id],
                |r| r.get::<_, i64>(0),
            )
            .optional()?,
    };
    let now = utcnow();
    let row = BrouillonRow {
        id: 0,
        depot_id,
        acte_id,
        modele_id,
        markdown: markdown.to_string(),
        direction: direction.to_string(),
        frozen: 0,
        revision_no: 1,
        superseded_by: None,
        reason: String::new(),
        working_copy_fingerprint: String::new(),
        working_copy_docx_sha: String::new(),
        working_copy_at: String::new(),
        created_at: now.clone(),
        updated_at: now,
    };
    let id = insert(conn, &row)?;
    Ok(get(conn, id)?.unwrap_or(row))
}

/// Open a new editable revision: supersede+freeze the previous one and
/// copy its variable values. Errors when there is no previous draft.
pub fn open_new_revision_by_depot(
    conn: &Connection,
    depot_id: i64,
    reason: &str,
) -> Result<BrouillonRow> {
    let previous = by_depot(conn, depot_id)?
        .ok_or_else(|| StorageError::Message("لا توجد مسوّدة سابقة".into()))?;
    let revision = latest_revision_by_depot(conn, depot_id)? + 1;
    let now = utcnow();
    let fresh = BrouillonRow {
        id: 0,
        depot_id,
        acte_id: previous.acte_id,
        modele_id: previous.modele_id,
        markdown: previous.markdown.clone(),
        direction: previous.direction.clone(),
        frozen: 0,
        revision_no: revision,
        superseded_by: None,
        reason: reason.to_string(),
        working_copy_fingerprint: String::new(),
        working_copy_docx_sha: String::new(),
        working_copy_at: String::new(),
        created_at: now.clone(),
        updated_at: now.clone(),
    };
    let new_id = insert(conn, &fresh)?;
    conn.execute(
        "UPDATE brouillon SET superseded_by = ?1, frozen = 1, updated_at = ?2 WHERE id = ?3",
        params![new_id, now, previous.id],
    )?;
    conn.execute(
        "INSERT INTO brouillon_variable(brouillon_id, name, vtype, value) \
         SELECT ?1, name, vtype, value FROM brouillon_variable WHERE brouillon_id = ?2",
        params![new_id, previous.id],
    )?;
    Ok(get(conn, new_id)?.unwrap_or(fresh))
}

pub fn bind_acte(conn: &Connection, depot_id: i64, acte_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE brouillon SET acte_id = ?1 WHERE depot_id = ?2 AND acte_id IS NULL",
        params![acte_id, depot_id],
    )?;
    Ok(())
}

pub fn record_working_copy(
    conn: &Connection,
    brouillon_id: i64,
    fingerprint: &str,
    docx_sha: &str,
    at: Option<&str>,
) -> Result<()> {
    let now;
    let at = match at {
        Some(v) => v,
        None => {
            now = utcnow();
            &now
        }
    };
    conn.execute(
        "UPDATE brouillon SET working_copy_fingerprint = ?1, working_copy_docx_sha = ?2, working_copy_at = ?3 WHERE id = ?4",
        params![fingerprint, docx_sha, at, brouillon_id],
    )?;
    Ok(())
}

/// Refuses (REQ-VER-01) when the draft is frozen after attestation.
pub fn save_markdown(conn: &Connection, brouillon_id: i64, markdown: &str) -> Result<()> {
    if let Some(b) = get(conn, brouillon_id)? {
        if b.frozen != 0 {
            return Err(StorageError::Message(
                "draft is frozen after attestation (REQ-VER-01)".into(),
            ));
        }
    }
    conn.execute(
        "UPDATE brouillon SET markdown = ?1, updated_at = ?2 WHERE id = ?3",
        params![markdown, utcnow(), brouillon_id],
    )?;
    Ok(())
}

pub fn freeze(conn: &Connection, brouillon_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE brouillon SET frozen = 1, updated_at = ?1 WHERE id = ?2",
        params![utcnow(), brouillon_id],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Variables
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BrouillonVariableRow {
    pub id: i64,
    pub brouillon_id: i64,
    pub name: String,
    pub vtype: String,
    pub value: String,
}

pub fn variables_for(conn: &Connection, brouillon_id: i64) -> Result<Vec<BrouillonVariableRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, brouillon_id, name, vtype, value FROM brouillon_variable WHERE brouillon_id = ?1 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![brouillon_id], |row| {
            Ok(BrouillonVariableRow {
                id: row.get("id")?,
                brouillon_id: num(row, "brouillon_id")?,
                name: txt(row, "name")?,
                vtype: txt(row, "vtype")?,
                value: txt(row, "value")?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// One fill per variable name (fill-once semantics at the DB level).
pub fn upsert_variable(
    conn: &Connection,
    brouillon_id: i64,
    name: &str,
    vtype: &str,
    value: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO brouillon_variable(brouillon_id, name, vtype, value) VALUES(?1, ?2, ?3, ?4) \
         ON CONFLICT(brouillon_id, name) DO UPDATE SET vtype = excluded.vtype, value = excluded.value",
        params![brouillon_id, name, vtype, value],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Text-snapshot revisions (history)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionRow {
    pub id: i64,
    pub brouillon_id: i64,
    pub actor: String,
    pub created_at: String,
    pub snapshot_md: String,
    pub diff: String,
    pub reason: String,
}

pub fn revisions_for(conn: &Connection, brouillon_id: i64) -> Result<Vec<RevisionRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, brouillon_id, actor, created_at, snapshot_md, diff, reason FROM revision \
         WHERE brouillon_id = ?1 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![brouillon_id], |row| {
            Ok(RevisionRow {
                id: row.get("id")?,
                brouillon_id: num(row, "brouillon_id")?,
                actor: txt(row, "actor")?,
                created_at: txt(row, "created_at")?,
                snapshot_md: txt(row, "snapshot_md")?,
                diff: txt(row, "diff")?,
                reason: txt(row, "reason")?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn append_revision(
    conn: &Connection,
    brouillon_id: i64,
    actor: &str,
    snapshot_md: &str,
    diff: &str,
    reason: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO revision(brouillon_id, actor, created_at, snapshot_md, diff, reason) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        params![brouillon_id, actor, utcnow(), snapshot_md, diff, reason],
    )?;
    Ok(conn.last_insert_rowid())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_memory;

    #[test]
    fn draft_lifecycle_in_memory() {
        // Minimal acte row so ensure_by_depot can resolve acte_id.
        let conn = open_memory().unwrap();
        conn.execute(
            "INSERT INTO depot(id, ref_no, year, received_at, party1, party2, state, created_at) \
             VALUES(1, 1, 2026, '2026-03-01', '', '', 'DRAFTED', '2026-03-01T00:00:00Z')",
            [],
        )
        .unwrap();

        let d1 = ensure_by_depot(&conn, 1, None, "# حضر\nحضر [البائع]", "RTL", None).unwrap();
        assert_eq!(d1.revision_no, 1);
        // Idempotent ensure.
        let again = ensure_by_depot(&conn, 1, None, "أخرى", "RTL", None).unwrap();
        assert_eq!(again.id, d1.id);

        upsert_variable(&conn, d1.id, "البائع", "person", "أحمد").unwrap();
        upsert_variable(&conn, d1.id, "البائع", "person", "محمد").unwrap(); // fill-once upsert
        let vars = variables_for(&conn, d1.id).unwrap();
        assert_eq!(vars.len(), 1);
        assert_eq!(vars[0].value, "محمد");

        save_markdown(&conn, d1.id, "# حضر\nنص جديد").unwrap();
        append_revision(&conn, d1.id, "local", "# حضر\nحضر [البائع]", "", "حفظ").unwrap();
        assert_eq!(revisions_for(&conn, d1.id).unwrap().len(), 1);

        // New revision supersedes and freezes the previous, copies vars.
        let d2 = open_new_revision_by_depot(&conn, 1, "تصحيح").unwrap();
        assert_eq!(d2.revision_no, 2);
        assert_eq!(d2.markdown, "# حضر\nنص جديد");
        assert_eq!(d2.reason, "تصحيح");
        assert_eq!(variables_for(&conn, d2.id).unwrap()[0].value, "محمد");

        let old = get(&conn, d1.id).unwrap().unwrap();
        assert_eq!(old.superseded_by, Some(d2.id));
        assert_eq!(old.frozen, 1);
        assert!(
            save_markdown(&conn, d1.id, "x").is_err(),
            "frozen draft must refuse saves"
        );

        // by_depot returns the current (new) revision.
        assert_eq!(by_depot(&conn, 1).unwrap().unwrap().id, d2.id);
        assert_eq!(versions_by_depot(&conn, 1).unwrap().len(), 2);
        assert_eq!(latest_revision_by_depot(&conn, 1).unwrap(), 2);

        record_working_copy(&conn, d2.id, "fp1", "sha1", None).unwrap();
        let cur = by_depot(&conn, 1).unwrap().unwrap();
        assert_eq!(cur.working_copy_fingerprint, "fp1");

        freeze(&conn, d2.id).unwrap();
        assert!(save_markdown(&conn, d2.id, "y").is_err());
        assert!(open_new_revision_by_depot(&conn, 999, "x").is_err());
    }
}
