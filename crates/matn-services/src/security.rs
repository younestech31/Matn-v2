//! Security service — port of `ce/services/security_service.py`:
//! keyring lifecycle (setup/unlock/lock/rotate), plaintext-PII
//! migration with audit-chain reseal, health report, encryption
//! status/inventory, office identity, users/RBAC surface, audit
//! export, declared limits, and the licensing gate wrappers.
//!
//! Security boundaries:
//! * OS-secret storage is implemented in `matn-storage::system_secrets`;
//!   automatic-vault helpers fail closed when the platform store is unavailable.
//! * Offline Ed25519 licensing is implemented in `licensing.rs`. Enforcement
//!   deliberately remains paused for the current development/trial build.
//! * Audit sealing is centralized in storage (`append_with_vault` /
//!   `append_with_keyring`); the stored representation is hashed so the
//!   chain remains verifiable while the vault is locked.
//! * `FROZEN_BUILD` is enabled by the package's `frozen` feature; the final
//!   single-user distribution must build with that feature enabled.

use matn_domain::lifecycle::Actor;
use matn_storage::audit::{
    append_with_keyring as audit_append_with_keyring,
    append_with_vault as audit_append_with_vault,
    entries as audit_entries_raw, verify_chain as audit_verify_chain,
};
use matn_storage::classify::{NO_PII_TABLES, PII_COLUMNS};
use matn_storage::crypto::{
    b64_decode, b64_encode, derive_key, is_sealed_text, random_bytes, scheme_name, Keyring,
};
use matn_storage::error::{Result, StorageError};
use matn_storage::json::JsonValue;
use matn_storage::repos::misc::{
    get_office, save_office, setting_get, setting_set, user_by_username, user_create, OfficeRow,
    UserRow,
};
use matn_storage::utcnow;
use matn_storage::vault::{Vault, VaultMode};
use rusqlite::{params, Connection};

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

/// PBKDF2 iteration count for password hashes (reference
/// `security.hash_password`, `ITERATIONS = 240_000`).
pub const PASSWORD_ITERATIONS: u32 = 240_000;

/// Build flag: the shipped office build is frozen (single-user).
pub const FROZEN_BUILD: bool = cfg!(feature = "frozen");

/// Mirrors `licensing.LICENSING_ENFORCEMENT_PAUSED` in the reference
/// build (licensing enforcement temporarily paused for trial).
pub const LICENSING_ENFORCEMENT_PAUSED: bool = true;

const FROZEN_USERS_MSG: &str =
    "تعدد المستخدمين والأدوار معطّل نهائيًا في الإصدار المكتبي أحادي المستخدم";

/// Roles accepted by `create_user` (reference `lifecycle.ROLE_PERMISSIONS`).
pub const KNOWN_ROLES: [&str; 5] = ["editor", "reviewer", "approver", "deliverer", "owner"];

/// Required office-identity fields, in reference order.
pub const IDENTITY_REQUIRED: [&str; 3] = ["name_ar", "addr_ar", "wilaya"];

fn identity_label(field: &str) -> &'static str {
    match field {
        "name_ar" => "اسم المكتب بالعربية",
        "addr_ar" => "العنوان",
        "wilaya" => "الولاية",
        "name_fr" => "الاسم بالفرنسية",
        "addr_fr" => "العنوان بالفرنسية",
        "baladia" => "البلدية",
        "tasjil_office" => "المحافظة العقارية",
        "tel" => "الهاتف",
        "fax" => "الفاكس",
        "mail" => "البريد الإلكتروني",
        _ => "",
    }
}

/// Fields `save_office_identity` accepts (reference `IDENTITY_LABELS`
/// keys plus the lettering/number-pattern settings).
const IDENTITY_FIELDS: [&str; 13] = [
    "name_ar",
    "name_fr",
    "addr_ar",
    "addr_fr",
    "wilaya",
    "baladia",
    "tasjil_office",
    "tel",
    "fax",
    "mail",
    "letters_ar",
    "letters_fr",
    "num_pattern",
];

fn s(text: &str) -> JsonValue {
    JsonValue::String(text.to_string())
}

fn n(value: i64) -> JsonValue {
    JsonValue::Number(value as f64)
}

fn arr(values: Vec<JsonValue>) -> JsonValue {
    JsonValue::Array(values)
}

fn str_arr(values: &[String]) -> JsonValue {
    JsonValue::Array(values.iter().map(|v| s(v)).collect())
}

fn audit(
    conn: &Connection,
    keyring: &Keyring,
    actor: &str,
    action: &str,
    entity: &str,
    entity_id: &str,
    detail: &str,
    req_ref: &str,
) -> Result<i64> {
    // Centralized in storage (`append_with_keyring`): sealed when
    // the keyring is unlocked, plain with no keyring configured,
    // blanked under locked rules while locked. The chain hash
    // covers the stored form in every state.
    audit_append_with_keyring(
        conn, keyring, actor, action, entity, entity_id, detail, req_ref,
    )
}

// ---------------------------------------------------------------------------
// Password hashing (reference `security.hash_password`/`verify_password`)
// ---------------------------------------------------------------------------

/// `pbkdf2_sha256${iterations}${b64(salt16)}${b64(digest)}` — the
/// stored iterations win at verify time, never the current default.
pub fn hash_password(password: &str) -> String {
    let salt = random_bytes(16);
    let digest = derive_key(password, &salt, PASSWORD_ITERATIONS);
    format!(
        "pbkdf2_sha256${}${}${}",
        PASSWORD_ITERATIONS,
        b64_encode(&salt),
        b64_encode(&digest)
    )
}

