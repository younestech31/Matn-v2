//! Numbering chain head per year — `numbering_head` table (0004) over
//! the pure `matn_domain::chain` sealing rules.
//!
//! The chain itself is global (one tip across years, reference
//! `_seal_chain`); the per-year head caches `(last_seq, last_hash,
//! acts)` where `last_seq` is that year's last GLOBAL sequence. It
//! must always agree with the sealed acte rows —
//! `matn_domain::chain::verify_numbering_chain` audits exactly that.

use crate::error::Result;
use crate::utcnow;
use matn_domain::chain::{chain_digest, ChainedActe, NumberingHead, GENESIS};
use rusqlite::{params, Connection, OptionalExtension};

pub fn head(conn: &Connection, year: i64) -> Result<Option<NumberingHead>> {
    Ok(conn
        .query_row(
            "SELECT year, last_seq, last_hash, acts FROM numbering_head WHERE year = ?1",
            params![year],
            |r| {
                Ok(NumberingHead {
                    year: r.get(0)?,
                    last_seq: r.get(1)?,
                    last_hash: r.get(2)?,
                    acts: r.get(3)?,
                })
            },
        )
        .optional()?)
}

pub fn all_heads(conn: &Connection) -> Result<Vec<NumberingHead>> {
    let mut stmt =
        conn.prepare("SELECT year, last_seq, last_hash, acts FROM numbering_head ORDER BY year")?;
    let rows = stmt
        .query_map([], |r| {
            Ok(NumberingHead {
                year: r.get(0)?,
                last_seq: r.get(1)?,
                last_hash: r.get(2)?,
                acts: r.get(3)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn upsert_head(conn: &Connection, head: &NumberingHead) -> Result<()> {
    conn.execute(
        "INSERT INTO numbering_head(year, last_seq, last_hash, acts, updated_at) VALUES(?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(year) DO UPDATE SET last_seq = excluded.last_seq, last_hash = excluded.last_hash, \
         acts = excluded.acts, updated_at = excluded.updated_at",
        params![head.year, head.last_seq, head.last_hash, head.acts, utcnow()],
    )?;
    Ok(())
}

/// Seal one acte into the chain and advance the year's head.
/// The chain is GLOBAL (reference `_seal_chain`): prev/seq come from
/// the newest sealed acte row across all years, while the per-year
/// head only caches (last global seq of that year, last hash, acts
/// count). Returns (seq, prev_hash, hash) exactly as
/// `matn_domain::chain::seal_next` computes them; the caller persists
/// the acte row with these values (insert-first-then-seal, as in
/// `NumberingService.index_acte`).
pub fn seal_acte(
    conn: &Connection,
    year: i64,
    num: i64,
    bis: i64,
    act_date: &str,
    repertoire: &str,
) -> Result<(i64, String, String)> {
    let tip: Option<(String, i64)> = conn
        .query_row(
            "SELECT chain_hash, chain_seq FROM acte WHERE chain_hash <> '' \
             ORDER BY chain_seq DESC, id DESC LIMIT 1",
            [],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?;
    let (prev, seq) = match tip {
        Some((hash, tip_seq)) => (hash, tip_seq + 1),
        None => (GENESIS.to_string(), 1),
    };
    let digest = chain_digest(&prev, year, num, bis, act_date, repertoire);
    let acts = head(conn, year)?.map(|h| h.acts + 1).unwrap_or(1);
    upsert_head(
        conn,
        &NumberingHead {
            year,
            last_seq: seq,
            last_hash: digest.clone(),
            acts,
        },
    )?;
    Ok((seq, prev, digest))
}

/// Rebuild a year's head from its sealed acte rows (repair path).
pub fn rebuild_head(conn: &Connection, year: i64, acts: &[ChainedActe]) -> Result<NumberingHead> {
    let tip = acts
        .iter()
        .filter(|a| a.year == year)
        .max_by_key(|a| a.chain_seq);
    let rebuilt = match tip {
        Some(t) => NumberingHead {
            year,
            last_seq: t.chain_seq,
            last_hash: t.chain_hash.clone(),
            acts: acts.iter().filter(|a| a.year == year).count() as i64,
        },
        None => NumberingHead {
            year,
            last_seq: 0,
            last_hash: String::new(),
            acts: 0,
        },
    };
    upsert_head(conn, &rebuilt)?;
    Ok(rebuilt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_memory;

    fn seed_acte(
        conn: &Connection,
        id: i64,
        depot_id: i64,
        num: i64,
        year: i64,
        act_date: &str,
        repertoire: &str,
        prev: &str,
        hash: &str,
        seq: i64,
    ) {
        conn.execute(
            "INSERT INTO acte(id, depot_id, num, year, act_date, type_acte_id, repertoire, bis, state, \
             created_at, chain_prev, chain_hash, chain_seq) \
             VALUES(?1, ?2, ?3, ?4, ?5, 1, ?6, 0, 'INDEXED', '2026-03-04T00:00:00Z', ?7, ?8, ?9)",
            params![id, depot_id, num, year, act_date, repertoire, prev, hash, seq],
        )
        .unwrap();
    }

    #[test]
    fn seal_and_head_roundtrip() {
        let conn = open_memory().unwrap();
        conn.execute("INSERT INTO type_acte(id, label_ar) VALUES(1, 'بيع')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO depot(id, ref_no, year, received_at, party1, party2, state, created_at, is_approved) \
             VALUES(1, 1, 2026, '2026-03-01', '', '', 'APPROVED', '2026-03-01T00:00:00Z', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO depot(id, ref_no, year, received_at, party1, party2, state, created_at, is_approved) \
             VALUES(2, 2, 2026, '2026-03-01', '', '', 'APPROVED', '2026-03-01T00:00:00Z', 1)",
            [],
        )
        .unwrap();

        let (seq1, prev1, hash1) =
            seal_acte(&conn, 2026, 980, 0, "2026-03-04", "980/2026").unwrap();
        assert_eq!(seq1, 1);
        assert_eq!(prev1, "GENESIS");
        // Golden chain digest (ce numbering chain).
        assert_eq!(
            hash1,
            "5083ea1ec321cb8bcc85ca3a13d986e1aaa413754c01aee1a312c5415a88312a"
        );
        seed_acte(
            &conn,
            1,
            1,
            980,
            2026,
            "2026-03-04",
            "980/2026",
            &prev1,
            &hash1,
            seq1,
        );

        // Next seal must chain from the GLOBAL tip row (reference _seal_chain),
        // even across a year boundary.
        let (seq2, prev2, hash2) = seal_acte(&conn, 2025, 7, 0, "2025-12-31", "7/2025").unwrap();
        assert_eq!(seq2, 2);
        assert_eq!(prev2, hash1);
        seed_acte(
            &conn,
            2,
            2,
            7,
            2025,
            "2025-12-31",
            "7/2025",
            &prev2,
            &hash2,
            seq2,
        );

        let (seq3, prev3, _hash3) =
            seal_acte(&conn, 2026, 981, 0, "2026-03-05", "981/2026").unwrap();
        assert_eq!(seq3, 3);
        assert_eq!(prev3, hash2);

        let head_2026 = head(&conn, 2026).unwrap().unwrap();
        assert_eq!(
            head_2026.last_seq, 3,
            "head caches the year's last GLOBAL seq"
        );
        assert_eq!(head_2026.acts, 2);
        let head25 = head(&conn, 2025).unwrap().unwrap();
        assert_eq!(head25.last_seq, 2);
        assert_eq!(head25.acts, 1);
        assert_eq!(head25.last_hash, hash2);
    }
}
