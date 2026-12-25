//! Persons and vehicles — the natural/legal person registry rows and
//! the vehicles they own (reference `person`/`vehicle` tables).
//!
//! Name search scans decrypted rows in the reference (a `WHERE` on a
//! sealed column would never match); this v1 port has no keyring yet,
//! so the scan is in-memory either way — the API stays identical when
//! sealing lands.

use super::{flt, num, opt_num, opt_txt, txt};
use crate::error::Result;
use rusqlite::{params, Connection, OptionalExtension};

#[derive(Debug, Clone, PartialEq)]
pub struct PersonRow {
    pub id: i64,
    pub kind: String,
    pub first_name: String,
    pub last_name: String,
    pub father_name: String,
    pub mother_name: String,
    pub birth_date: String,
    pub birth_place: String,
    pub id_number: String,
    pub id_issued_at: String,
    pub job: String,
    pub nationality: String,
    pub address: String,
    pub legal_form: String,
    pub legal_name: String,
    pub legal_address: String,
    pub rc_number: String,
    pub rc_date: String,
    pub nif: String,
    pub capital: f64,
    pub nae: String,
    pub created_at: String,
}

const PERSON_COLS: &str = "id, kind, first_name, last_name, father_name, mother_name, birth_date, birth_place, \
    id_number, id_issued_at, job, nationality, address, legal_form, legal_name, legal_address, rc_number, \
    rc_date, nif, capital, nae, created_at";

fn person_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<PersonRow> {
    Ok(PersonRow {
        id: row.get("id")?,
        kind: txt(row, "kind")?,
        first_name: txt(row, "first_name")?,
        last_name: txt(row, "last_name")?,
        father_name: txt(row, "father_name")?,
        mother_name: txt(row, "mother_name")?,
        birth_date: txt(row, "birth_date")?,
        birth_place: txt(row, "birth_place")?,
        id_number: txt(row, "id_number")?,
        id_issued_at: txt(row, "id_issued_at")?,
        job: txt(row, "job")?,
        nationality: txt(row, "nationality")?,
        address: txt(row, "address")?,
        legal_form: txt(row, "legal_form")?,
        legal_name: txt(row, "legal_name")?,
        legal_address: txt(row, "legal_address")?,
        rc_number: txt(row, "rc_number")?,
        rc_date: txt(row, "rc_date")?,
        nif: txt(row, "nif")?,
        capital: flt(row, "capital")?,
        nae: txt(row, "nae")?,
        created_at: txt(row, "created_at")?,
    })
}

impl PersonRow {
    /// Display full name: «first last», falling back to the legal name.
    pub fn full_name(&self) -> String {
        let full = format!("{} {}", self.first_name, self.last_name)
            .trim()
            .to_string();
        if full.is_empty() {
            self.legal_name.clone()
        } else {
            full
        }
    }
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<PersonRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {PERSON_COLS} FROM person WHERE id = ?1"),
            params![id],
            person_from,
        )
        .optional()?)
}

pub fn create(conn: &Connection, p: &PersonRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO person(kind, first_name, last_name, father_name, mother_name, birth_date, birth_place, \
         id_number, id_issued_at, job, nationality, address, legal_form, legal_name, legal_address, \
         rc_number, rc_date, nif, capital, nae, created_at) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21)",
        params![
            p.kind, p.first_name, p.last_name, p.father_name, p.mother_name, p.birth_date,
            p.birth_place, p.id_number, p.id_issued_at, p.job, p.nationality, p.address,
            p.legal_form, p.legal_name, p.legal_address, p.rc_number, p.rc_date, p.nif,
            p.capital, p.nae, p.created_at
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn all(conn: &Connection) -> Result<Vec<PersonRow>> {
    let mut stmt = conn.prepare(&format!("SELECT {PERSON_COLS} FROM person ORDER BY id"))?;
    let rows = stmt
        .query_map([], person_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Exact full-name match after normalization («أحمد بن يوسف»), else the
/// legal name for entities. Scans rows (post-decrypt in the reference).
pub fn find_by_full_name(conn: &Connection, name: &str) -> Result<Option<PersonRow>> {
    let norm = name.split_whitespace().collect::<Vec<_>>().join(" ");
    for p in all(conn)? {
        if p.full_name() == norm {
            return Ok(Some(p));
        }
    }
    Ok(None)
}

/// Exact (first, last) match, lowest id first.
pub fn find_by_name(conn: &Connection, first: &str, last: &str) -> Result<Option<PersonRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {PERSON_COLS} FROM person WHERE first_name = ?1 AND last_name = ?2 ORDER BY id LIMIT 1"),
            params![first, last],
            person_from,
        )
        .optional()?)
}

