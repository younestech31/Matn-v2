//! Consistent snapshot backup, encrypted `.ceb` restore, and office
//! system telemetry — port of `backup_service.py` (REQ-OPS-01).
//!
//! Backup encryption is derived from the persistent `Keyring` itself.
//! If encryption is configured, backup requires that keyring to be
//! unlocked and emits a `.ceb` container; it refuses plaintext ZIP output.
//! When encryption is not configured, it emits an explicitly unencrypted
//! archive and returns a warning.
//! * Snapshot: `VACUUM INTO` (consistent file copy) instead of the
//!   SQLite Online Backup API — rusqlite's `backup` feature is not
//!   enabled; the content guarantee (single consistent point-in-time
//!   image + verified counts) is the same.
//! * Archive ZIP entries are written with stored (uncompressed)
//!   blocks, like every other DOCX/ZIP this workspace produces —
//!   valid ZIP, larger than the reference's DEFLATE output.
//! * Restore reads the ZIP central directory directly (unix mode +
//!   flag bits live there), where the DOCX reader only needs local
//!   headers.

use crate::docx_engine::{crc32, zip_entry_data, zip_read_entries, ZipEntry};
use matn_storage::audit::append_with_vault as audit_append_with_vault;
use matn_storage::crypto::{
    b64_decode, is_sealed, pack_backup_container, unpack_backup_container, Keyring,
    KDF_ITERATIONS_DEFAULT, MAGIC_BACKUP, SETTINGS_ENABLED, SETTINGS_KDF, SETTINGS_SALT,
    SETTINGS_WRAPPED,
};
use matn_storage::error::{Result, StorageError};
use matn_storage::json::{stringify_pretty, JsonValue};
use matn_storage::repos::misc;
use matn_storage::vault::Vault;
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

fn io_msg(e: std::io::Error) -> StorageError {
    msg(e.to_string())
}

/// Tables counted in every backup manifest (OPS-01), in manifest order.
pub const COUNTED_TABLES: [&str; 12] = [
    "depot",
    "acte",
    "brouillon",
    "brouillon_variable",
    "revision",
    "depot_document",
    "generated_file",
    "attestation",
    "signing_date",
    "delivery",
    "integration_ref",
    "audit_log",
];

const MAX_ARCHIVE_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;
const MAX_MANIFEST_BYTES: u32 = 8 * 1024 * 1024;

fn unique_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Consistent point-in-time DB image + per-table counts (mirror of
/// `_db_snapshot`).
fn db_snapshot(conn: &Connection) -> Result<(Vec<u8>, Vec<(String, i64)>)> {
    let tmp: PathBuf = std::env::temp_dir().join(format!(
        "matn-backup-{}-{}.db",
        std::process::id(),
        unique_suffix()
    ));
    let _ = std::fs::remove_file(&tmp);
    conn.execute(
        "VACUUM INTO ?1",
        rusqlite::params![tmp.to_string_lossy().into_owned()],
    )?;
    let payload = std::fs::read(&tmp).map_err(io_msg)?;
    let snap = Connection::open(&tmp)?;
    let mut counts: Vec<(String, i64)> = Vec::new();
    for table in COUNTED_TABLES {
        let c: i64 = snap
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap_or(-1);
        counts.push((table.to_string(), c));
    }
    drop(snap);
    let _ = std::fs::remove_file(&tmp);
    Ok((payload, counts))
}

/// Recursively collect vault files; any symlink aborts the backup.
fn walk_vault(root: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).map_err(io_msg)? {
            let entry = entry.map_err(io_msg)?;
            let path = entry.path();
            let md = std::fs::symlink_metadata(&path).map_err(io_msg)?;
            if md.file_type().is_symlink() {
                return Err(msg(format!(
                    "لا يمكن نسخ الخزنة مع وجود رابط رمزي: {}",
                    path.display()
                )));
            }
            if md.is_dir() {
                stack.push(path);
            } else if md.is_file() {
                out.push(path);
            }
        }
    }
    Ok(())
}