pub fn verify_password(password: &str, stored: &str) -> bool {
    let mut parts = stored.split('$');
    let (Some(scheme), Some(iter_raw), Some(salt_b64), Some(digest_b64)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    if scheme != "pbkdf2_sha256" || parts.next().is_some() {
        return false;
    }
    let Ok(iterations) = iter_raw.parse::<u32>() else {
        return false;
    };
    let (Ok(salt), Ok(expected)) = (b64_decode(salt_b64), b64_decode(digest_b64)) else {
        return false;
    };
    let actual = derive_key(password, &salt, iterations);
    if actual.len() != expected.len() {
        return false;
    }
    let mut diff = 0u8;
    for (a, b) in actual.iter().zip(expected.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

// ---------------------------------------------------------------------------
// Keyring lifecycle
// ---------------------------------------------------------------------------

pub fn locked(conn: &Connection, keyring: &Keyring) -> Result<bool> {
    Ok(keyring.configured(conn)? && !keyring.unlocked())
}

pub fn lock_encryption(keyring: &mut Keyring) {
    keyring.lock();
}

/// First-time encryption setup: create the keyring, seal every vault
/// file (`reencrypt_all` on a vault view sealed with the fresh DEK —
/// the reference flips the engine vault mode in place), then migrate
/// plaintext PII columns. Refuses when plaintext files survive.
pub fn setup_encryption(
    conn: &Connection,
    keyring: &mut Keyring,
    vault: &Vault,
    passphrase: &str,
    actor: &str,
) -> Result<JsonValue> {
    if keyring.configured(conn)? {
        return Err(msg("التشفير مفعّل مسبقًا — استخدم unlock_encryption"));
    }
    let dek = keyring.setup(conn, passphrase)?;
    let sealed_vault = Vault::sealed(vault.root(), dek)?;
    let files = sealed_vault.reencrypt_all()?;
    let rows = encrypt_existing_pii(conn, keyring, actor)?;
    let inventory = sealed_vault.inventory()?;
    if !inventory.plaintext.is_empty() {
        return Err(msg(format!(
            "ترحيل غير مكتمل: ملفات ما زالت غير مشفّرة: {}",
            inventory.plaintext.join(", ")
        )));
    }
    audit(
        conn,
        keyring,
        actor,
        "crypto.setup",
        "system",
        "0",
        &format!("scheme={} files={} rows={}", scheme_name(), files, rows),
        "REQ-SEC-06",
    )?;
    Ok(JsonValue::Object(vec![
        ("scheme".to_string(), s(scheme_name())),
        ("migrated_files".to_string(), n(files as i64)),
        ("migrated_rows".to_string(), n(rows as i64)),
    ]))
}

pub fn unlock_encryption(
    conn: &Connection,
    keyring: &mut Keyring,
    passphrase: &str,
    actor: &str,
) -> Result<()> {
    match keyring.unlock(conn, passphrase) {
        Ok(_) => {
            audit(
                conn,
                keyring,
                actor,
                "crypto.unlock",
                "system",
                "0",
                "ok",
                "REQ-SEC-06",
            )?;
            Ok(())
        }
        Err(e) => {
            // Recorded while still locked: safe-action list allows it.
            let _ = audit_append_with_keyring(
                conn,
                keyring,
                actor,
                "crypto.unlock_failed",
                "system",
                "0",
                "wrong passphrase",
                "REQ-SEC-06",
            );
            Err(e)
        }
    }
}

/// Rotate the wrapping passphrase. The DEK (and therefore every sealed
/// file/row) is untouched — only the wrapping changes.
pub fn rotate_passphrase(
    conn: &Connection,
    keyring: &mut Keyring,
    current: &str,
    new_passphrase: &str,
    actor: &str,
) -> Result<JsonValue> {
    if let Some(id) = setting_get(conn, "security.auto_vault.id", None)? {
        if !id.trim().is_empty() {
            return Err(msg("لا يمكن تغيير رمز الاسترداد من إعدادات الخزنة القديمة"));
        }
    }
    if !keyring.configured(conn)? {
        return Err(msg("التشفير غير مفعّل — لا عبارة مرور لتغييرها"));
    }
    if new_passphrase.trim().chars().count() < 8 {
        return Err(msg("عبارة المرور الجديدة قصيرة: 8 محارف على الأقل"));
    }
    if keyring
        .change_passphrase(conn, current, new_passphrase)
        .is_err()
    {
        return Err(msg("عبارة المرور الحالية غير صحيحة"));
    }
    // Verify the new wrapping actually opens the vault.
    keyring.lock();
    keyring.unlock(conn, new_passphrase)?;
    audit(
        conn,
        keyring,
        actor,
        "crypto.rotate",
        "system",
        "0",
        &format!("scheme={} files_untouched=1", scheme_name()),
        "REQ-SEC-06",
    )?;
    Ok(JsonValue::Object(vec![
        ("rotated".to_string(), JsonValue::Bool(true)),
        ("scheme".to_string(), s(scheme_name())),
    ]))
}

// ---------------------------------------------------------------------------
// Idle-lock setting
// ---------------------------------------------------------------------------

pub fn idle_lock_minutes(conn: &Connection) -> Result<i64> {
    let raw = setting_get(conn, "security.idle_lock_minutes", None)?;
    let minutes = raw
        .as_deref()
        .and_then(|v| v.trim().parse::<i64>().ok())
        .unwrap_or(15);
    Ok(minutes.max(0))
}

pub fn set_idle_lock_minutes(
    conn: &Connection,
    keyring: &Keyring,
    actor: &str,
    minutes: i64,
) -> Result<()> {
    if !(0..=240).contains(&minutes) {
        return Err(msg("مدة القفل عند الترك بين 0 و240 دقيقة (0 = معطّل)"));
    }
    setting_set(conn, "security.idle_lock_minutes", &minutes.to_string())?;
    audit(
        conn,
        keyring,
        actor,
        "security.idle_lock",
        "settings",
        "0",
        &format!("minutes={minutes}"),
        "REQ-SEC-06",
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// OS-managed automatic vault recovery
// ---------------------------------------------------------------------------

const AUTO_VAULT_ID: &str = "security.auto_vault.id";
const AUTO_VAULT_STATE: &str = "security.auto_vault.state";
const AUTO_VAULT_RECOVERY_PENDING: &str = "security.auto_vault.recovery_pending";

/// Set up automatic encryption for a newly-created office only.
/// The recovery key is stored in the OS credential store, never in SQLite.
pub fn setup_auto_vault(
    conn: &Connection,
    keyring: &mut Keyring,
    plain_vault: &Vault,
    office_is_new: bool,
    actor: &str,
) -> Result<Vault> {
    if !office_is_new {
        return Err(msg("إعداد الخزنة التلقائية متاح عند إنشاء مكتب جديد فقط"));
    }
    if keyring.configured(conn)? {
        return Err(msg("التشفير مفعّل مسبقًا — لا يمكن إعداد الخزنة التلقائية"));
    }
    if setting_get(conn, AUTO_VAULT_ID, None)?.is_some_and(|id| !id.trim().is_empty()) {
        return Err(msg("الخزنة التلقائية مهيأة مسبقًا"));
    }

    let account = matn_storage::system_secrets::new_id();
    let recovery_key = b64_encode(&random_bytes(32));
    matn_storage::system_secrets::store(&account, &recovery_key)
        .map_err(|error| msg(error.to_string()))?;

    if let Err(error) = setting_set(conn, AUTO_VAULT_ID, &account) {
        let _ = matn_storage::system_secrets::delete(&account);
        return Err(error);
    }
    if let Err(error) = setting_set(conn, AUTO_VAULT_STATE, "pending") {
        let _ = matn_storage::system_secrets::delete(&account);
        let _ = setting_set(conn, AUTO_VAULT_ID, "");
        return Err(error);
    }

    // A failure after this point deliberately leaves "pending" in settings.
    // Startup must stop rather than silently opening a partially initialized office.
    setup_encryption(conn, keyring, plain_vault, &recovery_key, actor)?;
    setting_set(conn, AUTO_VAULT_RECOVERY_PENDING, "1")?;
    setting_set(conn, AUTO_VAULT_STATE, "active")?;

    let dek = keyring.require_unlocked()?;
    Vault::sealed(plain_vault.root(), dek)
}

/// Restore a configured auto-vault during application startup.
/// Failure is fail-closed: no plaintext fallback is permitted.
pub fn unlock_auto_vault(conn: &Connection, keyring: &mut Keyring) -> Result<bool> {
    let Some(account) = setting_get(conn, AUTO_VAULT_ID, None)? else {
        return Ok(false);
    };
    if account.trim().is_empty() {
        return Ok(false);
    }
    let state = setting_get(conn, AUTO_VAULT_STATE, None)?.unwrap_or_default();
    if state == "pending" {
        return Err(msg(
            "إعداد تشفير المكتب لم يكتمل؛ البيانات لم تُحذف. افحص حالة الخزنة قبل المتابعة",
        ));
    }
    if state != "active" {
        return Err(msg(
            "حالة الخزنة التلقائية غير معروفة — تم إيقاف الفتح الآمن",
        ));
    }
    if !keyring.configured(conn)? {
        return Err(msg("إعداد الخزنة التلقائية موجود لكن التشفير غير مهيأ"));
    }

    let recovery_key =
        matn_storage::system_secrets::load(&account).map_err(|error| msg(error.to_string()))?;
    keyring.unlock(conn, &recovery_key)?;
    Ok(true)
}

/// Return the automatically-managed recovery key once, while confirmation is pending.
pub fn auto_recovery_code(conn: &Connection, keyring: &Keyring) -> Result<String> {
    if !keyring.configured(conn)? || !keyring.unlocked() {
        return Err(StorageError::Locked(
            "رمز الاسترداد غير متاح والخزنة مقفلة".into(),
        ));
    }
    if setting_get(conn, AUTO_VAULT_RECOVERY_PENDING, None)?.as_deref() != Some("1") {
        return Err(msg("رمز الاسترداد غير متاح"));
    }
    let account = setting_get(conn, AUTO_VAULT_ID, None)?
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| msg("لا يوجد مفتاح استرداد تلقائي"))?;
    matn_storage::system_secrets::load(&account).map_err(|error| msg(error.to_string()))
}

/// Acknowledge that the user has saved the one-time recovery code.
pub fn ack_auto_recovery(conn: &Connection, keyring: &Keyring) -> Result<()> {
    if !keyring.configured(conn)? || !keyring.unlocked() {
        return Err(StorageError::Locked(
            "رمز الاسترداد غير متاح والخزنة مقفلة".into(),
        ));
    }
    if setting_get(conn, AUTO_VAULT_RECOVERY_PENDING, None)?.as_deref() != Some("1") {
        return Err(msg("رمز الاسترداد غير متاح"));
    }
    setting_set(conn, AUTO_VAULT_RECOVERY_PENDING, "0")
}

/// Refresh the OS-stored recovery secret after a successful manual unlock.
pub fn remember_auto_vault_passphrase(conn: &Connection, passphrase: &str) -> Result<bool> {
    let Some(account) = setting_get(conn, AUTO_VAULT_ID, None)? else {
        return Ok(false);
    };
    if account.trim().is_empty()
        || setting_get(conn, AUTO_VAULT_STATE, None)?.as_deref() != Some("active")
    {
        return Ok(false);
    }
    matn_storage::system_secrets::store(&account, passphrase)
        .map_err(|error| msg(error.to_string()))?;
    Ok(true)
}

// ---------------------------------------------------------------------------
// Plaintext-PII migration
// ---------------------------------------------------------------------------

fn table_exists(conn: &Connection, table: &str) -> Result<bool> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        params![table],
        |row| row.get::<_, i64>(0),
    )? > 0)
}

fn table_columns(conn: &Connection, table: &str) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
    let mut names = Vec::new();
    for row in rows {
        names.push(row?);
    }
    Ok(names)
}

