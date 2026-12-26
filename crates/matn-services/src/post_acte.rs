//! Post-acte registration, publication, delivery receipts, archiving
//! and compliance — port of `post_acte_service.py` (REQ-LEG-01/04,
//! REQ-DOC-01 / ARCH-01).
//!
//! RBAC `_require(...)` and license checks have no Rust equivalents
//! yet (security service pending); mutation flows take the actor
//! label the reference hardcodes as `"local"`.
//!
//! The designed A4 receipt PDF (`receipt_pdf.render_pdf`, fpdf-based)
//! is NOT ported yet: `delivery_receipt(as_pdf=true)` stores the DOCX
//! receipt first (exactly like the reference), then fails cleanly
//! until the Phase-2 renderer lands. `receipt_meta` — the data the
//! PDF would be drawn from — is fully ported and testable.

use crate::approval::{advance, evaluate};
use crate::numbering::require_depot;
use matn_domain::lifecycle::State;
use matn_storage::audit::{
    append_with_vault as audit_append_with_vault, entries as audit_entries, verify_chain,
};
use matn_storage::error::{Result, StorageError};
use matn_storage::json::{stringify_pretty, JsonValue};
use matn_storage::repos::{actes, depots, drafts, misc};
use matn_storage::vault::Vault;
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::path::Path;

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

const RECEIPT_FOOTER: &str = "يُسلَّم هذا الوصل مع الوثيقة، ويُحفظ أصلُه في ملف العقد.";
const RECEIPT_SIGNATURE_LINE: &str = "توقيع المستلم: .................................";

fn require_acte(conn: &Connection, depot_id: i64) -> Result<actes::ActeRow> {
    actes::by_depot(conn, depot_id)?.ok_or_else(|| msg("لا يوجد عقد مفهرس"))
}

fn acte_number_label(acte: &actes::ActeRow) -> String {
    let mut s = format!("{}/{:04}", acte.year, acte.num);
    if acte.bis != 0 {
        s.push_str(&format!(" (ملحق {})", acte.bis));
    }
    s
}

fn delivered_at_label(delivery: &misc::DeliveryRow) -> String {
    delivery
        .delivered_at
        .chars()
        .take(19)
        .collect::<String>()
        .replace('T', " ")
}

fn type_label_or_dash(conn: &Connection, depot: &depots::DepotRow) -> Result<String> {
    let label = crate::rendering::type_by_id(conn, depot.type_acte_id)?;
    Ok(if label.is_empty() {
        "—".to_string()
    } else {
        label
    })
}

fn require_delivery(
    conn: &Connection,
    acte_id: i64,
    delivery_id: i64,
) -> Result<misc::DeliveryRow> {
    match misc::delivery_get(conn, delivery_id)? {
        Some(d) if d.acte_id == acte_id => Ok(d),
        _ => Err(msg(format!("لا يوجد تسليم رقم {delivery_id} لهذا العقد"))),
    }
}