fn zip_store(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let zip_entries: Vec<ZipEntry> = entries
        .iter()
        .map(|(name, data)| ZipEntry {
            name: name.clone(),
            method: 0,
            crc: crc32(data),
            comp: Vec::new(),
            uncomp_size: data.len() as u32,
            dos_time: 0,
            dos_date: 0x21, // 1980-01-01
        })
        .collect();
    let payloads: Vec<(u16, u32, u32, Vec<u8>)> = entries
        .iter()
        .map(|(_, data)| (0u16, crc32(data), data.len() as u32, data.clone()))
        .collect();
    crate::docx_engine::zip_write_entries(&zip_entries, &payloads)
}

/// Owned material read from the configured and unlocked keyring for one backup.
struct BackupMaterial {
    dek: Vec<u8>,
    salt: Vec<u8>,
    wrapped_dek: Vec<u8>,
    iterations: u32,
}

fn backup_material(conn: &Connection, keyring: &Keyring) -> Result<Option<BackupMaterial>> {
    let enabled = misc::setting_get(conn, SETTINGS_ENABLED, None)?.as_deref() == Some("1");
    if !enabled {
        return Ok(None);
    }
    if !keyring.configured(conn)? {
        return Err(msg(
            "إعداد التشفير غير مكتمل؛ رُفض إنشاء نسخة احتياطية لحماية البيانات",
        ));
    }

    // A configured keyring must be unlocked in this process. Do not accept
    // a DEK or wrapping metadata supplied independently by the caller.
    let dek = keyring.require_unlocked()?;
    if dek.len() != matn_storage::crypto::KEY_LEN {
        return Err(msg("مفتاح الخزنة غير صالح؛ رُفض إنشاء النسخة الاحتياطية"));
    }

    let salt_b64 = misc::setting_get(conn, SETTINGS_SALT, None)?
        .filter(|value| !value.is_empty())
        .ok_or_else(|| msg("ملح التشفير مفقود؛ رُفض إنشاء النسخة الاحتياطية"))?;
    let wrapped_b64 = misc::setting_get(conn, SETTINGS_WRAPPED, None)?
        .filter(|value| !value.is_empty())
        .ok_or_else(|| msg("مفتاح الخزنة المغلف مفقود؛ رُفض إنشاء النسخة الاحتياطية"))?;
    let salt = b64_decode(&salt_b64)?;
    let wrapped_dek = b64_decode(&wrapped_b64)?;
    if salt.len() != 16 || !is_sealed(&wrapped_dek) {
        return Err(msg(
            "إعدادات تشفير الخزنة تالفة؛ رُفض إنشاء النسخة الاحتياطية",
        ));
    }

    let iterations = misc::setting_get(conn, SETTINGS_KDF, None)?
        .and_then(|raw| {
            raw.split_once('$')
                .and_then(|(_, tail)| tail.parse::<u32>().ok())
        })
        .filter(|value| *value >= 1000)
        .unwrap_or(KDF_ITERATIONS_DEFAULT);

    Ok(Some(BackupMaterial {
        dek,
        salt,
        wrapped_dek,
        iterations,
    }))
}

#[derive(Debug, Clone, PartialEq)]
pub struct BackupOutcome {
    pub path: String,
    pub files: i64,
    pub encrypted: bool,
    pub warning: Option<String>,
    pub bytes: i64,
    pub sha256: String,
    pub counts: Vec<(String, i64)>,
}

