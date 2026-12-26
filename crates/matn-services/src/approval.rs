//! Lifecycle gates — `lifecycle_context` / `evaluate` / `next_step` /
//! `advance` / `approve` ported from `approval_service.py`.
//!
//! Render-based context inputs (`render_unresolved` / `render_empty`)
//! come from a real official `render_preview` + VAL-01 scan, exactly
//! as the reference computes them (only when a draft exists).
//!
//! Office-template customization folds into the draft fingerprint
//! (only keys with an activation record) and `approve()` seals the
//! effective template's fingerprint, via `office_templates`.
//!
//! Still pending its own port:
//! * RBAC `_require("approve")`: Rust services take an explicit
//!   signer label instead of an Actor session (same convention as
//!   the draft/depot services); the audit trail records the signer.

use crate::depot as depot_svc;
use crate::numbering::{docs_enforced, require_depot, set_state_mirrored};
use matn_domain::fingerprint::{
    draft_fingerprint as fingerprint_of, DraftFingerprintInput, FingerprintVariable,
};
use matn_domain::lifecycle::{Actor, GateContext, GateResult, Lifecycle, State};
use matn_domain::signing::{resolve_signing_date, SigningDateEntry};
use matn_storage::audit::append_with_vault as audit_append_with_vault;
use matn_storage::error::{Result, StorageError};
use matn_storage::json::JsonValue;
use matn_storage::repos::{actes, depots, drafts, misc, persons};
use matn_storage::vault::Vault;
use matn_validation::{
    validate_variables, working_copy_status_core, TypedContext, VariableRow, WorkingCopyFacts,
    WorkingCopyRecordFacts, WorkingCopyStatusCore,
};
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

// ---------------------------------------------------------------------------
// Working-copy paths (working_copies.py)
// ---------------------------------------------------------------------------

pub fn working_filename(template_key: &str) -> String {
    let key = template_key.trim();
    let key = if key.is_empty() { "acte" } else { key };
    if key == "acte" {
        return "نسخة العمل.docx".to_string();
    }
    let safe: String = key
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim_matches('_');
    let safe = if safe.is_empty() { "doc" } else { safe };
    format!("نسخة العمل - {safe}.docx")
}

pub fn build_rel_path(year: i64, ref_no: i64, template_key: &str) -> String {
    format!("{year}/{ref_no}-{year}/{}", working_filename(template_key))
}

/// Resolve under the working-copy root; traversal/symlink escapes are
/// treated as "no file" (reference raises WorkingCopyPathError and the
/// status builder swallows it into exists_on_disk=false).
fn wc_disk_sha(root: &Path, rel_path: &str) -> Option<String> {
    if rel_path.is_empty() {
        return None;
    }
    let raw = rel_path.replace('\\', "/");
    if raw.starts_with('/') {
        return None;
    }
    if raw
        .split('/')
        .any(|s| s.is_empty() || s == ".." || s == ".")
    {
        return None;
    }
    let root_canon = std::fs::canonicalize(root).ok()?;
    let candidate: PathBuf = root_canon.join(&raw);
    let canon = std::fs::canonicalize(&candidate).ok()?;
    if !canon.starts_with(&root_canon) || !canon.is_file() {
        return None;
    }
    let bytes = std::fs::read(&canon).ok()?;
    Some(matn_domain::sha256_hex(&bytes))
}

pub(crate) fn signing_entries(conn: &Connection, depot_id: i64) -> Result<Vec<SigningDateEntry>> {
    Ok(depots::signing_dates_for_depot(conn, depot_id)?
        .into_iter()
        .map(|s| SigningDateEntry {
            seq: s.seq,
            signed_at: s.signed_at,
            party_label: s.party_label,
            note: s.note,
            is_designated: s.is_designated != 0,
        })
        .collect())
}

/// Full signing resolution for a depot (office default setting +
/// depot override), as `resolve_signing_date(depot_id)` in the reference.
pub(crate) fn resolve_signing(
    conn: &Connection,
    depot: &depots::DepotRow,
) -> Result<matn_domain::signing::ResolvedSigning> {
    let default_rule = misc::setting_get(conn, "signing.date_rule", Some("last"))?
        .unwrap_or_else(|| "last".to_string());
    let entries = signing_entries(conn, depot.id)?;
    Ok(resolve_signing_date(
        &default_rule,
        &depot.signing_date_rule,
        &entries,
        None,
    ))
}

