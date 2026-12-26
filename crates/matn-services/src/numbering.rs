//! Repertoire indexing + numbering-chain verification —
//! `NumberingServiceMixin` (`ce/services/numbering_service.py`).
//!
//! Flow kept identical: depot must be approved, gate
//! `Approved → Indexed` (IndexReady) must pass, number assigned per
//! office pattern/duplicate policy, acte inserted, chain sealed
//! (global tip + per-year head + `numbering.chain` audit), depot
//! marked indexed, draft/generated rows bound to the new acte, state
//! mirrored on depot+acte (`state.transition` audit), `acte.index`
//! audit.

use matn_domain::chain::{
    verify_numbering_chain as verify_chain_core, ChainVerification, ChainedActe,
};
use matn_domain::lifecycle::{Actor, GateContext, Lifecycle, State};
use matn_domain::numbering::{assign as domain_assign, Numbering};
use matn_domain::signing::{resolve_signing_date, SigningDateEntry};
use matn_storage::audit::append_with_vault as audit_append_with_vault;
use matn_storage::error::{Result, StorageError};
use matn_storage::numbering::{all_heads, head as head_of, seal_acte};
use matn_storage::repos::{actes, depots, drafts, misc};
use matn_storage::utcnow;
use matn_storage::vault::Vault;
use rusqlite::Connection;

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

pub fn numbering_config(conn: &Connection) -> Result<Numbering> {
    let office = misc::get_office(conn)?;
    Ok(Numbering {
        pattern: if office.num_pattern.is_empty() {
            "{num}/{year}".to_string()
        } else {
            office.num_pattern
        },
        pad: u32::try_from(office.num_pad.max(0)).unwrap_or(0),
        letters_ar: office.letters_ar,
        letters_fr: office.letters_fr,
        allow_duplicate: office.allow_duplicate != 0,
    })
}

#[derive(Debug, Clone, Default)]
pub struct IndexOptions {
    pub act_date: Option<String>,
    pub pages: i64,
    pub copies: i64,
    pub requested_num: Option<i64>,
    pub value2: f64,
    pub monthly: f64,
    pub months: i64,
    pub actor: String,
}

pub(crate) fn require_depot(conn: &Connection, depot_id: i64) -> Result<depots::DepotRow> {
    depots::get(conn, depot_id)?.ok_or_else(|| msg(format!("ملف الإيداع {depot_id} غير موجود")))
}

/// Mirror a state change onto depot + its acte, with the
/// `state.transition` audit (reference `_set_state`).
pub(crate) fn set_state_mirrored(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
    target: &str,
    actor_label: &str,
    reason: &str,
) -> Result<()> {
    let depot = require_depot(conn, depot_id)?;
    depots::set_state(conn, depot_id, target)?;
    if let Some(acte) = actes::by_depot(conn, depot_id)? {
        actes::set_state(conn, acte.id, target)?;
    }
    let detail = format!("{} → {} {}", depot.state, target, reason)
        .trim()
        .to_string();
    audit_append_with_vault(
        conn,
        vault,
        actor_label,
        "state.transition",
        "depot",
        &depot_id.to_string(),
        &detail,
        "REQ-STATE-01",
    )?;
    Ok(())
}

pub(crate) fn docs_enforced(conn: &Connection, type_acte_id: i64) -> Result<bool> {
    if type_acte_id == 0 {
        return Ok(false);
    }
    let key = format!("docs.enforce_type.{type_acte_id}");
    Ok(misc::setting_get(conn, &key, None)?.as_deref() == Some("1"))
}

fn effective_act_date(
    conn: &Connection,
    depot: &depots::DepotRow,
    requested: &Option<String>,
) -> Result<String> {
    if let Some(d) = requested {
        if !d.trim().is_empty() {
            return Ok(d.clone());
        }
    }
    let entries: Vec<SigningDateEntry> = depots::signing_dates_for_depot(conn, depot.id)?
        .into_iter()
        .map(|s| SigningDateEntry {
            seq: s.seq,
            signed_at: s.signed_at,
            party_label: s.party_label,
            note: s.note,
            is_designated: s.is_designated != 0,
        })
        .collect();
    let office_default = misc::setting_get(conn, "signing.date_rule", Some("last"))?
        .unwrap_or_else(|| "last".to_string());
    let resolved = resolve_signing_date(&office_default, &depot.signing_date_rule, &entries, None);
    if !resolved.date.is_empty() {
        return Ok(resolved.date);
    }
    let now = utcnow();
    Ok(now.chars().take(10).collect())
}