/// Full backup: consistent DB snapshot + every vault file under
/// `<data_dir>/vault/...` + a hash manifest, as one ZIP — or sealed
/// `.ceb` when encryption material is supplied.
pub fn backup(
    conn: &Connection,
    keyring: &Keyring,
    vault: &Vault,
    data_dir: &Path,
    dest: &Path,
    dest_is_zip: bool,
    actor: &str,
) -> Result<BackupOutcome> {
    let crypto = backup_material(conn, keyring)?;
    if crypto.is_some() && dest_is_zip {
        return Err(msg(
            "التشفير مفعّل: لا تُنشأ نسخة ZIP غير مشفّرة؛ استخدم حاوية النسخ الاحتياطي المشفّرة (.ceb).",
        ));
    }
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(io_msg)?;
        }
    }
    let (payload, counts) = db_snapshot(conn)?;
    let mut manifest: Vec<JsonValue> = Vec::new();
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let push_entry = |entries: &mut Vec<(String, Vec<u8>)>,
                      manifest: &mut Vec<JsonValue>,
                      name: &str,
                      data: Vec<u8>| {
        manifest.push(JsonValue::Object(vec![
            ("path".to_string(), JsonValue::String(name.to_string())),
            (
                "sha256".to_string(),
                JsonValue::String(matn_domain::sha256_hex(&data)),
            ),
            ("bytes".to_string(), JsonValue::Number(data.len() as f64)),
        ]));
        entries.push((name.to_string(), data));
    };
    push_entry(&mut entries, &mut manifest, "engine.db", payload);

    let vault_root = vault.root().to_path_buf();
    let mut files: Vec<PathBuf> = Vec::new();
    walk_vault(&vault_root, &mut files)?;
    files.sort_by_key(|p| p.to_string_lossy().into_owned());
    for path in files {
        let rel = match path.strip_prefix(data_dir) {
            Ok(r) => r,
            Err(_) => match path.strip_prefix(&vault_root) {
                Ok(r) => {
                    let name = format!("vault/{}", r.to_string_lossy().replace('\\', "/"));
                    push_entry(
                        &mut entries,
                        &mut manifest,
                        &name,
                        std::fs::read(&path).map_err(io_msg)?,
                    );
                    continue;
                }
                Err(_) => continue,
            },
        };
        let name = rel.to_string_lossy().replace('\\', "/");
        push_entry(
            &mut entries,
            &mut manifest,
            &name,
            std::fs::read(&path).map_err(io_msg)?,
        );
    }

    let counts_obj = JsonValue::Object(
        counts
            .iter()
            .map(|(k, v)| (k.clone(), JsonValue::Number(*v as f64)))
            .collect(),
    );
    let manifest_doc = JsonValue::Object(vec![
        ("files".to_string(), JsonValue::Array(manifest.clone())),
        ("counts".to_string(), counts_obj),
        (
            "schema_version".to_string(),
            JsonValue::String(matn_storage::SCHEMA_VERSION.to_string()),
        ),
        (
            "created_at".to_string(),
            JsonValue::String(matn_storage::utcnow()),
        ),
    ]);
    entries.push((
        "manifest.json".to_string(),
        stringify_pretty(&manifest_doc).into_bytes(),
    ));
    let inner = zip_store(&entries);
    let files_count = manifest.len() as i64;

    let (out_bytes, encrypted, warning) = if let Some(c) = crypto.as_ref() {
        let meta = JsonValue::Object(vec![
            ("files".to_string(), JsonValue::Number(files_count as f64)),
            (
                "created_at".to_string(),
                JsonValue::String(matn_storage::utcnow()),
            ),
            (
                "scheme_db".to_string(),
                JsonValue::String("field-level".to_string()),
            ),
        ]);
        let container =
            pack_backup_container(&c.dek, &c.salt, &c.wrapped_dek, c.iterations, &inner, &meta)?;
        (container, true, None)
    } else {
        (
            inner,
            false,
            Some("نسخة غير مشفّرة: التشفير غير مفعّل أصلًا في هذه القاعدة".to_string()),
        )
    };
    std::fs::write(dest, &out_bytes).map_err(io_msg)?;
    let dest_name = dest
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "system.backup",
        "system",
        "0",
        &format!(
            "{dest_name} files={files_count} encrypted={}",
            encrypted as u8
        ),
        "REQ-OPS-01",
    )?;
    Ok(BackupOutcome {
        path: dest.to_string_lossy().into_owned(),
        files: files_count,
        encrypted,
        warning,
        bytes: out_bytes.len() as i64,
        sha256: matn_domain::sha256_hex(&out_bytes),
        counts,
    })
}

// ---------------------------------------------------------------------------
// Restore
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct RestoreOutcome {
    pub restored_to: String,
    pub files: i64,
    pub counts: Vec<(String, i64)>,
    pub schema_version: String,
    pub header: JsonValue,
}

fn restore_generic() -> StorageError {
    msg("النسخة الاحتياطية غير صالحة أو تعذرت استعادتها")
}

