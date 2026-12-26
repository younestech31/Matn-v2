//! Official DOCX/PDF export and vault file access — port of
//! `export_service.py` (REQ-VER-01 export gate, REQ-OPS-01 idempotency,
//! SEC-01 opaque stored names).
//!
//! RBAC `_require("export")` and the license check have no Rust
//! equivalents yet (the security service is still pending); callers
//! pass the actor label recorded in audits and `created_by` (the
//! reference hardcodes `"local"` in this service).
//!
//! PDF fidelity (ADR-007): LibreOffice headless conversion when
//! available (renderer `"libreoffice"`, faithful). The reference's
//! text fallback (`fallback-text-rtl`, fpdf2 + Arabic shaping stack)
//! is NOT ported — without a converter `to_pdf` errors rather than
//! emitting an unfaithful PDF. The Phase-2 WordCraft renderer will
//! replace both paths.

use crate::numbering::{require_depot, set_state_mirrored};
use matn_domain::lifecycle::State;
use matn_storage::audit::append_with_vault as audit_append_with_vault;
use matn_storage::error::{Result, StorageError};
use matn_storage::repos::{actes, drafts, misc};
use matn_storage::vault::Vault;
use matn_validation::{format_issue, RenderReport};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::path::PathBuf;

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

// ---------------------------------------------------------------------------
// Engine render-report summary (mirror of docx_engine.RenderReport.summary)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagnosticSummary {
    pub code: String,
    pub message: String,
    pub token: String,
    pub part: String,
    pub severity: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderReportSummary {
    pub ok: bool,
    pub resolved: usize,
    pub unresolved: Vec<String>,
    pub empty: Vec<String>,
    pub clauses: usize,
    pub errors: Vec<DiagnosticSummary>,
    pub warnings: Vec<DiagnosticSummary>,
}

fn diag_summary(d: &matn_validation::Diagnostic) -> DiagnosticSummary {
    DiagnosticSummary {
        code: d.code.clone(),
        message: d.message.clone(),
        token: d.token.clone(),
        part: d.part.clone(),
        severity: d.severity.as_str().to_string(),
    }
}

pub fn render_report_summary(report: &RenderReport) -> RenderReportSummary {
    let sorted_set = |v: &[String]| -> Vec<String> {
        v.iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    };
    RenderReportSummary {
        ok: report.ok(),
        resolved: report.resolved,
        unresolved: sorted_set(&report.unresolved),
        empty: sorted_set(&report.empty),
        clauses: report.clauses_rendered,
        errors: report.errors().iter().map(|d| diag_summary(d)).collect(),
        warnings: report.warnings().iter().map(|d| diag_summary(d)).collect(),
    }
}

// ---------------------------------------------------------------------------
// Revision helpers (mirror of approval_service._current_revision*)
// ---------------------------------------------------------------------------

/// Current draft revision number (1 when there is no draft).
pub fn current_revision(conn: &Connection, depot_id: i64) -> Result<i64> {
    match drafts::by_depot(conn, depot_id)? {
        Some(d) => Ok(if d.revision_no == 0 { 1 } else { d.revision_no }),
        None => Ok(1),
    }
}

/// Whether the current draft revision has been attested (approved).
pub fn current_revision_attested(conn: &Connection, depot_id: i64) -> Result<bool> {
    let revision = current_revision(conn, depot_id)?;
    Ok(misc::attestations_for_depot(conn, depot_id)?
        .iter()
        .any(|a| a.revision_no == revision))
}

/// The exported acte original must be rendered with the template the
/// notary approved: the attestation pins the effective template's
/// fingerprint (legacy attestations predate the pin and used the
/// bundled default, which is compared instead). Any drift after
/// approval blocks the export.
fn require_approved_acte_template(conn: &Connection, vault: &Vault, depot_id: i64) -> Result<()> {
    let attestation = misc::attestation_by_depot(conn, depot_id)?;
    let pinned = match attestation {
        Some(a) if !a.template_sha.is_empty() => a.template_sha,
        _ => matn_domain::sha256_hex(&crate::office_templates::default_template_bytes("acte")?),
    };
    if pinned != crate::office_templates::template_fingerprint(conn, vault, "acte")? {
        return Err(msg(
            "التصدير ممنوع: قالب أصل العقد تغيّر بعد اعتماد هذا الإصدار، ولا يُصدَّر \
             أصل معتمد بقالب مختلف. أعِد القالب الذي اعتُمد به أو افتح مراجعة جديدة \
             لاعتمادها بالقالب الحالي.",
        ));
    }
    Ok(())
}

