//! Numbering chain head per year — `numbering_head` table (0004) over
//! the pure `matn_domain::chain` sealing rules.
//!
//! The head is the cache that makes sealing O(1): `(last_seq, last_hash,
//! acts)` per year. It must always agree with the sealed acte rows —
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

fn upsert_head(conn: &Connection, head: &NumberingHead) -> Result<()> {
    conn.execute(
        "INSERT INTO numbering_head(year, last_seq, last_hash, acts, updated_at) VALUES(?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(year) DO UPDATE SET last_seq = excluded.last_seq, last_hash = excluded.last_hash, \
         acts = excluded.acts, updated_at = excluded.updated_at",
        params![head.year, head.last_seq, head.last_hash, head.acts, utcnow()],
    )?;
    Ok(())
}

/// Seal one acte into the chain and advance the year's head atomically
/// (single transaction). Returns (seq, prev_hash, hash) exactly as
/// `matn_domain::chain::seal_next` computes them; the caller persists
/// the acte row with these values inside the same transaction.
pub fn seal_acte(
    conn: &Connection,
    year: i64,
    num: i64,
    bis: i64,
    act_date: &str,
    repertoire: &str,
) -> Result<(i64, String, String)> {
    let (prev, seq) = match head(conn, year)? {
        Some(h) if h.last_seq > 0 && !h.last_hash.is_empty() => (h.last_hash, h.last_seq + 1),
        _ => (GENESIS.to_string(), 1),
    };
    let digest = chain_digest(&prev, year, num, bis, act_date, repertoire);
    let acts = head(conn, year)?.map(|h| h.acts + 1).unwrap_or(1);
    upsert_head(
        conn,
        &NumberingHead { year, last_seq: seq, last_hash: digest.clone(), acts },
    )?;
    Ok((seq, prev, digest))
}

/// Rebuild a year's head from its sealed acte rows (repair path).
pub fn rebuild_head(conn: &Connection, year: i64, acts: &[ChainedActe]) -> Result<NumberingHead> {
    let tip = acts.iter().filter(|a| a.year == year).max_by_key(|a| a.chain_seq);
    let rebuilt = match tip {
        Some(t) => NumberingHead {
            year,
            last_seq: t.chain_seq,
            last_hash: t.chain_hash.clone(),
            acts: acts.iter().filter(|a| a.year == year).count() as i64,
        },
        None => NumberingHead { year, last_seq: 0, last_hash: String::new(), acts: 0 },
    };
    upsert_head(conn, &rebuilt)?;
    Ok(rebuilt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_memory;

    #[test]
    fn seal_and_head_roundtrip() {
        let conn = open_memory().unwrap();
        let (seq1, prev1, hash1) = seal_acte(&conn, 2026, 980, 0, "2026-03-04", "980/2026").unwrap();
        assert_eq!(seq1, 1);
        assert_eq!(prev1, "GENESIS");
        // Golden chain digest (ce numbering chain).
        assert_eq!(hash1, "5083ea1ec321cb8bcc85ca3a13d986e1aaa413754c01aee1a312c5415a88312a");

        let (seq2, prev2, hash2) = seal_acte(&conn, 2026, 981, 0, "2026-03-05", "981/2026").unwrap();
        assert_eq!(seq2, 2);
        assert_eq!(prev2, hash1);

        let head = head(&conn, 2026).unwrap().unwrap();
        assert_eq!(head.last_seq, 2);
        assert_eq!(head.acts, 2);
        assert_eq!(head.last_hash, hash2);
    }
}