fn dir_is_empty(p: &Path) -> bool {
    match std::fs::read_dir(p) {
        Ok(mut it) => it.next().is_none(),
        Err(_) => false,
    }
}

fn target_unavailable(target: &Path) -> bool {
    let md = std::fs::symlink_metadata(target);
    match md {
        Ok(m) => m.file_type().is_symlink() || !target.is_dir() || !dir_is_empty(target),
        Err(_) => false,
    }
}

fn safe_restore_name(name: &str) -> bool {
    if name.is_empty() || name.contains('\\') || name.contains('\0') {
        return false;
    }
    let parts: Vec<&str> = name.split('/').collect();
    if !parts
        .iter()
        .all(|p| !p.is_empty() && *p != "." && *p != ".." && !p.contains(':'))
    {
        return false;
    }
    name == "engine.db" || name == "manifest.json" || (parts.len() >= 2 && parts[0] == "vault")
}

struct CentralEntry {
    name: String,
    flags: u16,
    uncomp_size: u32,
    external_attr: u32,
}

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// Minimal ZIP central-directory reader (mode/flags live there).
fn read_central_directory(blob: &[u8]) -> std::result::Result<Vec<CentralEntry>, ()> {
    if blob.len() < 22 {
        return Err(());
    }
    let search_from = blob.len().saturating_sub(22 + 65535);
    let mut i = blob.len() - 22;
    let eocd = loop {
        if &blob[i..i + 4] == b"PK\x05\x06" {
            break i;
        }
        if i == search_from {
            return Err(());
        }
        i -= 1;
    };
    let total = u16le(blob, eocd + 10) as usize;
    let mut off = u32le(blob, eocd + 16) as usize;
    let mut out = Vec::new();
    for _ in 0..total {
        if off + 46 > blob.len() || &blob[off..off + 4] != b"PK\x01\x02" {
            return Err(());
        }
        let flags = u16le(blob, off + 8);
        let uncomp_size = u32le(blob, off + 24);
        let nlen = u16le(blob, off + 28) as usize;
        let elen = u16le(blob, off + 30) as usize;
        let clen = u16le(blob, off + 32) as usize;
        let external_attr = u32le(blob, off + 38);
        if off + 46 + nlen > blob.len() {
            return Err(());
        }
        let name = String::from_utf8_lossy(&blob[off + 46..off + 46 + nlen]).into_owned();
        out.push(CentralEntry {
            name,
            flags,
            uncomp_size,
            external_attr,
        });
        off += 46 + nlen + elen + clen;
    }
    Ok(out)
}

fn json_int(v: &JsonValue) -> Option<i64> {
    match v {
        JsonValue::Number(n) if n.fract() == 0.0 && n.is_finite() => Some(*n as i64),
        _ => None,
    }
}

/// Verify restored DB *content* (integrity + table counts), not names.
fn verify_restored_content(
    target: &Path,
    expected: &[(String, Option<i64>)],
) -> (bool, Vec<(String, i64)>, Vec<String>) {
    let mut problems: Vec<String> = Vec::new();
    let mut counts: Vec<(String, i64)> = Vec::new();
    let db_file = target.join("engine.db");
    if !db_file.is_file() {
        return (false, counts, vec!["engine.db مفقود".to_string()]);
    }
    let con = match Connection::open(&db_file) {
        Ok(c) => c,
        Err(e) => return (false, counts, vec![format!("engine.db: {e}")]),
    };
    let check: String = con
        .query_row("PRAGMA integrity_check", [], |r| r.get(0))
        .unwrap_or_else(|_| "unknown".to_string());
    if check != "ok" {
        problems.push(format!("integrity_check: {check}"));
    }
    for (table, want) in expected {
        let Some(want) = want else { continue };
        if *want < 0 {
            continue;
        }
        match con.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
            r.get::<_, i64>(0)
        }) {
            Ok(got) => {
                counts.push((table.clone(), got));
                if got != *want {
                    problems.push(format!("{table}: المتوقع {want} والموجود {got}"));
                }
            }
            Err(e) => problems.push(format!("{table}: {e}")),
        }
    }
    (problems.is_empty(), counts, problems)
}

