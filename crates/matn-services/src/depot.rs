//! Deposit intake service — `DepotServiceMixin` core flows
//! (`ce/services/depot_service.py`): type registry, required-document
//! policy, depot creation with seeded document rows, document
//! flagging/attaching (vault-backed), completeness confirmation,
//! attachment verification, and post-decrypt search.

use crate::numbering::{docs_enforced, require_depot};
use matn_domain::lifecycle::State;
use matn_storage::audit::append_with_vault as audit_append_with_vault;
use matn_storage::error::{Result, StorageError};
use matn_storage::repos::{actes, depots, misc};
use matn_storage::utcnow;
use matn_storage::vault::Vault;
use rusqlite::Connection;

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

const DOCS_POLICY_PREFIX: &str = "docs.enforce_type.";

/// MIME sniffing by extension first, then magic bytes (reference
/// `_mime_of` in `services/common.py`).
pub fn mime_of(filename: &str, payload: &[u8]) -> &'static str {
    let ext = filename
        .rsplit('.')
        .next()
        .filter(|e| !e.is_empty() && e.len() < filename.len())
        .map(|e| format!(".{}", e.to_lowercase()))
        .unwrap_or_default();
    if ext == ".pdf" || payload.starts_with(b"%PDF") {
        "application/pdf"
    } else if ext == ".jpg" || ext == ".jpeg" || payload.starts_with(&[0xff, 0xd8, 0xff]) {
        "image/jpeg"
    } else if ext == ".png" || payload.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else {
        "application/octet-stream"
    }
}

pub fn create_type(conn: &Connection, label: &str, group_code: &str) -> Result<i64> {
    misc::type_acte_ensure(conn, label, group_code)
}

pub fn add_required_document(
    conn: &Connection,
    type_label: &str,
    label: &str,
    mandatory: bool,
) -> Result<()> {
    let type_row = misc::type_acte_by_label(conn, type_label)?
        .ok_or_else(|| msg(format!("نوع العقد غير موجود: {type_label}")))?;
    let position = depots::required_count(conn)?;
    conn.execute(
        "INSERT INTO doc_required(type_acte_id, label, mandatory, position) VALUES(?1, ?2, ?3, ?4)",
        rusqlite::params![type_row.id, label, i64::from(mandatory), position],
    )?;
    Ok(())
}

pub fn type_docs_enforced(conn: &Connection, type_acte_id: i64) -> Result<bool> {
    docs_enforced(conn, type_acte_id)
}

pub fn set_docs_enforced(conn: &Connection, type_acte_id: i64, enforced: bool) -> Result<()> {
    misc::setting_set(
        conn,
        &format!("{DOCS_POLICY_PREFIX}{type_acte_id}"),
        if enforced { "1" } else { "0" },
    )
}

#[derive(Debug, Clone, Default)]
pub struct CreateDepotOptions {
    pub declared_value: f64,
    pub received_at: Option<String>,
    pub actor: String,
    pub phone1: String,
    pub phone2: String,
    pub note: String,
    pub priority: i64,
}

pub fn create_depot(
    conn: &Connection,
    vault: &Vault,
    party1: &str,
    party2: &str,
    type_label: &str,
    opts: &CreateDepotOptions,
) -> Result<i64> {
    let actor = if opts.actor.is_empty() {
        "local"
    } else {
        &opts.actor
    };
    let type_id = match misc::type_acte_by_label(conn, type_label)? {
        Some(row) => row.id,
        None => misc::type_acte_ensure(conn, type_label, "")?,
    };
    let today = utcnow().chars().take(10).collect::<String>();
    let received_at = opts
        .received_at
        .as_ref()
        .filter(|d| !d.trim().is_empty())
        .cloned()
        .unwrap_or_else(|| today.clone());
    let year: i64 = received_at
        .chars()
        .take(4)
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    let ref_no = depots::next_ref(conn, year)?;
    let depot_id = depots::create(
        conn,
        &depots::DepotRow {
            id: 0,
            ref_no,
            year,
            received_at: received_at.clone(),
            party1: party1.trim().to_string(),
            party2: party2.trim().to_string(),
            phone1: opts.phone1.clone(),
            phone2: opts.phone2.clone(),
            type_acte_id: type_id,
            declared_value: opts.declared_value,
            priority: opts.priority,
            assigned_to: String::new(),
            note: opts.note.clone(),
            complete: 0,
            signature_at: String::new(),
            state: State::Deposit.code().to_string(),
            created_at: utcnow(),
            is_approved: 0,
            approved_at: String::new(),
            is_indexed: 0,
            indexed_at: String::new(),
            signing_date_rule: String::new(),
        },
    )?;
    for doc in depots::required_for_type(conn, type_id)? {
        depots::mark_document_received(conn, depot_id, &doc.label, false)?;
    }
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "depot.create",
        "depot",
        &depot_id.to_string(),
        &format!("type={type_label} value={:?}", opts.declared_value),
        "REQ-STATE-01",
    )?;
    Ok(depot_id)
}