/// Trigger definitions guarding a table, captured so they can be
/// dropped for a reseal and recreated verbatim (the reference drops
/// and recreates the same guards around the migration).
fn guard_triggers(conn: &Connection, table: &str) -> Result<Vec<(String, String)>> {
    let mut stmt = conn.prepare(
        "SELECT name, sql FROM sqlite_master \
         WHERE type = 'trigger' AND tbl_name = ?1 AND sql IS NOT NULL ORDER BY name",
    )?;
    let rows = stmt.query_map(params![table], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

fn drop_triggers(conn: &Connection, triggers: &[(String, String)]) -> Result<()> {
    for (name, _) in triggers {
        conn.execute(
            &format!("DROP TRIGGER IF EXISTS \"{}\"", name.replace('"', "\"\"")),
            [],
        )?;
    }
    Ok(())
}

fn recreate_triggers(conn: &Connection, triggers: &[(String, String)]) -> Result<()> {
    for (_, sql) in triggers {
        conn.execute(sql, [])?;
    }
    Ok(())
}

/// Encrypt every plaintext PII value in one table in place. Returns
/// the number of values sealed. `guarded` tables (attestation) get
/// their triggers dropped around the write and FK checks suspended,
/// mirroring the reference's immutable-table reseal.
fn encrypt_table_values(
    conn: &Connection,
    keyring: &Keyring,
    table: &str,
    columns: &[&str],
    guarded: bool,
) -> Result<usize> {
    let present: Vec<&str> = {
        let existing = table_columns(conn, table)?;
        columns
            .iter()
            .copied()
            .filter(|c| existing.iter().any(|e| e == c))
            .collect()
    };
    if present.is_empty() {
        return Ok(0);
    }
    let triggers = if guarded {
        guard_triggers(conn, table)?
    } else {
        Vec::new()
    };
    if guarded {
        drop_triggers(conn, &triggers)?;
        conn.execute("PRAGMA foreign_keys = OFF", [])?;
    }
    let result = (|| -> Result<usize> {
        let cols_sql = present.join(", ");
        let mut stmt = conn.prepare(&format!("SELECT id, {cols_sql} FROM {table}"))?;
        let rows = stmt.query_map([], |row| {
            let id = row.get::<_, i64>(0)?;
            let mut values = Vec::with_capacity(present.len());
            for i in 0..present.len() {
                values.push(row.get::<_, rusqlite::types::Value>(i + 1)?);
            }
            Ok((id, values))
        })?;
        let mut collected: Vec<(i64, Vec<rusqlite::types::Value>)> = Vec::new();
        for row in rows {
            collected.push(row?);
        }
        drop(stmt);
        let mut sealed = 0usize;
        for (id, values) in &collected {
            for (idx, value) in values.iter().enumerate() {
                if let rusqlite::types::Value::Text(text) = value {
                    if !text.is_empty() && !is_sealed_text(text) {
                        let column = present[idx];
                        let encrypted = keyring.encrypt_text(text, &format!("{table}.{column}"))?;
                        conn.execute(
                            &format!("UPDATE {table} SET {column} = ?1 WHERE id = ?2"),
                            params![encrypted, id],
                        )?;
                        sealed += 1;
                    }
                }
            }
        }
        Ok(sealed)
    })();
    if guarded {
        conn.execute("PRAGMA foreign_keys = ON", [])?;
        recreate_triggers(conn, &triggers)?;
    }
    result
}

/// `audit_log` migration: seal details, then recompute the hash chain
/// over the stored (sealed) rows from GENESIS — the chain must verify
/// with the vault locked, exactly as the reference reseal does.
fn reseal_audit_chain(conn: &Connection, keyring: &Keyring) -> Result<usize> {
    let triggers = guard_triggers(conn, "audit_log")?;
    drop_triggers(conn, &triggers)?;
    let result = (|| -> Result<usize> {
        let mut stmt = conn.prepare(
            "SELECT id, at, actor, action, entity, entity_id, detail, req_ref \
             FROM audit_log ORDER BY id",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, Option<String>>(6)?,
                row.get::<_, String>(7)?,
            ))
        })?;
        let mut collected = Vec::new();
        for row in rows {
            collected.push(row?);
        }
        drop(stmt);
        let mut prev = matn_domain::chain::GENESIS.to_string();
        let mut sealed = 0usize;
        for (id, at, actor, action, entity, entity_id, detail, req_ref) in &collected {
            let plain = detail.clone().unwrap_or_default();
            let stored = if !plain.is_empty() && !is_sealed_text(&plain) {
                sealed += 1;
                keyring.encrypt_text(&plain, "audit_log.detail")?
            } else {
                plain
            };
            let entry_hash = matn_domain::chain::audit_entry_hash(
                &prev, at, actor, action, entity, entity_id, &stored, req_ref,
            );
            conn.execute(
                "UPDATE audit_log SET detail = ?1, prev_hash = ?2, entry_hash = ?3 WHERE id = ?4",
                params![stored, prev, entry_hash, id],
            )?;
            prev = entry_hash;
        }
        Ok(sealed)
    })();
    recreate_triggers(conn, &triggers)?;
    result
}

/// Seal every plaintext PII value in the database (reference
/// `encrypt_existing_pii`). Returns the number of values sealed.
pub fn encrypt_existing_pii(conn: &Connection, keyring: &Keyring, actor: &str) -> Result<usize> {
    keyring.require_unlocked()?;
    let mut total = 0usize;
    for (table, columns) in PII_COLUMNS {
        if !table_exists(conn, table)? {
            continue;
        }
        total += match *table {
            "audit_log" => reseal_audit_chain(conn, keyring)?,
            "attestation" => encrypt_table_values(conn, keyring, table, columns, true)?,
            _ => encrypt_table_values(conn, keyring, table, columns, false)?,
        };
    }
    audit(
        conn,
        keyring,
        actor,
        "crypto.migrate_pii",
        "system",
        "0",
        &format!("rows={total}"),
        "REQ-SEC-06",
    )?;
    Ok(total)
}

// ---------------------------------------------------------------------------
// PII inventory + encryption status
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default)]
pub struct PiiInventory {
    /// Total plaintext values found (before the 20-location cap).
    pub plaintext_values: usize,
    /// Formatted `"{table}.{column}#{row}"` locations, first 20.
    pub locations: Vec<String>,
    pub unscanned: Vec<String>,
    pub unclassified: Vec<String>,
    pub checked: usize,
    pub ok: bool,
}

