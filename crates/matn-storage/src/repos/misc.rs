//! Remaining repositories — attestations (immutable, versioned),
//! generated files (vault outputs), the live working copy, the office
//! singleton, settings, acte types, modeles and clauses.
//! Reference: `AttestationRepo` / `GeneratedFileRepo` /
//! `WorkingCopyRepo` / `OfficeRepo` / `SettingsRepo` /
//! `TypeActeRepo` / `ModeleRepo` / `ClauseRepo` in `repos.py`.

use super::{num, opt_num, opt_txt, txt};
use crate::error::Result;
use crate::json;
use crate::utcnow;
use rusqlite::{params, Connection, OptionalExtension};

// ---------------------------------------------------------------------------
// Attestations — current = highest revision; rows are never edited.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttestationRow {
    pub id: i64,
    pub depot_id: i64,
    pub acte_id: Option<i64>,
    pub brouillon_id: Option<i64>,
    pub number: String,
    pub signer: String,
    pub created_at: String,
    pub brouillon_sha: String,
    pub docx_sha: String,
    pub doc_path: String,
    pub notes: String,
    pub revision_no: i64,
    pub superseded_by: Option<i64>,
    pub template_sha: String,
}

const ATTESTATION_COLS: &str =
    "id, depot_id, acte_id, brouillon_id, number, signer, created_at, brouillon_sha, \
    docx_sha, doc_path, notes, revision_no, superseded_by, template_sha";

fn attestation_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<AttestationRow> {
    Ok(AttestationRow {
        id: row.get("id")?,
        depot_id: num(row, "depot_id")?,
        acte_id: opt_num(row, "acte_id")?,
        brouillon_id: opt_num(row, "brouillon_id")?,
        number: txt(row, "number")?,
        signer: txt(row, "signer")?,
        created_at: txt(row, "created_at")?,
        brouillon_sha: txt(row, "brouillon_sha")?,
        docx_sha: txt(row, "docx_sha")?,
        doc_path: txt(row, "doc_path")?,
        notes: txt(row, "notes")?,
        revision_no: num(row, "revision_no")?,
        superseded_by: opt_num(row, "superseded_by")?,
        template_sha: txt(row, "template_sha")?,
    })
}

pub fn attestation_create(conn: &Connection, a: &AttestationRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO attestation(depot_id, acte_id, brouillon_id, number, signer, created_at, \
         brouillon_sha, docx_sha, doc_path, notes, revision_no, superseded_by, template_sha) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
        params![
            a.depot_id,
            a.acte_id,
            a.brouillon_id,
            a.number,
            a.signer,
            a.created_at,
            a.brouillon_sha,
            a.docx_sha,
            a.doc_path,
            a.notes,
            a.revision_no,
            a.superseded_by,
            a.template_sha
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Current attestation for a depot = highest revision.
pub fn attestation_by_depot(conn: &Connection, depot_id: i64) -> Result<Option<AttestationRow>> {
    Ok(conn
        .query_row(
            &format!(
                "SELECT {ATTESTATION_COLS} FROM attestation WHERE depot_id = ?1 \
                 ORDER BY revision_no DESC, id DESC LIMIT 1"
            ),
            params![depot_id],
            attestation_from,
        )
        .optional()?)
}

pub fn attestations_for_depot(conn: &Connection, depot_id: i64) -> Result<Vec<AttestationRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {ATTESTATION_COLS} FROM attestation WHERE depot_id = ?1 ORDER BY revision_no, id"
    ))?;
    let rows = stmt
        .query_map(params![depot_id], attestation_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Current attestation for an acte, falling back through its depot.
pub fn attestation_by_acte(conn: &Connection, acte_id: i64) -> Result<Option<AttestationRow>> {
    let direct = conn
        .query_row(
            &format!(
                "SELECT {ATTESTATION_COLS} FROM attestation WHERE acte_id = ?1 \
                 ORDER BY revision_no DESC, id DESC LIMIT 1"
            ),
            params![acte_id],
            attestation_from,
        )
        .optional()?;
    if direct.is_some() {
        return Ok(direct);
    }
    let depot_id: Option<i64> = conn
        .query_row(
            "SELECT depot_id FROM acte WHERE id = ?1",
            params![acte_id],
            |r| r.get(0),
        )
        .optional()?;
    match depot_id {
        Some(d) => attestation_by_depot(conn, d),
        None => Ok(None),
    }
}

pub fn attestations_for_acte(conn: &Connection, acte_id: i64) -> Result<Vec<AttestationRow>> {
    let depot_id: Option<i64> = conn
        .query_row(
            "SELECT depot_id FROM acte WHERE id = ?1",
            params![acte_id],
            |r| r.get(0),
        )
        .optional()?;
    match depot_id {
        Some(d) => attestations_for_depot(conn, d),
        None => {
            let mut stmt = conn.prepare(&format!(
                "SELECT {ATTESTATION_COLS} FROM attestation WHERE acte_id = ?1 ORDER BY revision_no, id"
            ))?;
            let rows = stmt
                .query_map(params![acte_id], attestation_from)?
                .collect::<std::result::Result<Vec<_>, _>>()?;
            Ok(rows)
        }
    }
}

pub fn attestation_by_number(conn: &Connection, number: &str) -> Result<Option<AttestationRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ATTESTATION_COLS} FROM attestation WHERE number = ?1"),
            params![number],
            attestation_from,
        )
        .optional()?)
}

