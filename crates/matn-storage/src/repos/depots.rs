//! Deposits and their satellite tables — `DepotRepo`, `DocRequiredRepo`,
//! `DepotDocumentRepo`, `SigningDateRepo`, `FollowupRepo`, plus the pure
//! document-completeness cores from `depot_service`.
//!
//! Invariants kept: a required document counts as present only when a
//! real attachment with a SHA-256 exists (never a bare «received» flag);
//! followups are append-only; signing dates are replaced wholesale per
//! depot in sequence order.

use super::{flt, num, opt_num, opt_txt, txt};
use crate::error::Result;
use crate::utcnow;
use rusqlite::{params, Connection, OptionalExtension};

#[derive(Debug, Clone, PartialEq)]
pub struct DepotRow {
    pub id: i64,
    pub ref_no: i64,
    pub year: i64,
    pub received_at: String,
    pub party1: String,
    pub party2: String,
    pub phone1: String,
    pub phone2: String,
    pub type_acte_id: i64,
    pub declared_value: f64,
    pub priority: i64,
    pub assigned_to: String,
    pub note: String,
    pub complete: i64,
    pub signature_at: String,
    pub state: String,
    pub created_at: String,
    pub is_approved: i64,
    pub approved_at: String,
    pub is_indexed: i64,
    pub indexed_at: String,
    pub signing_date_rule: String,
}

const DEPOT_COLS: &str = "id, ref_no, year, received_at, party1, party2, phone1, phone2, type_acte_id, \
    declared_value, priority, assigned_to, note, complete, signature_at, state, created_at, is_approved, \
    approved_at, is_indexed, indexed_at, signing_date_rule";

fn depot_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<DepotRow> {
    Ok(DepotRow {
        id: row.get("id")?,
        ref_no: num(row, "ref_no")?,
        year: num(row, "year")?,
        received_at: txt(row, "received_at")?,
        party1: txt(row, "party1")?,
        party2: txt(row, "party2")?,
        phone1: txt(row, "phone1")?,
        phone2: txt(row, "phone2")?,
        type_acte_id: num(row, "type_acte_id")?,
        declared_value: flt(row, "declared_value")?,
        priority: num(row, "priority")?,
        assigned_to: txt(row, "assigned_to")?,
        note: txt(row, "note")?,
        complete: num(row, "complete")?,
        signature_at: txt(row, "signature_at")?,
        state: txt(row, "state")?,
        created_at: txt(row, "created_at")?,
        is_approved: num(row, "is_approved")?,
        approved_at: txt(row, "approved_at")?,
        is_indexed: num(row, "is_indexed")?,
        indexed_at: txt(row, "indexed_at")?,
        signing_date_rule: txt(row, "signing_date_rule")?,
    })
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<DepotRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {DEPOT_COLS} FROM depot WHERE id = ?1"),
            params![id],
            depot_from,
        )
        .optional()?)
}