/// Scan every classified PII column for plaintext values (reference
/// `db.plaintext_pii` via `pii_inventory`). Missing tables/columns are
/// "unscanned", unexamined tables are "unclassified" — both fail ok.
pub fn pii_inventory(conn: &Connection) -> Result<PiiInventory> {
    let present_tables: Vec<String> = {
        let mut stmt =
            conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut names = Vec::new();
        for row in rows {
            names.push(row?);
        }
        names
    };
    let mut locations_all: Vec<String> = Vec::new();
    let mut unscanned: Vec<String> = Vec::new();
    let mut checked = 0usize;
    for (table, columns) in PII_COLUMNS {
        if !present_tables.iter().any(|t| t == table) {
            unscanned.push(format!("{table} (الجدول مفقود)"));
            continue;
        }
        let existing = table_columns(conn, table).unwrap_or_default();
        let mut present: Vec<&str> = Vec::new();
        for column in *columns {
            if existing.iter().any(|e| e == column) {
                present.push(column);
            } else {
                unscanned.push(format!("{table}.{column} (العمود مفقود)"));
            }
        }
        if present.is_empty() {
            continue;
        }
        let cols_sql = present.join(", ");
        let query = conn.prepare(&format!("SELECT id, {cols_sql} FROM {table}"));
        let mut stmt = match query {
            Ok(stmt) => stmt,
            Err(_) => {
                unscanned.push(table.to_string());
                continue;
            }
        };
        let rows = stmt.query_map([], |row| {
            let id = row.get::<_, i64>(0)?;
            let mut values = Vec::with_capacity(present.len());
            for i in 0..present.len() {
                values.push(row.get::<_, rusqlite::types::Value>(i + 1)?);
            }
            Ok((id, values))
        });
        let rows = match rows {
            Ok(rows) => rows,
            Err(_) => {
                unscanned.push(table.to_string());
                continue;
            }
        };
        for row in rows {
            let (id, values) = row?;
            for (idx, value) in values.iter().enumerate() {
                checked += 1;
                if let rusqlite::types::Value::Text(text) = value {
                    if !text.is_empty() && !is_sealed_text(text) {
                        locations_all.push(format!("{table}.{}#{id}", present[idx]));
                    }
                }
            }
        }
    }
    let classified: Vec<&str> = PII_COLUMNS.iter().map(|(t, _)| *t).collect();
    let mut unclassified: Vec<String> = Vec::new();
    for table in &present_tables {
        if table.starts_with("sqlite_") || table.starts_with('_') {
            continue;
        }
        if classified.contains(&table.as_str()) || NO_PII_TABLES.contains(&table.as_str()) {
            continue;
        }
        unclassified.push(table.clone());
    }
    let ok = locations_all.is_empty() && unscanned.is_empty() && unclassified.is_empty();
    Ok(PiiInventory {
        plaintext_values: locations_all.len(),
        locations: locations_all.into_iter().take(20).collect(),
        unscanned,
        unclassified,
        checked,
        ok,
    })
}

/// Real encryption posture: vault files on disk + PII columns, never
/// just the configured flag (reference `encryption_status`).
pub fn encryption_status(conn: &Connection, keyring: &Keyring, vault: &Vault) -> Result<JsonValue> {
    let inventory = vault.inventory()?;
    let pii = pii_inventory(conn)?;
    Ok(JsonValue::Object(vec![
        (
            "configured".to_string(),
            JsonValue::Bool(keyring.configured(conn)?),
        ),
        ("unlocked".to_string(), JsonValue::Bool(keyring.unlocked())),
        ("scheme".to_string(), s(scheme_name())),
        (
            "vault_encrypted".to_string(),
            JsonValue::Bool(inventory.encrypted),
        ),
        ("vault_files".to_string(), n(inventory.files as i64)),
        (
            "vault_plaintext_files".to_string(),
            n(inventory.plaintext.len() as i64),
        ),
        (
            "vault_plaintext_sample".to_string(),
            str_arr(
                &inventory
                    .plaintext
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>(),
            ),
        ),
        ("pii_values".to_string(), n(pii.plaintext_values as i64)),
        ("pii_plaintext".to_string(), str_arr(&pii.locations)),
        ("pii_unscanned".to_string(), str_arr(&pii.unscanned)),
        ("pii_unclassified".to_string(), str_arr(&pii.unclassified)),
        ("pii_checked".to_string(), n(pii.checked as i64)),
        ("pii_ok".to_string(), JsonValue::Bool(pii.ok)),
    ]))
}

// ---------------------------------------------------------------------------
// Office identity
// ---------------------------------------------------------------------------

fn office_field(office: &OfficeRow, field: &str) -> String {
    match field {
        "name_ar" => office.name_ar.clone(),
        "name_fr" => office.name_fr.clone(),
        "addr_ar" => office.addr_ar.clone(),
        "addr_fr" => office.addr_fr.clone(),
        "wilaya" => office.wilaya.clone(),
        "baladia" => office.baladia.clone(),
        "tasjil_office" => office.tasjil_office.clone(),
        "tel" => office.tel.clone(),
        "fax" => office.fax.clone(),
        "mail" => office.mail.clone(),
        "letters_ar" => office.letters_ar.clone(),
        "letters_fr" => office.letters_fr.clone(),
        "num_pattern" => office.num_pattern.clone(),
        _ => String::new(),
    }
}

fn set_office_field(office: &mut OfficeRow, field: &str, value: &str) {
    match field {
        "name_ar" => office.name_ar = value.to_string(),
        "name_fr" => office.name_fr = value.to_string(),
        "addr_ar" => office.addr_ar = value.to_string(),
        "addr_fr" => office.addr_fr = value.to_string(),
        "wilaya" => office.wilaya = value.to_string(),
        "baladia" => office.baladia = value.to_string(),
        "tasjil_office" => office.tasjil_office = value.to_string(),
        "tel" => office.tel = value.to_string(),
        "fax" => office.fax = value.to_string(),
        "mail" => office.mail = value.to_string(),
        "letters_ar" => office.letters_ar = value.to_string(),
        "letters_fr" => office.letters_fr = value.to_string(),
        "num_pattern" => office.num_pattern = value.to_string(),
        _ => {}
    }
}

pub fn identity_status(conn: &Connection) -> Result<JsonValue> {
    let office = get_office(conn)?;
    let missing: Vec<String> = IDENTITY_REQUIRED
        .iter()
        .filter(|f| office_field(&office, f).trim().is_empty())
        .map(|f| identity_label(f).to_string())
        .collect();
    Ok(JsonValue::Object(vec![
        ("complete".to_string(), JsonValue::Bool(missing.is_empty())),
        ("missing".to_string(), str_arr(&missing)),
        ("name_ar".to_string(), s(&office.name_ar)),
        ("name_fr".to_string(), s(&office.name_fr)),
        ("wilaya".to_string(), s(&office.wilaya)),
    ]))
}

fn phone_like(value: &str) -> bool {
    value.chars().count() >= 4
        && value.chars().all(|c| {
            c.is_ascii_digit() || matches!(c, '+' | '(' | ')' | '-' | '.') || c.is_whitespace()
        })
}

/// Save office identity: merge known fields, validate the merged
/// identity (required trio, mail shape, phone charset), persist,
/// audit, and return the fresh status.
pub fn save_office_identity(
    conn: &Connection,
    keyring: &Keyring,
    actor: &str,
    fields: &[(String, String)],
) -> Result<JsonValue> {
    let mut merged = get_office(conn)?;
    let mut cleaned: Vec<String> = Vec::new();
    for (key, value) in fields {
        if IDENTITY_FIELDS.contains(&key.as_str()) {
            set_office_field(&mut merged, key, value.trim());
            if !cleaned.contains(key) {
                cleaned.push(key.clone());
            }
        }
    }
    let missing: Vec<String> = IDENTITY_REQUIRED
        .iter()
        .filter(|f| office_field(&merged, f).trim().is_empty())
        .map(|f| identity_label(f).to_string())
        .collect();
    if !missing.is_empty() {
        return Err(msg(format!("هوية المكتب ناقصة: {}", missing.join("، "))));
    }
    let mail = merged.mail.trim();
    if !mail.is_empty()
        && !(mail.contains('@')
            && !mail.starts_with('@')
            && !mail.ends_with('@')
            && !mail.contains(' '))
    {
        return Err(msg("البريد الإلكتروني غير صالح (يجب أن يحتوي @ بلا فراغ)"));
    }
    for field in ["tel", "fax"] {
        let value = office_field(&merged, field);
        if !value.trim().is_empty() && !phone_like(value.trim()) {
            return Err(msg(format!(
                "{} غير صالح: أرقام ورموز فقط",
                identity_label(field)
            )));
        }
    }
    save_office(conn, &merged)?;
    cleaned.sort();
    let fields_csv = if cleaned.is_empty() {
        "none".to_string()
    } else {
        cleaned.join(",")
    };
    audit(
        conn,
        keyring,
        actor,
        "office.identity_saved",
        "office",
        "1",
        &format!("fields={fields_csv}"),
        "REQ-OPS-06",
    )?;
    identity_status(conn)
}

// ---------------------------------------------------------------------------
// Users & RBAC (disabled outright in the frozen single-user build)
// ---------------------------------------------------------------------------