// ---------------------------------------------------------------------------
// Generated files — vault outputs bound to a depot, later to its acte.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GeneratedFileRow {
    pub id: i64,
    pub depot_id: i64,
    pub acte_id: Option<i64>,
    pub doc_type: String,
    pub mode: String,
    pub uuid: String,
    pub rel_path: String,
    pub original_name: String,
    pub bytes: i64,
    pub sha256: String,
    pub template_key: String,
    pub unresolved: i64,
    pub attested: i64,
    pub created_at: String,
    pub created_by: String,
    pub idem_key: String,
}

const GENFILE_COLS: &str =
    "id, depot_id, acte_id, doc_type, mode, uuid, rel_path, original_name, bytes, \
    sha256, template_key, unresolved, attested, created_at, created_by, idem_key";

fn genfile_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<GeneratedFileRow> {
    Ok(GeneratedFileRow {
        id: row.get("id")?,
        depot_id: num(row, "depot_id")?,
        acte_id: opt_num(row, "acte_id")?,
        doc_type: txt(row, "doc_type")?,
        mode: txt(row, "mode")?,
        uuid: txt(row, "uuid")?,
        rel_path: txt(row, "rel_path")?,
        original_name: txt(row, "original_name")?,
        bytes: num(row, "bytes")?,
        sha256: txt(row, "sha256")?,
        template_key: txt(row, "template_key")?,
        unresolved: num(row, "unresolved")?,
        attested: num(row, "attested")?,
        created_at: txt(row, "created_at")?,
        created_by: txt(row, "created_by")?,
        idem_key: txt(row, "idem_key")?,
    })
}

pub fn generated_create(conn: &Connection, g: &GeneratedFileRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO generated_file(depot_id, acte_id, doc_type, mode, uuid, rel_path, original_name, \
         bytes, sha256, template_key, unresolved, attested, created_at, created_by, idem_key) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        params![
            g.depot_id, g.acte_id, g.doc_type, g.mode, g.uuid, g.rel_path, g.original_name,
            g.bytes, g.sha256, g.template_key, g.unresolved, g.attested, g.created_at,
            g.created_by, g.idem_key
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn generated_for_depot(
    conn: &Connection,
    depot_id: i64,
    mode: Option<&str>,
) -> Result<Vec<GeneratedFileRow>> {
    let sql = match mode {
        Some(_) => format!("SELECT {GENFILE_COLS} FROM generated_file WHERE depot_id = ?1 AND mode = ?2 ORDER BY id"),
        None => format!("SELECT {GENFILE_COLS} FROM generated_file WHERE depot_id = ?1 ORDER BY id"),
    };
    let mut stmt = conn.prepare(&sql)?;
    let rows = match mode {
        Some(m) => stmt.query_map(params![depot_id, m], genfile_from)?,
        None => stmt.query_map(params![depot_id], genfile_from)?,
    }
    .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Files bound directly to the acte; when none, fall back to the depot's.
pub fn generated_for_acte(
    conn: &Connection,
    acte_id: i64,
    mode: Option<&str>,
) -> Result<Vec<GeneratedFileRow>> {
    if let Some(m) = mode {
        let mut stmt = conn.prepare(&format!(
            "SELECT {GENFILE_COLS} FROM generated_file WHERE acte_id = ?1 AND mode = ?2 ORDER BY id"
        ))?;
        return Ok(stmt
            .query_map(params![acte_id, m], genfile_from)?
            .collect::<std::result::Result<Vec<_>, _>>()?);
    }
    let mut stmt = conn.prepare(&format!(
        "SELECT {GENFILE_COLS} FROM generated_file WHERE acte_id = ?1 ORDER BY id"
    ))?;
    let direct: Vec<GeneratedFileRow> = stmt
        .query_map(params![acte_id], genfile_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if !direct.is_empty() {
        return Ok(direct);
    }
    let depot_id: Option<i64> = conn
        .query_row(
            "SELECT depot_id FROM acte WHERE id = ?1",
            params![acte_id],
            |r| r.get(0),
        )
        .optional()?;
    match depot_id {
        Some(d) => generated_for_depot(conn, d, None),
        None => Ok(Vec::new()),
    }
}

pub fn generated_bind_acte(conn: &Connection, depot_id: i64, acte_id: i64) -> Result<()> {
    conn.execute(
        "UPDATE generated_file SET acte_id = ?1 WHERE depot_id = ?2 AND acte_id IS NULL",
        params![acte_id, depot_id],
    )?;
    Ok(())
}

pub fn generated_by_uuid(conn: &Connection, uuid: &str) -> Result<Option<GeneratedFileRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {GENFILE_COLS} FROM generated_file WHERE uuid = ?1"),
            params![uuid],
            genfile_from,
        )
        .optional()?)
}

pub fn generated_get(conn: &Connection, id: i64) -> Result<Option<GeneratedFileRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {GENFILE_COLS} FROM generated_file WHERE id = ?1"),
            params![id],
            genfile_from,
        )
        .optional()?)
}