/// Validate a complete backup archive in an isolated staging
/// directory, then publish it atomically-ish to an empty target.
pub fn restore_backup(
    src: &Path,
    target_dir: &Path,
    passphrase: Option<&str>,
) -> Result<RestoreOutcome> {
    if target_unavailable(target_dir) {
        // symlink_metadata Ok but unavailable OR target path itself is a
        // symlink (target_unavailable covers both via symlink_metadata).
        if std::fs::symlink_metadata(target_dir).is_ok() {
            return Err(msg(
                "مجلد الاستعادة يجب أن يكون جديدًا أو فارغًا، ولا يجوز الكتابة فوق بيانات موجودة",
            ));
        }
    }
    let size = std::fs::metadata(src).map_err(io_msg)?.len();
    if size > MAX_ARCHIVE_BYTES {
        return Err(msg("حجم النسخة يتجاوز الحد المسموح للاستعادة"));
    }
    let blob = std::fs::read(src).map_err(io_msg)?;
    let (inner, header): (Vec<u8>, JsonValue) =
        if is_sealed(&blob) || blob.starts_with(MAGIC_BACKUP.as_slice()) {
            let pass = passphrase
                .filter(|p| !p.is_empty())
                .ok_or_else(|| msg("نسخة مشفّرة: عبارة المرور مطلوبة"))?;
            unpack_backup_container(&blob, pass)?
        } else {
            (
                blob,
                JsonValue::Object(vec![(
                    "format".to_string(),
                    JsonValue::String("plain".to_string()),
                )]),
            )
        };
    restore_from_zip(&inner, header, target_dir)
}