fn resolved_signing_rule(conn: &Connection, depot: &depots::DepotRow) -> String {
    let default_rule = misc::setting_get(conn, "signing.date_rule", Some("last"))
        .ok()
        .flatten()
        .unwrap_or_else(|| "last".to_string());
    match signing_entries(conn, depot.id) {
        Ok(entries) => {
            resolve_signing_date(&default_rule, &depot.signing_date_rule, &entries, None).rule
        }
        Err(_) => "last".to_string(),
    }
}

/// Draft exclusions (clause positions) from settings JSON.
pub(crate) fn draft_exclusions(conn: &Connection, draft_id: i64) -> Vec<i64> {
    let key = format!("draft.excluded.{draft_id}");
    match misc::setting_get_json(conn, &key, JsonValue::Array(Vec::new())) {
        Ok(JsonValue::Array(items)) => items.iter().filter_map(|v| v.as_i64()).collect(),
        _ => Vec::new(),
    }
}

/// Deterministic draft fingerprint (reference `_compute_draft_fingerprint`).
pub fn compute_draft_fingerprint(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
) -> Result<String> {
    let office_templates = crate::office_templates::office_template_fingerprints(conn, vault)?;
    let office_templates = if office_templates.is_empty() {
        None
    } else {
        Some(office_templates)
    };
    let depot = require_depot(conn, depot_id)?;
    let draft = match drafts::by_depot(conn, depot_id)? {
        Some(d) => d,
        None => return Ok(String::new()),
    };
    let mut variables: Vec<FingerprintVariable> = drafts::variables_for(conn, draft.id)?
        .into_iter()
        .map(|v| FingerprintVariable {
            name: v.name,
            vtype: v.vtype,
            value: v.value,
        })
        .collect();
    variables.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(fingerprint_of(&DraftFingerprintInput {
        revision_no: if draft.revision_no == 0 {
            1
        } else {
            draft.revision_no
        },
        markdown: draft.markdown,
        variables,
        exclusions: draft_exclusions(conn, draft.id),
        signing_dates: signing_entries(conn, depot_id)?,
        signing_date_rule: resolved_signing_rule(conn, &depot),
        party1: depot.party1,
        party2: depot.party2,
        declared_value: depot.declared_value,
        type_acte_id: if depot.type_acte_id == 0 {
            None
        } else {
            Some(depot.type_acte_id)
        },
        office_templates,
    }))
}

pub fn working_copy_status(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    template_key: &str,
) -> Result<WorkingCopyStatusCore> {
    let depot = require_depot(conn, depot_id)?;
    let draft = drafts::by_depot(conn, depot_id)?;
    let (current_fp, recorded_fp, draft_has_wc_sha) = match &draft {
        Some(d) => (
            compute_draft_fingerprint(conn, vault, depot_id)?,
            d.working_copy_fingerprint.clone(),
            !d.working_copy_docx_sha.is_empty(),
        ),
        None => (String::new(), String::new(), false),
    };

    let record_row = misc::working_copy_get(conn, depot_id, template_key)?;
    let record = record_row.as_ref().map(|rec| {
        let disk_sha = wc_disk_sha(wc_root, &rec.rel_path);
        WorkingCopyRecordFacts {
            draft_fingerprint: rec.draft_fingerprint.clone(),
            file_sha256: rec.file_sha256.clone(),
            exists_on_disk: disk_sha.is_some(),
            disk_sha256: disk_sha.unwrap_or_default(),
        }
    });

    let orphan_file_present = if record_row.is_none() && !draft_has_wc_sha && draft.is_some() {
        let acte = actes::by_depot(conn, depot_id)?;
        let (year, ref_no) = match &acte {
            Some(a) => (a.year, a.num),
            None => (depot.year, depot.ref_no),
        };
        let rel = build_rel_path(year, ref_no, template_key);
        wc_disk_sha(wc_root, &rel).is_some()
    } else {
        false
    };

    Ok(working_copy_status_core(&WorkingCopyFacts {
        has_draft: draft.is_some(),
        current_fingerprint: current_fp,
        recorded_fingerprint: recorded_fp,
        record,
        orphan_file_present,
        draft_has_wc_sha,
    }))
}

// ---------------------------------------------------------------------------
// Lifecycle context + gates
// ---------------------------------------------------------------------------