fn set_exported_maybe(conn: &Connection, vault: &Vault, depot_id: i64, actor: &str) -> Result<()> {
    let depot = require_depot(conn, depot_id)?;
    if depot.state == State::Approved.code() || depot.state == State::Indexed.code() {
        set_state_mirrored(
            conn,
            vault,
            depot_id,
            State::Exported.code(),
            actor,
            "تصدير",
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// DOCX export
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportOutcome {
    pub id: i64,
    pub uuid: String,
    pub rel_path: String,
    pub bytes: i64,
    pub sha256: String,
    pub doc_type: String,
    pub report: RenderReportSummary,
    pub idempotent: bool,
    /// Present on the fresh and idem-key paths (possibly ""); absent on
    /// the sha-dedup path — mirrors the reference return dicts.
    pub idem_key: Option<String>,
}

fn outcome_from_row(
    row: &misc::GeneratedFileRow,
    doc_type: &str,
    report: RenderReportSummary,
    idempotent: bool,
    idem_key: Option<String>,
) -> ExportOutcome {
    ExportOutcome {
        id: row.id,
        uuid: row.uuid.clone(),
        rel_path: row.rel_path.clone(),
        bytes: row.bytes,
        sha256: row.sha256.clone(),
        doc_type: doc_type.to_string(),
        report,
        idempotent,
        idem_key,
    }
}

/// Render and store an official document for an approved + indexed
/// depot. Byte-identical re-exports (same SHA-256 + doc_type, or the
/// same caller idempotency key) reuse the stored file instead of
/// duplicating it in the vault.
pub fn export_document(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
    template_key: &str,
    doc_type: Option<&str>,
    idem_key: &str,
    actor: &str,
) -> Result<ExportOutcome> {
    crate::security::require_active_license(
        conn,
        vault,
        "تصدير الوثائق الرسمية",
        actor,
        None,
    )?;
    let depot = require_depot(conn, depot_id)?;
    if depot.is_approved == 0 || !current_revision_attested(conn, depot_id)? {
        let revision = current_revision(conn, depot_id)?;
        return Err(msg(format!(
            "التصدير ممنوع: الإصدار {revision} غير معتمد \
             (اعتماد إصدار سابق لا يجيز تصدير إصدار أحدث) — REQ-VER-01"
        )));
    }
    let acte = actes::by_depot(conn, depot_id)?;
    if depot.is_indexed == 0 || acte.is_none() {
        return Err(msg(
            "يجب فهرسة العقد المعتمد في السجل قبل تصدير الوثائق الرسمية",
        ));
    }
    let acte = acte.unwrap();
    if template_key == "acte" {
        require_approved_acte_template(conn, vault, depot_id)?;
    }
    let (payload, report) =
        crate::rendering::render_preview(conn, vault, depot_id, template_key, "official", None)?;
    let scanned = crate::rendering::rendered_scan(&payload)?;
    let opts = matn_validation::RenderGateOptions {
        require_index: true,
        require_signing_date: true,
        check_static_page_labels: true,
    };
    let vr = matn_validation::validate_render(&report, Some(&scanned), &opts);
    if !vr.ok() {
        let errs: Vec<String> = vr
            .errors()
            .iter()
            .map(|issue| format_issue(*issue))
            .collect();
        return Err(msg(format!(
            "الوثيقة تحتوي مشاكل تمنع التصدير: {}",
            errs.join(" | ")
        )));
    }
    let summary = render_report_summary(&report);
    let key = doc_type.map(|s| s.to_string()).unwrap_or_else(|| {
        matn_templates::recipes::get_recipe(template_key)
            .doc_type()
            .to_string()
    });

    if !idem_key.is_empty() {
        if let Some(existing) = misc::generated_by_idem(conn, idem_key)? {
            if existing.depot_id == depot_id {
                audit_append_with_vault(
                    conn,
                    vault,
                    actor,
                    "file.export.idem_key",
                    "acte",
                    &acte.id.to_string(),
                    &format!("key={idem_key} reuse uuid={}", existing.uuid),
                    "REQ-OPS-01",
                )?;
                return Ok(outcome_from_row(
                    &existing,
                    &existing.doc_type,
                    summary,
                    true,
                    Some(idem_key.to_string()),
                ));
            }
        }
    }

    let digest = matn_domain::sha256_hex(&payload);
    if idem_key.is_empty() {
        for existing in misc::generated_for_depot(conn, depot_id, Some("official"))? {
            if existing.sha256 == digest && existing.doc_type == key {
                audit_append_with_vault(
                    conn,
                    vault,
                    actor,
                    "file.export.idempotent",
                    "acte",
                    &acte.id.to_string(),
                    &format!("{template_key} reuse uuid={}", existing.uuid),
                    "REQ-OPS-01",
                )?;
                set_exported_maybe(conn, vault, depot_id, actor)?;
                return Ok(outcome_from_row(&existing, &key, summary, true, None));
            }
        }
    }

    let stored = vault.store(&payload, "docx", None)?;
    let file_id = misc::generated_create(
        conn,
        &misc::GeneratedFileRow {
            id: 0,
            depot_id,
            acte_id: Some(acte.id),
            doc_type: key.clone(),
            mode: "official".to_string(),
            uuid: stored.uuid.clone(),
            rel_path: stored.rel_path.clone(),
            original_name: matn_domain::vault_names::safe_human_name(
                &depot.party1,
                &key,
                acte.num,
                acte.year,
            ),
            bytes: stored.bytes as i64,
            sha256: stored.sha256.clone(),
            template_key: template_key.to_string(),
            unresolved: report.unresolved.len() as i64,
            attested: if template_key == "acte" { 1 } else { 0 },
            created_at: matn_storage::utcnow(),
            created_by: actor.to_string(),
            idem_key: idem_key.to_string(),
        },
    )?;
    let sha16 = &stored.sha256[..16.min(stored.sha256.len())];
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "file.export",
        "acte",
        &acte.id.to_string(),
        &format!("{template_key} uuid={} sha256={sha16}…", stored.uuid),
        "REQ-SEC-01",
    )?;
    set_exported_maybe(conn, vault, depot_id, actor)?;
    Ok(ExportOutcome {
        id: file_id,
        uuid: stored.uuid,
        rel_path: stored.rel_path,
        bytes: stored.bytes as i64,
        sha256: stored.sha256,
        doc_type: key,
        report: summary,
        idempotent: false,
        idem_key: Some(idem_key.to_string()),
    })
}

// ---------------------------------------------------------------------------
// PDF export
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdfExportOutcome {
    pub id: i64,
    pub uuid: String,
    pub rel_path: String,
    pub bytes: i64,
    pub sha256: String,
    pub renderer: String,
    pub faithful: bool,
    pub official_pdf: bool,
    pub delivery_allowed: bool,
    pub word_verified: bool,
    pub idempotent: bool,
    pub note: String,
}

const PDF_NOTE_FAITHFUL: &str = "PDF مُحوّل عبر LibreOffice وهو مطابق للقالب — يُنصح بالتحقق النهائي \
من الحقول والتنسيق عبر Microsoft Word على Windows قبل الاعتماد الرسمي.";
const PDF_NOTE_PREVIEW: &str =
    "معاينة نصية غير رسمية فقط (fallback-text-rtl) — التنسيق ليس مطابقًا \
للقالب ولا يُسمح بتسليمها كأصل رسمي.";

fn pdf_note(faithful: bool) -> String {
    if faithful {
        PDF_NOTE_FAITHFUL.to_string()
    } else {
        PDF_NOTE_PREVIEW.to_string()
    }
}

/// Convert one generated DOCX to PDF (mirror of `export.to_pdf` with
/// the text fallback intentionally unported — see module docs).
pub fn to_pdf(docx_bytes: &[u8]) -> Result<(Vec<u8>, String)> {
    if let Some(exe) = find_on_path("soffice").or_else(|| find_on_path("libreoffice")) {
        if let Ok(pdf) = libreoffice_convert(&exe, docx_bytes) {
            return Ok((pdf, "libreoffice".to_string()));
        }
    }
    Err(msg(
        "محرك تحويل PDF غير متاح: LibreOffice غير مثبّت في هذا النظام — \
         البديل النصي (fallback-text-rtl) غير رسمي وغير مُنفَّذ في هذه النسخة",
    ))
}

fn io_msg(e: std::io::Error) -> StorageError {
    msg(e.to_string())
}

fn libreoffice_convert(exe: &std::path::Path, docx_bytes: &[u8]) -> Result<Vec<u8>> {
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let dir: PathBuf =
        std::env::temp_dir().join(format!("matn-pdf-{}-{nanos}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(io_msg)?;
    let src = dir.join("doc.docx");
    let result = (|| -> Result<Vec<u8>> {
        std::fs::write(&src, docx_bytes).map_err(io_msg)?;
        let mut child = std::process::Command::new(exe)
            .args(["--headless", "--convert-to", "pdf", "--outdir"])
            .arg(&dir)
            .arg(&src)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(io_msg)?;
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            match child.try_wait().map_err(io_msg)? {
                Some(_) => break,
                None => {
                    if Instant::now() > deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(msg("انتهت مهلة تحويل PDF عبر LibreOffice"));
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
        let pdf = dir.join("doc.pdf");
        if pdf.exists() {
            std::fs::read(&pdf).map_err(io_msg)
        } else {
            Err(msg("فشل تحويل PDF عبر LibreOffice"))
        }
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn find_on_path(program: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(program);
        if is_executable(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn is_executable(p: &std::path::Path) -> bool {
    if !p.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Convert a stored generated file to PDF with the same idempotency
/// rules as DOCX export (byte-identical PDFs are reused).
pub fn export_pdf(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
    generated_id: i64,
    official_only: bool,
    actor: &str,
) -> Result<PdfExportOutcome> {
    crate::security::require_active_license(
        conn,
        vault,
        "تصدير ملف PDF",
        actor,
        None,
    )?;
    let acte = actes::by_depot(conn, depot_id)?;
    let row = misc::generated_get(conn, generated_id)?;
    let row = match row {
        Some(r) if r.depot_id == depot_id => r,
        _ => return Err(msg("ملف غير موجود لهذا العقد")),
    };
    let (pdf, renderer) = to_pdf(&vault.read(&row.rel_path, None)?)?;
    let faithful = renderer == "libreoffice";
    if official_only && !faithful {
        return Err(msg("التصدير الرسمي لملف PDF يتطلب محرّك تحويل معتمدًا \
             (مرجع القبول النهائي: Microsoft Word على Windows، أو LibreOffice بعد التحقق). \
             المُصيِّر النصي البديل مخصّص للمعاينة غير الرسمية فقط."));
    }
    let pdf_sha = matn_domain::sha256_hex(&pdf);
    let pdf_doc_type = format!("{}_pdf", row.doc_type);
    let pdf_mode = if row.mode.is_empty() {
        "official".to_string()
    } else {
        row.mode.clone()
    };
    let (entity, entity_id) = match &acte {
        Some(a) => ("acte", a.id),
        None => ("depot", depot_id),
    };
    for existing in misc::generated_for_depot(conn, depot_id, Some(&pdf_mode))? {
        if existing.sha256 == pdf_sha
            && existing.doc_type == pdf_doc_type
            && existing.template_key == row.template_key
        {
            audit_append_with_vault(
                conn,
                vault,
                actor,
                "file.pdf.idempotent",
                entity,
                &entity_id.to_string(),
                &format!(
                    "renderer={renderer} faithful={} reuse uuid={}",
                    faithful as u8, existing.uuid
                ),
                "REQ-OPS-01",
            )?;
            return Ok(PdfExportOutcome {
                id: existing.id,
                uuid: existing.uuid.clone(),
                rel_path: existing.rel_path.clone(),
                bytes: existing.bytes,
                sha256: existing.sha256.clone(),
                renderer: renderer.clone(),
                faithful,
                official_pdf: faithful,
                delivery_allowed: faithful,
                word_verified: false,
                idempotent: true,
                note: pdf_note(faithful),
            });
        }
    }
    let stored = vault.store(&pdf, "pdf", None)?;
    let file_id = misc::generated_create(
        conn,
        &misc::GeneratedFileRow {
            id: 0,
            depot_id,
            acte_id: acte.as_ref().map(|a| a.id),
            doc_type: pdf_doc_type,
            mode: pdf_mode,
            uuid: stored.uuid.clone(),
            rel_path: stored.rel_path.clone(),
            original_name: row.original_name.replace(".docx", ".pdf"),
            bytes: stored.bytes as i64,
            sha256: stored.sha256.clone(),
            template_key: row.template_key.clone(),
            unresolved: 0,
            attested: row.attested,
            created_at: matn_storage::utcnow(),
            created_by: actor.to_string(),
            idem_key: String::new(),
        },
    )?;
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "file.pdf",
        entity,
        &entity_id.to_string(),
        &format!(
            "renderer={renderer} faithful={} official_only={} uuid={}",
            faithful as u8, official_only as u8, stored.uuid
        ),
        "REQ-SEC-01",
    )?;
    Ok(PdfExportOutcome {
        id: file_id,
        uuid: stored.uuid,
        rel_path: stored.rel_path,
        bytes: stored.bytes as i64,
        sha256: stored.sha256,
        renderer,
        faithful,
        official_pdf: faithful,
        delivery_allowed: faithful,
        word_verified: false,
        idempotent: false,
        note: pdf_note(faithful),
    })
}

// ---------------------------------------------------------------------------
// Vault file access (SEC-01 opaque names)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedFileLocation {
    pub id: i64,
    pub depot_id: i64,
    pub doc_type: String,
    pub mode: String,
    pub original_name: String,
    pub sha256: String,
    pub bytes: i64,
    pub created_at: String,
    pub vault_stored: bool,
}

fn require_opaque_row(conn: &Connection, generated_id: i64) -> Result<misc::GeneratedFileRow> {
    let row = misc::generated_get(conn, generated_id)?.ok_or_else(|| msg("ملف غير موجود"))?;
    if !matn_domain::vault_names::generated_name_is_opaque(&row.rel_path) {
        return Err(msg("مسار غير مطابق لسياسة التخزين (SEC-01)"));
    }
    Ok(row)
}

/// Safe metadata of an official generated file, without duplicating it.
pub fn get_generated_file_location(
    conn: &Connection,
    generated_id: i64,
) -> Result<GeneratedFileLocation> {
    let row = require_opaque_row(conn, generated_id)?;
    Ok(GeneratedFileLocation {
        id: row.id,
        depot_id: row.depot_id,
        doc_type: row.doc_type.clone(),
        mode: if row.mode.is_empty() {
            "official".to_string()
        } else {
            row.mode.clone()
        },
        original_name: row.original_name.clone(),
        sha256: row.sha256.clone(),
        bytes: row.bytes,
        created_at: row.created_at.clone(),
        vault_stored: true,
    })
}

/// Read a generated file's bytes back from the vault.
pub fn open_file_bytes(conn: &Connection, vault: &Vault, generated_id: i64) -> Result<Vec<u8>> {
    let row = require_opaque_row(conn, generated_id)?;
    vault.read(&row.rel_path, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::approval::{approve, compute_draft_fingerprint};
    use crate::numbering::{index_acte, IndexOptions};
    use matn_storage::open_memory;
    use matn_storage::repos::{actes, depots, drafts, misc, persons};
    use std::path::{Path, PathBuf};

    fn setup(tag: &str) -> (Connection, Vault, PathBuf) {
        let conn = open_memory().unwrap();
        let base =
            std::env::temp_dir().join(format!("matn-export-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let vault = Vault::plain(base.join("vault")).unwrap();
        let wc = base.join("wc");
        std::fs::create_dir_all(&wc).unwrap();
        (conn, vault, base)
    }

    fn wc_root(base: &Path) -> PathBuf {
        base.join("wc")
    }

    /// Depot + draft with the [البائع] person variable filled and the
    /// working-copy fingerprint recorded (approvable, not yet approved).
    fn seed_drafted(conn: &Connection, vault: &Vault) -> (i64, i64) {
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
        (depot_id, draft.id)
    }

    fn approved_indexed(conn: &Connection, vault: &Vault, base: &Path) -> i64 {
        let (depot_id, _) = seed_drafted(conn, vault);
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

        let acte = actes::by_depot(conn, depot_id).unwrap().unwrap();
        conn.execute(
            "INSERT INTO integration_ref(acte_id, kind, ref_no, ref_date, office_name, tax, note, created_at) \
             VALUES(?1, 'registration', 'R-2026-1', '2026-03-07', 'مصلحة التسجيل', 0, '', '2026-03-07T00:00:00Z')",
            rusqlite::params![acte.id],
        )
        .unwrap();
        depot_id
    }

    #[test]
    fn export_flow_idempotency_and_state() {
        let (conn, vault, base) = setup("flow");
        let depot_id = approved_indexed(&conn, &vault, &base);

        let out = export_document(&conn, &vault, depot_id, "acte", None, "", "local").unwrap();
        assert!(!out.idempotent);
        assert_eq!(out.doc_type, "acte");
        assert_eq!(out.idem_key.as_deref(), Some(""));
        assert!(out.report.ok, "report: {:?}", out.report);
        assert_eq!(
            depots::get(&conn, depot_id).unwrap().unwrap().state,
            "EXPORTED"
        );

        // Byte-identical re-export reuses the stored file.
        let again = export_document(&conn, &vault, depot_id, "acte", None, "", "local").unwrap();
        assert!(again.idempotent);
        assert_eq!(again.id, out.id);
        assert_eq!(again.uuid, out.uuid);
        assert_eq!(again.idem_key, None);

        // Caller idempotency key: first call stores fresh, second reuses.
        let k1 = export_document(&conn, &vault, depot_id, "acte", None, "key-1", "local").unwrap();
        assert!(!k1.idempotent);
        assert_ne!(k1.id, out.id);
        let k2 = export_document(&conn, &vault, depot_id, "acte", None, "key-1", "local").unwrap();
        assert!(k2.idempotent);
        assert_eq!(k2.id, k1.id);
        assert_eq!(k2.idem_key.as_deref(), Some("key-1"));

        // Vault round-trip + location metadata.
        let loc = get_generated_file_location(&conn, out.id).unwrap();
        assert!(loc.vault_stored);
        assert_eq!(loc.mode, "official");
        assert_eq!(loc.doc_type, "acte");
        let bytes = open_file_bytes(&conn, &vault, out.id).unwrap();
        assert_eq!(bytes.len() as i64, out.bytes);
        assert_eq!(matn_domain::sha256_hex(&bytes), out.sha256);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn export_refusals() {
        let (conn, vault, base) = setup("refuse");
        let (depot_id, _) = seed_drafted(&conn, &vault);

        // Not approved yet.
        let err = export_document(&conn, &vault, depot_id, "acte", None, "", "local")
            .unwrap_err()
            .to_string();
        assert!(err.contains("غير معتمد"), "unexpected: {err}");

        // Approved but not indexed.
        approve(&conn, &vault, &wc_root(&base), depot_id, "local", "").unwrap();
        let err = export_document(&conn, &vault, depot_id, "acte", None, "", "local")
            .unwrap_err()
            .to_string();
        assert!(err.contains("يجب فهرسة"), "unexpected: {err}");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn opaque_guard_and_pdf_envelope() {
        let (conn, vault, base) = setup("opaque");
        let depot_id = approved_indexed(&conn, &vault, &base);
        let out = export_document(&conn, &vault, depot_id, "acte", None, "", "local").unwrap();

        // A row whose stored path is not an opaque vault name is refused.
        let bad_id = misc::generated_create(
            &conn,
            &misc::GeneratedFileRow {
                id: 0,
                depot_id,
                acte_id: None,
                doc_type: "acte".to_string(),
                mode: "official".to_string(),
                uuid: "f".repeat(32),
                rel_path: "docs/أحمد بن يوسف.docx".to_string(),
                original_name: "x.docx".to_string(),
                bytes: 1,
                sha256: "0".repeat(64),
                template_key: "acte".to_string(),
                unresolved: 0,
                attested: 0,
                created_at: "2026-03-01T00:00:00Z".to_string(),
                created_by: "local".to_string(),
                idem_key: String::new(),
            },
        )
        .unwrap();
        assert!(get_generated_file_location(&conn, bad_id)
            .unwrap_err()
            .to_string()
            .contains("SEC-01"));
        assert!(open_file_bytes(&conn, &vault, bad_id).is_err());
        assert!(get_generated_file_location(&conn, 999_999).is_err());

        // PDF: succeeds only with a real converter installed; without one
        // it must refuse cleanly (never an unfaithful preview).
        match export_pdf(&conn, &vault, depot_id, out.id, false, "local") {
            Ok(pdf) => {
                assert!(pdf.faithful);
                assert_eq!(pdf.renderer, "libreoffice");
            }
            Err(_) => {}
        }
        // Wrong depot for the file.
        assert!(export_pdf(&conn, &vault, depot_id + 100, out.id, false, "local").is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