pub fn create(conn: &Connection, d: &DepotRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO depot(ref_no, year, received_at, party1, party2, phone1, phone2, type_acte_id, \
         declared_value, priority, assigned_to, note, complete, signature_at, state, created_at, \
         is_approved, approved_at, is_indexed, indexed_at, signing_date_rule) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
        params![
            d.ref_no, d.year, d.received_at, d.party1, d.party2, d.phone1, d.phone2, d.type_acte_id,
            d.declared_value, d.priority, d.assigned_to, d.note, d.complete, d.signature_at, d.state,
            d.created_at, d.is_approved, d.approved_at, d.is_indexed, d.indexed_at, d.signing_date_rule
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn all(conn: &Connection) -> Result<Vec<DepotRow>> {
    let mut stmt = conn.prepare(&format!("SELECT {DEPOT_COLS} FROM depot ORDER BY id"))?;
    let rows = stmt
        .query_map([], depot_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Newest-received first (the reference search listing order).
pub fn all_recent_first(conn: &Connection) -> Result<Vec<DepotRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DEPOT_COLS} FROM depot ORDER BY received_at DESC, id DESC"
    ))?;
    let rows = stmt
        .query_map([], depot_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn by_state(conn: &Connection, state: &str) -> Result<Vec<DepotRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DEPOT_COLS} FROM depot WHERE state = ?1 ORDER BY id"
    ))?;
    let rows = stmt
        .query_map(params![state], depot_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Next per-year reference number (max + 1).
pub fn next_ref(conn: &Connection, year: i64) -> Result<i64> {
    let m: i64 = conn.query_row(
        "SELECT COALESCE(MAX(ref_no), 0) FROM depot WHERE year = ?1",
        params![year],
        |r| r.get(0),
    )?;
    Ok(m + 1)
}

pub fn set_state(conn: &Connection, depot_id: i64, state: &str) -> Result<()> {
    conn.execute(
        "UPDATE depot SET state = ?1 WHERE id = ?2",
        params![state, depot_id],
    )?;
    Ok(())
}

pub fn set_approved(conn: &Connection, depot_id: i64, approved_at: Option<&str>) -> Result<()> {
    let now;
    let at = match approved_at {
        Some(v) => v,
        None => {
            now = utcnow();
            &now
        }
    };
    conn.execute(
        "UPDATE depot SET is_approved = 1, approved_at = ?1 WHERE id = ?2",
        params![at, depot_id],
    )?;
    Ok(())
}

pub fn set_indexed(conn: &Connection, depot_id: i64, indexed_at: Option<&str>) -> Result<()> {
    let now;
    let at = match indexed_at {
        Some(v) => v,
        None => {
            now = utcnow();
            &now
        }
    };
    conn.execute(
        "UPDATE depot SET is_indexed = 1, indexed_at = ?1 WHERE id = ?2",
        params![at, depot_id],
    )?;
    Ok(())
}

pub fn set_signing_date_rule(conn: &Connection, depot_id: i64, rule: &str) -> Result<()> {
    conn.execute(
        "UPDATE depot SET signing_date_rule = ?1 WHERE id = ?2",
        params![rule, depot_id],
    )?;
    Ok(())
}

pub fn set_complete(conn: &Connection, depot_id: i64, complete: bool) -> Result<()> {
    conn.execute(
        "UPDATE depot SET complete = ?1 WHERE id = ?2",
        params![i64::from(complete), depot_id],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Required documents (per acte type)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocRequiredRow {
    pub id: i64,
    pub type_acte_id: i64,
    pub label: String,
    pub mandatory: i64,
    pub position: i64,
}

pub fn required_count(conn: &Connection) -> Result<i64> {
    Ok(
        conn.query_row("SELECT COUNT(*) FROM doc_required", [], |r| {
            r.get::<_, i64>(0)
        })?,
    )
}

pub fn required_for_type(conn: &Connection, type_acte_id: i64) -> Result<Vec<DocRequiredRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, type_acte_id, label, mandatory, position FROM doc_required \
         WHERE type_acte_id = ?1 ORDER BY position, id",
    )?;
    let rows = stmt
        .query_map(params![type_acte_id], |row| {
            Ok(DocRequiredRow {
                id: row.get("id")?,
                type_acte_id: num(row, "type_acte_id")?,
                label: txt(row, "label")?,
                mandatory: num(row, "mandatory")?,
                position: num(row, "position")?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Attached documents
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DepotDocumentRow {
    pub id: i64,
    pub depot_id: i64,
    pub label: String,
    pub stored_uuid: String,
    pub received: i64,
    pub sha256: String,
    pub bytes: i64,
    pub mime: String,
    pub original_name: String,
    pub attached_at: String,
}

const DOC_COLS: &str =
    "id, depot_id, label, stored_uuid, received, sha256, bytes, mime, original_name, attached_at";

fn doc_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<DepotDocumentRow> {
    Ok(DepotDocumentRow {
        id: row.get("id")?,
        depot_id: num(row, "depot_id")?,
        label: txt(row, "label")?,
        stored_uuid: txt(row, "stored_uuid")?,
        received: num(row, "received")?,
        sha256: txt(row, "sha256")?,
        bytes: num(row, "bytes")?,
        mime: txt(row, "mime")?,
        original_name: txt(row, "original_name")?,
        attached_at: txt(row, "attached_at")?,
    })
}

pub fn documents_for_depot(conn: &Connection, depot_id: i64) -> Result<Vec<DepotDocumentRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DOC_COLS} FROM depot_document WHERE depot_id = ?1 ORDER BY id"
    ))?;
    let rows = stmt
        .query_map(params![depot_id], doc_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn document_get(conn: &Connection, id: i64) -> Result<Option<DepotDocumentRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {DOC_COLS} FROM depot_document WHERE id = ?1"),
            params![id],
            doc_from,
        )
        .optional()?)
}

/// Clear an attachment (flag + stored payload reference), keeping the row.
pub fn detach_document(conn: &Connection, depot_id: i64, label: &str) -> Result<bool> {
    match document_by_label(conn, depot_id, label)? {
        None => Ok(false),
        Some(existing) => {
            conn.execute(
                "UPDATE depot_document SET received = 0, stored_uuid = '', sha256 = '', bytes = 0, \
                 mime = '', original_name = '', attached_at = '' WHERE id = ?1",
                params![existing.id],
            )?;
            Ok(true)
        }
    }
}

pub fn document_by_label(
    conn: &Connection,
    depot_id: i64,
    label: &str,
) -> Result<Option<DepotDocumentRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {DOC_COLS} FROM depot_document WHERE depot_id = ?1 AND label = ?2"),
            params![depot_id, label],
            doc_from,
        )
        .optional()?)
}