pub fn lifecycle_context(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
) -> Result<GateContext> {
    let depot = require_depot(conn, depot_id)?;
    let acte = actes::by_depot(conn, depot_id)?;
    let draft = drafts::by_depot(conn, depot_id)?;

    let mut values: BTreeMap<String, String> = BTreeMap::new();
    let mut var_rows: Vec<VariableRow> = Vec::new();
    if let Some(d) = &draft {
        for v in drafts::variables_for(conn, d.id)? {
            values.insert(v.name.clone(), v.value.clone());
            var_rows.push(VariableRow {
                name: v.name,
                vtype: v.vtype,
                value: v.value,
            });
        }
    }
    let (markdown, clause_count, draft_warnings, preamble_present, unfilled): (
        String,
        usize,
        Vec<String>,
        bool,
        Vec<String>,
    ) = match &draft {
        Some(d) => {
            let parsed = matn_authoring::parse(&d.markdown, false);
            let unfilled = matn_authoring::unresolved_in(&d.markdown, &values);
            (
                d.markdown.clone(),
                parsed.clauses.len(),
                parsed.warnings.clone(),
                parsed
                    .warnings
                    .iter()
                    .any(|w| w.starts_with("PREAMBLE_PRESENT")),
                unfilled,
            )
        }
        None => (String::new(), 0, Vec::new(), false, Vec::new()),
    };

    let typed_errors: Vec<String> = if draft.is_some() {
        let mut names: BTreeSet<String> = BTreeSet::new();
        for p in persons::all(conn)? {
            names.insert(p.full_name());
        }
        let ctx = TypedContext {
            person_full_names: names,
            nae_list: None,
        };
        let validation = validate_variables(&markdown, &var_rows, &ctx);
        validation
            .errors
            .iter()
            .filter(|e| e.reason != "empty")
            .map(|e| format!("{}: {}", e.name, e.message))
            .collect()
    } else {
        Vec::new()
    };

    let attachments_bad: Vec<String> = depot_svc::verify_attachments(conn, vault, depot_id)?
        .bad
        .into_iter()
        .map(|b| b.label)
        .collect();

    let wc = working_copy_status(conn, vault, wc_root, depot_id, "acte")?;
    let revision_no = draft.as_ref().map(|d| d.revision_no).unwrap_or(1);
    let revision_attested = match &draft {
        Some(_) => misc::attestations_for_depot(conn, depot_id)?
            .iter()
            .any(|a| a.revision_no == revision_no),
        None => false,
    };
    let generated_ok = misc::generated_for_depot(conn, depot_id, Some("official"))?
        .iter()
        .any(|f| f.unresolved == 0);

    let first_ref = |rows: Vec<matn_storage::repos::actes::IntegrationRefRow>| -> Option<String> {
        rows.into_iter().find_map(|r| {
            if r.ref_no.trim().is_empty() {
                None
            } else {
                Some(r.ref_no)
            }
        })
    };
    let (registration_ref, publication_ref, delivery_ref, archive_ref) = match &acte {
        Some(a) => {
            let regs = first_ref(actes::integrations_for_acte(
                conn,
                a.id,
                Some("registration"),
            )?);
            let pubs = first_ref(actes::integrations_for_acte(
                conn,
                a.id,
                Some("publication"),
            )?);
            let delivery = if actes::deliveries_for_acte(conn, a.id)?.is_empty() {
                None
            } else {
                Some("delivered".to_string())
            };
            let archive = if actes::archive_for_acte(conn, a.id)?.is_empty() {
                None
            } else {
                Some("archived".to_string())
            };
            (regs, pubs, delivery, archive)
        }
        None => (None, None, None, None),
    };

    let (render_unresolved, render_empty) = match &draft {
        Some(_) => {
            let signing = resolve_signing(conn, &depot)?;
            let (payload, report) =
                crate::rendering::render_preview(conn, vault, depot_id, "acte", "official", None)?;
            let scanned = crate::rendering::rendered_scan(&payload)?;
            let opts = matn_validation::RenderGateOptions {
                require_index: acte.is_some(),
                require_signing_date: !signing.date.is_empty(),
                check_static_page_labels: true,
            };
            let vr = matn_validation::validate_render(&report, Some(&scanned), &opts);
            let mut unres: BTreeSet<String> = BTreeSet::new();
            for code in ["UNRESOLVED_TOKEN", "LEFTOVER_TOKEN", "TECHNICAL_ARTIFACT"] {
                unres.extend(vr.items_of(code));
            }
            (
                unres.into_iter().collect::<Vec<_>>(),
                vr.items_of("EMPTY_CRITICAL"),
            )
        }
        None => (Vec::new(), Vec::new()),
    };

    Ok(GateContext {
        draft_markdown: markdown,
        clause_count,
        unfilled_variables: unfilled,
        typed_errors,
        preamble_present,
        render_unresolved,
        render_empty,
        draft_warnings,
        working_copy_verified: wc.up_to_date,
        working_copy_reason: if wc.reason.is_empty() {
            None
        } else {
            Some(wc.reason)
        },
        revision_attested,
        revision_no,
        is_approved: depot.is_approved != 0,
        is_indexed: depot.is_indexed != 0,
        generated_ok,
        type_acte_id: if depot.type_acte_id == 0 {
            None
        } else {
            Some(depot.type_acte_id.to_string())
        },
        declared_value: if depot.declared_value == 0.0 {
            None
        } else {
            Some(depot.declared_value.to_string())
        },
        party1: depot.party1.clone(),
        missing_documents: depot_svc::missing_documents(conn, depot_id)?,
        docs_enforced: docs_enforced(conn, depot.type_acte_id)?,
        attachments_bad,
        registration_ref,
        publication_ref,
        delivery_ref,
        archive_ref,
    })
}