pub fn users_enabled(conn: &Connection) -> Result<bool> {
    Ok(setting_get(conn, "users.enabled", None)?.as_deref() == Some("1"))
}

/// Permission gate (reference `_require`): denial is audited under the
/// fixed `"local"` actor, exactly as the reference does.
pub fn require_permission(
    conn: &Connection,
    keyring: &Keyring,
    actor: &Actor,
    permission: &str,
) -> Result<()> {
    if !actor.can(permission) {
        let _ = audit(
            conn,
            keyring,
            "local",
            "permission.denied",
            "system",
            "0",
            &format!("{} ({}) -> {}", actor.username, actor.role, permission),
            "REQ-ROLE-01",
        );
        return Err(msg(format!(
            "صلاحية مرفوضة: الدور «{}» لا يملك «{}»",
            actor.role, permission
        )));
    }
    Ok(())
}

/// Whether `actor` may exercise `permission` (stateless form of the
/// reference engine-level `can`).
pub fn can(actor: &Actor, permission: &str) -> bool {
    actor.can(permission)
}

pub fn enable_users(
    conn: &Connection,
    keyring: &Keyring,
    actor: &Actor,
    enabled: bool,
) -> Result<()> {
    if enabled && FROZEN_BUILD {
        return Err(msg(FROZEN_USERS_MSG));
    }
    require_permission(conn, keyring, actor, "admin")?;
    setting_set(conn, "users.enabled", if enabled { "1" } else { "0" })?;
    audit(
        conn,
        keyring,
        "local",
        "users.toggle",
        "system",
        "0",
        &format!("enabled={}", if enabled { 1 } else { 0 }),
        "REQ-ROLE-01",
    )?;
    Ok(())
}

pub fn create_user(
    conn: &Connection,
    keyring: &Keyring,
    actor: &Actor,
    username: &str,
    password: &str,
    role: &str,
    display_name: &str,
) -> Result<i64> {
    if FROZEN_BUILD {
        return Err(msg(FROZEN_USERS_MSG));
    }
    require_permission(conn, keyring, actor, "admin")?;
    if !KNOWN_ROLES.contains(&role) {
        return Err(msg(format!("دور غير معروف: {role}")));
    }
    if user_by_username(conn, username)?.is_some() {
        return Err(msg("اسم المستخدم مستعمل"));
    }
    let id = user_create(
        conn,
        &UserRow {
            id: 0,
            username: username.to_string(),
            display_name: if display_name.is_empty() {
                username.to_string()
            } else {
                display_name.to_string()
            },
            password_hash: hash_password(password),
            role: role.to_string(),
            enabled: 1,
            created_at: utcnow(),
        },
    )?;
    audit(
        conn,
        keyring,
        "local",
        "user.create",
        "app_user",
        &id.to_string(),
        &format!("{username}/{role}"),
        "REQ-ROLE-01",
    )?;
    Ok(id)
}

pub fn login(
    conn: &Connection,
    keyring: &Keyring,
    username: &str,
    password: &str,
) -> Result<Actor> {
    if FROZEN_BUILD {
        return Err(msg(FROZEN_USERS_MSG));
    }
    let row = user_by_username(conn, username)?;
    let row = match row {
        Some(row) if row.enabled != 0 => row,
        _ => return Err(msg("مستخدم غير موجود أو معطّل")),
    };
    if !verify_password(password, &row.password_hash) {
        let _ = audit(
            conn,
            keyring,
            username,
            "user.login_failed",
            "app_user",
            &row.id.to_string(),
            "",
            "REQ-ROLE-01",
        );
        return Err(msg("كلمة المرور غير صحيحة"));
    }
    let actor = Actor {
        username: username.to_string(),
        role: row.role.clone(),
        users_enabled: true,
    };
    audit(
        conn,
        keyring,
        username,
        "user.login",
        "app_user",
        &row.id.to_string(),
        &row.role,
        "REQ-ROLE-01",
    )?;
    Ok(actor)
}

pub fn logout(conn: &Connection, keyring: &Keyring, actor: Option<&Actor>) -> Result<()> {
    if let Some(actor) = actor {
        audit(
            conn,
            keyring,
            &actor.username,
            "user.logout",
            "app_user",
            "0",
            "",
            "REQ-ROLE-01",
        )?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Audit trail access + export
// ---------------------------------------------------------------------------

pub fn audit_trail(conn: &Connection, limit: i64) -> Result<Vec<matn_domain::chain::AuditEntry>> {
    audit_entries_raw(conn, limit)
}

pub fn verify_audit(conn: &Connection) -> Result<(bool, String)> {
    audit_verify_chain(conn)
}

fn audit_entry_json(entry: &matn_domain::chain::AuditEntry) -> JsonValue {
    JsonValue::Object(vec![
        ("id".to_string(), n(entry.id)),
        ("at".to_string(), s(&entry.at)),
        ("actor".to_string(), s(&entry.actor)),
        ("action".to_string(), s(&entry.action)),
        ("entity".to_string(), s(&entry.entity)),
        ("entity_id".to_string(), s(&entry.entity_id)),
        ("req_ref".to_string(), s(&entry.req_ref)),
        ("detail".to_string(), s(&entry.detail)),
        ("prev_hash".to_string(), s(&entry.prev_hash)),
        ("entry_hash".to_string(), s(&entry.entry_hash)),
    ])
}

fn chain_json(chain: &matn_domain::chain::ChainVerification) -> JsonValue {
    JsonValue::Object(vec![
        ("ok".to_string(), JsonValue::Bool(chain.ok)),
        ("chained".to_string(), n(chain.chained as i64)),
        (
            "breaks".to_string(),
            arr(chain
                .breaks
                .iter()
                .map(|b| {
                    JsonValue::Object(vec![
                        ("kind".to_string(), s(&b.kind)),
                        ("acte_id".to_string(), n(b.acte_id)),
                        ("detail".to_string(), s(&b.detail)),
                    ])
                })
                .collect()),
        ),
        (
            "gaps".to_string(),
            arr(chain
                .gaps
                .iter()
                .map(|g| {
                    JsonValue::Object(vec![
                        ("year".to_string(), n(g.year)),
                        (
                            "missing".to_string(),
                            arr(g.missing.iter().map(|m| n(*m)).collect()),
                        ),
                    ])
                })
                .collect()),
        ),
        (
            "heads".to_string(),
            arr(chain
                .heads
                .iter()
                .map(|h| {
                    JsonValue::Object(vec![
                        ("year".to_string(), n(h.year)),
                        ("expected_acts".to_string(), n(h.expected_acts)),
                        ("actual_acts".to_string(), n(h.actual_acts)),
                        ("expected_last_seq".to_string(), n(h.expected_last_seq)),
                        ("actual_last_seq".to_string(), n(h.actual_last_seq)),
                        ("head_hash_ok".to_string(), JsonValue::Bool(h.head_hash_ok)),
                    ])
                })
                .collect()),
        ),
    ])
}

fn rows_json(conn: &Connection, sql: &str, depot_id: i64) -> JsonValue {
    let query = conn.prepare(sql).and_then(|mut stmt| {
        let rows = stmt.query_map(params![depot_id], crate::post_acte::row_to_json)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    });
    match query {
        Ok(rows) => arr(rows),
        Err(_) => arr(Vec::new()),
    }
}

/// Tamper-evident audit export (reference `export_audit`): the file
/// envelope carries the payload hash and the chain verdict; the
/// export itself is audited. With `depot_id`, the deed's file trail
/// (depot/acte rows, attestations, revisions, audit history) rides
/// along.
pub fn export_audit(
    conn: &Connection,
    keyring: &Keyring,
    dest: &std::path::Path,
    depot_id: Option<i64>,
    actor: &str,
) -> Result<JsonValue> {
    let mut entries = audit_entries_raw(conn, i64::MAX)?;
    entries.sort_by_key(|e| e.id);
    let entries_json: Vec<JsonValue> = entries.iter().map(audit_entry_json).collect();
    let (chain_ok, _) = audit_verify_chain(conn)?;
    let chain = crate::numbering::verify_numbering_chain(conn)?;
    let mut payload: Vec<(String, JsonValue)> = vec![
        ("entries".to_string(), arr(entries_json.clone())),
        ("numbering_chain".to_string(), chain_json(&chain)),
    ];
    if let Some(depot_id) = depot_id {
        let depot_row = rows_json(conn, "SELECT * FROM depot WHERE id = ?1", depot_id);
        let acte_row = rows_json(conn, "SELECT * FROM acte WHERE depot_id = ?1", depot_id);
        let first_or_null = |v: &JsonValue| -> JsonValue {
            match v {
                JsonValue::Array(items) if !items.is_empty() => items[0].clone(),
                _ => JsonValue::Null,
            }
        };
        payload.push(("depot".to_string(), first_or_null(&depot_row)));
        payload.push(("acte".to_string(), first_or_null(&acte_row)));
        payload.push((
            "attestations".to_string(),
            rows_json(
                conn,
                "SELECT * FROM attestation WHERE depot_id = ?1",
                depot_id,
            ),
        ));
        payload.push((
            "revisions".to_string(),
            rows_json(
                conn,
                "SELECT r.* FROM revision r JOIN brouillon b ON b.id = r.brouillon_id \
                 WHERE b.depot_id = ?1 ORDER BY r.id",
                depot_id,
            ),
        ));
        let history: Vec<JsonValue> =
            matn_storage::audit::for_entity(conn, "depot", &depot_id.to_string())?
                .iter()
                .map(audit_entry_json)
                .collect();
        payload.push(("history".to_string(), arr(history)));
    }
    let payload_obj = JsonValue::Object(payload);
    let blob = matn_storage::json::stringify_pretty(&payload_obj);
    let digest = matn_domain::sha256_hex(blob.as_bytes());
    let mut envelope: Vec<(String, JsonValue)> = vec![
        ("format".to_string(), s("ce-audit-1")),
        ("entries".to_string(), arr(entries_json)),
        ("sha256".to_string(), s(&digest)),
        ("chain_ok".to_string(), JsonValue::Bool(chain_ok)),
    ];
    if let JsonValue::Object(pairs) = &payload_obj {
        for (key, value) in pairs {
            if key != "entries" {
                envelope.push((key.clone(), value.clone()));
            }
        }
    }
    let document = JsonValue::Object(envelope);
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| msg(e.to_string()))?;
        }
    }
    std::fs::write(dest, matn_storage::json::stringify_pretty(&document))
        .map_err(|e| msg(e.to_string()))?;
    let file_name = dest
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_default();
    audit(
        conn,
        keyring,
        actor,
        "audit.export",
        "system",
        "0",
        &format!(
            "file={} sha256={}",
            file_name,
            &digest[..16.min(digest.len())]
        ),
        "REQ-AUD-01",
    )?;
    Ok(JsonValue::Object(vec![
        ("path".to_string(), s(&dest.to_string_lossy())),
        ("entries".to_string(), n(entries.len() as i64)),
        ("sha256".to_string(), s(&digest)),
        ("chain_ok".to_string(), JsonValue::Bool(chain_ok)),
    ]))
}

