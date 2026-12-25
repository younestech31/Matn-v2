//! Tamper-evident chains — pure ports of the two hash chains in the
//! reference core:
//!
//! * **Numbering chain** (`services/numbering_service.py::_seal_chain`):
//!   each indexed deed carries `chain_prev|year|num|bis|act_date|repertoire`
//!   hashed with SHA-256, `seq` starting at 1 from `GENESIS`, plus a
//!   per-year `numbering_head` checkpoint (count/last seq/last hash).
//! * **Audit chain** (`repos.py::AuditRepo`): entry payload
//!   `prev|at|actor|action|entity|entity_id|detail|req_ref` where
//!   `detail` is the *stored* (sealed) detail — verification must work
//!   on raw stored rows without decrypting anything.

use crate::sha256::sha256_hex;
use std::collections::BTreeMap;

pub const GENESIS: &str = "GENESIS";

// ---------------------------------------------------------------------------
// Numbering chain
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainedActe {
    pub id: i64,
    pub year: i64,
    pub num: i64,
    pub bis: i64,
    pub act_date: String,
    pub repertoire: String,
    pub chain_prev: String,
    pub chain_hash: String,
    pub chain_seq: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberingHead {
    pub year: i64,
    pub last_seq: i64,
    pub last_hash: String,
    pub acts: i64,
}

pub fn chain_payload(
    prev: &str,
    year: i64,
    num: i64,
    bis: i64,
    act_date: &str,
    repertoire: &str,
) -> String {
    format!("{prev}|{year}|{num}|{bis}|{act_date}|{repertoire}")
}

pub fn chain_digest(
    prev: &str,
    year: i64,
    num: i64,
    bis: i64,
    act_date: &str,
    repertoire: &str,
) -> String {
    sha256_hex(chain_payload(prev, year, num, bis, act_date, repertoire).as_bytes())
}

/// Seal the next deed after `tip` (`None` = genesis). Returns (seq, digest).
pub fn seal_next(
    tip: Option<&ChainedActe>,
    year: i64,
    num: i64,
    bis: i64,
    act_date: &str,
    repertoire: &str,
) -> (i64, String, String) {
    let (prev, seq) = match tip {
        Some(t) => (t.chain_hash.clone(), t.chain_seq + 1),
        None => (GENESIS.to_string(), 1),
    };
    let digest = chain_digest(&prev, year, num, bis, act_date, repertoire);
    (seq, prev, digest)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainBreak {
    pub kind: String,
    pub acte_id: i64,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberingGap {
    pub year: i64,
    pub missing: Vec<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadReport {
    pub year: i64,
    pub expected_acts: i64,
    pub actual_acts: i64,
    pub expected_last_seq: i64,
    pub actual_last_seq: i64,
    pub head_hash_ok: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainVerification {
    pub ok: bool,
    pub chained: usize,
    pub breaks: Vec<ChainBreak>,
    pub gaps: Vec<NumberingGap>,
    pub heads: Vec<HeadReport>,
}

/// Port of `verify_numbering_chain`. `chained` rows must be in chain
/// order; `all_year_num` holds (year, num) for every deed (gap scan).
pub fn verify_numbering_chain(
    chained: &[ChainedActe],
    all_year_num: &[(i64, i64)],
    heads: &[NumberingHead],
) -> ChainVerification {
    let mut breaks: Vec<ChainBreak> = Vec::new();
    let mut prev_hash = GENESIS.to_string();
    let mut expected_seq: i64 = 1;
    for row in chained {
        let recomputed = chain_digest(
            &row.chain_prev,
            row.year,
            row.num,
            row.bis,
            &row.act_date,
            &row.repertoire,
        );
        if row.chain_prev != prev_hash {
            breaks.push(ChainBreak {
                kind: "prev-link-mismatch".into(),
                acte_id: row.id,
                detail: row.repertoire.clone(),
            });
        }
        if recomputed != row.chain_hash {
            breaks.push(ChainBreak {
                kind: "hash-mismatch".into(),
                acte_id: row.id,
                detail: row.repertoire.clone(),
            });
        }
        if row.chain_seq != expected_seq {
            breaks.push(ChainBreak {
                kind: "sequence-gap".into(),
                acte_id: row.id,
                detail: format!("expected {expected_seq}, found {}", row.chain_seq),
            });
        }
        prev_hash = row.chain_hash.clone();
        expected_seq = row.chain_seq + 1;
    }

    let mut by_year: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for (year, num) in all_year_num {
        by_year.entry(*year).or_default().push(*num);
    }
    let mut gaps: Vec<NumberingGap> = Vec::new();
    for (year, nums) in &by_year {
        let mut sorted = nums.clone();
        sorted.sort();
        sorted.dedup();
        if let Some(max) = sorted.iter().max() {
            let missing: Vec<i64> = (1..=*max).filter(|n| !sorted.contains(n)).collect();
            if !missing.is_empty() {
                gaps.push(NumberingGap {
                    year: *year,
                    missing,
                });
            }
        }
    }

    let mut head_reports: Vec<HeadReport> = Vec::new();
    for head in heads {
        let acts: Vec<&ChainedActe> = chained.iter().filter(|r| r.year == head.year).collect();
        let actual_acts = acts.len() as i64;
        let actual_max = acts.iter().map(|r| r.chain_seq).max().unwrap_or(0);
        let tail = acts.iter().find(|r| r.chain_seq == head.last_seq);
        let head_hash_ok = tail
            .map(|t| t.chain_hash == head.last_hash)
            .unwrap_or(false);
        head_reports.push(HeadReport {
            year: head.year,
            expected_acts: head.acts,
            actual_acts,
            expected_last_seq: head.last_seq,
            actual_last_seq: actual_max,
            head_hash_ok,
        });
        if actual_acts != head.acts {
            breaks.push(ChainBreak {
                kind: "head-act-count-mismatch".into(),
                acte_id: 0,
                detail: format!(
                    "year {}: expected {}, found {}",
                    head.year, head.acts, actual_acts
                ),
            });
        }
        if actual_max != head.last_seq {
            breaks.push(ChainBreak {
                kind: "head-seq-truncated".into(),
                acte_id: 0,
                detail: format!(
                    "year {}: expected {}, found {}",
                    head.year, head.last_seq, actual_max
                ),
            });
        } else if !head_hash_ok {
            breaks.push(ChainBreak {
                kind: "head-hash-mismatch".into(),
                acte_id: 0,
                detail: format!("year {}", head.year),
            });
        }
    }

    ChainVerification {
        ok: breaks.is_empty() && gaps.is_empty(),
        chained: chained.len(),
        breaks,
        gaps,
        heads: head_reports,
    }
}

// ---------------------------------------------------------------------------
// Audit chain
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditEntry {
    pub id: i64,
    pub at: String,
    pub actor: String,
    pub action: String,
    pub entity: String,
    pub entity_id: String,
    pub detail: String,
    pub req_ref: String,
    pub prev_hash: String,
    pub entry_hash: String,
}

pub fn audit_payload(
    prev: &str,
    at: &str,
    actor: &str,
    action: &str,
    entity: &str,
    entity_id: &str,
    detail: &str,
    req_ref: &str,
) -> String {
    format!("{prev}|{at}|{actor}|{action}|{entity}|{entity_id}|{detail}|{req_ref}")
}

pub fn audit_entry_hash(
    prev: &str,
    at: &str,
    actor: &str,
    action: &str,
    entity: &str,
    entity_id: &str,
    detail: &str,
    req_ref: &str,
) -> String {
    sha256_hex(
        audit_payload(prev, at, actor, action, entity, entity_id, detail, req_ref).as_bytes(),
    )
}

/// Mirrors `AuditRepo.verify_chain` messages exactly. Entries in id order;
/// `detail` must be the stored (sealed) detail text.
pub fn verify_audit_chain(entries: &[AuditEntry]) -> (bool, String) {
    let mut prev = GENESIS.to_string();
    for row in entries {
        let recomputed = audit_entry_hash(
            &prev,
            &row.at,
            &row.actor,
            &row.action,
            &row.entity,
            &row.entity_id,
            &row.detail,
            &row.req_ref,
        );
        if recomputed != row.entry_hash {
            return (false, format!("broken chain at id={}", row.id));
        }
        if row.prev_hash != prev {
            return (false, format!("bad prev_hash at id={}", row.id));
        }
        prev = row.entry_hash.clone();
    }
    (true, "ok".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seal(id: i64, prev: &str, seq: i64, year: i64, num: i64) -> ChainedActe {
        let repertoire = format!("{num}/{year}");
        let digest = chain_digest(prev, year, num, 0, "2026-03-04", &repertoire);
        ChainedActe {
            id,
            year,
            num,
            bis: 0,
            act_date: "2026-03-04".into(),
            repertoire,
            chain_prev: prev.into(),
            chain_hash: digest,
            chain_seq: seq,
        }
    }

    #[test]
    fn golden_chain_digest() {
        assert_eq!(
            chain_digest("GENESIS", 2026, 980, 0, "2026-03-04", "980/2026"),
            "5083ea1ec321cb8bcc85ca3a13d986e1aaa413754c01aee1a312c5415a88312a"
        );
        assert_eq!(
            audit_entry_hash(
                "GENESIS",
                "2026-01-01T00:00:00+00:00",
                "local",
                "state.transition",
                "depot",
                "7",
                "DRAFTED",
                "REQ-STATE-01"
            ),
            "b82d62ac91b290ac52807b59d970276d1d07826a36cd235a040b16855a8ed0b1"
        );
    }

    #[test]
    fn chain_verifies_and_detects_tampering() {
        let a1 = seal(1, "GENESIS", 1, 2026, 1);
        let a2 = seal(2, &a1.chain_hash.clone(), 2, 2026, 2);
        let heads = vec![NumberingHead {
            year: 2026,
            last_seq: 2,
            last_hash: a2.chain_hash.clone(),
            acts: 2,
        }];
        let v = verify_numbering_chain(&[a1.clone(), a2.clone()], &[(2026, 1), (2026, 2)], &heads);
        assert!(v.ok, "{v:?}");

        // Tamper with the repertoire of the first deed → hash mismatch.
        let mut tampered = a1.clone();
        tampered.repertoire = "999/2026".into();
        let v = verify_numbering_chain(&[tampered, a2.clone()], &[(2026, 1), (2026, 2)], &heads);
        assert!(!v.ok);
        assert!(v.breaks.iter().any(|b| b.kind == "hash-mismatch"));

        // Missing number 2 in the year scan → gap reported.
        let v = verify_numbering_chain(&[a1.clone()], &[(2026, 1), (2026, 3)], &[]);
        assert!(v.gaps.iter().any(|g| g.missing == vec![2]));
    }

    #[test]
    fn audit_chain_roundtrip() {
        let h1 = audit_entry_hash(
            "GENESIS",
            "2026-01-01T00:00:00+00:00",
            "local",
            "state.transition",
            "depot",
            "7",
            "DRAFTED",
            "REQ-STATE-01",
        );
        let e1 = AuditEntry {
            id: 1,
            at: "2026-01-01T00:00:00+00:00".into(),
            actor: "local".into(),
            action: "state.transition".into(),
            entity: "depot".into(),
            entity_id: "7".into(),
            detail: "DRAFTED".into(),
            req_ref: "REQ-STATE-01".into(),
            prev_hash: "GENESIS".into(),
            entry_hash: h1.clone(),
        };
        let h2 = audit_entry_hash(
            &h1,
            "2026-01-02T00:00:00+00:00",
            "local",
            "acte.attest",
            "depot",
            "7",
            "ATT-2026-0001",
            "REQ-VER-01",
        );
        let e2 = AuditEntry {
            id: 2,
            at: "2026-01-02T00:00:00+00:00".into(),
            actor: "local".into(),
            action: "acte.attest".into(),
            entity: "depot".into(),
            entity_id: "7".into(),
            detail: "ATT-2026-0001".into(),
            req_ref: "REQ-VER-01".into(),
            prev_hash: h1,
            entry_hash: h2,
        };
        assert_eq!(
            verify_audit_chain(&[e1.clone(), e2.clone()]),
            (true, "ok".to_string())
        );
        let mut bad = e2;
        bad.detail = "معدَّل".into();
        assert_eq!(verify_audit_chain(&[e1, bad]).0, false);
    }
}
