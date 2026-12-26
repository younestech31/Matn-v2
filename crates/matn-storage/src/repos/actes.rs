//! Numbered actes — `ActeRepo` (reference `repos.py`), plus the
//! delivery / archive / integration satellites keyed by acte.
//!
//! Chain fields are read here; sealing them (advancing the hash chain)
//! lives in `crate::numbering::seal_acte`.

use super::{flt, num, opt_num, opt_txt, txt};
use crate::error::Result;
use crate::utcnow;
use rusqlite::{params, Connection, OptionalExtension};

#[derive(Debug, Clone, PartialEq)]
pub struct ActeRow {
    pub id: i64,
    pub depot_id: Option<i64>,
    pub num: i64,
    pub year: i64,
    pub act_date: String,
    pub pages: i64,
    pub copies: i64,
    pub type_acte_id: i64,
    pub value2: f64,
    pub monthly: f64,
    pub months: i64,
    pub repertoire: String,
    pub bis: i64,
    pub state: String,
    pub created_at: String,
    pub chain_prev: String,
    pub chain_hash: String,
    pub chain_seq: i64,
}

const ACTE_COLS: &str =
    "id, depot_id, num, year, act_date, pages, copies, type_acte_id, value2, monthly, \
    months, repertoire, bis, state, created_at, chain_prev, chain_hash, chain_seq";

fn acte_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<ActeRow> {
    Ok(ActeRow {
        id: row.get("id")?,
        depot_id: opt_num(row, "depot_id")?,
        num: num(row, "num")?,
        year: num(row, "year")?,
        act_date: txt(row, "act_date")?,
        pages: num(row, "pages")?,
        copies: num(row, "copies")?,
        type_acte_id: num(row, "type_acte_id")?,
        value2: flt(row, "value2")?,
        monthly: flt(row, "monthly")?,
        months: num(row, "months")?,
        repertoire: txt(row, "repertoire")?,
        bis: num(row, "bis")?,
        state: txt(row, "state")?,
        created_at: txt(row, "created_at")?,
        chain_prev: txt(row, "chain_prev")?,
        chain_hash: txt(row, "chain_hash")?,
        chain_seq: num(row, "chain_seq")?,
    })
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<ActeRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ACTE_COLS} FROM acte WHERE id = ?1"),
            params![id],
            acte_from,
        )
        .optional()?)
}

pub fn by_depot(conn: &Connection, depot_id: i64) -> Result<Option<ActeRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ACTE_COLS} FROM acte WHERE depot_id = ?1 ORDER BY id LIMIT 1"),
            params![depot_id],
            acte_from,
        )
        .optional()?)
}

pub fn create(conn: &Connection, a: &ActeRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO acte(depot_id, num, year, act_date, pages, copies, type_acte_id, value2, monthly, \
         months, repertoire, bis, state, created_at, chain_prev, chain_hash, chain_seq) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)",
        params![
            a.depot_id, a.num, a.year, a.act_date, a.pages, a.copies, a.type_acte_id, a.value2,
            a.monthly, a.months, a.repertoire, a.bis, a.state, a.created_at, a.chain_prev,
            a.chain_hash, a.chain_seq
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Next per-year number (max + 1). `allow_duplicate` is accepted for
/// signature parity; the reference ignores it here — duplicate policy
/// is enforced by the office flag at indexing time.
pub fn next_num(conn: &Connection, year: i64, _allow_duplicate: bool) -> Result<i64> {
    let m: i64 = conn.query_row(
        "SELECT COALESCE(MAX(num), 0) FROM acte WHERE year = ?1",
        params![year],
        |r| r.get(0),
    )?;
    Ok(m + 1)
}

pub fn exists_repertoire(conn: &Connection, year: i64, num: i64, bis: i64) -> Result<bool> {
    let found: Option<i64> = conn
        .query_row(
            "SELECT id FROM acte WHERE year = ?1 AND num = ?2 AND bis = ?3 LIMIT 1",
            params![year, num, bis],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

/// Newest sealed acte (chain tip) for the REQ-NUM-01 chain.
pub fn chain_tip(conn: &Connection) -> Result<Option<ActeRow>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {ACTE_COLS} FROM acte WHERE chain_hash <> '' ORDER BY chain_seq DESC, id DESC LIMIT 1"
            ),
            [],
            acte_from,
        )
        .optional()?)
}