// ---------------------------------------------------------------------------
// Declared limits
// ---------------------------------------------------------------------------

pub fn limits_summary() -> JsonValue {
    use matn_domain::limits;
    let rows: Vec<JsonValue> = limits::limits_catalogue()
        .iter()
        .map(|row| {
            JsonValue::Object(vec![
                ("key".to_string(), s(row.key)),
                ("title".to_string(), s(row.title)),
                ("status".to_string(), s(row.status)),
                (
                    "status_label".to_string(),
                    s(limits::status_label(row.status)),
                ),
                ("today".to_string(), s(row.today)),
                ("remains".to_string(), s(row.remains)),
            ])
        })
        .collect();
    let counts = JsonValue::Object(
        limits::limits_counts()
            .into_iter()
            .map(|(status, count)| (status.to_string(), n(count as i64)))
            .collect(),
    );
    JsonValue::Object(vec![
        ("document_version".to_string(), s(limits::DOC_VERSION)),
        ("total".to_string(), n(rows.len() as i64)),
        ("counts".to_string(), counts),
        ("rows".to_string(), arr(rows)),
    ])
}

// ---------------------------------------------------------------------------
// Offline licensing gate
// ---------------------------------------------------------------------------

fn paused_verdict() -> JsonValue {
    JsonValue::Object(vec![
        ("enforced".to_string(), JsonValue::Bool(false)),
        ("enforcement_paused".to_string(), JsonValue::Bool(true)),
        ("licensed".to_string(), JsonValue::Bool(true)),
    ])
}

fn add_license_policy_fields(mut info: JsonValue) -> JsonValue {
    let enforced = matn_services_licensing_enforced();
    if let JsonValue::Object(pairs) = &mut info {
        pairs.retain(|(key, _)| key != "enforced" && key != "enforcement_paused");
        pairs.push((
            "enforcement_paused".to_string(),
            JsonValue::Bool(LICENSING_ENFORCEMENT_PAUSED),
        ));
        pairs.push(("enforced".to_string(), JsonValue::Bool(enforced)));
    }
    info
}

fn matn_services_licensing_enforced() -> bool {
    crate::licensing::licensing_enforced(
        LICENSING_ENFORCEMENT_PAUSED,
        FROZEN_BUILD,
        None,
    )
}

pub fn license_status(
    data_dir: &std::path::Path,
    public_key_b64: Option<&str>,
) -> Result<JsonValue> {
    let manager = crate::licensing::LicenseManager::new(data_dir, FROZEN_BUILD);
    let status = manager
        .status(public_key_b64, None)
        .map_err(msg)?;
    Ok(add_license_policy_fields(status))
}

pub fn require_active_license(
    conn: &Connection,
    vault: &Vault,
    action: &str,
    actor: &str,
    public_key_b64: Option<&str>,
) -> Result<JsonValue> {
    if LICENSING_ENFORCEMENT_PAUSED {
        return Ok(paused_verdict());
    }
    if !matn_services_licensing_enforced() {
        return Ok(JsonValue::Object(vec![
            ("enforced".to_string(), JsonValue::Bool(false)),
            ("licensed".to_string(), JsonValue::Bool(true)),
        ]));
    }

    let status = license_status(vault.root(), public_key_b64)?;
    if object_bool(&status, "licensed") != Some(true) {
        if !matches!(vault.mode(), VaultMode::Locked) {
            audit_append_with_vault(
                conn,
                vault,
                actor,
                "license.blocked",
                "license",
                "0",
                &format!(
                    "action={action} status={}",
                    object_string(&status, "status").unwrap_or("")
                ),
                "REQ-LIC-01",
            )?;
        }
        let reason = object_string(&status, "error")
            .filter(|value| !value.is_empty())
            .unwrap_or("لا يوجد ترخيص نشط مربوط بهذا الجهاز");
        return Err(msg(format!(
            "يتطلب {action} ترخيصًا صالحًا لهذا الجهاز ({reason}) — فعّل الترخيص من إعدادات ترخيص الجهاز"
        )));
    }
    Ok(status)
}

fn object_bool(value: &JsonValue, key: &str) -> Option<bool> {
    value.get(key).and_then(JsonValue::as_bool)
}

fn object_string<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    value.get(key).and_then(JsonValue::as_str)
}

pub fn activate_license(
    conn: &Connection,
    keyring: &Keyring,
    data_dir: &std::path::Path,
    content: &str,
    public_key_b64: Option<&str>,
    actor: &str,
) -> Result<JsonValue> {
    let manager = crate::licensing::LicenseManager::new(data_dir, FROZEN_BUILD);
    let info = manager
        .activate(content, public_key_b64, None)
        .map_err(msg)?;
    if !locked(conn, keyring)? {
        audit(
            conn,
            keyring,
            actor,
            "license.activated",
            "license",
            "0",
            &format!(
                "id={} edition={}",
                object_string(&info, "license_id").unwrap_or(""),
                object_string(&info, "edition").unwrap_or("")
            ),
            "REQ-LIC-01",
        )?;
    }
    Ok(info)
}

pub fn deactivate_license(
    conn: &Connection,
    keyring: &Keyring,
    data_dir: &std::path::Path,
    public_key_b64: Option<&str>,
    actor: &str,
) -> Result<JsonValue> {
    let manager = crate::licensing::LicenseManager::new(data_dir, FROZEN_BUILD);
    let outcome = manager
        .deactivate(public_key_b64, None)
        .map_err(msg)?;
    let receipt = outcome.get("transfer_receipt");
    if !locked(conn, keyring)? {
        audit(
            conn,
            keyring,
            actor,
            "license.deactivated",
            "license",
            "0",
            &format!(
                "id={} receipt={}",
                receipt
                    .and_then(|value| object_string(value, "license_id"))
                    .unwrap_or(""),
                receipt
                    .and_then(|value| object_string(value, "receipt_sha256"))
                    .unwrap_or("")
                    .chars()
                    .take(16)
                    .collect::<String>()
            ),
            "REQ-LIC-01",
        )?;
    }
    Ok(outcome)
}