// ---------------------------------------------------------------------------
// Vehicles
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct VehicleRow {
    pub id: i64,
    pub plate: String,
    pub kind: String,
    pub category: String,
    pub model: String,
    pub serial: String,
    pub seats: i64,
    pub power: i64,
    pub energy: String,
    pub first_use: String,
    pub owner_person_id: Option<i64>,
}

const VEHICLE_COLS: &str =
    "id, plate, kind, category, model, serial, seats, power, energy, first_use, owner_person_id";

fn vehicle_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<VehicleRow> {
    Ok(VehicleRow {
        id: row.get("id")?,
        plate: txt(row, "plate")?,
        kind: txt(row, "kind")?,
        category: txt(row, "category")?,
        model: txt(row, "model")?,
        serial: txt(row, "serial")?,
        seats: num(row, "seats")?,
        power: num(row, "power")?,
        energy: txt(row, "energy")?,
        first_use: txt(row, "first_use")?,
        owner_person_id: opt_num(row, "owner_person_id")?,
    })
}

pub fn vehicle_get(conn: &Connection, id: i64) -> Result<Option<VehicleRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {VEHICLE_COLS} FROM vehicle WHERE id = ?1"),
            params![id],
            vehicle_from,
        )
        .optional()?)
}

pub fn vehicle_create(conn: &Connection, v: &VehicleRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO vehicle(plate, kind, category, model, serial, seats, power, energy, first_use, owner_person_id) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        params![
            v.plate, v.kind, v.category, v.model, v.serial, v.seats, v.power, v.energy,
            v.first_use, v.owner_person_id
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn vehicles_for_owner(conn: &Connection, owner_person_id: i64) -> Result<Vec<VehicleRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {VEHICLE_COLS} FROM vehicle WHERE owner_person_id = ?1 ORDER BY id"
    ))?;
    let rows = stmt
        .query_map(params![owner_person_id], vehicle_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_memory;

    fn natural(first: &str, last: &str) -> PersonRow {
        PersonRow {
            id: 0,
            kind: "natural".into(),
            first_name: first.into(),
            last_name: last.into(),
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
        }
    }

    #[test]
    fn person_search_and_vehicles() {
        let conn = open_memory().unwrap();
        let mut legal = natural("", "");
        legal.kind = "legal".into();
        legal.legal_name = "مؤسسة النور".into();
        legal.legal_form = "SARL".into();
        legal.capital = 100000.0;

        let p1 = create(&conn, &natural("أحمد", "بن يوسف")).unwrap();
        let p2 = create(&conn, &legal).unwrap();

        assert_eq!(get(&conn, p1).unwrap().unwrap().full_name(), "أحمد بن يوسف");
        assert_eq!(get(&conn, p2).unwrap().unwrap().full_name(), "مؤسسة النور");

        // Whitespace-normalized exact match.
        assert_eq!(
            find_by_full_name(&conn, "  أحمد   بن يوسف ")
                .unwrap()
                .unwrap()
                .id,
            p1
        );
        assert_eq!(
            find_by_full_name(&conn, "مؤسسة النور").unwrap().unwrap().id,
            p2
        );
        assert!(find_by_full_name(&conn, "غير موجود").unwrap().is_none());

        assert_eq!(
            find_by_name(&conn, "أحمد", "بن يوسف").unwrap().unwrap().id,
            p1
        );
        assert!(find_by_name(&conn, "أحمد", "آخر").unwrap().is_none());
        assert_eq!(all(&conn).unwrap().len(), 2);

        let v = VehicleRow {
            id: 0,
            plate: "00001-31".into(),
            kind: "سيارة".into(),
            category: "tourisme".into(),
            model: "Symbol".into(),
            serial: "S123".into(),
            seats: 5,
            power: 7,
            energy: "بنزين".into(),
            first_use: "2020".into(),
            owner_person_id: Some(p1),
        };
        let vid = vehicle_create(&conn, &v).unwrap();
        assert_eq!(vehicle_get(&conn, vid).unwrap().unwrap().plate, "00001-31");
        assert_eq!(vehicles_for_owner(&conn, p1).unwrap().len(), 1);
        assert_eq!(vehicles_for_owner(&conn, p2).unwrap().len(), 0);
    }
}