pub fn generated_by_idem(conn: &Connection, idem_key: &str) -> Result<Option<GeneratedFileRow>> {
    if idem_key.is_empty() {
        return Ok(None);
    }
    Ok(conn
        .query_row(
            &format!("SELECT {GENFILE_COLS} FROM generated_file WHERE idem_key = ?1"),
            params![idem_key],
            genfile_from,
        )
        .optional()?)
}

// ---------------------------------------------------------------------------
// Working copy — the single live local docx per (depot, template_key).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkingCopyRow {
    pub id: i64,
    pub depot_id: i64,
    pub template_key: String,
    pub revision_no: i64,
    pub rel_path: String,
    pub file_sha256: String,
    pub draft_fingerprint: String,
    pub file_bytes: i64,
    pub status: String,
    pub last_generated_at: String,
    pub updated_at: String,
}

const WC_COLS: &str =
    "id, depot_id, template_key, revision_no, rel_path, file_sha256, draft_fingerprint, \
    file_bytes, status, last_generated_at, updated_at";

fn wc_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorkingCopyRow> {
    Ok(WorkingCopyRow {
        id: row.get("id")?,
        depot_id: num(row, "depot_id")?,
        template_key: txt(row, "template_key")?,
        revision_no: num(row, "revision_no")?,
        rel_path: txt(row, "rel_path")?,
        file_sha256: txt(row, "file_sha256")?,
        draft_fingerprint: txt(row, "draft_fingerprint")?,
        file_bytes: num(row, "file_bytes")?,
        status: txt(row, "status")?,
        last_generated_at: txt(row, "last_generated_at")?,
        updated_at: txt(row, "updated_at")?,
    })
}

pub fn working_copy_get(
    conn: &Connection,
    depot_id: i64,
    template_key: &str,
) -> Result<Option<WorkingCopyRow>> {
    let key = if template_key.is_empty() {
        "acte"
    } else {
        template_key
    };
    Ok(conn
        .query_row(
            &format!(
                "SELECT {WC_COLS} FROM working_copy WHERE depot_id = ?1 AND template_key = ?2"
            ),
            params![depot_id, key],
            wc_from,
        )
        .optional()?)
}