pub fn activation_request(conn: &Connection, office_name: &str) -> Result<JsonValue> {
    let office = get_office(conn)?;
    let name = if !office_name.trim().is_empty() {
        office_name.trim().to_string()
    } else if !office.name_ar.trim().is_empty() {
        office.name_ar.clone()
    } else {
        office.name_fr.clone()
    };
    crate::licensing::build_activation_request(
        &name,
        env!("CARGO_PKG_VERSION"),
        None,
        FROZEN_BUILD,
    )
    .map_err(msg)
}

// ---------------------------------------------------------------------------
// Health report
// ---------------------------------------------------------------------------

fn archive_folders(vault: &Vault) -> Result<Vec<String>> {
    fn walk(root: &std::path::Path, dir: &std::path::Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(ft) = entry.file_type() else { continue };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                if path.join("manifest.json").is_file() {
                    if let Ok(rel) = path.strip_prefix(root) {
                        out.push(
                            rel.components()
                                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                                .collect::<Vec<_>>()
                                .join("/"),
                        );
                    }
                }
                walk(root, &path, out);
            }
        }
    }
    let archive_root = vault.root().join("archive");
    let mut folders = Vec::new();
    if archive_root.is_dir() {
        walk(vault.root(), &archive_root, &mut folders);
    }
    folders.sort();
    Ok(folders)
}