/// Flag only — never satisfies the gate by itself (reference warning kept).
pub fn mark_document(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
    label: &str,
    received: bool,
) -> Result<()> {
    require_depot(conn, depot_id)?;
    depots::mark_document_received(conn, depot_id, label, received)?;
    audit_append_with_vault(
        conn,
        vault,
        "local",
        "depot.document",
        "depot",
        &depot_id.to_string(),
        &format!("{label}:{}", if received { "ok" } else { "missing" }),
        "REQ-VAL-01",
    )?;
    Ok(())
}

pub fn missing_documents(conn: &Connection, depot_id: i64) -> Result<Vec<String>> {
    require_depot(conn, depot_id)?;
    depots::missing_documents(conn, depot_id)
}

pub fn docs_completeness(conn: &Connection, depot_id: i64) -> Result<depots::DocsCompleteness> {
    let depot = require_depot(conn, depot_id)?;
    let required = depots::required_for_type(conn, depot.type_acte_id)?;
    let docs = depots::documents_for_depot(conn, depot_id)?;
    Ok(depots::docs_completeness_core(
        depot.complete != 0,
        &required,
        &docs,
        docs_enforced(conn, depot.type_acte_id)?,
    ))
}

/// Informational confirmation only — never advances the lifecycle state.
pub fn confirm_docs_complete(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
    complete: bool,
    actor: &str,
) -> Result<depots::DocsCompleteness> {
    require_depot(conn, depot_id)?;
    let flag = i64::from(complete);
    depots::set_complete(conn, depot_id, complete)?;
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "docs.completeness",
        "depot",
        &depot_id.to_string(),
        &format!("user_confirmed={flag}"),
        "REQ-VAL-01",
    )?;
    docs_completeness(conn, depot_id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachOutcome {
    pub label: String,
    pub uuid: String,
    pub sha256: String,
    pub bytes: i64,
    pub mime: String,
}

const ALLOWED_DOC_MIME: [&str; 3] = ["application/pdf", "image/jpeg", "image/png"];

pub fn attach_document(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
    label: &str,
    filename: &str,
    payload: &[u8],
    mime: &str,
    actor: &str,
) -> Result<AttachOutcome> {
    require_depot(conn, depot_id)?;
    if payload.is_empty() {
        return Err(msg("ملف فارغ"));
    }
    let mime = if mime.is_empty() {
        mime_of(filename, payload)
    } else {
        mime
    };
    if !ALLOWED_DOC_MIME.contains(&mime) {
        return Err(msg("صيغة غير مسموحة: يُقبل PDF أو JPG أو PNG فقط"));
    }
    let stored = vault.store(payload, "docs", None)?;
    let original_name = std::path::Path::new(filename)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| filename.to_string());
    depots::attach_document(
        conn,
        depot_id,
        label,
        &stored.uuid,
        &stored.sha256,
        stored.bytes as i64,
        mime,
        &original_name,
    )?;
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "docs.attach",
        "depot",
        &depot_id.to_string(),
        &format!(
            "{label} sha256={}… bytes={}",
            stored.sha256.chars().take(16).collect::<String>(),
            stored.bytes
        ),
        "REQ-VAL-01",
    )?;
    Ok(AttachOutcome {
        label: label.to_string(),
        uuid: stored.uuid,
        sha256: stored.sha256,
        bytes: stored.bytes as i64,
        mime: mime.to_string(),
    })
}