pub fn chained(conn: &Connection) -> Result<Vec<ActeRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ACTE_COLS} FROM acte WHERE chain_hash <> '' ORDER BY chain_seq, id"
    ))?;
    let rows = stmt
        .query_map([], acte_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn set_state(conn: &Connection, acte_id: i64, state: &str) -> Result<()> {
    conn.execute(
        "UPDATE acte SET state = ?1 WHERE id = ?2",
        params![state, acte_id],
    )?;
    Ok(())
}

/// Persist chain-sealing fields after `crate::numbering::seal_acte`.
pub fn set_chain(conn: &Connection, acte_id: i64, prev: &str, hash: &str, seq: i64) -> Result<()> {
    conn.execute(
        "UPDATE acte SET chain_prev = ?1, chain_hash = ?2, chain_seq = ?3 WHERE id = ?4",
        params![prev, hash, seq, acte_id],
    )?;
    Ok(())
}

pub fn all(conn: &Connection) -> Result<Vec<ActeRow>> {
    let mut stmt = conn.prepare(&format!("SELECT {ACTE_COLS} FROM acte ORDER BY id"))?;
    let rows = stmt
        .query_map([], acte_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// Delivery / archive / integration satellites
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryRow {
    pub id: i64,
    pub acte_id: i64,
    pub doc_kind: String,
    pub ref_no: String,
    pub recipient: String,
    pub delivered_at: String,
    pub state: String,
    pub note: String,
}

pub fn deliveries_for_acte(conn: &Connection, acte_id: i64) -> Result<Vec<DeliveryRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, acte_id, doc_kind, ref_no, recipient, delivered_at, state, note \
         FROM delivery WHERE acte_id = ?1 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![acte_id], |row| {
            Ok(DeliveryRow {
                id: row.get("id")?,
                acte_id: num(row, "acte_id")?,
                doc_kind: txt(row, "doc_kind")?,
                ref_no: txt(row, "ref_no")?,
                recipient: txt(row, "recipient")?,
                delivered_at: txt(row, "delivered_at")?,
                state: txt(row, "state")?,
                note: txt(row, "note")?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveItemRow {
    pub id: i64,
    pub acte_id: i64,
    pub folder: String,
    pub rel_path: String,
    pub sha256: String,
    pub created_at: String,
}

pub fn archive_for_acte(conn: &Connection, acte_id: i64) -> Result<Vec<ArchiveItemRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, acte_id, folder, rel_path, sha256, created_at FROM archive_item \
         WHERE acte_id = ?1 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![acte_id], |row| {
            Ok(ArchiveItemRow {
                id: row.get("id")?,
                acte_id: num(row, "acte_id")?,
                folder: txt(row, "folder")?,
                rel_path: txt(row, "rel_path")?,
                sha256: txt(row, "sha256")?,
                created_at: txt(row, "created_at")?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

pub fn append_archive(
    conn: &Connection,
    acte_id: i64,
    folder: &str,
    rel_path: &str,
    sha256: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO archive_item(acte_id, folder, rel_path, sha256, created_at) VALUES(?1, ?2, ?3, ?4, ?5)",
        params![acte_id, folder, rel_path, sha256, utcnow()],
    )?;
    Ok(conn.last_insert_rowid())
}

#[derive(Debug, Clone, PartialEq)]
pub struct IntegrationRefRow {
    pub id: i64,
    pub acte_id: i64,
    pub kind: String,
    pub ref_no: String,
    pub ref_date: String,
    pub office_name: String,
    pub tax: f64,
    pub note: String,
    pub created_at: String,
}

pub fn integrations_for_acte(
    conn: &Connection,
    acte_id: i64,
    kind: Option<&str>,
) -> Result<Vec<IntegrationRefRow>> {
    let sql = match kind {
        Some(_) => {
            "SELECT id, acte_id, kind, ref_no, ref_date, office_name, tax, note, created_at \
                    FROM integration_ref WHERE acte_id = ?1 AND kind = ?2 ORDER BY id"
        }
        None => {
            "SELECT id, acte_id, kind, ref_no, ref_date, office_name, tax, note, created_at \
                 FROM integration_ref WHERE acte_id = ?1 ORDER BY id"
        }
    };
    let mut stmt = conn.prepare(sql)?;
    let map = |row: &rusqlite::Row<'_>| {
        Ok(IntegrationRefRow {
            id: row.get("id")?,
            acte_id: num(row, "acte_id")?,
            kind: txt(row, "kind")?,
            ref_no: txt(row, "ref_no")?,
            ref_date: txt(row, "ref_date")?,
            office_name: txt(row, "office_name")?,
            tax: flt(row, "tax")?,
            note: txt(row, "note")?,
            created_at: txt(row, "created_at")?,
        })
    };
    let rows = match kind {
        Some(k) => stmt.query_map(params![acte_id, k], map)?,
        None => stmt.query_map(params![acte_id], map)?,
    }
    .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_memory;

    fn sample_acte(num: i64, year: i64, bis: i64, depot_id: i64) -> ActeRow {
        ActeRow {
            id: 0,
            depot_id: Some(depot_id),
            num,
            year,
            act_date: "2026-03-04".into(),
            pages: 3,
            copies: 1,
            type_acte_id: 1,
            value2: 0.0,
            monthly: 0.0,
            months: 0,
            repertoire: format!("{num}/{year}"),
            bis,
            state: "INDEXED".into(),
            created_at: "2026-03-04T00:00:00Z".into(),
            chain_prev: String::new(),
            chain_hash: String::new(),
            chain_seq: 0,
        }
    }

    #[test]
    fn numbering_queries() {
        let conn = open_memory().unwrap();
        conn.execute("INSERT INTO type_acte(id, label_ar) VALUES(1, 'بيع')", [])
            .unwrap();
        conn.execute(
            "INSERT INTO depot(id, ref_no, year, received_at, party1, party2, state, created_at, is_approved) \
             VALUES(1, 1, 2026, '2026-03-01', '', '', 'APPROVED', '2026-03-01T00:00:00Z', 1)",
            [],
        )
        .unwrap();
        assert_eq!(next_num(&conn, 2026, false).unwrap(), 1);

        for id in [2_i64, 3_i64] {
            conn.execute(
                "INSERT INTO depot(id, ref_no, year, received_at, party1, party2, state, created_at, is_approved) \
                 VALUES(?1, ?1, 2026, '2026-03-01', '', '', 'APPROVED', '2026-03-01T00:00:00Z', 1)",
                rusqlite::params![id],
            )
            .unwrap();
        }

        let a1 = create(&conn, &sample_acte(1, 2026, 0, 1)).unwrap();
        let mut a2 = sample_acte(2, 2026, 0, 2);
        a2.chain_hash = "abc123".into();
        a2.chain_seq = 5;
        let a2_id = create(&conn, &a2).unwrap();

        assert_eq!(next_num(&conn, 2026, false).unwrap(), 3);
        assert_eq!(next_num(&conn, 2025, false).unwrap(), 1);
        assert!(exists_repertoire(&conn, 2026, 1, 0).unwrap());
        assert!(exists_repertoire(&conn, 2026, 2, 0).unwrap());
        assert!(!exists_repertoire(&conn, 2026, 2, 1).unwrap());
        assert!(!exists_repertoire(&conn, 2026, 99, 0).unwrap());

        assert_eq!(by_depot(&conn, 1).unwrap().unwrap().id, a1);
        assert_eq!(chain_tip(&conn).unwrap().unwrap().id, a2_id);
        assert_eq!(chained(&conn).unwrap().len(), 1);

        set_state(&conn, a1, "EXPORTED").unwrap();
        assert_eq!(get(&conn, a1).unwrap().unwrap().state, "EXPORTED");

        // bis variant coexists with the base number.
        create(&conn, &sample_acte(2, 2026, 1, 3)).unwrap();
        assert!(exists_repertoire(&conn, 2026, 2, 1).unwrap());
    }

    #[test]
    fn satellites_roundtrip() {
        let conn = open_memory().unwrap();
        conn.execute(
            "INSERT INTO depot(id, ref_no, year, received_at, party1, party2, state, created_at, is_approved) \
             VALUES(1, 1, 2026, '2026-03-01', '', '', 'APPROVED', '2026-03-01T00:00:00Z', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO acte(id, depot_id, num, year, act_date, created_at) \
             VALUES(1, 1, 1, 2026, '2026-03-04', '2026-03-04T00:00:00Z')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO delivery(acte_id, doc_kind, ref_no, recipient, delivered_at, state, note) \
             VALUES(1, 'copie', 'D-1', 'فلان', '2026-04-01', 'DELIVERED', '')",
            [],
        )
        .unwrap();
        let deliveries = deliveries_for_acte(&conn, 1).unwrap();
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].recipient, "فلان");

        append_archive(&conn, 1, "f2026", "archive/x.zip", "beef").unwrap();
        assert_eq!(archive_for_acte(&conn, 1).unwrap()[0].sha256, "beef");

        conn.execute(
            "INSERT INTO integration_ref(acte_id, kind, ref_no, office_name, note, created_at) \
             VALUES(1, 'registration', 'R-9', 'مصلحة التسجيل', '', '2026-04-02')",
            [],
        )
        .unwrap();
        assert_eq!(
            integrations_for_acte(&conn, 1, Some("registration"))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            integrations_for_acte(&conn, 1, Some("land")).unwrap().len(),
            0
        );
        assert_eq!(integrations_for_acte(&conn, 1, None).unwrap().len(), 1);
    }
}