pub fn index_acte(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
    opts: &IndexOptions,
) -> Result<actes::ActeRow> {
    let actor_label = if opts.actor.is_empty() {
        "local"
    } else {
        &opts.actor
    };
    let depot = require_depot(conn, depot_id)?;
    if depot.is_approved == 0 {
        return Err(msg("لا يمكن الفهرسة قبل اعتماد المسوّدة وتوقيعها"));
    }
    if depot.is_indexed != 0 || actes::by_depot(conn, depot_id)?.is_some() {
        return Err(msg("هذا الملف مفهرس مسبقًا"));
    }

    // Gate: Approved → Indexed (IndexReady).
    let missing = depots::missing_documents(conn, depot_id)?;
    let docs = depots::documents_for_depot(conn, depot_id)?;
    let attachments_bad: Vec<String> = docs
        .iter()
        .filter(|d| !d.stored_uuid.is_empty() && d.sha256.is_empty())
        .map(|d| d.label.clone())
        .collect();
    let ctx = GateContext {
        is_approved: true,
        is_indexed: false,
        missing_documents: missing,
        docs_enforced: docs_enforced(conn, depot.type_acte_id)?,
        attachments_bad,
        type_acte_id: if depot.type_acte_id != 0 {
            Some(depot.type_acte_id.to_string())
        } else {
            None
        },
        declared_value: if depot.declared_value != 0.0 {
            Some(depot.declared_value.to_string())
        } else {
            None
        },
        party1: depot.party1.clone(),
        ..GateContext::default()
    };
    let source = State::from_code(&depot.state).unwrap_or(State::Deposit);
    let gate = Lifecycle::evaluate(source, State::Indexed, &Actor::new(actor_label), &ctx);
    if !gate.ok {
        return Err(msg(format!("لا يمكن الفهرسة: {}", gate.reasons.join(" | "))));
    }

    let effective_date = effective_act_date(conn, &depot, &opts.act_date)?;
    let year: i64 = effective_date
        .chars()
        .take(4)
        .collect::<String>()
        .parse()
        .map_err(|_| msg("تاريخ العقد غير سليم"))?;
    let cfg = numbering_config(conn)?;
    let (num, bis) = domain_assign(
        |y, n, b| actes::exists_repertoire(conn, y, n, b).unwrap_or(false),
        year,
        &cfg,
        opts.requested_num,
        0,
    )
    .map_err(|e| msg(e.to_string()))?;
    let repertoire = cfg
        .format(num, year, bis, false)
        .map_err(|e| msg(e.to_string()))?;

    let acte_id = actes::create(
        conn,
        &actes::ActeRow {
            id: 0,
            depot_id: Some(depot_id),
            num,
            year,
            act_date: effective_date.clone(),
            pages: if opts.pages == 0 { 1 } else { opts.pages },
            copies: if opts.copies == 0 { 1 } else { opts.copies },
            type_acte_id: depot.type_acte_id,
            value2: opts.value2,
            monthly: opts.monthly,
            months: opts.months,
            repertoire: repertoire.clone(),
            bis,
            state: State::Indexed.code().to_string(),
            created_at: utcnow(),
            chain_prev: String::new(),
            chain_hash: String::new(),
            chain_seq: 0,
        },
    )?;

    // Seal into the global chain + advance the year head.
    let (seq, prev, digest) = seal_acte(conn, year, num, bis, &effective_date, &repertoire)?;
    actes::set_chain(conn, acte_id, &prev, &digest, seq)?;
    let head_acts = head_of(conn, year)?.map(|h| h.acts).unwrap_or(0);
    audit_append_with_vault(
        conn,
        vault,
        "local",
        "numbering.chain",
        "acte",
        &acte_id.to_string(),
        &format!(
            "seq={seq} hash={}… head={head_acts}",
            &digest.chars().take(16).collect::<String>()
        ),
        "REQ-NUM-01",
    )?;

    depots::set_indexed(conn, depot_id, None)?;
    drafts::bind_acte(conn, depot_id, acte_id)?;
    misc::generated_bind_acte(conn, depot_id, acte_id)?;
    set_state_mirrored(
        conn,
        vault,
        depot_id,
        State::Indexed.code(),
        actor_label,
        "فهرسة",
    )?;
    audit_append_with_vault(
        conn,
        vault,
        actor_label,
        "acte.index",
        "acte",
        &acte_id.to_string(),
        &format!("repertoire={repertoire}"),
        "REQ-NUM-01",
    )?;

    actes::get(conn, acte_id)?.ok_or_else(|| msg("تعذر قراءة العقد المفهرس"))
}