pub fn detach_document(conn: &Connection, vault: &Vault, depot_id: i64, label: &str) -> Result<()> {
    require_depot(conn, depot_id)?;
    if depots::detach_document(conn, depot_id, label)? {
        audit_append_with_vault(
            conn,
            vault,
            "local",
            "docs.detach",
            "depot",
            &depot_id.to_string(),
            label,
            "REQ-VAL-01",
        )?;
    }
    Ok(())
}

fn attachment_rel(uuid: &str) -> String {
    let prefix: String = uuid.chars().take(2).collect();
    format!("docs/{prefix}/{uuid}.docs")
}

pub fn document_bytes(conn: &Connection, vault: &Vault, depot_document_id: i64) -> Result<Vec<u8>> {
    let row = depots::document_get(conn, depot_document_id)?
        .filter(|r| !r.stored_uuid.is_empty())
        .ok_or_else(|| msg("لا يوجد مرفق لهذا السطر"))?;
    vault.read(&attachment_rel(&row.stored_uuid), None)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BadAttachment {
    pub label: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub checked: usize,
    pub bad: Vec<BadAttachment>,
    pub ok: bool,
}

/// Every attachment must exist in the vault with a matching SHA-256.
pub fn verify_attachments(conn: &Connection, vault: &Vault, depot_id: i64) -> Result<VerifyReport> {
    let rows: Vec<depots::DepotDocumentRow> = depots::documents_for_depot(conn, depot_id)?
        .into_iter()
        .filter(|d| !d.stored_uuid.is_empty())
        .collect();
    let mut checked = 0usize;
    let mut bad = Vec::new();
    for row in &rows {
        match vault.read(&attachment_rel(&row.stored_uuid), None) {
            Err(_) => bad.push(BadAttachment {
                label: row.label.clone(),
                reason: "missing-or-locked".into(),
            }),
            Ok(payload) => {
                checked += 1;
                if !row.sha256.is_empty() && matn_domain::sha256_hex(&payload) != row.sha256 {
                    bad.push(BadAttachment {
                        label: row.label.clone(),
                        reason: "hash-mismatch".into(),
                    });
                }
            }
        }
    }
    Ok(VerifyReport {
        checked,
        bad: bad.clone(),
        ok: bad.is_empty(),
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct DepotSearchRow {
    pub depot: depots::DepotRow,
    pub missing: Vec<String>,
    pub missing_count: usize,
    pub completeness: depots::DocsCompleteness,
    pub acte: Option<actes::ActeRow>,
}

/// Post-decrypt search (reference `search_depots`): scans decrypted
/// rows because party names are sealed at rest.
pub fn search_depots(
    conn: &Connection,
    query: &str,
    state: Option<&str>,
    only_missing: bool,
    limit: i64,
) -> Result<Vec<DepotSearchRow>> {
    let needle = query.trim().to_lowercase();
    let mut rows = Vec::new();
    for depot in depots::all_recent_first(conn)? {
        if let Some(wanted) = state {
            if depot.state != wanted {
                continue;
            }
        }
        let missing = depots::missing_documents(conn, depot.id)?;
        if only_missing && missing.is_empty() {
            continue;
        }
        let acte = actes::by_depot(conn, depot.id)?;
        let mut haystack = vec![
            depot.ref_no.to_string(),
            depot.party1.clone(),
            depot.party2.clone(),
            depot.note.clone(),
            depot.received_at.clone(),
        ];
        if let Some(a) = &acte {
            haystack.push(format!("{} {} {}", a.repertoire, a.num, a.year));
        }
        if !needle.is_empty() && !haystack.join(" ").to_lowercase().contains(&needle) {
            continue;
        }
        let completeness = docs_completeness(conn, depot.id)?;
        let missing_count = completeness.missing_documents.len();
        rows.push(DepotSearchRow {
            depot,
            missing,
            missing_count,
            completeness,
            acte,
        });
        if limit > 0 && rows.len() as i64 >= limit {
            break;
        }
    }
    Ok(rows)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowupSettings {
    pub stale_days: i64,
    pub reminder_days: i64,
    pub channel: String,
}

fn clamped_setting(conn: &Connection, key: &str, default: i64) -> i64 {
    let raw = misc::setting_get(conn, key, None)
        .ok()
        .flatten()
        .unwrap_or_else(|| default.to_string());
    raw.trim().parse::<i64>().unwrap_or(default).clamp(1, 365)
}

pub fn followup_settings(conn: &Connection) -> Result<FollowupSettings> {
    Ok(FollowupSettings {
        stale_days: clamped_setting(conn, "followup.stale_days", 3),
        reminder_days: clamped_setting(conn, "followup.reminder_days", 7),
        channel: misc::setting_get(conn, "followup.channel", Some("هاتف"))?
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "هاتف".to_string()),
    })
}

pub fn set_followup_settings(
    conn: &Connection,
    stale_days: Option<i64>,
    reminder_days: Option<i64>,
    channel: Option<&str>,
) -> Result<FollowupSettings> {
    if let Some(v) = stale_days {
        misc::setting_set(conn, "followup.stale_days", &v.clamp(1, 365).to_string())?;
    }
    if let Some(v) = reminder_days {
        misc::setting_set(conn, "followup.reminder_days", &v.clamp(1, 365).to_string())?;
    }
    if let Some(c) = channel {
        misc::setting_set(conn, "followup.channel", c)?;
    }
    followup_settings(conn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use matn_storage::open_memory;
    use std::path::PathBuf;

    fn test_vault(tag: &str) -> (Vault, PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("matn-depot-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Vault::plain(&dir).unwrap(), dir)
    }

    const PDF: &[u8] = b"%PDF-1.4 fake-id-document";

    fn seeded(conn: &Connection, vault: &Vault) -> i64 {
        create_type(conn, "بيع عقار", "main").unwrap();
        add_required_document(conn, "بيع عقار", "الهوية", true).unwrap();
        add_required_document(conn, "بيع عقار", "الرخصة", true).unwrap();
        add_required_document(conn, "بيع عقار", "صورة شمسية", false).unwrap();
        create_depot(
            conn,
            vault,
            "أحمد بن يوسف",
            "محمد",
            "بيع عقار",
            &CreateDepotOptions {
                declared_value: 500000.0,
                received_at: Some("2026-03-01".into()),
                ..Default::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn create_and_completeness_flow() {
        let conn = open_memory().unwrap();
        let (vault, _dir) = test_vault("flow");
        let id = seeded(&conn, &vault);
        let depot = depots::get(&conn, id).unwrap().unwrap();
        assert_eq!(depot.ref_no, 1);
        assert_eq!(depot.state, "DEPOSIT");
        assert_eq!(depot_documents_count(&conn, id), 3);

        assert_eq!(
            missing_documents(&conn, id).unwrap(),
            vec!["الهوية".to_string(), "الرخصة".to_string()]
        );
        // Bare flag does not satisfy the gate.
        mark_document(&conn, &vault, id, "الهوية", true).unwrap();
        assert_eq!(missing_documents(&conn, id).unwrap().len(), 2);

        let comp = docs_completeness(&conn, id).unwrap();
        assert_eq!(comp.status, "none");
        assert!(!comp.blocking, "not enforced by default");

        set_docs_enforced(&conn, depot.type_acte_id, true).unwrap();
        let comp = docs_completeness(&conn, id).unwrap();
        assert!(comp.blocking);

        let comp = confirm_docs_complete(&conn, &vault, id, true, "local").unwrap();
        assert_eq!(comp.status, "user_confirmed");
        assert!(comp.user_confirmed);
    }

    fn depot_documents_count(conn: &Connection, depot_id: i64) -> usize {
        depots::documents_for_depot(conn, depot_id).unwrap().len()
    }

    #[test]
    fn attach_verify_detach_roundtrip() {
        let conn = open_memory().unwrap();
        let (vault, root) = test_vault("attach");
        let id = seeded(&conn, &vault);

        let bad = attach_document(
            &conn,
            &vault,
            id,
            "الهوية",
            "evil.exe",
            b"MZxxxx",
            "",
            "local",
        );
        assert!(bad.is_err(), "exe must be refused");

        let out =
            attach_document(&conn, &vault, id, "الهوية", "بطاقة.pdf", PDF, "", "local").unwrap();
        assert_eq!(out.mime, "application/pdf");
        assert_eq!(out.bytes, PDF.len() as i64);
        assert_eq!(out.sha256, matn_domain::sha256_hex(PDF));
        assert_eq!(
            missing_documents(&conn, id).unwrap(),
            vec!["الرخصة".to_string()]
        );

        let report = verify_attachments(&conn, &vault, id).unwrap();
        assert!(report.ok);
        assert_eq!(report.checked, 1);

        let row = depots::document_by_label(&conn, id, "الهوية")
            .unwrap()
            .unwrap();
        assert_eq!(document_bytes(&conn, &vault, row.id).unwrap(), PDF);

        // Tamper with the vault file → hash-mismatch detected.
        let rel = format!("docs/{}/{}.docs", &out.uuid[..2], out.uuid);
        std::fs::write(vault.path(&rel).unwrap(), b"tampered").unwrap();
        let report = verify_attachments(&conn, &vault, id).unwrap();
        assert!(!report.ok);
        assert_eq!(report.bad.len(), 1);
        assert_eq!(report.bad[0].reason, "hash-mismatch");

        detach_document(&conn, &vault, id, "الهوية").unwrap();
        assert_eq!(missing_documents(&conn, id).unwrap().len(), 2);
        let report = verify_attachments(&conn, &vault, id).unwrap();
        assert!(report.ok);
        assert_eq!(report.checked, 0);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn search_and_mime() {
        assert_eq!(mime_of("x.PDF", b""), "application/pdf");
        assert_eq!(mime_of("x.bin", b"%PDF-"), "application/pdf");
        assert_eq!(mime_of("a.jpeg", b""), "image/jpeg");
        assert_eq!(mime_of("a.bin", &[0xff, 0xd8, 0xff, 0x00]), "image/jpeg");
        assert_eq!(mime_of("a.png", b""), "image/png");
        assert_eq!(mime_of("a.gif", b"GIF8"), "application/octet-stream");

        let conn = open_memory().unwrap();
        let (vault, _dir) = test_vault("search");
        let id = seeded(&conn, &vault);
        let hits = search_depots(&conn, "أحمد", None, false, 500).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].depot.id, id);
        assert_eq!(hits[0].missing_count, 2);
        assert!(search_depots(&conn, "لا أحد", None, false, 500)
            .unwrap()
            .is_empty());
        assert_eq!(
            search_depots(&conn, "", Some("DEPOSIT"), true, 500)
                .unwrap()
                .len(),
            1
        );
        assert!(search_depots(&conn, "", Some("APPROVED"), false, 500)
            .unwrap()
            .is_empty());
        assert!(
            search_depots(&conn, "1", None, false, 500).unwrap().len() >= 1,
            "ref_no searchable"
        );
    }

    #[test]
    fn followup_settings_clamped() {
        let conn = open_memory().unwrap();
        let s = followup_settings(&conn).unwrap();
        assert_eq!(
            (s.stale_days, s.reminder_days, s.channel.as_str()),
            (3, 7, "هاتف")
        );
        let s = set_followup_settings(&conn, Some(9999), Some(0), Some("بريد")).unwrap();
        assert_eq!(
            (s.stale_days, s.reminder_days, s.channel.as_str()),
            (365, 1, "بريد")
        );
        misc::setting_set(&conn, "followup.stale_days", "ليس عددا").unwrap();
        assert_eq!(followup_settings(&conn).unwrap().stale_days, 3);
    }
}