fn restore_from_zip(inner: &[u8], header: JsonValue, target_dir: &Path) -> Result<RestoreOutcome> {
    let central = read_central_directory(inner).map_err(|_| restore_generic())?;
    let locals = zip_read_entries(inner).map_err(|_| restore_generic())?;
    let local_by_name: BTreeMap<String, usize> = locals
        .iter()
        .enumerate()
        .map(|(i, e)| (e.name.clone(), i))
        .collect();
    let names: Vec<String> = central.iter().map(|e| e.name.clone()).collect();
    if central.is_empty() || central.len() > MAX_ENTRIES {
        return Err(msg("أعضاء النسخة مكررة أو تتجاوز الحد المسموح"));
    }
    let name_set: BTreeSet<&str> = names.iter().map(|s| s.as_str()).collect();
    if name_set.len() != names.len() {
        return Err(msg("أعضاء النسخة مكررة أو تتجاوز الحد المسموح"));
    }
    if !name_set.contains("manifest.json") || !name_set.contains("engine.db") {
        return Err(msg("النسخة لا تحتوي ملف البيانات أو بيان المحتويات"));
    }
    let mut total: u64 = 0;
    for e in &central {
        let mode = (e.external_attr >> 16) & 0xFFFF;
        let file_type = mode & 0o170000;
        if !safe_restore_name(&e.name)
            || e.name.ends_with('/')
            || !(file_type == 0 || file_type == 0o100000)
            || e.flags & 1 != 0
        {
            return Err(msg("تحتوي النسخة مسارًا أو نوع ملف غير آمن"));
        }
        total += e.uncomp_size as u64;
        if e.uncomp_size as u64 > MAX_FILE_BYTES || total > MAX_TOTAL_BYTES {
            return Err(msg("حجم محتويات النسخة يتجاوز الحد المسموح للاستعادة"));
        }
    }
    let manifest_entry = central.iter().find(|e| e.name == "manifest.json").unwrap();
    if manifest_entry.uncomp_size > MAX_MANIFEST_BYTES {
        return Err(msg("بيان محتويات النسخة كبير جدًا"));
    }
    let extract = |name: &str, locals: &[ZipEntry]| -> std::result::Result<Vec<u8>, StorageError> {
        let idx = local_by_name.get(name).ok_or_else(restore_generic)?;
        let entry = &locals[*idx];
        let data = zip_entry_data(entry).map_err(|_| restore_generic())?;
        if crc32(&data) != entry.crc {
            return Err(restore_generic());
        }
        Ok(data)
    };
    let manifest_raw = extract("manifest.json", &locals)?;
    let manifest_text = String::from_utf8_lossy(&manifest_raw).into_owned();
    let parsed = matn_storage::json::parse(&manifest_text).map_err(|_| restore_generic())?;
    let (manifest_items, expected_counts, schema_version) = match &parsed {
        JsonValue::Object(_) => {
            let items = match parsed.get("files") {
                Some(JsonValue::Array(a)) => a.clone(),
                Some(_) => return Err(msg("بيان محتويات النسخة غير صالح")),
                None => Vec::new(),
            };
            let counts: Vec<(String, Option<i64>)> = match parsed.get("counts") {
                Some(JsonValue::Object(pairs)) => pairs
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            if matches!(v, JsonValue::Null) {
                                None
                            } else {
                                json_int(v)
                            },
                        )
                    })
                    .collect(),
                Some(_) => return Err(msg("بيان محتويات النسخة غير صالح")),
                None => Vec::new(),
            };
            // counts keys must be counted tables; values int-or-null.
            if let Some(JsonValue::Object(pairs)) = parsed.get("counts") {
                for (k, v) in pairs {
                    if !COUNTED_TABLES.contains(&k.as_str())
                        || (!matches!(v, JsonValue::Null) && json_int(v).is_none())
                    {
                        return Err(msg("عدادات النسخة غير صالحة"));
                    }
                }
            }
            let sv = parsed
                .get("schema_version")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            (items, counts, sv)
        }
        JsonValue::Array(a) => (
            a.clone(),
            Vec::<(String, Option<i64>)>::new(),
            String::new(),
        ),
        _ => return Err(msg("بيان محتويات النسخة غير صالح")),
    };
    let mut files: Vec<(String, JsonValue)> = Vec::new();
    let mut files_set: BTreeSet<String> = BTreeSet::new();
    for item in &manifest_items {
        let bad = || msg("بيان محتويات النسخة يتضمن ملفًا غير صالح أو مكررًا");
        let name = item.get("path").and_then(|v| v.as_str()).ok_or_else(bad)?;
        let digest = item
            .get("sha256")
            .and_then(|v| v.as_str())
            .ok_or_else(bad)?;
        if !safe_restore_name(name)
            || name == "manifest.json"
            || files_set.contains(name)
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(bad());
        }
        files_set.insert(name.to_string());
        files.push((name.to_string(), item.clone()));
    }
    let mut expected_names: BTreeSet<String> = files_set.clone();
    expected_names.insert("manifest.json".to_string());
    if !files_set.contains("engine.db")
        || name_set
            != expected_names
                .iter()
                .map(|s| s.as_str())
                .collect::<BTreeSet<_>>()
    {
        return Err(msg("أعضاء النسخة لا تطابق بيان المحتويات"));
    }

    // Stage + verify + publish.
    let parent = target_dir
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    std::fs::create_dir_all(&parent).map_err(|_| restore_generic())?;
    let stage_root = parent.join(format!(
        ".matn-restore-{}-{}",
        std::process::id(),
        unique_suffix()
    ));
    let contents = stage_root.join("contents");
    let staged = (|| -> Result<()> {
        std::fs::create_dir_all(&contents).map_err(|_| restore_generic())?;
        std::fs::write(contents.join("manifest.json"), &manifest_raw)
            .map_err(|_| restore_generic())?;
        for (name, item) in &files {
            let data = extract(name, &locals)?;
            let dest = contents.join(name);
            if let Some(d) = dest.parent() {
                std::fs::create_dir_all(d).map_err(|_| restore_generic())?;
            }
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&dest)
                .map_err(|_| restore_generic())?
                .write_all(&data)
                .map_err(|_| restore_generic())?;
            let expected_sha = item.get("sha256").and_then(|v| v.as_str()).unwrap_or("");
            if matn_domain::sha256_hex(&data) != expected_sha {
                return Err(msg(format!("نسخة تالفة: الملف {name} لا يطابق بصمته")));
            }
            if let Some(bv) = item.get("bytes") {
                if json_int(bv).map(|n| n as usize) != Some(data.len()) {
                    return Err(msg(format!("نسخة تالفة: حجم الملف {name} غير مطابق")));
                }
            }
        }
        Ok(())
    })();
    if let Err(e) = staged {
        let _ = std::fs::remove_dir_all(&stage_root);
        return Err(e);
    }
    let (ok, counts, problems) = verify_restored_content(&contents, &expected_counts);
    if !ok {
        let _ = std::fs::remove_dir_all(&stage_root);
        return Err(msg(format!(
            "النسخة المستعادة لا تطابق محتوى النسخة عند أخذها: {}",
            problems.join(" | ")
        )));
    }
    if target_unavailable(target_dir) && std::fs::symlink_metadata(target_dir).is_ok() {
        let _ = std::fs::remove_dir_all(&stage_root);
        return Err(msg("مجلد الاستعادة لم يعد فارغًا"));
    }
    if target_dir.exists() {
        std::fs::remove_dir(target_dir).map_err(|_| restore_generic())?;
    }
    std::fs::rename(&contents, target_dir).map_err(|_| restore_generic())?;
    let _ = std::fs::remove_dir_all(&stage_root);

    let header_clean = match &header {
        JsonValue::Object(pairs) => JsonValue::Object(
            pairs
                .iter()
                .filter(|(k, _)| k != "wrapped_dek")
                .cloned()
                .collect(),
        ),
        other => other.clone(),
    };
    Ok(RestoreOutcome {
        restored_to: target_dir.to_string_lossy().into_owned(),
        files: manifest_items.len() as i64,
        counts,
        schema_version,
        header: header_clean,
    })
}