/// Full chain audit (reference `verify_numbering_chain`): link/hash/
/// sequence breaks, per-year numbering gaps, and head agreement.
pub fn verify_numbering_chain(conn: &Connection) -> Result<ChainVerification> {
    let chained_rows = actes::chained(conn)?;
    let chained: Vec<ChainedActe> = chained_rows
        .iter()
        .map(|a| ChainedActe {
            id: a.id,
            year: a.year,
            num: a.num,
            bis: a.bis,
            act_date: a.act_date.clone(),
            repertoire: a.repertoire.clone(),
            chain_prev: a.chain_prev.clone(),
            chain_hash: a.chain_hash.clone(),
            chain_seq: a.chain_seq,
        })
        .collect();
    let all = actes::all(conn)?;
    let all_year_num: Vec<(i64, i64)> = all.iter().map(|a| (a.year, a.num)).collect();
    Ok(verify_chain_core(
        &chained,
        &all_year_num,
        &all_heads(conn)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use matn_storage::open_memory;
    use matn_storage::repos::depots as drepo;

    fn plain_vault() -> Vault {
        Vault::plain(
            std::env::temp_dir().join(format!("matn-numbering-test-vault-{}", std::process::id())),
        )
        .unwrap()
    }

    fn seed_depot(conn: &Connection, id: i64, approved: bool, state: &str) {
        conn.execute(
            "INSERT INTO type_acte(id, label_ar) VALUES(1, 'بيع عقار') ON CONFLICT(id) DO NOTHING",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO depot(id, ref_no, year, received_at, party1, party2, type_acte_id, declared_value, state, created_at, is_approved) \
             VALUES(?1, ?1, 2026, '2026-03-01', 'أحمد', 'محمد', 1, 500000, ?2, '2026-03-01T00:00:00Z', ?3)",
            rusqlite::params![id, state, i64::from(approved)],
        )
        .unwrap();
    }

    fn opts(date: &str) -> IndexOptions {
        IndexOptions {
            act_date: Some(date.to_string()),
            pages: 3,
            copies: 1,
            requested_num: None,
            value2: 0.0,
            monthly: 0.0,
            months: 0,
            actor: "local".to_string(),
        }
    }

    #[test]
    fn index_happy_path_and_guards() {
        let conn = open_memory().unwrap();
        seed_depot(&conn, 1, false, "DRAFTED");
        // Unapproved → refused.
        assert!(index_acte(&conn, &plain_vault(), 1, &opts("2026-03-04")).is_err());

        conn.execute(
            "UPDATE depot SET is_approved = 1, state = 'APPROVED' WHERE id = 1",
            [],
        )
        .unwrap();
        let acte = index_acte(&conn, &plain_vault(), 1, &opts("2026-03-04")).unwrap();
        assert_eq!(acte.num, 1);
        assert_eq!(acte.year, 2026);
        assert_eq!(acte.repertoire, "1/2026");
        assert_eq!(acte.bis, 0);
        assert_eq!(acte.chain_prev, "GENESIS");
        assert_eq!(acte.chain_seq, 1);
        assert_eq!(acte.state, "INDEXED");
        assert_eq!(acte.pages, 3);
        assert!(!acte.chain_hash.is_empty());

        let depot = drepo::get(&conn, 1).unwrap().unwrap();
        assert_eq!(depot.is_indexed, 1);
        assert_eq!(depot.state, "INDEXED");

        // Re-indexing the same depot is refused.
        assert!(index_acte(&conn, &plain_vault(), 1, &opts("2026-03-04")).is_err());

        // Second depot continues the GLOBAL chain (seq 2, prev = first hash)
        // and gets the next yearly number.
        seed_depot(&conn, 2, true, "APPROVED");
        let acte2 = index_acte(&conn, &plain_vault(), 2, &opts("2026-03-05")).unwrap();
        assert_eq!(acte2.num, 2);
        assert_eq!(acte2.chain_seq, 2);
        assert_eq!(acte2.chain_prev, acte.chain_hash);

        let report = verify_numbering_chain(&conn).unwrap();
        assert!(report.ok, "chain must verify: {:?}", report.breaks);
        assert_eq!(report.chained, 2);
        assert!(report.gaps.is_empty());

        // Audit trail: numbering.chain, state.transition, acte.index ×2.
        let actions: Vec<String> = matn_storage::audit::entries(&conn, 50)
            .unwrap()
            .into_iter()
            .map(|e| e.action)
            .collect();
        assert!(actions.contains(&"acte.index".to_string()));
        assert!(actions.contains(&"numbering.chain".to_string()));
        assert!(actions.contains(&"state.transition".to_string()));
    }

    #[test]
    fn duplicate_requested_num_policy() {
        let conn = open_memory().unwrap();
        seed_depot(&conn, 1, true, "APPROVED");
        seed_depot(&conn, 2, true, "APPROVED");

        let mut first = opts("2026-03-04");
        first.requested_num = Some(1);
        let a1 = index_acte(&conn, &plain_vault(), 1, &first).unwrap();
        assert_eq!(a1.repertoire, "1/2026");

        // Duplicate refused while allow_duplicate is off (office default).
        let mut dup = opts("2026-03-05");
        dup.requested_num = Some(1);
        assert!(index_acte(&conn, &plain_vault(), 2, &dup).is_err());

        // Turn the office duplicate policy on: bis variant is assigned.
        misc::save_office(
            &conn,
            &misc::OfficeRow {
                allow_duplicate: 1,
                ..misc::get_office(&conn).unwrap()
            },
        )
        .unwrap();
        let a2 = index_acte(&conn, &plain_vault(), 2, &dup).unwrap();
        assert_eq!(a2.num, 1);
        assert_eq!(a2.bis, 1);
        assert_ne!(a2.repertoire, a1.repertoire);

        let report = verify_numbering_chain(&conn).unwrap();
        assert!(
            report.ok,
            "bis chain must still verify: {:?}",
            report.breaks
        );
    }

    #[test]
    fn enforced_missing_docs_block_indexing() {
        let conn = open_memory().unwrap();
        seed_depot(&conn, 1, true, "APPROVED");
        conn.execute(
            "INSERT INTO doc_required(type_acte_id, label, mandatory, position) VALUES(1, 'الهوية', 1, 1)",
            [],
        )
        .unwrap();
        // Not enforced → informational only, indexing proceeds.
        assert!(index_acte(&conn, &plain_vault(), 1, &opts("2026-03-04")).is_ok());

        let conn2 = open_memory().unwrap();
        seed_depot(&conn2, 1, true, "APPROVED");
        conn2
            .execute(
                "INSERT INTO doc_required(type_acte_id, label, mandatory, position) VALUES(1, 'الهوية', 1, 1)",
                [],
            )
            .unwrap();
        misc::setting_set(&conn2, "docs.enforce_type.1", "1").unwrap();
        let err = index_acte(&conn2, &plain_vault(), 1, &opts("2026-03-04"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("لا يمكن الفهرسة"), "unexpected error: {err}");
        assert!(
            err.contains("الهوية"),
            "error must name the missing doc: {err}"
        );
    }

    #[test]
    fn signing_date_supplies_act_date() {
        let conn = open_memory().unwrap();
        seed_depot(&conn, 1, true, "APPROVED");
        depots::replace_signing_dates(
            &conn,
            1,
            &[
                depots::SigningDateInput {
                    seq: None,
                    signed_at: "2025-01-10".into(),
                    party_label: "البائع".into(),
                    note: String::new(),
                    is_designated: false,
                },
                depots::SigningDateInput {
                    seq: None,
                    signed_at: "2026-02-02".into(),
                    party_label: "المشتري".into(),
                    note: String::new(),
                    is_designated: true,
                },
            ],
        )
        .unwrap();
        // Rule "designated" via depot override → 2026-02-02.
        conn.execute(
            "UPDATE depot SET signing_date_rule = 'designated' WHERE id = 1",
            [],
        )
        .unwrap();
        let mut o = opts("");
        o.act_date = None;
        let acte = index_acte(&conn, &plain_vault(), 1, &o).unwrap();
        assert_eq!(acte.act_date, "2026-02-02");
        assert_eq!(acte.year, 2026);
    }
}