/// Flag a document received/not. A flag alone never satisfies the gate:
/// only a stored attachment with a hash does (see `missing_documents`).
pub fn mark_document_received(
    conn: &Connection,
    depot_id: i64,
    label: &str,
    received: bool,
) -> Result<()> {
    let flag = i64::from(received);
    if let Some(existing) = document_by_label(conn, depot_id, label)? {
        conn.execute(
            "UPDATE depot_document SET received = ?1 WHERE id = ?2",
            params![flag, existing.id],
        )?;
    } else {
        conn.execute(
            "INSERT INTO depot_document(depot_id, label, received, stored_uuid) VALUES(?1, ?2, ?3, '')",
            params![depot_id, label, flag],
        )?;
    }
    Ok(())
}

/// Attach a stored payload (vault step): upsert by (depot, label).
pub fn attach_document(
    conn: &Connection,
    depot_id: i64,
    label: &str,
    stored_uuid: &str,
    sha256: &str,
    bytes: i64,
    mime: &str,
    original_name: &str,
) -> Result<()> {
    let now = utcnow();
    if let Some(existing) = document_by_label(conn, depot_id, label)? {
        conn.execute(
            "UPDATE depot_document SET stored_uuid = ?1, sha256 = ?2, bytes = ?3, mime = ?4, \
             original_name = ?5, received = 1, attached_at = ?6 WHERE id = ?7",
            params![
                stored_uuid,
                sha256,
                bytes,
                mime,
                original_name,
                now,
                existing.id
            ],
        )?;
    } else {
        conn.execute(
            "INSERT INTO depot_document(depot_id, label, stored_uuid, received, sha256, bytes, mime, \
             original_name, attached_at) VALUES(?1, ?2, ?3, 1, ?4, ?5, ?6, ?7, ?8)",
            params![depot_id, label, stored_uuid, sha256, bytes, mime, original_name, now],
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Pure completeness cores (depot_service.missing_documents / docs_completeness)
// ---------------------------------------------------------------------------

/// Mandatory required labels with no hashed attachment.
pub fn missing_documents_core(
    required: &[DocRequiredRow],
    docs: &[DepotDocumentRow],
) -> Vec<String> {
    let attached: Vec<&str> = docs
        .iter()
        .filter(|d| !d.stored_uuid.is_empty() && !d.sha256.is_empty())
        .map(|d| d.label.as_str())
        .collect();
    required
        .iter()
        .filter(|r| r.mandatory != 0 && !attached.contains(&r.label.as_str()))
        .map(|r| r.label.clone())
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocsCompleteness {
    pub status: String,
    pub label: String,
    pub user_confirmed: bool,
    pub attached_count: usize,
    pub total_expected: usize,
    pub docs_enforced: bool,
    pub missing_documents: Vec<String>,
    pub blocking: bool,
}

/// Optional by default; enforced only when the acte type opts in.
pub fn docs_completeness_core(
    user_confirmed: bool,
    required: &[DocRequiredRow],
    docs: &[DepotDocumentRow],
    enforced: bool,
) -> DocsCompleteness {
    let attached_count = docs
        .iter()
        .filter(|d| !d.stored_uuid.is_empty() && !d.sha256.is_empty())
        .count();
    let missing = missing_documents_core(required, docs);
    let (status, label) = if user_confirmed {
        ("user_confirmed", "الملف مستكمل حسب تأكيد المستخدم")
    } else if attached_count > 0 {
        ("has_attachments", "توجد وثائق مرفقة")
    } else {
        ("none", "لا توجد وثائق مرفقة")
    };
    DocsCompleteness {
        status: status.to_string(),
        label: label.to_string(),
        user_confirmed,
        attached_count,
        total_expected: required.len(),
        docs_enforced: enforced,
        blocking: enforced && !missing.is_empty(),
        missing_documents: missing,
    }
}

/// DB wrapper: enforced flag comes from the type-level setting in the
/// service layer (Phase 2); here it is passed through unchanged.
pub fn missing_documents(conn: &Connection, depot_id: i64) -> Result<Vec<String>> {
    let depot = get(conn, depot_id)?;
    match depot {
        None => Ok(Vec::new()),
        Some(d) => {
            let required = required_for_type(conn, d.type_acte_id)?;
            let docs = documents_for_depot(conn, depot_id)?;
            Ok(missing_documents_core(&required, &docs))
        }
    }
}

// ---------------------------------------------------------------------------
// Signing dates (ordered, replace-all per depot)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigningDateRow {
    pub id: i64,
    pub depot_id: i64,
    pub seq: i64,
    pub signed_at: String,
    pub party_label: String,
    pub note: String,
    pub is_designated: i64,
    pub created_at: String,
}

pub struct SigningDateInput {
    pub seq: Option<i64>,
    pub signed_at: String,
    pub party_label: String,
    pub note: String,
    pub is_designated: bool,
}

pub fn signing_dates_for_depot(conn: &Connection, depot_id: i64) -> Result<Vec<SigningDateRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, depot_id, seq, signed_at, party_label, note, is_designated, created_at \
         FROM signing_date WHERE depot_id = ?1 ORDER BY seq, id",
    )?;
    let rows = stmt
        .query_map(params![depot_id], |row| {
            Ok(SigningDateRow {
                id: row.get("id")?,
                depot_id: num(row, "depot_id")?,
                seq: num(row, "seq")?,
                signed_at: txt(row, "signed_at")?,
                party_label: txt(row, "party_label")?,
                note: txt(row, "note")?,
                is_designated: num(row, "is_designated")?,
                created_at: txt(row, "created_at")?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Delete-and-reinsert with sequence numbers (input seq wins, else position).
pub fn replace_signing_dates(
    conn: &Connection,
    depot_id: i64,
    items: &[SigningDateInput],
) -> Result<Vec<SigningDateRow>> {
    conn.execute(
        "DELETE FROM signing_date WHERE depot_id = ?1",
        params![depot_id],
    )?;
    let now = utcnow();
    for (idx, item) in items.iter().enumerate() {
        let seq = item.seq.unwrap_or((idx + 1) as i64);
        conn.execute(
            "INSERT INTO signing_date(depot_id, seq, signed_at, party_label, note, is_designated, created_at) \
             VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![depot_id, seq, item.signed_at, item.party_label, item.note, i64::from(item.is_designated), now],
        )?;
    }
    signing_dates_for_depot(conn, depot_id)
}

// ---------------------------------------------------------------------------
// Followups (append-only log)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowupRow {
    pub id: i64,
    pub depot_id: i64,
    pub kind: String,
    pub channel: String,
    pub contact: String,
    pub outcome: String,
    pub note: String,
    pub next_action_at: String,
    pub missing_count: i64,
    pub actor: String,
    pub created_at: String,
}

const FOLLOWUP_COLS: &str = "id, depot_id, kind, channel, contact, outcome, note, next_action_at, missing_count, actor, created_at";

fn followup_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<FollowupRow> {
    Ok(FollowupRow {
        id: row.get("id")?,
        depot_id: num(row, "depot_id")?,
        kind: txt(row, "kind")?,
        channel: txt(row, "channel")?,
        contact: txt(row, "contact")?,
        outcome: txt(row, "outcome")?,
        note: txt(row, "note")?,
        next_action_at: txt(row, "next_action_at")?,
        missing_count: num(row, "missing_count")?,
        actor: txt(row, "actor")?,
        created_at: txt(row, "created_at")?,
    })
}

pub fn append_followup(conn: &Connection, f: &FollowupRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO depot_followup(depot_id, kind, channel, contact, outcome, note, next_action_at, \
         missing_count, actor, created_at) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            f.depot_id, f.kind, f.channel, f.contact, f.outcome, f.note, f.next_action_at,
            f.missing_count, f.actor, f.created_at
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn followups_for_depot(conn: &Connection, depot_id: i64) -> Result<Vec<FollowupRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {FOLLOWUP_COLS} FROM depot_followup WHERE depot_id = ?1 ORDER BY created_at, id"
    ))?;
    let rows = stmt
        .query_map(params![depot_id], followup_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn last_followup_for_depot(conn: &Connection, depot_id: i64) -> Result<Option<FollowupRow>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {FOLLOWUP_COLS} FROM depot_followup WHERE depot_id = ?1 \
                 ORDER BY created_at DESC, id DESC LIMIT 1"
            ),
            params![depot_id],
            followup_from,
        )
        .optional()?)
}

pub fn recent_followups(conn: &Connection, limit: i64) -> Result<Vec<FollowupRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {FOLLOWUP_COLS} FROM depot_followup ORDER BY created_at DESC, id DESC LIMIT ?1"
    ))?;
    let rows = stmt
        .query_map(params![limit], followup_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Followups whose next action fell due on or before `on_or_before` (ISO text compare).
pub fn due_followups(conn: &Connection, on_or_before: &str) -> Result<Vec<FollowupRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {FOLLOWUP_COLS} FROM depot_followup WHERE next_action_at <> '' AND next_action_at <= ?1 \
         ORDER BY next_action_at"
    ))?;
    let rows = stmt
        .query_map(params![on_or_before], followup_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_memory;

    fn sample_depot() -> DepotRow {
        DepotRow {
            id: 0,
            ref_no: 7,
            year: 2026,
            received_at: "2026-03-01".into(),
            party1: "أحمد".into(),
            party2: "محمد".into(),
            phone1: String::new(),
            phone2: String::new(),
            type_acte_id: 1,
            declared_value: 1000.0,
            priority: 0,
            assigned_to: String::new(),
            note: String::new(),
            complete: 0,
            signature_at: String::new(),
            state: "DEPOSIT".into(),
            created_at: "2026-03-01T00:00:00Z".into(),
            is_approved: 0,
            approved_at: String::new(),
            is_indexed: 0,
            indexed_at: String::new(),
            signing_date_rule: String::new(),
        }
    }

    #[test]
    fn depot_numbering_and_flags() {
        let conn = open_memory().unwrap();
        conn.execute("INSERT INTO type_acte(id, label_ar) VALUES(1, 'بيع')", [])
            .unwrap();
        assert_eq!(next_ref(&conn, 2026).unwrap(), 1);
        let id = create(&conn, &sample_depot()).unwrap();
        assert_eq!(next_ref(&conn, 2026).unwrap(), 8);
        assert_eq!(next_ref(&conn, 2025).unwrap(), 1);

        set_approved(&conn, id, Some("2026-03-02T10:00:00Z")).unwrap();
        set_indexed(&conn, id, Some("2026-03-03T10:00:00Z")).unwrap();
        set_state(&conn, id, "INDEXED").unwrap();
        set_signing_date_rule(&conn, id, "single").unwrap();
        let d = get(&conn, id).unwrap().unwrap();
        assert_eq!(d.is_approved, 1);
        assert_eq!(d.approved_at, "2026-03-02T10:00:00Z");
        assert_eq!(d.is_indexed, 1);
        assert_eq!(d.state, "INDEXED");
        assert_eq!(by_state(&conn, "INDEXED").unwrap().len(), 1);
        assert_eq!(all(&conn).unwrap().len(), 1);
    }

    #[test]
    fn completeness_flag_alone_does_not_satisfy() {
        // A «received» flag is not an attachment (REQ-VAL gate).
        let conn = open_memory().unwrap();
        conn.execute(
            "INSERT INTO type_acte(id, code, label_ar) VALUES(1, 'بيع', 'بيع')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO doc_required(type_acte_id, label, mandatory, position) VALUES(1, 'الهوية', 1, 1), (1, 'الرخصة', 1, 2), (1, 'صورة', 0, 3)",
            [],
        )
        .unwrap();
        let id = create(&conn, &sample_depot()).unwrap();

        mark_document_received(&conn, id, "الهوية", true).unwrap();
        assert_eq!(
            missing_documents(&conn, id).unwrap(),
            vec!["الهوية".to_string(), "الرخصة".to_string()]
        );

        attach_document(
            &conn,
            id,
            "الهوية",
            "ab12cd",
            "deadbeef",
            120,
            "application/pdf",
            "id.pdf",
        )
        .unwrap();
        assert_eq!(
            missing_documents(&conn, id).unwrap(),
            vec!["الرخصة".to_string()]
        );

        let required = required_for_type(&conn, 1).unwrap();
        let docs = documents_for_depot(&conn, id).unwrap();
        let soft = docs_completeness_core(false, &required, &docs, false);
        assert_eq!(soft.status, "has_attachments");
        assert!(!soft.blocking, "not enforced: missing stays informational");
        assert_eq!(soft.total_expected, 3);
        let hard = docs_completeness_core(false, &required, &docs, true);
        assert!(hard.blocking);
        let confirmed = docs_completeness_core(true, &required, &docs, true);
        assert_eq!(confirmed.status, "user_confirmed");
        assert_eq!(confirmed.label, "الملف مستكمل حسب تأكيد المستخدم");
        let none = docs_completeness_core(false, &required, &[], false);
        assert_eq!(none.status, "none");
        assert_eq!(none.label, "لا توجد وثائق مرفقة");
    }

    #[test]
    fn signing_dates_and_followups() {
        let conn = open_memory().unwrap();
        conn.execute("INSERT INTO type_acte(id, label_ar) VALUES(1, 'بيع')", [])
            .unwrap();
        let id = create(&conn, &sample_depot()).unwrap();

        let items = vec![
            SigningDateInput {
                seq: None,
                signed_at: "2026-03-05".into(),
                party_label: "البائع".into(),
                note: String::new(),
                is_designated: true,
            },
            SigningDateInput {
                seq: Some(2),
                signed_at: "2026-03-06".into(),
                party_label: "المشتري".into(),
                note: String::new(),
                is_designated: false,
            },
        ];
        let rows = replace_signing_dates(&conn, id, &items).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].seq, 1);
        assert_eq!(rows[0].is_designated, 1);

        // Replace-all: second call drops previous rows.
        let rows = replace_signing_dates(&conn, id, &items[..1]).unwrap();
        assert_eq!(rows.len(), 1);

        let f = FollowupRow {
            id: 0,
            depot_id: id,
            kind: "reminder".into(),
            channel: "phone".into(),
            contact: "0550".into(),
            outcome: String::new(),
            note: "اتصال".into(),
            next_action_at: "2026-03-10".into(),
            missing_count: 2,
            actor: "local".into(),
            created_at: "2026-03-01T09:00:00Z".into(),
        };
        append_followup(&conn, &f).unwrap();
        let mut f2 = f.clone();
        f2.created_at = "2026-03-02T09:00:00Z".into();
        f2.next_action_at = "2026-04-01".into();
        append_followup(&conn, &f2).unwrap();

        assert_eq!(followups_for_depot(&conn, id).unwrap().len(), 2);
        assert_eq!(
            last_followup_for_depot(&conn, id)
                .unwrap()
                .unwrap()
                .next_action_at,
            "2026-04-01"
        );
        assert_eq!(recent_followups(&conn, 1).unwrap().len(), 1);
        let due = due_followups(&conn, "2026-03-15").unwrap();
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].next_action_at, "2026-03-10");
    }
}