pub fn working_copies_for_depot(conn: &Connection, depot_id: i64) -> Result<Vec<WorkingCopyRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {WC_COLS} FROM working_copy WHERE depot_id = ?1 ORDER BY id"
    ))?;
    let rows = stmt
        .query_map(params![depot_id], wc_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

/// Insert or update the live copy; returns the stored row.
pub fn working_copy_upsert(conn: &Connection, wc: &WorkingCopyRow) -> Result<WorkingCopyRow> {
    let key = if wc.template_key.is_empty() {
        "acte"
    } else {
        &wc.template_key
    };
    match working_copy_get(conn, wc.depot_id, key)? {
        Some(existing) => {
            conn.execute(
                "UPDATE working_copy SET revision_no = ?1, rel_path = ?2, file_sha256 = ?3, \
                 draft_fingerprint = ?4, file_bytes = ?5, status = ?6, last_generated_at = ?7, \
                 updated_at = ?8 WHERE id = ?9",
                params![
                    wc.revision_no,
                    wc.rel_path,
                    wc.file_sha256,
                    wc.draft_fingerprint,
                    wc.file_bytes,
                    wc.status,
                    wc.last_generated_at,
                    wc.updated_at,
                    existing.id
                ],
            )?;
            Ok(working_copy_get(conn, wc.depot_id, key)?.unwrap_or(existing))
        }
        None => {
            conn.execute(
                "INSERT INTO working_copy(depot_id, template_key, revision_no, rel_path, file_sha256, \
                 draft_fingerprint, file_bytes, status, last_generated_at, updated_at) \
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    wc.depot_id, key, wc.revision_no, wc.rel_path, wc.file_sha256,
                    wc.draft_fingerprint, wc.file_bytes, wc.status, wc.last_generated_at,
                    wc.updated_at
                ],
            )?;
            Ok(working_copy_get(conn, wc.depot_id, key)?.unwrap_or_else(|| wc.clone()))
        }
    }
}