fn source_state(depot_state: &str) -> State {
    State::from_code(depot_state).unwrap_or(State::Deposit)
}

pub fn evaluate(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    target: &str,
    actor: &str,
) -> Result<GateResult> {
    let depot = require_depot(conn, depot_id)?;
    let target_state =
        State::from_code(target).ok_or_else(|| msg(format!("حالة غير معروفة: {target}")))?;
    let ctx = lifecycle_context(conn, vault, wc_root, depot_id)?;
    Ok(Lifecycle::evaluate(
        source_state(&depot.state),
        target_state,
        &Actor::new(actor),
        &ctx,
    ))
}

pub fn next_step(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    actor: &str,
) -> Result<Option<State>> {
    let depot = require_depot(conn, depot_id)?;
    let ctx = lifecycle_context(conn, vault, wc_root, depot_id)?;
    Ok(Lifecycle::best_next(
        source_state(&depot.state),
        &Actor::new(actor),
        &ctx,
    ))
}

/// Advance the lifecycle (reference `advance`): APPROVED is refused
/// (approve() only), INDEXED requires approval, gate failures need a
/// written force-reason (REQ-AUD-01).
pub fn advance(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    target: &str,
    actor: &str,
    force: bool,
    reason: &str,
) -> Result<()> {
    let depot = require_depot(conn, depot_id)?;
    if target == State::Approved.code() {
        return Err(msg("الاعتماد يتم عبر approve() لأنه يولّد الإشهاد والبصمة"));
    }
    if target == State::Indexed.code() && depot.is_approved == 0 {
        return Err(msg("لا يمكن الفهرسة قبل اعتماد المسوّدة وتوقيعها"));
    }
    let gate = evaluate(conn, vault, wc_root, depot_id, target, actor)?;
    let actor_obj = Actor::new(actor);
    if !gate.ok {
        if !force {
            return Err(msg(format!("انتقال مرفوض: {}", gate.reasons.join(" | "))));
        }
        if reason.trim().is_empty() {
            return Err(msg(format!(
                "تجاوز بوابة مرفوض بلا سبب مكتوب (REQ-AUD-01): {}",
                gate.reasons.join(" | ")
            )));
        }
        audit_append_with_vault(
            conn,
            vault,
            &actor_obj.label(),
            "state.override",
            "depot",
            &depot_id.to_string(),
            &format!("{} → {}: {}", depot.state, target, reason),
            "REQ-AUD-01",
        )?;
    }
    set_state_mirrored(conn, vault, depot_id, target, &actor_obj.label(), reason)
}

// ---------------------------------------------------------------------------
// approve() — VER-01/VER-02 (verify, freeze, seal)
// ---------------------------------------------------------------------------

/// Outcome of `approve()`: the sealed attestation row and the stored
/// vault file identity (reference return dict).
#[derive(Debug)]
pub struct ApproveOutcome {
    pub attestation: misc::AttestationRow,
    pub file: matn_domain::vault_names::StoredFile,
}