/// Mirror of `_try_advance`: evaluate the gate and advance only when
/// it passes; every failure is silent (best-effort state progression).
fn try_advance(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    target: State,
    actor: &str,
) {
    if let Ok(gate) = evaluate(conn, vault, wc_root, depot_id, target.code(), actor) {
        if gate.ok {
            let _ = advance(
                conn,
                vault,
                wc_root,
                depot_id,
                target.code(),
                actor,
                false,
                "",
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Registration / publication / delivery records
// ---------------------------------------------------------------------------

/// Record the tax-office registration reference of an indexed acte.
pub fn record_registration(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    ref_no: &str,
    ref_date: &str,
    office_name: &str,
    tax: f64,
    note: &str,
    actor: &str,
) -> Result<i64> {
    let acte = require_acte(conn, depot_id)?;
    let ref_id = misc::integration_create(
        conn,
        &misc::IntegrationRow {
            id: 0,
            acte_id: acte.id,
            kind: "registration".to_string(),
            ref_no: ref_no.to_string(),
            ref_date: ref_date.to_string(),
            office_name: office_name.to_string(),
            tax,
            note: note.to_string(),
            created_at: matn_storage::utcnow(),
        },
    )?;
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "integration.registration",
        "acte",
        &acte.id.to_string(),
        &format!("{ref_no} {office_name}"),
        "REQ-LEG-01",
    )?;
    try_advance(conn, vault, wc_root, depot_id, State::Registered, actor);
    Ok(ref_id)
}

/// Record the land-publication (conservancy) reference of an indexed acte.
pub fn record_publication(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    ref_no: &str,
    ref_date: &str,
    conservancy: &str,
    tax: f64,
    note: &str,
    actor: &str,
) -> Result<i64> {
    let acte = require_acte(conn, depot_id)?;
    let ref_id = misc::integration_create(
        conn,
        &misc::IntegrationRow {
            id: 0,
            acte_id: acte.id,
            kind: "publication".to_string(),
            ref_no: ref_no.to_string(),
            ref_date: ref_date.to_string(),
            office_name: conservancy.to_string(),
            tax,
            note: note.to_string(),
            created_at: matn_storage::utcnow(),
        },
    )?;
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "integration.publication",
        "acte",
        &acte.id.to_string(),
        &format!("{ref_no} {conservancy}"),
        "REQ-LEG-01",
    )?;
    try_advance(conn, vault, wc_root, depot_id, State::Published, actor);
    Ok(ref_id)
}

/// Register a document delivery for an indexed acte.
pub fn deliver(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    doc_kind: &str,
    recipient: &str,
    ref_no: &str,
    note: &str,
    actor: &str,
) -> Result<i64> {
    crate::security::require_active_license(
        conn,
        vault,
        "تسجيل تسليم الوثائق",
        actor,
        None,
    )?;
    let acte = require_acte(conn, depot_id)?;
    let delivery_id = misc::delivery_create(
        conn,
        &misc::DeliveryRow {
            id: 0,
            acte_id: acte.id,
            doc_kind: doc_kind.to_string(),
            ref_no: ref_no.to_string(),
            recipient: recipient.to_string(),
            delivered_at: matn_storage::utcnow(),
            state: "DELIVERED".to_string(),
            note: note.to_string(),
        },
    )?;
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "delivery.register",
        "acte",
        &acte.id.to_string(),
        &format!("{doc_kind} → {recipient}"),
        "REQ-LEG-01",
    )?;
    try_advance(conn, vault, wc_root, depot_id, State::Delivered, actor);
    Ok(delivery_id)
}

// ---------------------------------------------------------------------------
// Delivery receipts
// ---------------------------------------------------------------------------

/// All wasl_taslim prints of one acte (optionally one delivery only),
/// oldest first. Print ownership is recovered from the audit trail:
/// receipt audits carry `delivery=<id> … sha256=<16 hex>`.
pub fn receipt_prints(
    conn: &Connection,
    acte_id: i64,
    delivery_id: Option<i64>,
) -> Result<Vec<misc::GeneratedFileRow>> {
    let mut rows: Vec<misc::GeneratedFileRow> = misc::generated_for_acte(conn, acte_id, None)?
        .into_iter()
        .filter(|r| r.doc_type == "wasl_taslim")
        .collect();
    if rows.is_empty() {
        return Ok(rows);
    }
    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    for entry in audit_entries(conn, 2000)? {
        if entry.action != "delivery.receipt" && entry.action != "delivery.receipt_reprint" {
            continue;
        }
        let detail = entry.detail.as_str();
        if let Some(sha16) = detail
            .split("sha256=")
            .nth(1)
            .filter(|s| {
                s.len() >= 16
                    && s[..16]
                        .chars()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            })
            .map(|s| s[..16].to_string())
        {
            let owner = detail
                .split("delivery=")
                .nth(1)
                .map(|s| {
                    s.chars()
                        .take_while(|c| c.is_ascii_digit())
                        .collect::<String>()
                })
                .unwrap_or_default();
            owners.insert(sha16, owner);
        }
    }
    if let Some(wanted) = delivery_id {
        let wanted = wanted.to_string();
        rows.retain(|r| {
            let key: String = r.sha256.chars().take(16).collect();
            owners.get(&key).map(|o| o == &wanted).unwrap_or(false)
        });
    }
    rows.sort_by(|a, b| (a.created_at.as_str(), a.id).cmp(&(b.created_at.as_str(), b.id)));
    Ok(rows)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptPrintInfo {
    pub print_no: i64,
    pub id: i64,
    pub at: String,
    pub sha256: String,
    pub bytes: i64,
    pub reprint: bool,
}

/// Every print of one delivery receipt: number, time, fingerprint.
pub fn receipt_history(
    conn: &Connection,
    depot_id: i64,
    delivery_id: i64,
) -> Result<Vec<ReceiptPrintInfo>> {
    let acte = require_acte(conn, depot_id)?;
    require_delivery(conn, acte.id, delivery_id)?;
    Ok(receipt_prints(conn, acte.id, Some(delivery_id))?
        .into_iter()
        .enumerate()
        .map(|(i, row)| {
            let index = i as i64 + 1;
            ReceiptPrintInfo {
                print_no: index,
                id: row.id,
                at: row.created_at.clone(),
                sha256: row.sha256.clone(),
                bytes: row.bytes,
                reprint: index > 1,
            }
        })
        .collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptMeta {
    pub office_name: String,
    pub office_line: String,
    pub document_title: String,
    pub subtitle: String,
    pub statement: String,
    pub fields: Vec<(String, String)>,
    pub note: String,
    pub signature_labels: Vec<String>,
    pub footer: String,
    pub print_no: i64,
    pub digest: String,
    pub issued_at: String,
}

/// The receipt data as drawn on paper (kept separate from rendering
/// so it can be tested on its own).
pub fn receipt_meta(
    conn: &Connection,
    depot_id: i64,
    delivery_id: i64,
    print_no: i64,
    issued_at: &str,
) -> Result<ReceiptMeta> {
    let acte = require_acte(conn, depot_id)?;
    let delivery = require_delivery(conn, acte.id, delivery_id)?;
    let office = misc::get_office(conn)?;
    let depot = require_depot(conn, depot_id)?;
    let attestation = misc::attestation_by_acte(conn, acte.id)?;
    let office_line = [
        office.addr_ar.clone(),
        office.tasjil_office.clone(),
        if office.tel.is_empty() {
            String::new()
        } else {
            format!("الهاتف {}", office.tel)
        },
        office.mail.clone(),
    ]
    .iter()
    .filter(|s| !s.is_empty())
    .cloned()
    .collect::<Vec<_>>()
    .join(" · ");
    let mut fields: Vec<(String, String)> = vec![
        ("رقم العقد".to_string(), acte_number_label(&acte)),
        (
            "تاريخ العقد".to_string(),
            crate::rendering::fmt_date(&acte.act_date),
        ),
        ("نوع العقد".to_string(), type_label_or_dash(conn, &depot)?),
        (
            "الأطراف".to_string(),
            format!("{} / {}", depot.party1, depot.party2),
        ),
        ("الوثيقة المسلَّمة".to_string(), delivery.doc_kind.clone()),
        ("المستلم".to_string(), delivery.recipient.clone()),
        ("تاريخ التسليم".to_string(), delivered_at_label(&delivery)),
        (
            "مرجع التسليم".to_string(),
            if delivery.ref_no.is_empty() {
                "—".to_string()
            } else {
                delivery.ref_no.clone()
            },
        ),
    ];
    if let Some(att) = &attestation {
        fields.push((
            "بصمة النسخة المعتمدة".to_string(),
            att.docx_sha.chars().take(32).collect(),
        ));
    }
    if !delivery.note.is_empty() {
        fields.push(("ملاحظة التسليم".to_string(), delivery.note.clone()));
    }
    let digest: String = match &attestation {
        Some(att) => att.docx_sha.chars().take(32).collect(),
        None => acte.chain_hash.chars().take(32).collect(),
    };
    let digest = if digest.is_empty() {
        acte.chain_hash.chars().take(32).collect()
    } else {
        digest
    };
    Ok(ReceiptMeta {
        office_name: office.name_ar.clone(),
        office_line,
        document_title: "وصل تسليم وثيقة".to_string(),
        subtitle: if print_no == 1 {
            String::new()
        } else {
            format!("نسخة معادة رقم {print_no}")
        },
        statement: "أقرّ أنا الموقّع أدناه باستلام الوثيقة الموصوفة أعلاه، وأتحمّل مسؤولية حفظها."
            .to_string(),
        fields,
        note: RECEIPT_FOOTER.to_string(),
        signature_labels: vec!["توقيع المستلم".to_string(), "خاتم المكتب".to_string()],
        footer: "لا يُعتدّ بهذا الوصل بلا توقيع المستلم. أي كشط أو تعديل يُبطله.".to_string(),
        print_no,
        digest,
        issued_at: issued_at
            .chars()
            .take(16)
            .collect::<String>()
            .replace('T', " "),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryReceiptOutcome {
    pub id: i64,
    pub sha256: String,
    pub bytes: i64,
    pub text: String,
    pub print_no: i64,
    pub reprint: bool,
    pub issued_at: String,
    pub filename: String,
    pub pdf: Option<Vec<u8>>,
    pub renderer: Option<String>,
    pub faithful: Option<bool>,
    pub pdf_sha256: Option<String>,
    pub pdf_bytes: Option<usize>,
    pub note: Option<String>,
}

/// Issue (or reprint) a printable delivery receipt. Reprints are
/// numbered from the audit trail and cite the first print's time.
pub fn delivery_receipt(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
    delivery_id: i64,
    actor: &str,
    as_pdf: bool,
) -> Result<DeliveryReceiptOutcome> {
    crate::security::require_active_license(
        conn,
        vault,
        "إصدار وصل التسليم",
        actor,
        None,
    )?;
    let acte = require_acte(conn, depot_id)?;
    let delivery = require_delivery(conn, acte.id, delivery_id)?;
    let office = misc::get_office(conn)?;
    let depot = require_depot(conn, depot_id)?;
    let attestation = misc::attestation_by_acte(conn, acte.id)?;
    let label = type_label_or_dash(conn, &depot)?;
    let mut lines: Vec<String> = vec![
        format!("المكتب: {} — {}", office.name_ar, office.wilaya),
        format!("رقم العقد: {}", acte_number_label(&acte)),
        format!(
            "تاريخ العقد: {}",
            crate::rendering::fmt_date(&acte.act_date)
        ),
        format!("نوع العقد: {label}"),
        format!("الأطراف: {} / {}", depot.party1, depot.party2),
        format!("الوثيقة المسلَّمة: {}", delivery.doc_kind),
        format!("المستلم: {}", delivery.recipient),
        format!("تاريخ التسليم: {}", delivered_at_label(&delivery)),
        format!(
            "مرجع التسليم: {}",
            if delivery.ref_no.is_empty() {
                "—".to_string()
            } else {
                delivery.ref_no.clone()
            }
        ),
    ];
    if let Some(att) = &attestation {
        let sha32: String = att.docx_sha.chars().take(32).collect();
        lines.push(format!("بصمة النسخة المعتمدة: {sha32}…"));
    }
    if !delivery.note.is_empty() {
        lines.push(format!("ملاحظة: {}", delivery.note));
    }
    lines.push(RECEIPT_SIGNATURE_LINE.to_string());

    let previous = receipt_prints(conn, acte.id, Some(delivery_id))?;
    let print_no = previous.len() as i64 + 1;
    let issued_at = matn_storage::utcnow();
    if print_no > 1 {
        let origin_at: String = previous[0]
            .created_at
            .chars()
            .take(19)
            .collect::<String>()
            .replace('T', " ");
        lines.push(format!(
            "نسخة معادة رقم {print_no} — الأصل طُبع في {origin_at}"
        ));
    }
    let title = if print_no == 1 {
        "وصل تسليم وثيقة".to_string()
    } else {
        format!("وصل تسليم وثيقة (نسخة معادة {print_no})")
    };
    let payload = matn_receipt::build_receipt(&title, &lines, RECEIPT_FOOTER);
    let stored = vault.store(&payload, "docx", None)?;
    let filename = format!("wasl_{}.docx", acte.num);
    let file_id = misc::generated_create(
        conn,
        &misc::GeneratedFileRow {
            id: 0,
            depot_id,
            acte_id: Some(acte.id),
            doc_type: "wasl_taslim".to_string(),
            mode: "official".to_string(),
            uuid: stored.uuid.clone(),
            rel_path: stored.rel_path.clone(),
            original_name: filename.clone(),
            bytes: stored.bytes as i64,
            sha256: stored.sha256.clone(),
            template_key: String::new(),
            unresolved: 0,
            attested: 1,
            created_at: issued_at.clone(),
            created_by: actor.to_string(),
            idem_key: String::new(),
        },
    )?;
    let sha16 = &stored.sha256[..16.min(stored.sha256.len())];
    audit_append_with_vault(
        conn,
        vault,
        actor,
        if print_no == 1 {
            "delivery.receipt"
        } else {
            "delivery.receipt_reprint"
        },
        "acte",
        &acte.id.to_string(),
        &format!("delivery={delivery_id} print_no={print_no} sha256={sha16}"),
        "REQ-LEG-01",
    )?;

    let mut outcome = DeliveryReceiptOutcome {
        id: file_id,
        sha256: stored.sha256.clone(),
        bytes: stored.bytes as i64,
        text: matn_receipt::extract_text(&payload),
        print_no,
        reprint: print_no > 1,
        issued_at: issued_at.clone(),
        filename,
        pdf: None,
        renderer: None,
        faithful: None,
        pdf_sha256: None,
        pdf_bytes: None,
        note: None,
    };
    if as_pdf {
        let meta = receipt_meta(conn, depot_id, delivery_id, print_no, &issued_at)?;
        let pdf = render_receipt_pdf(&meta)?;
        let renderer = "receipt-a4";
        let faithful = true;
        audit_append_with_vault(
            conn,
            vault,
            actor,
            "delivery.receipt_pdf",
            "acte",
            &acte.id.to_string(),
            &format!(
                "delivery={delivery_id} print_no={print_no} renderer={renderer} faithful={}",
                faithful as u8
            ),
            "REQ-LEG-04",
        )?;
        outcome.pdf_sha256 = Some(matn_domain::sha256_hex(&pdf));
        outcome.pdf_bytes = Some(pdf.len());
        outcome.pdf = Some(pdf);
        outcome.renderer = Some(renderer.to_string());
        outcome.faithful = Some(faithful);
        outcome.filename = format!("wasl_{}.pdf", acte.num);
        outcome.note = Some(
            "وصل A4 مصمَّم (ترويسة المكتب، جدول حقول، خانتا توقيع) — لا حاجة إلى Word".to_string(),
        );
    }
    Ok(outcome)
}

/// Designed A4 receipt PDF — pending the Phase-2 renderer (see module
/// docs). The DOCX receipt is already stored + audited by the caller,
/// mirroring the reference's failure-after-store behavior when its
/// PDF stack is missing.
fn render_receipt_pdf(_meta: &ReceiptMeta) -> Result<Vec<u8>> {
    Err(msg(
        "تصيير وصل التسليم PDF (receipt-a4) غير مُنفَّذ بعد في هذه النسخة — \
         يُستخدم وصل DOCX الرسمي",
    ))
}

// ---------------------------------------------------------------------------
// Draft revision history (records.json input)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevisionHistoryEntry {
    pub revision_no: i64,
    pub frozen: bool,
    pub current: bool,
    pub reason: String,
    pub updated_at: String,
    pub working_copy_at: Option<String>,
    pub attestation: Option<String>,
    pub brouillon_sha: Option<String>,
    pub docx_sha: Option<String>,
}

/// Every draft version of a depot with its attestation, if any.
pub fn revision_history(conn: &Connection, depot_id: i64) -> Result<Vec<RevisionHistoryEntry>> {
    let attestations: BTreeMap<i64, misc::AttestationRow> =
        misc::attestations_for_depot(conn, depot_id)?
            .into_iter()
            .map(|a| (a.revision_no, a))
            .collect();
    Ok(drafts::versions_by_depot(conn, depot_id)?
        .into_iter()
        .map(|d| {
            let att = attestations.get(&d.revision_no);
            RevisionHistoryEntry {
                revision_no: d.revision_no,
                frozen: d.frozen != 0,
                current: d.superseded_by.is_none(),
                reason: d.reason.clone(),
                updated_at: d.updated_at.clone(),
                working_copy_at: if d.working_copy_at.is_empty() {
                    None
                } else {
                    Some(d.working_copy_at.clone())
                },
                attestation: att.map(|a| a.number.clone()),
                brouillon_sha: att.map(|a| a.brouillon_sha.clone()),
                docx_sha: att.map(|a| a.docx_sha.clone()),
            }
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Archive packages (REQ-DOC-01 / ARCH-01)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchivePackageOutcome {
    pub folder: String,
    pub files: i64,
    pub attachments: i64,
    pub generated: i64,
    pub manifest_sha256: String,
}

fn uuid_prefix(uuid: &str) -> String {
    uuid.chars().take(8).collect()
}

fn num_json<T: Into<f64>>(v: T) -> JsonValue {
    JsonValue::Number(v.into())
}

pub(crate) fn row_to_json(row: &rusqlite::Row<'_>) -> rusqlite::Result<JsonValue> {
    use rusqlite::types::ValueRef;
    let mut pairs = Vec::new();
    for (i, name) in row.as_ref().column_names().iter().enumerate() {
        let v = match row.get_ref(i)? {
            ValueRef::Null => JsonValue::Null,
            ValueRef::Integer(n) => JsonValue::Number(n as f64),
            ValueRef::Real(f) => JsonValue::Number(f),
            ValueRef::Text(t) => JsonValue::String(String::from_utf8_lossy(t).into_owned()),
            ValueRef::Blob(b) => JsonValue::String(String::from_utf8_lossy(b).into_owned()),
        };
        pairs.push((name.to_string(), v));
    }
    Ok(JsonValue::Object(pairs))
}

fn json_rows_where_id(conn: &Connection, sql: &str, id: i64) -> Result<Vec<JsonValue>> {
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(rusqlite::params![id], row_to_json)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn archive_write(
    conn: &Connection,
    vault: &Vault,
    acte_id: i64,
    folder: &str,
    name: &str,
    payload: &[u8],
    kind: &str,
    manifest: &mut Vec<JsonValue>,
) -> Result<String> {
    let digest = vault.put(&format!("archive/{folder}/{name}"), payload, None)?;
    manifest.push(JsonValue::Object(vec![
        ("file".to_string(), JsonValue::String(name.to_string())),
        ("kind".to_string(), JsonValue::String(kind.to_string())),
        ("sha256".to_string(), JsonValue::String(digest.clone())),
        ("bytes".to_string(), num_json(payload.len() as f64)),
    ]));
    misc::archive_item_create(
        conn,
        &misc::ArchiveItemRow {
            id: 0,
            acte_id,
            folder: folder.to_string(),
            rel_path: format!("archive/{folder}/{name}"),
            sha256: digest.clone(),
            created_at: matn_storage::utcnow(),
        },
    )?;
    Ok(digest)
}

/// Build one complete archive package for an acte: every official
/// generated file, every stored attachment, the records snapshot and
/// the audit slice — sealed by a manifest whose SHA-256 lands in the
/// `archive_seal` table.
pub fn archive_package(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    actor: &str,
) -> Result<ArchivePackageOutcome> {
    let acte = require_acte(conn, depot_id)?;
    let attachments = crate::depot::verify_attachments(conn, vault, depot_id)?;
    if !attachments.ok {
        return Err(msg("أرشفة مرفوضة: مرفق مفقود أو بصمته مختلفة"));
    }
    let folder = format!("{}/{:04}", acte.year, acte.num);
    let mut manifest: Vec<JsonValue> = Vec::new();

    for row in misc::generated_for_depot(conn, depot_id, Some("official"))? {
        let payload = vault.read(&row.rel_path, None)?;
        let name = format!("doc_{}_{}.docx", row.doc_type, uuid_prefix(&row.uuid));
        archive_write(
            conn,
            vault,
            acte.id,
            &folder,
            &name,
            &payload,
            "generated",
            &mut manifest,
        )?;
    }
    for doc in depots::documents_for_depot(conn, depot_id)? {
        if doc.stored_uuid.is_empty() {
            continue;
        }
        let payload = crate::depot::document_bytes(conn, vault, doc.id)?;
        let ext = match doc.mime.as_str() {
            "application/pdf" => "pdf",
            "image/jpeg" => "jpg",
            "image/png" => "png",
            _ => "bin",
        };
        let name = format!("src_{}_{}.{ext}", doc.id, uuid_prefix(&doc.stored_uuid));
        archive_write(
            conn,
            vault,
            acte.id,
            &folder,
            &name,
            &payload,
            "attachment",
            &mut manifest,
        )?;
    }

    let revisions: Vec<JsonValue> = revision_history(conn, depot_id)?
        .into_iter()
        .map(|r| {
            let opt = |v: Option<String>| match v {
                Some(s) => JsonValue::String(s),
                None => JsonValue::Null,
            };
            JsonValue::Object(vec![
                ("revision_no".to_string(), num_json(r.revision_no as f64)),
                ("frozen".to_string(), JsonValue::Bool(r.frozen)),
                ("current".to_string(), JsonValue::Bool(r.current)),
                ("reason".to_string(), JsonValue::String(r.reason)),
                ("updated_at".to_string(), JsonValue::String(r.updated_at)),
                ("working_copy_at".to_string(), opt(r.working_copy_at)),
                ("attestation".to_string(), opt(r.attestation)),
                ("brouillon_sha".to_string(), opt(r.brouillon_sha)),
                ("docx_sha".to_string(), opt(r.docx_sha)),
            ])
        })
        .collect();
    let records = JsonValue::Object(vec![
        (
            "acte".to_string(),
            JsonValue::Object(vec![
                ("id".to_string(), num_json(acte.id as f64)),
                ("num".to_string(), num_json(acte.num as f64)),
                ("year".to_string(), num_json(acte.year as f64)),
                ("bis".to_string(), num_json(acte.bis as f64)),
                (
                    "act_date".to_string(),
                    JsonValue::String(acte.act_date.clone()),
                ),
                ("pages".to_string(), num_json(acte.pages as f64)),
                (
                    "repertoire".to_string(),
                    JsonValue::String(acte.repertoire.clone()),
                ),
            ]),
        ),
        (
            "integrations".to_string(),
            JsonValue::Array(json_rows_where_id(
                conn,
                "SELECT * FROM integration_ref WHERE acte_id = ?1 ORDER BY id",
                acte.id,
            )?),
        ),
        (
            "deliveries".to_string(),
            JsonValue::Array(json_rows_where_id(
                conn,
                "SELECT * FROM delivery WHERE acte_id = ?1 ORDER BY id",
                acte.id,
            )?),
        ),
        (
            "attestations".to_string(),
            JsonValue::Array(json_rows_where_id(
                conn,
                "SELECT * FROM attestation WHERE acte_id = ?1 ORDER BY id",
                acte.id,
            )?),
        ),
        ("revisions".to_string(), JsonValue::Array(revisions)),
        (
            "documents".to_string(),
            JsonValue::Array(json_rows_where_id(
                conn,
                "SELECT * FROM depot_document WHERE depot_id = ?1 ORDER BY id",
                depot_id,
            )?),
        ),
        (
            "numbering".to_string(),
            JsonValue::Object(vec![
                ("chain_seq".to_string(), num_json(acte.chain_seq as f64)),
                (
                    "chain_hash".to_string(),
                    JsonValue::String(acte.chain_hash.clone()),
                ),
                (
                    "chain_prev".to_string(),
                    JsonValue::String(acte.chain_prev.clone()),
                ),
            ]),
        ),
    ]);
    archive_write(
        conn,
        vault,
        acte.id,
        &folder,
        "records.json",
        stringify_pretty(&records).as_bytes(),
        "records",
        &mut manifest,
    )?;

    let acte_id_str = acte.id.to_string();
    let (audit_ok, audit_msg) = verify_chain(conn)?;
    let audit_doc = JsonValue::Object(vec![
        ("chain_ok".to_string(), JsonValue::Bool(audit_ok)),
        ("message".to_string(), JsonValue::String(audit_msg)),
        (
            "entries".to_string(),
            JsonValue::Array({
                let mut stmt = conn.prepare(
                    "SELECT * FROM audit_log WHERE entity = 'acte' AND entity_id = ?1 ORDER BY id",
                )?;
                let rows = stmt
                    .query_map(rusqlite::params![acte_id_str], row_to_json)?
                    .collect::<std::result::Result<Vec<_>, _>>()?;
                rows
            }),
        ),
    ]);
    archive_write(
        conn,
        vault,
        acte.id,
        &folder,
        "audit.json",
        stringify_pretty(&audit_doc).as_bytes(),
        "audit",
        &mut manifest,
    )?;

    let manifest_doc = JsonValue::Object(vec![
        (
            "acte".to_string(),
            JsonValue::String(acte.repertoire.clone()),
        ),
        ("files".to_string(), JsonValue::Array(manifest.clone())),
        (
            "attachments_ok".to_string(),
            JsonValue::Bool(attachments.ok),
        ),
    ]);
    let manifest_sha = vault.put(
        &format!("archive/{folder}/manifest.json"),
        stringify_pretty(&manifest_doc).as_bytes(),
        None,
    )?;
    misc::archive_seal_create(
        conn,
        &misc::ArchiveSealRow {
            id: 0,
            acte_id: acte.id,
            folder: folder.clone(),
            manifest_sha256: manifest_sha.clone(),
            files: manifest.len() as i64,
            created_at: matn_storage::utcnow(),
            note: String::new(),
        },
    )?;
    let sha16 = manifest_sha.chars().take(16).collect::<String>();
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "archive.package",
        "acte",
        &acte.id.to_string(),
        &format!("folder={folder} files={} manifest={sha16}", manifest.len()),
        "REQ-DOC-01",
    )?;
    try_advance(conn, vault, wc_root, depot_id, State::Archived, actor);

    let count_kind = |kind: &str| -> i64 {
        manifest
            .iter()
            .filter(|m| m.get("kind") == Some(&JsonValue::String(kind.to_string())))
            .count() as i64
    };
    Ok(ArchivePackageOutcome {
        folder,
        files: manifest.len() as i64,
        attachments: count_kind("attachment"),
        generated: count_kind("generated"),
        manifest_sha256: manifest_sha,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveBadFile {
    pub file: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveVerifyOutcome {
    pub folder: String,
    pub files: i64,
    pub bad: Vec<ArchiveBadFile>,
    pub ok: bool,
    pub sealed: bool,
    pub manifest_sha256: String,
    /// Only for the pre-flight "no-package" short-circuit.
    pub reason: Option<String>,
}

/// Periodic archive integrity check: every file against its manifest
/// hash, plus the independent seal row.
pub fn verify_archive(
    conn: &Connection,
    vault: &Vault,
    folder: &str,
) -> Result<ArchiveVerifyOutcome> {
    let manifest_rel = format!("archive/{folder}/manifest.json");
    if !vault.exists(&manifest_rel) {
        return Err(msg("لا توجد حزمة أرشيف بهذا المسار"));
    }
    let manifest_raw = vault.read(&manifest_rel, None)?;
    let manifest_text = String::from_utf8_lossy(&manifest_raw).into_owned();
    let manifest = matn_storage::json::parse(&manifest_text).map_err(msg)?;
    let empty: Vec<JsonValue> = Vec::new();
    let files = match manifest.get("files") {
        Some(JsonValue::Array(a)) => a,
        _ => &empty,
    };
    let mut bad: Vec<ArchiveBadFile> = Vec::new();
    for item in files {
        let file = match item.get("file") {
            Some(JsonValue::String(s)) => s.clone(),
            _ => String::new(),
        };
        let expected = match item.get("sha256") {
            Some(JsonValue::String(s)) => s.clone(),
            _ => String::new(),
        };
        let rel = format!("archive/{folder}/{file}");
        if !vault.exists(&rel) {
            bad.push(ArchiveBadFile {
                file,
                reason: "missing".to_string(),
            });
            continue;
        }
        match vault.read(&rel, None) {
            Ok(payload) => {
                if matn_domain::sha256_hex(&payload) != expected {
                    bad.push(ArchiveBadFile {
                        file,
                        reason: "hash-mismatch".to_string(),
                    });
                }
            }
            Err(e) => bad.push(ArchiveBadFile {
                file,
                reason: format!("unreadable: {e}"),
            }),
        }
    }
    let seal = misc::archive_seal_by_folder(conn, folder)?;
    match &seal {
        None => bad.push(ArchiveBadFile {
            file: "manifest.json".to_string(),
            reason: "no-seal".to_string(),
        }),
        Some(s) if matn_domain::sha256_hex(&manifest_raw) != s.manifest_sha256 => {
            bad.push(ArchiveBadFile {
                file: "manifest.json".to_string(),
                reason: "manifest-mismatch".to_string(),
            })
        }
        Some(s) if files.len() as i64 != s.files => bad.push(ArchiveBadFile {
            file: "manifest.json".to_string(),
            reason: "file-count-mismatch".to_string(),
        }),
        _ => {}
    }
    Ok(ArchiveVerifyOutcome {
        folder: folder.to_string(),
        files: files.len() as i64,
        ok: bad.is_empty(),
        bad,
        sealed: seal.is_some(),
        manifest_sha256: matn_domain::sha256_hex(&manifest_raw),
        reason: None,
    })
}

/// Verify one depot's archive package without scanning the whole office.
pub fn verify_archive_for(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
) -> Result<ArchiveVerifyOutcome> {
    let acte = require_acte(conn, depot_id)?;
    let folder = format!("{}/{:04}", acte.year, acte.num);
    if !vault.exists(&format!("archive/{folder}/manifest.json")) {
        return Ok(ArchiveVerifyOutcome {
            folder,
            files: 0,
            bad: Vec::new(),
            ok: false,
            sealed: false,
            manifest_sha256: String::new(),
            reason: Some("no-package".to_string()),
        });
    }
    verify_archive(conn, vault, &folder)
}

// ---------------------------------------------------------------------------
// Compliance (legal deadlines)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComplianceRow {
    pub acte_id: i64,
    pub repertoire: String,
    pub act_date: String,
    pub days_elapsed: i64,
    pub registered: bool,
    pub published: bool,
    pub at_risk: bool,
    pub window_days: i64,
    pub remaining: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComplianceStatus {
    pub window_days: i64,
    pub at_risk: Vec<ComplianceRow>,
    pub items: Vec<ComplianceRow>,
}

/// Days since civil epoch (Howard Hinnant's algorithm) — pure, no chrono.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y_adj = if m <= 2 { y - 1 } else { y };
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = y_adj - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn valid_ymd(y: i64, m: i64, d: i64) -> bool {
    if !(1..=12).contains(&m) {
        return false;
    }
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let dim = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ][(m - 1) as usize];
    (1..=dim).contains(&d)
}

/// Python `date.fromisoformat(s[:10])` — strict calendar validation.
fn parse_iso_date_prefix(s: &str) -> Option<(i64, i64, i64)> {
    let head: String = s.chars().take(10).collect();
    let parts: Vec<&str> = head.split('-').collect();
    if parts.len() != 3 {
        return None;
    }
    let y: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let d: i64 = parts[2].parse().ok()?;
    if parts[1].len() != 2 || parts[2].len() != 2 || !valid_ymd(y, m, d) {
        return None;
    }
    Some((y, m, d))
}

fn legal_window_days(conn: &Connection, window_days: Option<i64>) -> Result<i64> {
    if let Some(w) = window_days {
        if w != 0 {
            return Ok(w);
        }
    }
    match misc::setting_get(conn, "legal.window_days", None)? {
        Some(s) if !s.trim().is_empty() => s
            .trim()
            .parse::<i64>()
            .map_err(|_| msg(format!("قيمة legal.window_days غير رقمية: {s}"))),
        _ => Ok(30),
    }
}

/// Legal registration deadlines as a tracked obligation: every acte's
/// age against the window, flagged at-risk when unregistered.
pub fn compliance_status(conn: &Connection, window_days: Option<i64>) -> Result<ComplianceStatus> {
    let window = legal_window_days(conn, window_days)?;
    let today = parse_iso_date_prefix(&crate::rendering::today_iso())
        .map(|(y, m, d)| days_from_civil(y, m, d))
        .ok_or_else(|| msg("تعذّر تحديد تاريخ اليوم"))?;
    let mut rows: Vec<ComplianceRow> = Vec::new();
    for acte in actes::all(conn)? {
        let Some((y, m, d)) = parse_iso_date_prefix(&acte.act_date) else {
            continue;
        };
        let age = today - days_from_civil(y, m, d);
        let registered =
            !misc::integrations_for_acte(conn, acte.id, Some("registration"))?.is_empty();
        let published =
            !misc::integrations_for_acte(conn, acte.id, Some("publication"))?.is_empty();
        rows.push(ComplianceRow {
            acte_id: acte.id,
            repertoire: acte.repertoire.clone(),
            act_date: acte.act_date.clone(),
            days_elapsed: age,
            registered,
            published,
            at_risk: age > window && !registered,
            window_days: window,
            remaining: (window - age).max(0),
        });
    }
    let at_risk = rows.iter().filter(|r| r.at_risk).cloned().collect();
    Ok(ComplianceStatus {
        window_days: window,
        at_risk,
        items: rows,
    })
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonthlyBucket {
    pub acts: i64,
    pub registered: i64,
    pub published: i64,
    pub at_risk: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthlyReport {
    pub window_days: i64,
    pub months: BTreeMap<String, MonthlyBucket>,
    pub at_risk: Vec<ComplianceRow>,
}

/// Monthly compliance report (LEG-01): per-month counts + at-risk list.
pub fn monthly_report(conn: &Connection) -> Result<MonthlyReport> {
    let status = compliance_status(conn, None)?;
    let mut months: BTreeMap<String, MonthlyBucket> = BTreeMap::new();
    for row in &status.items {
        let month: String = row.act_date.chars().take(7).collect();
        let bucket = months.entry(month).or_default();
        bucket.acts += 1;
        bucket.registered += row.registered as i64;
        bucket.published += row.published as i64;
        bucket.at_risk += row.at_risk as i64;
    }
    Ok(MonthlyReport {
        window_days: status.window_days,
        months,
        at_risk: status.at_risk,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{approve, compute_draft_fingerprint};
    use crate::numbering::{index_acte, IndexOptions};
    use matn_storage::open_memory;
    use matn_storage::repos::{depots, drafts, misc, persons};
    use std::path::{Path, PathBuf};

    fn setup(tag: &str) -> (Connection, Vault, PathBuf) {
        let conn = open_memory().unwrap();
        let base =
            std::env::temp_dir().join(format!("matn-postacte-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let vault = Vault::plain(base.join("vault")).unwrap();
        std::fs::create_dir_all(base.join("wc")).unwrap();
        (conn, vault, base)
    }

    fn wc_root(base: &Path) -> PathBuf {
        base.join("wc")
    }

    fn seed_indexed(conn: &Connection, vault: &Vault, base: &Path) -> i64 {
        persons::create(
            conn,
            &persons::PersonRow {
                id: 0,
                kind: "natural".to_string(),
                first_name: "أحمد".to_string(),
                last_name: "بن يوسف".to_string(),
                father_name: String::new(),
                mother_name: String::new(),
                birth_date: "1990-01-01".to_string(),
                birth_place: "وهران".to_string(),
                id_number: "123".to_string(),
                id_issued_at: String::new(),
                job: String::new(),
                nationality: "جزائرية".to_string(),
                address: String::new(),
                legal_form: String::new(),
                legal_name: String::new(),
                legal_address: String::new(),
                rc_number: String::new(),
                rc_date: String::new(),
                nif: String::new(),
                capital: 0.0,
                nae: String::new(),
                created_at: "2026-03-01T00:00:00Z".to_string(),
            },
        )
        .unwrap();
        conn.execute(
            "INSERT INTO type_acte(id, label_ar) VALUES(1, 'بيع عقار')",
            [],
        )
        .unwrap();
        misc::save_office(
            conn,
            &misc::OfficeRow {
                id: 1,
                name_ar: "مكتب الأستاذ".to_string(),
                name_fr: "Office du Notaire".to_string(),
                addr_ar: "الجزائر العاصمة".to_string(),
                addr_fr: String::new(),
                wilaya: "الجزائر".to_string(),
                baladia: "الجزائر الوسطى".to_string(),
                tasjil_office: "001".to_string(),
                tel: "021000000".to_string(),
                fax: String::new(),
                mail: String::new(),
                letters_ar: String::new(),
                letters_fr: String::new(),
                num_pattern: "{num}/{year}".to_string(),
                num_pad: 0,
                allow_duplicate: 0,
            },
        )
        .unwrap();
        let depot_id = depots::create(
            conn,
            &depots::DepotRow {
                id: 0,
                ref_no: 1,
                year: 2026,
                received_at: "2026-03-01".to_string(),
                party1: "أحمد بن يوسف".to_string(),
                party2: "محمد".to_string(),
                phone1: String::new(),
                phone2: String::new(),
                type_acte_id: 1,
                declared_value: 500000.0,
                priority: 0,
                assigned_to: String::new(),
                note: String::new(),
                complete: 0,
                signature_at: String::new(),
                state: "DRAFTED".to_string(),
                created_at: "2026-03-01T00:00:00Z".to_string(),
                is_approved: 0,
                approved_at: String::new(),
                is_indexed: 0,
                indexed_at: String::new(),
                signing_date_rule: String::new(),
            },
        )
        .unwrap();
        let draft = drafts::ensure_by_depot(
            conn,
            depot_id,
            None,
            "# الحضور\nحضر [البائع] واتفقا.",
            "RTL",
            None,
        )
        .unwrap();
        drafts::upsert_variable(conn, draft.id, "البائع", "person", "أحمد بن يوسف").unwrap();
        let fp = compute_draft_fingerprint(conn, vault, depot_id).unwrap();
        drafts::record_working_copy(conn, draft.id, &fp, "docxsha", None).unwrap();
        approve(conn, vault, &wc_root(base), depot_id, "local", "").unwrap();
        index_acte(
            conn,
            vault,
            depot_id,
            &IndexOptions {
                act_date: Some("2026-03-04".to_string()),
                pages: 0,
                copies: 0,
                requested_num: None,
                value2: 0.0,
                monthly: 0.0,
                months: 0,
                actor: "local".to_string(),
            },
        )
        .unwrap();
        depot_id
    }

    #[test]
    fn registration_publication_delivery_receipt_flow() {
        let (conn, vault, base) = setup("flow");
        let depot_id = seed_indexed(&conn, &vault, &base);
        let acte = actes::by_depot(&conn, depot_id).unwrap().unwrap();

        let reg_id = record_registration(
            &conn,
            &vault,
            &wc_root(&base),
            depot_id,
            "T-991",
            "2026-03-10",
            "مديرية الضرائب",
            1200.5,
            "",
            "local",
        )
        .unwrap();
        let regs = misc::integrations_for_acte(&conn, acte.id, Some("registration")).unwrap();
        assert_eq!(regs.len(), 1);
        assert_eq!(regs[0].id, reg_id);
        assert_eq!(regs[0].ref_no, "T-991");

        let pub_id = record_publication(
            &conn,
            &vault,
            &wc_root(&base),
            depot_id,
            "P-77",
            "2026-03-12",
            "المحافظة العقارية",
            300.0,
            "ملاحظة",
            "local",
        )
        .unwrap();
        assert!(pub_id > reg_id);

        let delivery_id = deliver(
            &conn,
            &vault,
            &wc_root(&base),
            depot_id,
            "نسخة تنفيذية",
            "أحمد بن يوسف",
            "R-1",
            "استلم بنفسه",
            "local",
        )
        .unwrap();
        let delivery = misc::delivery_get(&conn, delivery_id).unwrap().unwrap();
        assert_eq!(delivery.doc_kind, "نسخة تنفيذية");

        // Receipt print #1, then reprint #2 citing the first print.
        let r1 = delivery_receipt(&conn, &vault, depot_id, delivery_id, "local", false).unwrap();
        assert_eq!(r1.print_no, 1);
        assert!(!r1.reprint);
        assert!(r1.text.contains("وصل تسليم وثيقة"), "text: {}", r1.text);
        assert!(r1.text.contains("أحمد بن يوسف"));
        assert!(r1.text.contains("استلم بنفسه"));

        let r2 = delivery_receipt(&conn, &vault, depot_id, delivery_id, "local", false).unwrap();
        assert_eq!(r2.print_no, 2);
        assert!(r2.reprint);
        assert_ne!(r2.sha256, r1.sha256);

        let history = receipt_history(&conn, depot_id, delivery_id).unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].print_no, 1);
        assert!(!history[0].reprint);
        assert_eq!(history[1].print_no, 2);
        assert!(history[1].reprint);

        let meta = receipt_meta(&conn, depot_id, delivery_id, 1, "2026-03-15T10:30:00Z").unwrap();
        assert_eq!(meta.document_title, "وصل تسليم وثيقة");
        assert_eq!(meta.subtitle, "");
        assert_eq!(meta.print_no, 1);
        assert_eq!(meta.issued_at, "2026-03-15 10:30");
        assert!(meta.fields.iter().any(|(k, _)| k == "بصمة النسخة المعتمدة"));

        // PDF rendering is a documented pending port.
        assert!(delivery_receipt(&conn, &vault, depot_id, delivery_id, "local", true).is_err());

        // Foreign delivery id is refused.
        assert!(delivery_receipt(&conn, &vault, depot_id, 999_999, "local", false).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn archive_package_seal_and_tamper_detection() {
        let (conn, vault, base) = setup("archive");
        let depot_id = seed_indexed(&conn, &vault, &base);

        let before = verify_archive_for(&conn, &vault, depot_id).unwrap();
        assert!(!before.ok);
        assert_eq!(before.reason.as_deref(), Some("no-package"));

        let outcome = archive_package(&conn, &vault, &wc_root(&base), depot_id, "local").unwrap();
        assert_eq!(outcome.folder, "2026/0001");
        assert!(outcome.files >= 3, "files: {}", outcome.files);
        assert!(outcome.generated >= 1);

        let verify = verify_archive_for(&conn, &vault, depot_id).unwrap();
        assert!(verify.ok, "bad: {:?}", verify.bad);
        assert!(verify.sealed);
        assert_eq!(verify.manifest_sha256, outcome.manifest_sha256);

        // Tamper with one archived file → hash-mismatch surfaces.
        let manifest_raw = vault.read("archive/2026/0001/manifest.json", None).unwrap();
        let manifest = matn_storage::json::parse(&String::from_utf8_lossy(&manifest_raw)).unwrap();
        let first_file = match manifest.get("files") {
            Some(JsonValue::Array(a)) => match a[0].get("file") {
                Some(JsonValue::String(s)) => s.clone(),
                _ => panic!("manifest file entry"),
            },
            _ => panic!("manifest files"),
        };
        let rel = format!("archive/2026/0001/{first_file}");
        let mut payload = vault.read(&rel, None).unwrap();
        payload.push(b'X');
        vault.put(&rel, &payload, None).unwrap();
        let after = verify_archive_for(&conn, &vault, depot_id).unwrap();
        assert!(!after.ok);
        assert!(
            after.bad.iter().any(|b| b.reason == "hash-mismatch"),
            "bad: {:?}",
            after.bad
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn compliance_windows_and_monthly_report() {
        let (conn, vault, base) = setup("compliance");
        let depot_id = seed_indexed(&conn, &vault, &base);

        let status = compliance_status(&conn, None).unwrap();
        assert_eq!(status.window_days, 30);
        assert_eq!(status.items.len(), 1);
        let row = &status.items[0];
        assert_eq!(row.act_date, "2026-03-04");
        assert!(!row.registered);
        assert_eq!(row.at_risk, row.days_elapsed > 30);
        assert_eq!(row.remaining, (30 - row.days_elapsed).max(0));

        let wide = compliance_status(&conn, Some(100_000)).unwrap();
        assert!(!wide.items[0].at_risk);

        record_registration(
            &conn,
            &vault,
            &wc_root(&base),
            depot_id,
            "T-1",
            "2026-03-10",
            "الضرائب",
            0.0,
            "",
            "local",
        )
        .unwrap();
        let status = compliance_status(&conn, None).unwrap();
        assert!(status.items[0].registered);
        assert!(!status.items[0].at_risk);
        assert!(status.at_risk.is_empty());

        let report = monthly_report(&conn).unwrap();
        let bucket = report.months.get("2026-03").expect("2026-03 bucket");
        assert_eq!(bucket.acts, 1);
        assert_eq!(bucket.registered, 1);
        assert_eq!(bucket.published, 0);
        let _ = std::fs::remove_dir_all(&base);
    }
}