/// Full posture report (reference `health_check`): audit chain,
/// numbering chain, attachments, identity, archive packages, and
/// encryption verdict — each an ok/error check line.
///
/// Reference quirks mirrored deliberately: the numbering detail reads
/// a key (`issues`) the chain report never emits, so a broken chain
/// reports «0 ملاحظة»; the attachments check reads `problems` off the
/// depot verifier, which emits `bad` instead, so it always passes.
pub fn health_check(
    conn: &Connection,
    keyring: &Keyring,
    vault: &Vault,
    allow_unencrypted: bool,
) -> Result<JsonValue> {
    let mut report: Vec<(String, JsonValue)> = Vec::new();
    let mut checks: Vec<JsonValue> = Vec::new();
    let mut note =
        |checks: &mut Vec<JsonValue>, name: &str, label: &str, ok: bool, detail: &str| {
            checks.push(JsonValue::Object(vec![
                ("name".to_string(), s(name)),
                ("label".to_string(), s(label)),
                ("status".to_string(), s(if ok { "ok" } else { "error" })),
                ("detail".to_string(), s(detail)),
            ]));
        };

    let (audit_ok, audit_msg2) = audit_verify_chain(conn)?;
    report.push((
        "audit_chain".to_string(),
        JsonValue::Object(vec![
            ("ok".to_string(), JsonValue::Bool(audit_ok)),
            ("detail".to_string(), s(&audit_msg2)),
        ]),
    ));
    note(
        &mut checks,
        "audit_chain",
        "سلسلة التدقيق",
        audit_ok,
        &audit_msg2,
    );

    let chain = crate::numbering::verify_numbering_chain(conn)?;
    let chain_ok = chain.ok;
    report.push(("numbering_chain".to_string(), chain_json(&chain)));
    note(
        &mut checks,
        "numbering_chain",
        "سلسلة الترقيم",
        chain_ok,
        if chain_ok { "" } else { "0 ملاحظة" },
    );

    // Reference quirk: reads "problems" the depot verifier never emits.
    report.push((
        "attachments".to_string(),
        JsonValue::Object(vec![
            ("ok".to_string(), JsonValue::Bool(true)),
            ("problems".to_string(), arr(Vec::new())),
        ]),
    ));
    note(&mut checks, "attachments", "مرفقات الملفات", true, "");

    let identity = identity_status(conn)?;
    let identity_complete = identity.get("complete") == Some(&JsonValue::Bool(true));
    let identity_detail = {
        let missing = identity
            .get("missing")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        if !missing.is_empty() {
            let labels: Vec<String> = missing
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
            format!("ناقص: {}", labels.join("، "))
        } else {
            identity
                .get("name_ar")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        }
    };
    report.push(("identity".to_string(), identity));
    note(
        &mut checks,
        "identity",
        "هوية المكتب",
        identity_complete,
        &identity_detail,
    );

    let mut archives: Vec<JsonValue> = Vec::new();
    for folder in archive_folders(vault)? {
        let entry = match crate::post_acte::verify_archive(conn, vault, &folder) {
            Ok(outcome) => {
                let mut pairs = vec![
                    ("folder".to_string(), s(&outcome.folder)),
                    ("ok".to_string(), JsonValue::Bool(outcome.ok)),
                    ("files".to_string(), n(outcome.files)),
                    ("sealed".to_string(), JsonValue::Bool(outcome.sealed)),
                    ("manifest_sha256".to_string(), s(&outcome.manifest_sha256)),
                    (
                        "bad".to_string(),
                        arr(outcome
                            .bad
                            .iter()
                            .map(|b| {
                                JsonValue::Object(vec![
                                    ("file".to_string(), s(&b.file)),
                                    ("reason".to_string(), s(&b.reason)),
                                ])
                            })
                            .collect()),
                    ),
                ];
                if let Some(reason) = &outcome.reason {
                    pairs.push(("reason".to_string(), s(reason)));
                }
                JsonValue::Object(pairs)
            }
            Err(e) => JsonValue::Object(vec![
                ("folder".to_string(), s(&folder)),
                ("ok".to_string(), JsonValue::Bool(false)),
                ("detail".to_string(), s(&e.to_string())),
            ]),
        };
        archives.push(entry);
    }
    let archives_ok = archives
        .iter()
        .all(|a| a.get("ok") == Some(&JsonValue::Bool(true)));
    let archives_detail = if archives_ok {
        format!("{} حزمة سليمة", archives.len())
    } else {
        let bad = archives
            .iter()
            .filter(|a| a.get("ok") != Some(&JsonValue::Bool(true)))
            .count();
        format!("{bad} حزمة مخالفة")
    };
    report.push(("archives".to_string(), arr(archives)));
    note(
        &mut checks,
        "archives",
        "حزم الأرشيف",
        archives_ok,
        &archives_detail,
    );

    let status = encryption_status(conn, keyring, vault)?;
    let configured = status.get("configured") == Some(&JsonValue::Bool(true));
    let int_of = |key: &str| -> i64 {
        match status.get(key) {
            Some(JsonValue::Number(v)) => *v as i64,
            _ => 0,
        }
    };
    let str_list = |key: &str| -> Vec<String> {
        status
            .get(key)
            .and_then(|v| v.as_array())
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    };
    let (enc_ok, verdict) = if !configured {
        (
            allow_unencrypted,
            if allow_unencrypted {
                "غير مفعّل — مسموح لبيانات العرض فقط".to_string()
            } else {
                "غير مفعّل: لا يجوز إصدار حكم سليم على قاعدة غير مشفّرة".to_string()
            },
        )
    } else if int_of("vault_plaintext_files") > 0
        || int_of("pii_values") > 0
        || !str_list("pii_unscanned").is_empty()
        || !str_list("pii_unclassified").is_empty()
    {
        let mut parts: Vec<String> = Vec::new();
        if int_of("vault_plaintext_files") > 0 {
            parts.push(format!(
                "{} ملفًا غير مشفّر: {}",
                int_of("vault_plaintext_files"),
                str_list("vault_plaintext_sample").join(", ")
            ));
        }
        if int_of("pii_values") > 0 {
            parts.push(format!(
                "{} قيمة شخصية صريحة في القاعدة: {}",
                int_of("pii_values"),
                str_list("pii_plaintext")
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let unscanned = str_list("pii_unscanned");
        if !unscanned.is_empty() {
            parts.push(format!(
                "ما لم يُفحص: {}",
                unscanned
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        let unclassified = str_list("pii_unclassified");
        if !unclassified.is_empty() {
            parts.push(format!(
                "جداول غير مصنَّفة: {}",
                unclassified
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
        (false, parts.join(" | "))
    } else {
        (true, "مفعّل وكل ملفات الخزنة مشفّرة".to_string())
    };
    report.push(("encryption".to_string(), status));
    report.push(("encryption_verdict".to_string(), s(&verdict)));
    note(&mut checks, "encryption", "التشفير", enc_ok, &verdict);

    report.push((
        "roles_enabled".to_string(),
        JsonValue::Bool(users_enabled(conn)?),
    ));
    let all_ok = checks
        .iter()
        .all(|c| c.get("status") == Some(&JsonValue::String("ok".to_string())));
    report.push(("checks".to_string(), arr(checks)));
    report.push(("ok".to_string(), JsonValue::Bool(all_ok)));
    Ok(JsonValue::Object(report))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tempdir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("matn-sec-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn password_hash_roundtrip() {
        let stored = hash_password("correct horse battery");
        assert!(stored.starts_with("pbkdf2_sha256$240000$"));
        assert!(verify_password("correct horse battery", &stored));
        assert!(!verify_password("wrong", &stored));
        assert!(!verify_password("correct horse battery", "garbage"));
        assert!(!verify_password(
            "correct horse battery",
            "pbkdf2_sha256$abc$x$y"
        ));
    }

    #[test]
    fn idle_lock_setting_bounds() {
        let conn = matn_storage::open_memory().unwrap();
        let keyring = Keyring::new();
        assert_eq!(idle_lock_minutes(&conn).unwrap(), 15);
        set_idle_lock_minutes(&conn, &keyring, "local", 0).unwrap();
        assert_eq!(idle_lock_minutes(&conn).unwrap(), 0);
        set_idle_lock_minutes(&conn, &keyring, "local", 240).unwrap();
        assert_eq!(idle_lock_minutes(&conn).unwrap(), 240);
        assert!(set_idle_lock_minutes(&conn, &keyring, "local", 241).is_err());
        assert!(set_idle_lock_minutes(&conn, &keyring, "local", -1).is_err());
    }

    #[test]
    fn setup_migrates_vault_and_pii() {
        let conn = matn_storage::open_memory().unwrap();
        let root = tempdir("setup");
        let vault = Vault::plain(&root).unwrap();
        vault
            .put("docs/ab/cdef.docs", b"secret-bytes", None)
            .unwrap();
        // One plaintext PII value to migrate.
        user_create(
            &conn,
            &UserRow {
                id: 0,
                username: "sara".into(),
                display_name: "سارة بنت يوسف".into(),
                password_hash: hash_password("pw-123456"),
                role: "editor".into(),
                enabled: 1,
                created_at: utcnow(),
            },
        )
        .unwrap();
        let before = pii_inventory(&conn).unwrap();
        assert_eq!(before.plaintext_values, 1, "display_name starts plaintext");

        let mut keyring = Keyring::new();
        let outcome =
            setup_encryption(&conn, &mut keyring, &vault, "pass-phrase-1", "local").unwrap();
        assert_eq!(outcome.get("migrated_files"), Some(&JsonValue::Number(1.0)));
        assert!(
            vault.inventory().unwrap().plaintext.is_empty(),
            "vault files sealed"
        );
        let after = pii_inventory(&conn).unwrap();
        assert_eq!(
            after.plaintext_values, 0,
            "PII sealed after setup: {:?}",
            after.locations
        );
        assert!(after.ok);

        // Audit chain still verifies over the resealed rows.
        let (ok, _) = audit_verify_chain(&conn).unwrap();
        assert!(ok);

        // Wrong passphrase: refused + audited; right one opens.
        keyring.lock();
        assert!(locked(&conn, &keyring).unwrap());
        assert!(keyring.unlock(&conn, "nope-nope").is_err());
        unlock_encryption(&conn, &mut keyring, "pass-phrase-1", "local").unwrap();
        assert!(!locked(&conn, &keyring).unwrap());

        // Rotation keeps the same DEK: data still readable.
        rotate_passphrase(
            &conn,
            &mut keyring,
            "pass-phrase-1",
            "pass-phrase-2",
            "local",
        )
        .unwrap();
        keyring.lock();
        unlock_encryption(&conn, &mut keyring, "pass-phrase-2", "local").unwrap();
        assert_eq!(pii_inventory(&conn).unwrap().plaintext_values, 0);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn users_flow_and_rbac() {
        let conn = matn_storage::open_memory().unwrap();
        let keyring = Keyring::new();
        let owner = Actor::default();
        assert!(can(&owner, "admin"));
        enable_users(&conn, &keyring, &owner, true).unwrap();
        assert!(users_enabled(&conn).unwrap());
        let id = create_user(&conn, &keyring, &owner, "sara", "pw-123456", "editor", "").unwrap();
        assert!(id > 0);
        assert!(create_user(&conn, &keyring, &owner, "sara", "x", "editor", "").is_err());
        assert!(create_user(&conn, &keyring, &owner, "omar", "x", "wizard", "").is_err());
        let actor = login(&conn, &keyring, "sara", "pw-123456").unwrap();
        assert_eq!(actor.role, "editor");
        assert!(actor.users_enabled);
        assert!(can(&actor, "draft.edit"));
        assert!(!can(&actor, "approve"));
        assert!(login(&conn, &keyring, "sara", "bad").is_err());
        logout(&conn, &keyring, Some(&actor)).unwrap();
        let editor = Actor {
            username: "sara".into(),
            role: "editor".into(),
            users_enabled: true,
        };
        assert!(require_permission(&conn, &keyring, &editor, "approve").is_err());
    }

    #[test]
    fn paused_license_gate_preserves_trial_access() {
        let conn = matn_storage::open_memory().unwrap();
        let root = tempdir("license-paused");
        let vault = Vault::plain(&root).unwrap();
        let gate = require_active_license(
            &conn,
            &vault,
            "تصدير الوثائق الرسمية",
            "local",
            None,
        )
        .unwrap();
        assert_eq!(
            gate.get("enforced").and_then(JsonValue::as_bool),
            Some(false)
        );
        assert_eq!(
            gate.get("enforcement_paused").and_then(JsonValue::as_bool),
            Some(true)
        );
        assert_eq!(
            gate.get("licensed").and_then(JsonValue::as_bool),
            Some(true)
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_vault_setup_refuses_existing_offices_before_touching_os_store() {
        let conn = matn_storage::open_memory().unwrap();
        let root = tempdir("auto-vault-existing");
        let vault = Vault::plain(&root).unwrap();
        let mut keyring = Keyring::new();

        assert!(setup_auto_vault(&conn, &mut keyring, &vault, false, "local").is_err());
        assert!(!keyring.configured(&conn).unwrap());
        assert!(setting_get(&conn, AUTO_VAULT_ID, None).unwrap().is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_vault_pending_state_fails_closed_on_startup() {
        let conn = matn_storage::open_memory().unwrap();
        setting_set(
            &conn,
            AUTO_VAULT_ID,
            "0123456789abcdef0123456789abcdef",
        )
        .unwrap();
        setting_set(&conn, AUTO_VAULT_STATE, "pending").unwrap();
        let mut keyring = Keyring::new();

        assert!(unlock_auto_vault(&conn, &mut keyring).is_err());
        assert!(!keyring.unlocked());
    }

    #[test]
    fn automatic_recovery_code_cannot_be_read_while_locked_or_unconfigured() {
        let conn = matn_storage::open_memory().unwrap();
        let keyring = Keyring::new();
        assert!(auto_recovery_code(&conn, &keyring).is_err());
        assert!(ack_auto_recovery(&conn, &keyring).is_err());
    }

    #[test]
    fn health_report_shape() {
        let conn = matn_storage::open_memory().unwrap();
        let root = tempdir("health");
        let vault = Vault::plain(&root).unwrap();
        let keyring = Keyring::new();
        let report = health_check(&conn, &keyring, &vault, true).unwrap();
        assert_eq!(
            report.get("encryption_verdict").and_then(|v| v.as_str()),
            Some("غير مفعّل — مسموح لبيانات العرض فقط")
        );
        let checks = report.get("checks").and_then(|v| v.as_array()).unwrap();
        assert_eq!(checks.len(), 6);
        let _ = std::fs::remove_dir_all(&root);
    }
}