/// Approve a depot: verify the APPROVED gate, render the official
/// acte through VAL-01, seal the attestation (draft + docx hashes),
/// freeze the draft, mark the depot approved and move it to APPROVED.
pub fn approve(
    conn: &Connection,
    vault: &Vault,
    wc_root: &Path,
    depot_id: i64,
    signer: &str,
    notes: &str,
) -> Result<ApproveOutcome> {
    let depot = require_depot(conn, depot_id)?;
    let draft = drafts::by_depot(conn, depot_id)?.ok_or_else(|| msg("لا توجد مسوّدة لهذا الملف"))?;
    let current_revision = if draft.revision_no == 0 {
        1
    } else {
        draft.revision_no
    };
    let already = misc::attestations_for_depot(conn, depot_id)?
        .iter()
        .any(|a| a.revision_no == current_revision);
    if already {
        return Err(msg(format!(
            "الإصدار {current_revision} معتمَد مسبقًا (REQ-VER-01) — افتح إصدارًا جديدًا للتعديل"
        )));
    }
    let gate = evaluate(
        conn,
        vault,
        wc_root,
        depot_id,
        State::Approved.code(),
        signer,
    )?;
    if !gate.ok {
        return Err(msg(format!("لا يمكن الاعتماد: {}", gate.reasons.join(" | "))));
    }
    let acte = actes::by_depot(conn, depot_id)?;
    let signing = resolve_signing(conn, &depot)?;
    let (payload, report) =
        crate::rendering::render_preview(conn, vault, depot_id, "acte", "official", None)?;
    let scanned = crate::rendering::rendered_scan(&payload)?;
    let opts = matn_validation::RenderGateOptions {
        require_index: acte.is_some(),
        require_signing_date: !signing.date.is_empty(),
        check_static_page_labels: true,
    };
    let vr = matn_validation::validate_render(&report, Some(&scanned), &opts);
    if !vr.ok() {
        let errs: Vec<String> = vr
            .errors()
            .iter()
            .map(|issue| matn_validation::format_issue(*issue))
            .collect();
        return Err(msg(format!("الوثيقة غير صالحة: {}", errs.join(" | "))));
    }

    let stored = vault.store(&payload, "docx", None)?;
    // Effective template fingerprint (bundled default until the
    // office-template service port; identical for uncustomized offices).
    let template_sha = crate::office_templates::template_fingerprint(conn, vault, "acte")?;
    let acte_ref = acte.as_ref().map(|a| matn_domain::attestation::ActeRef {
        id: a.id,
        year: a.year,
        num: a.num,
        bis: a.bis,
    });
    let created_at = matn_storage::utcnow();
    let att = matn_domain::attestation::build_attestation(
        depot.id,
        depot.year,
        depot.ref_no,
        acte_ref.as_ref(),
        &draft.markdown,
        &payload,
        &stored.rel_path,
        signer,
        notes,
        current_revision,
        Some(draft.id),
        &created_at,
        &template_sha,
    );
    misc::attestation_create(
        conn,
        &misc::AttestationRow {
            id: 0,
            depot_id: att.depot_id,
            acte_id: att.acte_id,
            brouillon_id: att.brouillon_id,
            number: att.number.clone(),
            signer: att.signer.clone(),
            created_at: att.created_at.clone(),
            brouillon_sha: att.brouillon_sha.clone(),
            docx_sha: att.docx_sha.clone(),
            doc_path: att.doc_path.clone(),
            notes: att.notes.clone(),
            revision_no: att.revision_no,
            superseded_by: None,
            template_sha: att.template_sha.clone(),
        },
    )?;

    let (num_for_name, year_for_name) = match &acte {
        Some(a) => (a.num, a.year),
        None => (depot.ref_no, depot.year),
    };
    misc::generated_create(
        conn,
        &misc::GeneratedFileRow {
            id: 0,
            depot_id,
            acte_id: acte.as_ref().map(|a| a.id),
            doc_type: "acte".into(),
            mode: "official".into(),
            uuid: stored.uuid.clone(),
            rel_path: stored.rel_path.clone(),
            original_name: matn_domain::vault_names::safe_human_name(
                &depot.party1,
                "acte",
                num_for_name,
                year_for_name,
            ),
            bytes: stored.bytes as i64,
            sha256: stored.sha256.clone(),
            template_key: "acte".into(),
            unresolved: report.unresolved.len() as i64,
            attested: 1,
            created_at: matn_storage::utcnow(),
            created_by: signer.to_string(),
            idem_key: String::new(),
        },
    )?;

    drafts::freeze(conn, draft.id)?;
    depots::set_approved(conn, depot_id, None)?;
    set_state_mirrored(
        conn,
        vault,
        depot_id,
        State::Approved.code(),
        &Actor::new(signer).label(),
        &att.number,
    )?;
    let sha16 = &stored.sha256[..16.min(stored.sha256.len())];
    audit_append_with_vault(
        conn,
        vault,
        &Actor::new(signer).label(),
        "acte.attest",
        "depot",
        &depot_id.to_string(),
        &format!("{} sha256={sha16}…", att.number),
        "REQ-VER-01",
    )?;

    let attestation = misc::attestation_by_depot(conn, depot_id)?
        .ok_or_else(|| msg("attestation missing after create"))?;
    Ok(ApproveOutcome {
        attestation,
        file: stored,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use matn_storage::open_memory;
    use matn_storage::vault::Vault;
    use std::path::PathBuf;

    fn test_dirs(tag: &str) -> (Vault, PathBuf) {
        let base =
            std::env::temp_dir().join(format!("matn-approval-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let vault_root = base.join("vault");
        let wc_root = base.join("wc");
        std::fs::create_dir_all(&wc_root).unwrap();
        (Vault::plain(&vault_root).unwrap(), wc_root)
    }

    fn seed_drafted(conn: &Connection) -> (i64, i64) {
        // Person registry entry so typed person variables validate.
        persons::create(
            conn,
            &persons::PersonRow {
                id: 0,
                kind: "natural".into(),
                first_name: "أحمد".into(),
                last_name: "بن يوسف".into(),
                father_name: String::new(),
                mother_name: String::new(),
                birth_date: "1990-01-01".into(),
                birth_place: "وهران".into(),
                id_number: "123".into(),
                id_issued_at: String::new(),
                job: String::new(),
                nationality: "جزائرية".into(),
                address: String::new(),
                legal_form: String::new(),
                legal_name: String::new(),
                legal_address: String::new(),
                rc_number: String::new(),
                rc_date: String::new(),
                nif: String::new(),
                capital: 0.0,
                nae: String::new(),
                created_at: "2026-03-01T00:00:00Z".into(),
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
                name_ar: "مكتب الأستاذ".into(),
                name_fr: "Office du Notaire".into(),
                addr_ar: "الجزائر العاصمة".into(),
                addr_fr: String::new(),
                wilaya: "الجزائر".into(),
                baladia: "الجزائر الوسطى".into(),
                tasjil_office: "001".into(),
                tel: "021000000".into(),
                fax: String::new(),
                mail: String::new(),
                letters_ar: String::new(),
                letters_fr: String::new(),
                num_pattern: "{num}/{year}".into(),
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
                received_at: "2026-03-01".into(),
                party1: "أحمد بن يوسف".into(),
                party2: "محمد".into(),
                phone1: String::new(),
                phone2: String::new(),
                type_acte_id: 1,
                declared_value: 500000.0,
                priority: 0,
                assigned_to: String::new(),
                note: String::new(),
                complete: 0,
                signature_at: String::new(),
                state: "DRAFTED".into(),
                created_at: "2026-03-01T00:00:00Z".into(),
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
        (depot_id, draft.id)
    }

    #[test]
    fn approvable_flow_and_advance_rules() {
        let conn = open_memory().unwrap();
        let (vault, wc_root) = test_dirs("approve");
        let (depot_id, draft_id) = seed_drafted(&conn);

        // Unfilled variable + no working copy → gate refuses with both reasons.
        let gate = evaluate(&conn, &vault, &wc_root, depot_id, "APPROVED", "local").unwrap();
        assert!(!gate.ok);
        let joined = gate.reasons.join(" | ");
        assert!(joined.contains("البائع"), "unexpected: {joined}");
        assert!(
            joined.contains("نسخة العمل") || joined.contains("تحميل"),
            "unexpected: {joined}"
        );

        // APPROVED via advance() is always refused (approve() owns it).
        assert!(
            advance(&conn, &vault, &wc_root, depot_id, "APPROVED", "local", true, "سبب").is_err()
        );

        // Fill the variable and record the working-copy fingerprint (legacy path).
        drafts::upsert_variable(&conn, draft_id, "البائع", "person", "أحمد بن يوسف").unwrap();
        let fp = compute_draft_fingerprint(&conn, &vault, depot_id).unwrap();
        assert!(!fp.is_empty());
        drafts::record_working_copy(&conn, draft_id, &fp, "docxsha", None).unwrap();

        let gate = evaluate(&conn, &vault, &wc_root, depot_id, "APPROVED", "local").unwrap();
        assert!(gate.ok, "reasons: {:?}", gate.reasons);
        assert_eq!(
            next_step(&conn, &vault, &wc_root, depot_id, "local").unwrap(),
            Some(State::Approved)
        );

        // Fingerprint tracks edits: change text → working copy stale again.
        drafts::save_markdown(&conn, draft_id, "# الحضور\nحضر [البائع] واتفقا على تعديل.").unwrap();
        let wc = working_copy_status(&conn, &vault, &wc_root, depot_id, "acte").unwrap();
        assert_eq!(wc.status, "stale");
        let gate = evaluate(&conn, &vault, &wc_root, depot_id, "APPROVED", "local").unwrap();
        assert!(!gate.ok);

        // Force without a written reason is refused (REQ-AUD-01); with one it passes + audits.
        assert!(
            advance(&conn, &vault, &wc_root, depot_id, "APPROVED", "local", true, "  ").is_err()
        );
        assert!(advance(&conn, &vault, &wc_root, depot_id, "APPROVED", "local", true, "").is_err());
        // ^ still APPROVED → approve()-only refusal wins before the gate.

        // A non-APPROVED target with a failing gate: force+reason audits override.
        let conn2 = open_memory().unwrap();
        let (vault2, wc2) = test_dirs("force");
        let (d2, _draft2) = seed_drafted(&conn2);
        // DRAFTED → INDEXED is not a legal pair and is_approved=0 → indexing refusal.
        let err = advance(&conn2, &vault2, &wc2, d2, "INDEXED", "local", true, "تجاوز")
            .unwrap_err()
            .to_string();
        assert!(err.contains("قبل اعتماد"), "unexpected: {err}");

        let _ = std::fs::remove_dir_all(wc_root.parent().unwrap());
        let _ = std::fs::remove_dir_all(wc2.parent().unwrap());
    }

    #[test]
    fn working_copy_orphan_and_record_paths() {
        let conn = open_memory().unwrap();
        let (vault, wc_root) = test_dirs("wcpaths");
        let (depot_id, draft_id) = seed_drafted(&conn);
        drafts::upsert_variable(&conn, draft_id, "البائع", "person", "أحمد بن يوسف").unwrap();

        // No record, no fingerprint, but a file sits at the expected path → orphaned.
        let rel = build_rel_path(2026, 1, "acte");
        assert_eq!(rel, "2026/1-2026/نسخة العمل.docx");
        let file = wc_root.join(&rel);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, b"docx-bytes").unwrap();
        let wc = working_copy_status(&conn, &vault, &wc_root, depot_id, "acte").unwrap();
        assert_eq!(wc.status, "orphaned", "reason: {}", wc.reason);

        // Register the record with matching sha → up_to_date.
        let sha = matn_domain::sha256_hex(b"docx-bytes");
        let fp = compute_draft_fingerprint(&conn, &vault, depot_id).unwrap();
        misc::working_copy_upsert(
            &conn,
            &misc::WorkingCopyRow {
                id: 0,
                depot_id,
                template_key: "acte".into(),
                revision_no: 1,
                rel_path: rel.clone(),
                file_sha256: sha.clone(),
                draft_fingerprint: fp.clone(),
                file_bytes: 10,
                status: "up_to_date".into(),
                last_generated_at: "2026-03-02T00:00:00Z".into(),
                updated_at: "2026-03-02T00:00:00Z".into(),
            },
        )
        .unwrap();
        let wc = working_copy_status(&conn, &vault, &wc_root, depot_id, "acte").unwrap();
        assert_eq!(wc.status, "up_to_date", "reason: {}", wc.reason);
        assert!(wc.up_to_date);

        // External edit → externally_modified wins over stale/up_to_date.
        std::fs::write(&file, b"edited-externally").unwrap();
        let wc = working_copy_status(&conn, &vault, &wc_root, depot_id, "acte").unwrap();
        assert_eq!(wc.status, "externally_modified");

        let ctx = lifecycle_context(&conn, &vault, &wc_root, depot_id).unwrap();
        assert!(!ctx.working_copy_verified);
        assert!(ctx.working_copy_reason.unwrap().contains("خارج"));
        let _ = std::fs::remove_dir_all(wc_root.parent().unwrap());
    }

    #[test]
    fn filename_shapes() {
        assert_eq!(working_filename("acte"), "نسخة العمل.docx");
        assert_eq!(working_filename(""), "نسخة العمل.docx");
        assert_eq!(
            working_filename("copie acte"),
            "نسخة العمل - copie_acte.docx"
        );
        assert_eq!(
            build_rel_path(2025, 980, "acte"),
            "2025/980-2025/نسخة العمل.docx"
        );
    }

    #[test]
    fn approve_flow_seals_and_freezes() {
        let conn = open_memory().unwrap();
        let (vault, wc_root) = test_dirs("approve-flow");
        let (depot_id, draft_id) = seed_drafted(&conn);

        // Gate refusal while unfilled + no working copy.
        let err = approve(&conn, &vault, &wc_root, depot_id, "local", "")
            .unwrap_err()
            .to_string();
        assert!(err.contains("لا يمكن الاعتماد"), "unexpected: {err}");

        drafts::upsert_variable(&conn, draft_id, "البائع", "person", "أحمد بن يوسف").unwrap();
        let fp = compute_draft_fingerprint(&conn, &vault, depot_id).unwrap();
        drafts::record_working_copy(&conn, draft_id, &fp, "docxsha", None).unwrap();

        let out = approve(&conn, &vault, &wc_root, depot_id, "local", "ملاحظة").unwrap();
        assert_eq!(out.attestation.number, "ATT-2026-D0001");
        assert_eq!(out.attestation.revision_no, 1);
        assert_eq!(out.attestation.docx_sha, out.file.sha256);
        assert!(!out.attestation.template_sha.is_empty());

        let depot = depots::get(&conn, depot_id).unwrap().unwrap();
        assert_eq!(depot.is_approved, 1);
        assert_eq!(depot.state, "APPROVED");
        let frozen = drafts::by_depot(&conn, depot_id).unwrap().unwrap();
        assert_ne!(frozen.frozen, 0);
        let files = misc::generated_for_depot(&conn, depot_id, Some("official")).unwrap();
        assert!(files
            .iter()
            .any(|f| f.attested == 1 && f.template_key == "acte"));

        // Same revision cannot be approved twice.
        let err = approve(&conn, &vault, &wc_root, depot_id, "local", "")
            .unwrap_err()
            .to_string();
        assert!(err.contains("معتمَد مسبقًا"), "unexpected: {err}");

        let _ = std::fs::remove_dir_all(wc_root.parent().unwrap());
    }

    #[test]
    fn approve_uses_office_template_fingerprint() {
        let conn = open_memory().unwrap();
        let (vault, wc_root) = test_dirs("approve-office");
        let (depot_id, draft_id) = seed_drafted(&conn);
        drafts::upsert_variable(&conn, draft_id, "البائع", "person", "أحمد بن يوسف").unwrap();

        let fp_before = compute_draft_fingerprint(&conn, &vault, depot_id).unwrap();
        drafts::record_working_copy(&conn, draft_id, &fp_before, "docxsha", None).unwrap();
        assert!(
            evaluate(&conn, &vault, &wc_root, depot_id, "APPROVED", "local")
                .unwrap()
                .ok
        );

        // Activating an office template enters the fingerprint → the
        // working copy goes stale and the gate closes again.
        let acte = matn_templates::bundled_template_bytes("acte")
            .unwrap()
            .to_vec();
        crate::office_templates::import_office_template(&conn, &vault, "acte", &acte, "local")
            .unwrap();
        let fp_after = compute_draft_fingerprint(&conn, &vault, depot_id).unwrap();
        assert_ne!(fp_before, fp_after);
        assert!(
            !evaluate(&conn, &vault, &wc_root, depot_id, "APPROVED", "local")
                .unwrap()
                .ok
        );

        drafts::record_working_copy(&conn, draft_id, &fp_after, "docxsha", None).unwrap();
        let out = approve(&conn, &vault, &wc_root, depot_id, "local", "").unwrap();
        assert_eq!(out.attestation.template_sha, matn_domain::sha256_hex(&acte));
        assert_eq!(
            crate::office_templates::template_fingerprint(&conn, &vault, "acte").unwrap(),
            out.attestation.template_sha
        );
        let _ = std::fs::remove_dir_all(wc_root.parent().unwrap());
    }
}