// ---------------------------------------------------------------------------
// System telemetry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemInfo {
    pub data_dir: String,
    pub vault_files: usize,
    pub vault_bytes: u64,
    pub office_configured: bool,
    /// Mirrors `users.enabled == "1"`. The frozen-build policy is
    /// currently enforced by the security service, not this telemetry field.
    pub users_enabled: bool,
    pub ai_enabled: bool,
    pub db_bytes: i64,
}

pub fn system_info(conn: &Connection, vault: &Vault, data_dir: &Path) -> Result<SystemInfo> {
    let office = misc::get_office(conn)?;
    let usage = vault.usage()?;
    let enabled = |key: &str| -> bool {
        misc::setting_get(conn, key, None)
            .ok()
            .flatten()
            .map(|v| v == "1")
            .unwrap_or(false)
    };
    let db_path = data_dir.join("engine.db");
    Ok(SystemInfo {
        data_dir: data_dir.to_string_lossy().into_owned(),
        vault_files: usage.files,
        vault_bytes: usage.bytes,
        office_configured: !office.name_ar.is_empty(),
        users_enabled: enabled("users.enabled"),
        ai_enabled: enabled("ai.enabled"),
        db_bytes: std::fs::metadata(&db_path)
            .map(|m| m.len() as i64)
            .unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use matn_storage::open_memory;
    use matn_storage::repos::depots;
    use std::path::PathBuf;

    fn setup(tag: &str) -> (Connection, Vault, PathBuf) {
        let conn = open_memory().unwrap();
        let base =
            std::env::temp_dir().join(format!("matn-backup-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let data_dir = base.join("data");
        let vault = Vault::plain(data_dir.join("vault")).unwrap();
        (conn, vault, base)
    }

    fn seed_depot(conn: &Connection) -> i64 {
        conn.execute(
            "INSERT INTO type_acte(id, label_ar) VALUES(1, 'بيع عقار')",
            [],
        )
        .unwrap();
        depots::create(
            conn,
            &depots::DepotRow {
                id: 0,
                ref_no: 1,
                year: 2026,
                received_at: "2026-03-01".to_string(),
                party1: "أحمد".to_string(),
                party2: "محمد".to_string(),
                phone1: String::new(),
                phone2: String::new(),
                type_acte_id: 1,
                declared_value: 1000.0,
                priority: 0,
                assigned_to: String::new(),
                note: String::new(),
                complete: 0,
                signature_at: String::new(),
                state: "DEPOSIT".to_string(),
                created_at: "2026-03-01T00:00:00Z".to_string(),
                is_approved: 0,
                approved_at: String::new(),
                is_indexed: 0,
                indexed_at: String::new(),
                signing_date_rule: String::new(),
            },
        )
        .unwrap()
    }

    #[test]
    fn plain_backup_restore_roundtrip() {
        let (conn, vault, base) = setup("plain");
        let data_dir = base.join("data");
        seed_depot(&conn);
        vault.put("docx/ab/cdef.docx", b"doc-bytes", None).unwrap();

        let keyring = Keyring::new();
        let dest = base.join("out").join("backup.zip");
        let out = backup(&conn, &keyring, &vault, &data_dir, &dest, false, "local").unwrap();
        assert!(!out.encrypted);
        assert!(out.warning.is_some());
        assert!(out
            .counts
            .iter()
            .any(|(table, count)| table == "depot" && *count == 1));
        assert!(dest.is_file());

        let target = base.join("restored");
        let restored = restore_backup(&dest, &target, None).unwrap();
        assert_eq!(restored.files, out.files);
        assert!(restored
            .counts
            .iter()
            .any(|(table, count)| table == "depot" && *count == 1));
        assert_eq!(restored.schema_version, "8");
        assert!(target.join("engine.db").is_file());
        assert!(target
            .join("vault")
            .join("docx")
            .join("ab")
            .join("cdef.docx")
            .is_file());

        assert!(restore_backup(&dest, &target, None).is_err());

        let mut bytes = std::fs::read(&dest).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 0xFF;
        let tampered = base.join("tampered.zip");
        std::fs::write(&tampered, &bytes).unwrap();
        assert!(restore_backup(&tampered, &base.join("r2"), None).is_err());

        let info = system_info(&conn, &vault, &data_dir).unwrap();
        assert_eq!(info.vault_files, 1);
        assert!(!info.ai_enabled);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn encrypted_backup_uses_the_configured_keyring() {
        let (conn, vault, base) = setup("ceb");
        let data_dir = base.join("data");
        seed_depot(&conn);
        vault.put("docx/ab/cdef.docx", b"doc-bytes", None).unwrap();

        let mut keyring = Keyring::new();
        keyring
            .setup_with_iterations(&conn, "correct horse", 1000)
            .unwrap();

        let zip_dest = base.join("out").join("backup.zip");
        let zip_error = backup(&conn, &keyring, &vault, &data_dir, &zip_dest, true, "local")
            .unwrap_err()
            .to_string();
        assert!(zip_error.contains("لا تُنشأ نسخة ZIP غير مشفّرة"));
        assert!(!zip_dest.exists());

        let dest = base.join("backup.ceb");
        let out = backup(&conn, &keyring, &vault, &data_dir, &dest, false, "local").unwrap();
        assert!(out.encrypted);
        assert!(out.warning.is_none());
        assert!(dest.is_file());

        assert!(restore_backup(&dest, &base.join("r-none"), None).is_err());
        assert!(restore_backup(&dest, &base.join("r-wrong"), Some("wrong")).is_err());
        let restored = restore_backup(&dest, &base.join("r-ok"), Some("correct horse")).unwrap();
        assert_eq!(
            restored.header.get("format"),
            Some(&JsonValue::String("ce-backup-2".to_string()))
        );
        assert_eq!(restored.header.get("wrapped_dek"), None);
        assert_eq!(restored.schema_version, "8");
        assert!(base.join("r-ok").join("engine.db").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn configured_but_locked_keyring_refuses_backup() {
        let (conn, vault, base) = setup("configured-locked");
        let mut configured = Keyring::new();
        configured
            .setup_with_iterations(&conn, "عبارة مرور الاختبار", 1000)
            .unwrap();
        configured.lock();

        let data_dir = base.join("data");
        let dest = base.join("out").join("plain.zip");
        let error = backup(&conn, &configured, &vault, &data_dir, &dest, false, "local")
            .unwrap_err()
            .to_string();

        assert!(error.contains("الخزنة مقفلة"), "unexpected: {error}");
        assert!(
            !dest.exists(),
            "a backup must not be written while the keyring is locked"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