pub fn working_copy_set_status(
    conn: &Connection,
    depot_id: i64,
    template_key: &str,
    status: &str,
) -> Result<()> {
    if let Some(existing) = working_copy_get(conn, depot_id, template_key)? {
        conn.execute(
            "UPDATE working_copy SET status = ?1, updated_at = ?2 WHERE id = ?3",
            params![status, utcnow(), existing.id],
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Office singleton (id = 1), settings, acte types, modeles, clauses.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OfficeRow {
    pub id: i64,
    pub name_ar: String,
    pub name_fr: String,
    pub addr_ar: String,
    pub addr_fr: String,
    pub wilaya: String,
    pub baladia: String,
    pub tasjil_office: String,
    pub tel: String,
    pub fax: String,
    pub mail: String,
    pub letters_ar: String,
    pub letters_fr: String,
    pub num_pattern: String,
    pub num_pad: i64,
    pub allow_duplicate: i64,
}

const OFFICE_COLS: &str =
    "id, name_ar, name_fr, addr_ar, addr_fr, wilaya, baladia, tasjil_office, tel, fax, \
    mail, letters_ar, letters_fr, num_pattern, num_pad, allow_duplicate";

fn office_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<OfficeRow> {
    Ok(OfficeRow {
        id: row.get("id")?,
        name_ar: txt(row, "name_ar")?,
        name_fr: txt(row, "name_fr")?,
        addr_ar: txt(row, "addr_ar")?,
        addr_fr: txt(row, "addr_fr")?,
        wilaya: txt(row, "wilaya")?,
        baladia: txt(row, "baladia")?,
        tasjil_office: txt(row, "tasjil_office")?,
        tel: txt(row, "tel")?,
        fax: txt(row, "fax")?,
        mail: txt(row, "mail")?,
        letters_ar: txt(row, "letters_ar")?,
        letters_fr: txt(row, "letters_fr")?,
        num_pattern: txt(row, "num_pattern")?,
        num_pad: num(row, "num_pad")?,
        allow_duplicate: num(row, "allow_duplicate")?,
    })
}

/// The single office row — created empty on first read (identity seed).
pub fn get_office(conn: &Connection) -> Result<OfficeRow> {
    conn.execute("INSERT OR IGNORE INTO office(id) VALUES(1)", [])?;
    Ok(conn
        .query_row(
            &format!("SELECT {OFFICE_COLS} FROM office WHERE id = 1"),
            [],
            office_from,
        )
        .optional()?
        .unwrap_or_default())
}

pub fn save_office(conn: &Connection, o: &OfficeRow) -> Result<OfficeRow> {
    let _ = get_office(conn)?;
    conn.execute(
        "UPDATE office SET name_ar = ?1, name_fr = ?2, addr_ar = ?3, addr_fr = ?4, wilaya = ?5, \
         baladia = ?6, tasjil_office = ?7, tel = ?8, fax = ?9, mail = ?10, letters_ar = ?11, \
         letters_fr = ?12, num_pattern = ?13, num_pad = ?14, allow_duplicate = ?15 WHERE id = 1",
        params![
            o.name_ar,
            o.name_fr,
            o.addr_ar,
            o.addr_fr,
            o.wilaya,
            o.baladia,
            o.tasjil_office,
            o.tel,
            o.fax,
            o.mail,
            o.letters_ar,
            o.letters_fr,
            o.num_pattern,
            o.num_pad,
            o.allow_duplicate
        ],
    )?;
    get_office(conn)
}

pub fn setting_get(conn: &Connection, key: &str, default: Option<&str>) -> Result<Option<String>> {
    let value: Option<Option<String>> = conn
        .query_row(
            "SELECT value FROM settings WHERE key = ?1",
            params![key],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?;
    Ok(value.flatten().or_else(|| default.map(str::to_string)))
}

pub fn setting_set(conn: &Connection, key: &str, value: &str) -> Result<()> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES(?1, ?2) \
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// JSON setting: `default` when missing or unparsable (never errors),
/// exactly like `db.get_json_setting`.
pub fn setting_get_json(
    conn: &Connection,
    key: &str,
    default: json::JsonValue,
) -> Result<json::JsonValue> {
    match setting_get(conn, key, None)? {
        Some(text) => Ok(json::parse(&text).unwrap_or(default)),
        None => Ok(default),
    }
}

pub fn setting_set_json(conn: &Connection, key: &str, value: &json::JsonValue) -> Result<()> {
    setting_set(conn, key, &json::stringify(value))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeActeRow {
    pub id: i64,
    pub code: String,
    pub label_ar: String,
    pub group_code: String,
    pub active: i64,
}

pub fn type_acte_by_label(conn: &Connection, label: &str) -> Result<Option<TypeActeRow>> {
    Ok(conn
        .query_row(
            "SELECT id, code, label_ar, group_code, active FROM type_acte WHERE label_ar = ?1 ORDER BY id LIMIT 1",
            params![label],
            |row| {
                Ok(TypeActeRow {
                    id: row.get("id")?,
                    code: txt(row, "code")?,
                    label_ar: txt(row, "label_ar")?,
                    group_code: txt(row, "group_code")?,
                    active: num(row, "active")?,
                })
            },
        )
        .optional()?)
}

/// Find-or-create an acte type by Arabic label; returns its id.
pub fn type_acte_ensure(conn: &Connection, label: &str, group_code: &str) -> Result<i64> {
    if let Some(existing) = type_acte_by_label(conn, label)? {
        return Ok(existing.id);
    }
    conn.execute(
        "INSERT INTO type_acte(code, label_ar, group_code, active) VALUES(NULL, ?1, ?2, 1)",
        params![label, group_code],
    )?;
    Ok(conn.last_insert_rowid())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeleRow {
    pub id: i64,
    pub type_acte_id: i64,
    pub label: String,
    pub markdown: String,
    pub direction: String,
    pub source: String,
    pub created_at: String,
}

pub fn modele_create(
    conn: &Connection,
    type_acte_id: i64,
    label: &str,
    markdown: &str,
    direction: &str,
    source: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO act_modele(type_acte_id, label, markdown, direction, source, created_at) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        params![type_acte_id, label, markdown, direction, source, utcnow()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn modele_get(conn: &Connection, id: i64) -> Result<Option<ModeleRow>> {
    Ok(conn
        .query_row(
            "SELECT id, type_acte_id, label, markdown, direction, source, created_at \
             FROM act_modele WHERE id = ?1",
            params![id],
            |row| {
                Ok(ModeleRow {
                    id: row.get("id")?,
                    type_acte_id: num(row, "type_acte_id")?,
                    label: txt(row, "label")?,
                    markdown: txt(row, "markdown")?,
                    direction: txt(row, "direction")?,
                    source: txt(row, "source")?,
                    created_at: txt(row, "created_at")?,
                })
            },
        )
        .optional()?)
}

pub fn clause_create(
    conn: &Connection,
    modele_id: i64,
    position: i64,
    title: &str,
    body: &str,
    include_default: bool,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO clause(modele_id, position, title, body, include_default) VALUES(?1, ?2, ?3, ?4, ?5)",
        params![modele_id, position, title, body, i64::from(include_default)],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn modeles_for_type(conn: &Connection, type_acte_id: i64) -> Result<Vec<ModeleRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, type_acte_id, label, markdown, direction, source, created_at \
         FROM act_modele WHERE type_acte_id = ?1 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(params![type_acte_id], |row| {
            Ok(ModeleRow {
                id: row.get("id")?,
                type_acte_id: num(row, "type_acte_id")?,
                label: txt(row, "label")?,
                markdown: txt(row, "markdown")?,
                direction: txt(row, "direction")?,
                source: txt(row, "source")?,
                created_at: txt(row, "created_at")?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClauseRow {
    pub id: i64,
    pub modele_id: i64,
    pub position: i64,
    pub title: String,
    pub body: String,
    pub include_default: i64,
}

pub fn clauses_for_modele(conn: &Connection, modele_id: i64) -> Result<Vec<ClauseRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, modele_id, position, title, body, include_default FROM clause \
         WHERE modele_id = ?1 ORDER BY position, id",
    )?;
    let rows = stmt
        .query_map(params![modele_id], |row| {
            Ok(ClauseRow {
                id: row.get("id")?,
                modele_id: num(row, "modele_id")?,
                position: num(row, "position")?,
                title: txt(row, "title")?,
                body: txt(row, "body")?,
                include_default: num(row, "include_default")?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

// ---------------------------------------------------------------------------
// App users (multi-user mode is disabled in the shipped single-user
// build; the table + repo exist for the security service surface)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRow {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub password_hash: String,
    pub role: String,
    pub enabled: i64,
    pub created_at: String,
}

const USER_COLS: &str = "id, username, display_name, password_hash, role, enabled, created_at";

fn user_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<UserRow> {
    Ok(UserRow {
        id: row.get("id")?,
        username: txt(row, "username")?,
        display_name: txt(row, "display_name")?,
        password_hash: txt(row, "password_hash")?,
        role: txt(row, "role")?,
        enabled: num(row, "enabled")?,
        created_at: txt(row, "created_at")?,
    })
}

pub fn user_create(conn: &Connection, u: &UserRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO app_user(username, display_name, password_hash, role, enabled, created_at) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            u.username,
            u.display_name,
            u.password_hash,
            u.role,
            u.enabled,
            u.created_at
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn user_by_username(conn: &Connection, username: &str) -> Result<Option<UserRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {USER_COLS} FROM app_user WHERE username = ?1"),
            params![username],
            user_from,
        )
        .optional()?)
}

// ---------------------------------------------------------------------------
// Post-act records: integrations, deliveries, archive items/seals
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct IntegrationRow {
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

const INTEGRATION_COLS: &str =
    "id, acte_id, kind, ref_no, ref_date, office_name, tax, note, created_at";

fn integration_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<IntegrationRow> {
    Ok(IntegrationRow {
        id: row.get("id")?,
        acte_id: num(row, "acte_id")?,
        kind: txt(row, "kind")?,
        ref_no: txt(row, "ref_no")?,
        ref_date: txt(row, "ref_date")?,
        office_name: txt(row, "office_name")?,
        tax: row.get("tax")?,
        note: txt(row, "note")?,
        created_at: txt(row, "created_at")?,
    })
}

pub fn integration_create(conn: &Connection, r: &IntegrationRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO integration_ref(acte_id, kind, ref_no, ref_date, office_name, tax, note, created_at) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![r.acte_id, r.kind, r.ref_no, r.ref_date, r.office_name, r.tax, r.note, r.created_at],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Integrations of one acte; `kind` None = both registration + publication.
pub fn integrations_for_acte(
    conn: &Connection,
    acte_id: i64,
    kind: Option<&str>,
) -> Result<Vec<IntegrationRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {INTEGRATION_COLS} FROM integration_ref WHERE acte_id = ?1 \
         AND (?2 IS NULL OR kind = ?2) ORDER BY id"
    ))?;
    let rows = stmt
        .query_map(params![acte_id, kind], integration_from)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(rows)
}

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

const DELIVERY_COLS: &str = "id, acte_id, doc_kind, ref_no, recipient, delivered_at, state, note";

fn delivery_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<DeliveryRow> {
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
}

pub fn delivery_create(conn: &Connection, r: &DeliveryRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO delivery(acte_id, doc_kind, ref_no, recipient, delivered_at, state, note) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            r.acte_id,
            r.doc_kind,
            r.ref_no,
            r.recipient,
            r.delivered_at,
            r.state,
            r.note
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn delivery_get(conn: &Connection, id: i64) -> Result<Option<DeliveryRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {DELIVERY_COLS} FROM delivery WHERE id = ?1"),
            params![id],
            delivery_from,
        )
        .optional()?)
}

pub fn deliveries_for_acte(conn: &Connection, acte_id: i64) -> Result<Vec<DeliveryRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {DELIVERY_COLS} FROM delivery WHERE acte_id = ?1 ORDER BY id"
    ))?;
    let rows = stmt
        .query_map(params![acte_id], delivery_from)?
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

pub fn archive_item_create(conn: &Connection, r: &ArchiveItemRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO archive_item(acte_id, folder, rel_path, sha256, created_at) \
         VALUES(?1, ?2, ?3, ?4, ?5)",
        params![r.acte_id, r.folder, r.rel_path, r.sha256, r.created_at],
    )?;
    Ok(conn.last_insert_rowid())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveSealRow {
    pub id: i64,
    pub acte_id: i64,
    pub folder: String,
    pub manifest_sha256: String,
    pub files: i64,
    pub created_at: String,
    pub note: String,
}

const ARCHIVE_SEAL_COLS: &str = "id, acte_id, folder, manifest_sha256, files, created_at, note";

fn archive_seal_from(row: &rusqlite::Row<'_>) -> rusqlite::Result<ArchiveSealRow> {
    Ok(ArchiveSealRow {
        id: row.get("id")?,
        acte_id: num(row, "acte_id")?,
        folder: txt(row, "folder")?,
        manifest_sha256: txt(row, "manifest_sha256")?,
        files: num(row, "files")?,
        created_at: txt(row, "created_at")?,
        note: txt(row, "note")?,
    })
}

pub fn archive_seal_create(conn: &Connection, r: &ArchiveSealRow) -> Result<i64> {
    conn.execute(
        "INSERT INTO archive_seal(acte_id, folder, manifest_sha256, files, created_at, note) \
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            r.acte_id,
            r.folder,
            r.manifest_sha256,
            r.files,
            r.created_at,
            r.note
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn archive_seal_by_folder(conn: &Connection, folder: &str) -> Result<Option<ArchiveSealRow>> {
    Ok(conn
        .query_row(
            &format!("SELECT {ARCHIVE_SEAL_COLS} FROM archive_seal WHERE folder = ?1"),
            params![folder],
            archive_seal_from,
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_memory;

    #[test]
    fn attestation_versions_and_generated_files() {
        let conn = open_memory().unwrap();
        conn.execute(
            "INSERT INTO depot(id, ref_no, year, received_at, party1, party2, state, created_at, is_approved) \
             VALUES(1, 1, 2026, '2026-03-01', '', '', 'APPROVED', '2026-03-01T00:00:00Z', 1)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO acte(id, depot_id, num, year, act_date, created_at) \
             VALUES(1, 1, 980, 2026, '2026-03-04', '2026-03-04T00:00:00Z')",
            [],
        )
        .unwrap();

        let base = AttestationRow {
            id: 0,
            depot_id: 1,
            acte_id: None,
            brouillon_id: None,
            number: "ATT-2026-0001".into(),
            signer: "الأستاذ".into(),
            created_at: "2026-03-04T10:00:00Z".into(),
            brouillon_sha: "aa".into(),
            docx_sha: "bb".into(),
            doc_path: "att/1.docx".into(),
            notes: String::new(),
            revision_no: 1,
            superseded_by: None,
            template_sha: "cc".into(),
        };
        attestation_create(&conn, &base).unwrap();
        let mut v2 = base.clone();
        v2.number = "ATT-2026-0002".into();
        v2.revision_no = 2;
        v2.acte_id = Some(1);
        attestation_create(&conn, &v2).unwrap();

        assert_eq!(
            attestation_by_depot(&conn, 1).unwrap().unwrap().number,
            "ATT-2026-0002"
        );
        assert_eq!(
            attestation_by_acte(&conn, 1).unwrap().unwrap().revision_no,
            2
        );
        assert_eq!(attestations_for_depot(&conn, 1).unwrap().len(), 2);
        assert_eq!(
            attestation_by_number(&conn, "ATT-2026-0001")
                .unwrap()
                .unwrap()
                .revision_no,
            1
        );

        let g = GeneratedFileRow {
            id: 0,
            depot_id: 1,
            acte_id: None,
            doc_type: "acte".into(),
            mode: "full_draft".into(),
            uuid: "u1".into(),
            rel_path: "files/u1.docx".into(),
            original_name: "عقد.docx".into(),
            bytes: 100,
            sha256: "dd".into(),
            template_key: "acte".into(),
            unresolved: 0,
            attested: 1,
            created_at: "2026-03-04T11:00:00Z".into(),
            created_by: "local".into(),
            idem_key: "k1".into(),
        };
        generated_create(&conn, &g).unwrap();
        assert_eq!(
            generated_for_depot(&conn, 1, Some("full_draft"))
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            generated_for_depot(&conn, 1, Some("receipt"))
                .unwrap()
                .len(),
            0
        );
        // Acte fallback: no direct rows yet → depot's files.
        assert_eq!(generated_for_acte(&conn, 1, None).unwrap().len(), 1);
        generated_bind_acte(&conn, 1, 1).unwrap();
        assert_eq!(
            generated_for_acte(&conn, 1, None).unwrap()[0].acte_id,
            Some(1)
        );
        assert_eq!(
            generated_by_uuid(&conn, "u1").unwrap().unwrap().sha256,
            "dd"
        );
        assert_eq!(generated_by_idem(&conn, "k1").unwrap().unwrap().id, 1);
        assert!(generated_by_idem(&conn, "").unwrap().is_none());
    }

    #[test]
    fn working_copy_upsert_and_settings() {
        let conn = open_memory().unwrap();
        conn.execute(
            "INSERT INTO depot(id, ref_no, year, received_at, party1, party2, state, created_at) \
             VALUES(5, 1, 2026, '2026-03-01', '', '', 'DRAFTED', '2026-03-01T00:00:00Z')",
            [],
        )
        .unwrap();

        let wc = WorkingCopyRow {
            id: 0,
            depot_id: 5,
            template_key: String::new(), // defaults to "acte"
            revision_no: 1,
            rel_path: "wc/acte.docx".into(),
            file_sha256: "ee".into(),
            draft_fingerprint: "fp".into(),
            file_bytes: 42,
            status: "up_to_date".into(),
            last_generated_at: "2026-03-04T12:00:00Z".into(),
            updated_at: "2026-03-04T12:00:00Z".into(),
        };
        let stored = working_copy_upsert(&conn, &wc).unwrap();
        assert_eq!(stored.template_key, "acte");
        assert!(stored.id > 0);

        let mut wc2 = wc.clone();
        wc2.file_sha256 = "ff".into();
        wc2.file_bytes = 43;
        wc2.updated_at = "2026-03-04T13:00:00Z".into();
        let stored2 = working_copy_upsert(&conn, &wc2).unwrap();
        assert_eq!(stored2.id, stored.id, "upsert reuses the live row");
        assert_eq!(working_copies_for_depot(&conn, 5).unwrap().len(), 1);
        assert_eq!(
            working_copy_get(&conn, 5, "").unwrap().unwrap().file_sha256,
            "ff"
        );

        working_copy_set_status(&conn, 5, "acte", "stale").unwrap();
        assert_eq!(
            working_copy_get(&conn, 5, "acte").unwrap().unwrap().status,
            "stale"
        );

        // Settings: plain + JSON (missing/invalid JSON → default).
        setting_set(&conn, "office.name", "مكتب التوثيق").unwrap();
        assert_eq!(
            setting_get(&conn, "office.name", None).unwrap(),
            Some("مكتب التوثيق".into())
        );
        assert_eq!(
            setting_get(&conn, "missing.key", Some("افتراضي")).unwrap(),
            Some("افتراضي".into())
        );

        let party = json::parse("{\"capacity\":\"مالك\",\"version\":2}").unwrap();
        setting_set_json(&conn, "party.1", &party).unwrap();
        let back = setting_get_json(&conn, "party.1", json::JsonValue::Null).unwrap();
        assert_eq!(back, party);
        let fallback = setting_get_json(&conn, "party.absent", json::JsonValue::Null).unwrap();
        assert_eq!(fallback, json::JsonValue::Null);
        setting_set(&conn, "party.bad", "{broken").unwrap();
        let broken = setting_get_json(&conn, "party.bad", json::JsonValue::Bool(true)).unwrap();
        assert_eq!(broken, json::JsonValue::Bool(true));
    }

    #[test]
    fn office_singleton_and_type_ensure() {
        let conn = open_memory().unwrap();
        let office = get_office(&conn).unwrap();
        assert_eq!(office.id, 1);
        assert_eq!(office.num_pattern, "{num}/{year}"); // schema default

        let mut updated = office.clone();
        updated.name_ar = "مكتب الأستاذ".into();
        updated.num_pattern = "{num}/{year}".into();
        updated.num_pad = 4;
        let saved = save_office(&conn, &updated).unwrap();
        assert_eq!(saved.name_ar, "مكتب الأستاذ");
        assert_eq!(saved.num_pad, 4);
        // Still a singleton.
        assert_eq!(get_office(&conn).unwrap().name_ar, "مكتب الأستاذ");

        let t1 = type_acte_ensure(&conn, "بيع عقار", "main").unwrap();
        let t2 = type_acte_ensure(&conn, "بيع عقار", "main").unwrap();
        assert_eq!(t1, t2);
        let row = type_acte_by_label(&conn, "بيع عقار").unwrap().unwrap();
        assert_eq!(row.group_code, "main");
        assert_eq!(row.active, 1);
    }
}
