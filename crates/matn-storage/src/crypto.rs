//! Encryption at rest — port of `crypto.py`.
//!
//! Format (byte-compatible with the reference):
//! * sealed blob: `CE1 | scheme(0x01) | nonce(12) | ct+tag` — AES-256-GCM
//!   (`aes-gcm` crate); the legacy HMAC-CTR fallback scheme `0x02` is
//!   *decryptable* here but never produced (no silent downgrade).
//! * text cells: base64 of the sealed blob; empty string stays empty.
//! * keyring: passphrase → PBKDF2-HMAC-SHA256 (stored iterations, default
//!   600k) → KEK wraps a random DEK (AAD `dek`) in `settings`; a check
//!   seal (`ok`) verifies the DEK.
//! * backup container: `CEB1 | u32BE header_len | header JSON | sealed
//!   inner zip (AAD \`backup\`)` — v2 header carries salt+wrapped DEK so
//!   the container opens with the passphrase alone; v1 opens with the
//!   local keyring DEK.
//!
//! Column classification lives in `crate::classify`.

use crate::classify::should_seal;
use crate::error::{Result, StorageError};
use crate::json::{self, JsonValue};
use rusqlite::Connection;

pub const MAGIC: &[u8; 3] = b"CE1";
pub const MAGIC_BACKUP: &[u8; 4] = b"CEB1";
pub const KEY_LEN: usize = 32;
pub const NONCE_LEN: usize = 12;
const FALLBACK_TAG_LEN: usize = 32;
pub const KDF_ITERATIONS_DEFAULT: u32 = 600_000;

pub const SETTINGS_WRAPPED: &str = "crypto.wrapped_dek";
pub const SETTINGS_SALT: &str = "crypto.kdf_salt";
pub const SETTINGS_KDF: &str = "crypto.kdf";
pub const SETTINGS_ENABLED: &str = "crypto.enabled";
pub const SETTINGS_CHECK: &str = "crypto.check";

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

pub fn scheme_name() -> &'static str {
    "AES-256-GCM"
}

// ---------------------------------------------------------------------------
// HMAC-SHA256 / PBKDF2 (over matn-domain's SHA-256)
// ---------------------------------------------------------------------------

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        let hashed = matn_domain::sha256::sha256(key);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner: Vec<u8> = Vec::with_capacity(64 + data.len());
    inner.extend(key_block.iter().map(|b| b ^ 0x36));
    inner.extend_from_slice(data);
    let inner_hash = matn_domain::sha256::sha256(&inner);
    let mut outer: Vec<u8> = Vec::with_capacity(64 + 32);
    outer.extend(key_block.iter().map(|b| b ^ 0x5c));
    outer.extend_from_slice(&inner_hash);
    matn_domain::sha256::sha256(&outer)
}

/// PBKDF2-HMAC-SHA256 (reference `_derive`).
pub fn pbkdf2_hmac_sha256(
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    out_len: usize,
) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::with_capacity(out_len);
    let mut block_index: u32 = 1;
    while out.len() < out_len {
        let mut first: Vec<u8> = Vec::with_capacity(salt.len() + 4);
        first.extend_from_slice(salt);
        first.extend_from_slice(&block_index.to_be_bytes());
        let mut u = hmac_sha256(password, &first);
        let mut t = u;
        for _ in 1..iterations {
            u = hmac_sha256(password, &u);
            for i in 0..32 {
                t[i] ^= u[i];
            }
        }
        out.extend_from_slice(&t);
        block_index += 1;
    }
    out.truncate(out_len);
    out
}

/// PBKDF2-HMAC-SHA256 derivation (32-byte output) — shared by the
/// keyring and password hashing so both stretch identically.
pub fn derive_key(passphrase: &str, salt: &[u8], iterations: u32) -> Vec<u8> {
    derive(passphrase, salt, iterations)
}

fn derive(passphrase: &str, salt: &[u8], iterations: u32) -> Vec<u8> {
    pbkdf2_hmac_sha256(passphrase.as_bytes(), salt, iterations, KEY_LEN)
}

/// Legacy fallback keystream (scheme 0x02): HMAC-SHA256 counter mode.
/// Decrypt-only today; kept so old blobs still open.
fn xor_stream(key: &[u8], nonce: &[u8], data: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; data.len()];
    let mut offset = 0usize;
    let mut counter: u64 = 0;
    while offset < data.len() {
        let mut msg: Vec<u8> = Vec::with_capacity(nonce.len() + 8);
        msg.extend_from_slice(nonce);
        msg.extend_from_slice(&counter.to_be_bytes());
        let ks = hmac_sha256(key, &msg);
        let take = (data.len() - offset).min(32);
        for i in 0..take {
            out[offset + i] = data[offset + i] ^ ks[i];
        }
        offset += take;
        counter += 1;
    }
    out
}

/// Random bytes from the OS RNG (password salts, one-off secrets).
pub fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    fill_random(&mut buf);
    buf
}

fn fill_random(buf: &mut [u8]) {
    use rand::RngCore;
    rand::rngs::OsRng.fill_bytes(buf);
}

// ---------------------------------------------------------------------------
// Base64 (standard alphabet, padded) — cells and settings storage
// ---------------------------------------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4);
    for chunk in data.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn b64_value(byte: u8) -> Result<u32> {
    match byte {
        b'A'..=b'Z' => Ok((byte - b'A') as u32),
        b'a'..=b'z' => Ok((byte - b'a' + 26) as u32),
        b'0'..=b'9' => Ok((byte - b'0' + 52) as u32),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => Err(msg("ترميز base64 غير سليم")),
    }
}

pub fn b64_decode(text: &str) -> Result<Vec<u8>> {
    let bytes = text.as_bytes();
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    if bytes.len() % 4 != 0 {
        return Err(msg("ترميز base64 غير سليم"));
    }
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().filter(|&&c| c == b'=').count();
        if pad > 2 {
            return Err(msg("ترميز base64 غير سليم"));
        }
        let mut vals = [0u32; 4];
        for (i, &c) in chunk.iter().enumerate() {
            if c != b'=' {
                vals[i] = b64_value(c)?;
            }
        }
        let n = (vals[0] << 18) | (vals[1] << 12) | (vals[2] << 6) | vals[3];
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Sealing
// ---------------------------------------------------------------------------

pub fn is_sealed(blob: &[u8]) -> bool {
    blob.len() >= 3 && &blob[..3] == MAGIC
}

/// Whether a text cell value is already sealed (prevents double-sealing
/// during migrations). Requires valid base64 first, like the reference.
pub fn is_sealed_text(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    match b64_decode(value) {
        Ok(raw) => is_sealed(&raw),
        Err(_) => false,
    }
}

fn cipher(dek: &[u8]) -> Result<aes_gcm::Aes256Gcm> {
    use aes_gcm::KeyInit;
    Ok(aes_gcm::Aes256Gcm::new_from_slice(dek).map_err(|_| msg("مفتاح بيانات غير سليم الطول"))?)
}

/// Seal with a caller nonce (tests/determinism); normal code uses `seal`.
pub fn seal_with_nonce(dek: &[u8], nonce: &[u8], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::aead::{Aead, Payload};
    use aes_gcm::Nonce;
    if nonce.len() != NONCE_LEN {
        return Err(msg("طول النونس غير سليم"));
    }
    let cipher = cipher(dek)?;
    let ct = cipher
        .encrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| msg("فشل التشفير"))?;
    let mut out: Vec<u8> = Vec::with_capacity(4 + NONCE_LEN + ct.len());
    out.extend_from_slice(MAGIC);
    out.push(0x01);
    out.extend_from_slice(nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn seal(dek: &[u8], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    let mut nonce = [0u8; NONCE_LEN];
    fill_random(&mut nonce);
    seal_with_nonce(dek, &nonce, plaintext, aad)
}

const INTEGRITY_MSG: &str = "فشل التحقق من سلامة النص المشفّر (تلاعب أو مفتاح خطأ)";

pub fn open_sealed(dek: &[u8], blob: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
    use aes_gcm::aead::{Aead, Payload};
    use aes_gcm::Nonce;
    if !is_sealed(blob) {
        return Err(msg("ليست حاوية مشفّرة معروفة"));
    }
    let scheme = blob[3];
    if blob.len() < 4 + NONCE_LEN {
        return Err(msg(INTEGRITY_MSG));
    }
    let nonce = &blob[4..4 + NONCE_LEN];
    let body = &blob[4 + NONCE_LEN..];
    match scheme {
        0x01 => {
            let cipher = cipher(dek)?;
            cipher
                .decrypt(Nonce::from_slice(nonce), Payload { msg: body, aad })
                .map_err(|_| msg(INTEGRITY_MSG))
        }
        0x02 => {
            if body.len() < FALLBACK_TAG_LEN {
                return Err(msg(INTEGRITY_MSG));
            }
            let (ct, tag) = body.split_at(body.len() - FALLBACK_TAG_LEN);
            let mac_key = hmac_sha256(dek, b"mac-key");
            let mut mac_data: Vec<u8> = Vec::with_capacity(NONCE_LEN + aad.len() + ct.len());
            mac_data.extend_from_slice(nonce);
            mac_data.extend_from_slice(aad);
            mac_data.extend_from_slice(ct);
            let expected = hmac_sha256(&mac_key, &mac_data);
            let mut diff: u8 = 0;
            for i in 0..FALLBACK_TAG_LEN {
                diff |= tag[i] ^ expected[i];
            }
            if diff != 0 {
                return Err(msg(INTEGRITY_MSG));
            }
            Ok(xor_stream(dek, nonce, ct))
        }
        _ => Err(msg("إصدار تشفير غير معروف")),
    }
}

// ---------------------------------------------------------------------------
// Cell sealing (classified columns)
// ---------------------------------------------------------------------------

/// Seal a classified cell value (`"{table}.{column}"` AAD). Unclassified
/// or empty values pass through unchanged (reference `encrypt_row`).
pub fn seal_cell(dek: &[u8], table: &str, column: &str, value: &str) -> Result<String> {
    if !should_seal(table, column, value) {
        return Ok(value.to_string());
    }
    let blob = seal(
        dek,
        value.as_bytes(),
        crate::classify::aad_for(table, column).as_bytes(),
    )?;
    Ok(b64_encode(&blob))
}

/// Open a classified cell. Non-sealed values (legacy plain rows) pass
/// through unchanged (reference `decrypt_text`).
pub fn open_cell(dek: &[u8], table: &str, column: &str, value: &str) -> Result<String> {
    if value.is_empty() || crate::classify::sealed_columns(table).is_empty() {
        return Ok(value.to_string());
    }
    let raw = match b64_decode(value) {
        Ok(r) => r,
        Err(_) => return Ok(value.to_string()),
    };
    if !is_sealed(&raw) {
        return Ok(value.to_string());
    }
    let aad = crate::classify::aad_for(table, column);
    let plain = open_sealed(dek, &raw, aad.as_bytes())?;
    String::from_utf8(plain).map_err(|_| msg(INTEGRITY_MSG))
}

// ---------------------------------------------------------------------------
// Keyring (settings-backed)
// ---------------------------------------------------------------------------

pub struct Keyring {
    dek: Option<Vec<u8>>,
}

impl Keyring {
    pub fn new() -> Self {
        Keyring { dek: None }
    }

    pub fn configured(&self, conn: &Connection) -> Result<bool> {
        use crate::repos::misc::setting_get;
        let enabled = setting_get(conn, SETTINGS_ENABLED, None)?;
        let wrapped = setting_get(conn, SETTINGS_WRAPPED, None)?;
        Ok(enabled.as_deref() == Some("1") && wrapped.map(|w| !w.is_empty()).unwrap_or(false))
    }

    pub fn unlocked(&self) -> bool {
        self.dek.is_some()
    }

    pub fn require_unlocked(&self) -> Result<Vec<u8>> {
        match &self.dek {
            Some(dek) => Ok(dek.clone()),
            None => Err(StorageError::Locked(
                "الخزنة مقفلة: أدخل عبارة المرور لفتحها".into(),
            )),
        }
    }

    /// Iterations stored with the key — never the current module default,
    /// so changing the default can't lock existing vaults out.
    fn stored_iterations(&self, conn: &Connection) -> u32 {
        use crate::repos::misc::setting_get;
        if let Ok(Some(raw)) = setting_get(conn, SETTINGS_KDF, None) {
            if let Some((_, tail)) = raw.split_once('$') {
                if let Ok(n) = tail.parse::<u32>() {
                    if n >= 1000 {
                        return n;
                    }
                }
            }
        }
        KDF_ITERATIONS_DEFAULT
    }

    pub fn setup(&mut self, conn: &Connection, passphrase: &str) -> Result<Vec<u8>> {
        self.setup_with_iterations(conn, passphrase, KDF_ITERATIONS_DEFAULT)
    }

    pub fn setup_with_iterations(
        &mut self,
        conn: &Connection,
        passphrase: &str,
        iterations: u32,
    ) -> Result<Vec<u8>> {
        use crate::repos::misc::setting_set;
        if passphrase.chars().count() < 8 {
            return Err(msg("عبارة المرور يجب أن تكون 8 محارف على الأقل"));
        }
        let mut salt = [0u8; 16];
        fill_random(&mut salt);
        let mut dek = vec![0u8; KEY_LEN];
        fill_random(&mut dek);
        let kek = derive(passphrase, &salt, iterations);
        setting_set(conn, SETTINGS_SALT, &b64_encode(&salt))?;
        setting_set(conn, SETTINGS_KDF, &format!("pbkdf2_sha256${iterations}"))?;
        setting_set(
            conn,
            SETTINGS_WRAPPED,
            &b64_encode(&seal(&kek, &dek, b"dek")?),
        )?;
        setting_set(conn, SETTINGS_CHECK, &b64_encode(&seal(&dek, b"ok", b"")?))?;
        setting_set(conn, SETTINGS_ENABLED, "1")?;
        self.dek = Some(dek.clone());
        Ok(dek)
    }

    pub fn unlock(&mut self, conn: &Connection, passphrase: &str) -> Result<Vec<u8>> {
        use crate::repos::misc::setting_get;
        let wrapped_b64 = setting_get(conn, SETTINGS_WRAPPED, None)?;
        let salt_b64 = setting_get(conn, SETTINGS_SALT, None)?;
        let (wrapped_b64, salt_b64) = match (wrapped_b64, salt_b64) {
            (Some(w), Some(s)) if !w.is_empty() && !s.is_empty() => (w, s),
            _ => return Err(msg("لا يوجد مفتاح مضبوط لهذه القاعدة")),
        };
        let salt = b64_decode(&salt_b64)?;
        let kek = derive(passphrase, &salt, self.stored_iterations(conn));
        let wrapped = b64_decode(&wrapped_b64)?;
        let dek = open_sealed(&kek, &wrapped, b"dek").map_err(|_| msg("عبارة المرور غير صحيحة"))?;
        self.dek = Some(dek.clone());
        self.verify_check(conn)?;
        Ok(dek)
    }

    fn verify_check(&self, conn: &Connection) -> Result<()> {
        use crate::repos::misc::setting_get;
        if let Ok(Some(check)) = setting_get(conn, SETTINGS_CHECK, None) {
            if !check.is_empty() {
                let dek = self.require_unlocked()?;
                let raw =
                    b64_decode(&check).map_err(|_| msg("مفتاح البيانات لا يطابق التحقق المسبق"))?;
                let value = open_sealed(&dek, &raw, b"")
                    .map_err(|_| msg("مفتاح البيانات لا يطابق التحقق المسبق"))?;
                if value != b"ok" {
                    return Err(msg("مفتاح البيانات تالف"));
                }
            }
        }
        Ok(())
    }

    pub fn lock(&mut self) {
        self.dek = None;
    }

    pub fn change_passphrase(&mut self, conn: &Connection, old: &str, new: &str) -> Result<()> {
        use crate::repos::misc::setting_set;
        self.unlock(conn, old)?;
        let dek = self.require_unlocked()?;
        if new.chars().count() < 8 {
            return Err(msg("عبارة المرور الجديدة قصيرة"));
        }
        let mut salt = [0u8; 16];
        fill_random(&mut salt);
        let kek = derive(new, &salt, KDF_ITERATIONS_DEFAULT);
        setting_set(
            conn,
            SETTINGS_KDF,
            &format!("pbkdf2_sha256${KDF_ITERATIONS_DEFAULT}"),
        )?;
        setting_set(conn, SETTINGS_SALT, &b64_encode(&salt))?;
        setting_set(
            conn,
            SETTINGS_WRAPPED,
            &b64_encode(&seal(&kek, &dek, b"dek")?),
        )?;
        setting_set(conn, SETTINGS_CHECK, &b64_encode(&seal(&dek, b"ok", b"")?))?;
        Ok(())
    }

    pub fn encrypt_bytes(&self, data: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        let dek = self.require_unlocked()?;
        seal(&dek, data, aad)
    }

    /// Non-sealed input (legacy plain vault files) passes through.
    pub fn decrypt_bytes(&self, blob: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        if !is_sealed(blob) {
            return Ok(blob.to_vec());
        }
        let dek = self.require_unlocked()?;
        open_sealed(&dek, blob, aad)
    }

    pub fn encrypt_text(&self, text: &str, aad: &str) -> Result<String> {
        if text.is_empty() {
            return Ok(String::new());
        }
        Ok(b64_encode(
            &self.encrypt_bytes(text.as_bytes(), aad.as_bytes())?,
        ))
    }

    pub fn decrypt_text(&self, value: &str, aad: &str) -> Result<String> {
        if value.is_empty() {
            return Ok(String::new());
        }
        let raw = match b64_decode(value) {
            Ok(r) => r,
            Err(_) => return Ok(value.to_string()),
        };
        if !is_sealed(&raw) {
            return Ok(value.to_string());
        }
        let plain = self.decrypt_bytes(&raw, aad.as_bytes())?;
        String::from_utf8(plain).map_err(|_| msg(INTEGRITY_MSG))
    }
}

impl Default for Keyring {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Backup containers
// ---------------------------------------------------------------------------

fn header_len(blob: &[u8]) -> Result<usize> {
    if blob.len() < 8 || &blob[..4] != MAGIC_BACKUP {
        return Err(msg("حاوية نسخة احتياطية غير معروفة"));
    }
    Ok(u32::from_be_bytes([blob[4], blob[5], blob[6], blob[7]]) as usize)
}

pub fn read_backup_header(blob: &[u8]) -> Result<JsonValue> {
    let len = header_len(blob)?;
    if blob.len() < 8 + len {
        return Err(msg("حاوية نسخة احتياطية تالفة"));
    }
    let text =
        std::str::from_utf8(&blob[8..8 + len]).map_err(|_| msg("حاوية نسخة احتياطية تالفة"))?;
    json::parse(text).map_err(msg)
}

fn pack(header: JsonValue, body: Vec<u8>) -> Vec<u8> {
    let header_bytes = json::stringify(&header).into_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(8 + header_bytes.len() + body.len());
    out.extend_from_slice(MAGIC_BACKUP);
    out.extend_from_slice(&(header_bytes.len() as u32).to_be_bytes());
    out.extend_from_slice(&header_bytes);
    out.extend_from_slice(&body);
    out
}

fn metadata_pairs(metadata: &JsonValue) -> Vec<(String, JsonValue)> {
    match metadata {
        JsonValue::Object(pairs) => pairs.clone(),
        _ => Vec::new(),
    }
}

/// v2 container: passphrase-openable anywhere (unencrypted header carries
/// only salt + wrapped DEK). `wrapped_dek` is `seal(kek, dek, "dek")`.
pub fn pack_backup_container(
    dek: &[u8],
    salt: &[u8],
    wrapped_dek: &[u8],
    iterations: u32,
    inner_zip: &[u8],
    metadata: &JsonValue,
) -> Result<Vec<u8>> {
    let mut pairs: Vec<(String, JsonValue)> = vec![
        ("format".into(), JsonValue::String("ce-backup-2".into())),
        ("scheme".into(), JsonValue::String(scheme_name().into())),
        (
            "kdf".into(),
            JsonValue::String(format!("pbkdf2_sha256${iterations}")),
        ),
        ("salt".into(), JsonValue::String(b64_encode(salt))),
        (
            "wrapped_dek".into(),
            JsonValue::String(b64_encode(wrapped_dek)),
        ),
    ];
    pairs.extend(metadata_pairs(metadata));
    let body = seal(dek, inner_zip, b"backup")?;
    Ok(pack(JsonValue::Object(pairs), body))
}

/// Convenience: fresh salt + wrap from a passphrase (backup creation).
pub fn pack_backup_v2_with_passphrase(
    dek: &[u8],
    passphrase: &str,
    iterations: u32,
    inner_zip: &[u8],
    metadata: &JsonValue,
) -> Result<Vec<u8>> {
    let mut salt = [0u8; 16];
    fill_random(&mut salt);
    let kek = derive(passphrase, &salt, iterations);
    let wrapped = seal(&kek, dek, b"dek")?;
    pack_backup_container(dek, &salt, &wrapped, iterations, inner_zip, metadata)
}

pub fn unpack_backup_container(blob: &[u8], passphrase: &str) -> Result<(Vec<u8>, JsonValue)> {
    let header = read_backup_header(blob)?;
    if header.get("format").and_then(|v| v.as_str()) == Some("ce-backup-1") {
        return Err(msg("نسخة احتياطية قديمة: استخدم المفتاح المحلي لفتحها"));
    }
    let salt_b64 = header
        .get("salt")
        .and_then(|v| v.as_str())
        .ok_or_else(|| msg("حاوية نسخة احتياطية تالفة"))?;
    let kdf = header.get("kdf").and_then(|v| v.as_str()).unwrap_or("");
    let iterations: u32 = kdf
        .split('$')
        .nth(1)
        .and_then(|t| t.parse().ok())
        .unwrap_or(KDF_ITERATIONS_DEFAULT);
    let wrapped_b64 = header
        .get("wrapped_dek")
        .and_then(|v| v.as_str())
        .ok_or_else(|| msg("حاوية نسخة احتياطية تالفة"))?;
    let kek = derive(passphrase, &b64_decode(salt_b64)?, iterations);
    let dek = open_sealed(&kek, &b64_decode(wrapped_b64)?, b"dek")
        .map_err(|_| msg("عبارة المرور غير صحيحة"))?;
    let len = header_len(blob)?;
    if blob.len() < 8 + len {
        return Err(msg("حاوية نسخة احتياطية تالفة"));
    }
    let inner = open_sealed(&dek, &blob[8 + len..], b"backup")?;
    Ok((inner, header))
}

/// v1 container: opened with the local keyring DEK only.
pub fn pack_backup(keyring: &Keyring, inner_zip: &[u8], metadata: &JsonValue) -> Result<Vec<u8>> {
    let mut pairs: Vec<(String, JsonValue)> = vec![
        ("format".into(), JsonValue::String("ce-backup-1".into())),
        ("scheme".into(), JsonValue::String(scheme_name().into())),
    ];
    pairs.extend(metadata_pairs(metadata));
    let body = keyring.encrypt_bytes(inner_zip, b"backup")?;
    Ok(pack(JsonValue::Object(pairs), body))
}

pub fn unpack_backup(keyring: &Keyring, blob: &[u8]) -> Result<(Vec<u8>, JsonValue)> {
    let header = read_backup_header(blob)?;
    let len = header_len(blob)?;
    if blob.len() < 8 + len {
        return Err(msg("حاوية نسخة احتياطية تالفة"));
    }
    let inner = open_sealed(&keyring.require_unlocked()?, &blob[8 + len..], b"backup")?;
    Ok((inner, header))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::open_memory;

    fn hex_bytes(s: &str) -> Vec<u8> {
        (0..s.len() / 2)
            .map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).unwrap())
            .collect()
    }

    fn dek_range() -> Vec<u8> {
        (0..32u8).collect()
    }

    #[test]
    fn pbkdf2_golden() {
        // hashlib.pbkdf2_hmac('sha256', 'عبارة المرور'.utf8, bytes(range(16)), 1000)
        let out = pbkdf2_hmac_sha256(
            "عبارة المرور".as_bytes(),
            &(0..16u8).collect::<Vec<_>>(),
            1000,
            32,
        );
        let got: String = out.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            got,
            "8516826f54c35aa41e265c145874f9e625fe2fd9d64b78c66e72a69464db4dd4"
        );
    }

    #[test]
    fn seal_golden_and_open() {
        // Python (cryptography AESGCM, nonce = 12 * 0x01 via monkeypatched urandom).
        let dek = dek_range();
        let blob =
            seal_with_nonce(&dek, &[1u8; 12], "سلام".as_bytes(), b"brouillon.markdown").unwrap();
        let expected = hex_bytes(
            "43453101010101010101010101010101af703cb1b022b1e3ad51cf3fea995db7b260b1f728eb71d0",
        );
        assert_eq!(blob, expected);
        assert_eq!(
            open_sealed(&dek, &expected, b"brouillon.markdown").unwrap(),
            "سلام".as_bytes()
        );
        assert!(open_sealed(&dek, &expected, b"wrong.aad").is_err());
        let mut tampered = expected.clone();
        tampered[20] ^= 0xff;
        assert!(open_sealed(&dek, &tampered, b"brouillon.markdown").is_err());
    }

    #[test]
    fn fallback_scheme_decrypts() {
        // Legacy scheme 0x02 blob from crypto._xor_stream (nonce = 12 * 0x02).
        let dek = dek_range();
        let blob = hex_bytes("4345310202020202020202020202020269b98acd192ee50ccf12648c521befdb5fa48adb6c4fc0c09ce59aac0b9bbbb3b291f7d791821c606c7ed14e81c0511b68aea3d59cfc");
        assert_eq!(
            open_sealed(&dek, &blob, b"depot.party1").unwrap(),
            "أحمد بن يوسف".as_bytes()
        );
        assert!(open_sealed(&dek, &blob, b"depot.party2").is_err());
    }

    #[test]
    fn random_roundtrip_and_text_cells() {
        let dek = dek_range();
        let blob = seal(&dek, "نص سري".as_bytes(), b"audit_log.detail").unwrap();
        assert!(is_sealed(&blob));
        assert_eq!(
            open_sealed(&dek, &blob, b"audit_log.detail").unwrap(),
            "نص سري".as_bytes()
        );

        // Cell helpers respect classification (plain passthrough).
        let sealed = seal_cell(&dek, "audit_log", "detail", "أصل العقد ← فلان").unwrap();
        assert!(is_sealed_text(&sealed));
        assert_eq!(
            open_cell(&dek, "audit_log", "detail", &sealed).unwrap(),
            "أصل العقد ← فلان"
        );
        assert_eq!(
            seal_cell(&dek, "acte", "repertoire", "980/2026").unwrap(),
            "980/2026"
        );
        assert_eq!(
            open_cell(&dek, "audit_log", "detail", "نص صريح قديم").unwrap(),
            "نص صريح قديم"
        );
        assert_eq!(seal_cell(&dek, "audit_log", "detail", "").unwrap(), "");
        assert!(!is_sealed_text("980/2026"));
    }

    #[test]
    fn keyring_lifecycle() {
        let conn = open_memory().unwrap();
        let mut kr = Keyring::new();
        assert!(!kr.unlocked());
        assert!(kr.require_unlocked().is_err());
        assert!(kr.setup_with_iterations(&conn, "قصيرة", 1000).is_err());

        kr.setup_with_iterations(&conn, "عبارة المرور الصحيحة", 1000)
            .unwrap();
        assert!(kr.unlocked());
        assert!(kr.configured(&conn).unwrap());

        let text = kr.encrypt_text("بيانات الطرف", "depot.party1").unwrap();
        assert!(is_sealed_text(&text));
        assert_eq!(
            kr.decrypt_text(&text, "depot.party1").unwrap(),
            "بيانات الطرف"
        );
        assert_eq!(
            kr.decrypt_text("قيمة قديمة صريحة", "depot.party1").unwrap(),
            "قيمة قديمة صريحة"
        );
        assert_eq!(kr.encrypt_text("", "depot.party1").unwrap(), "");

        kr.lock();
        assert!(kr.decrypt_bytes(&hex_bytes("43453101010101010101010101010101af703cb1b022b1e3ad51cf3fea995db7b260b1f728eb71d0"), b"").is_err());

        let mut kr2 = Keyring::new();
        assert!(kr2.unlock(&conn, "عبارة خاطئة تماما").is_err());
        kr2.unlock(&conn, "عبارة المرور الصحيحة").unwrap();
        assert_eq!(
            kr2.decrypt_text(&text, "depot.party1").unwrap(),
            "بيانات الطرف"
        );

        // Passphrase change: old passphrase dies, data stays readable.
        kr2.change_passphrase(&conn, "عبارة المرور الصحيحة", "عبارة جديدة أطول")
            .unwrap();
        let mut kr3 = Keyring::new();
        assert!(kr3.unlock(&conn, "عبارة المرور الصحيحة").is_err());
        kr3.unlock(&conn, "عبارة جديدة أطول").unwrap();
        assert_eq!(
            kr3.decrypt_text(&text, "depot.party1").unwrap(),
            "بيانات الطرف"
        );
    }

    #[test]
    fn backup_containers() {
        // Python-produced v2 container (passphrase: كلمة المرور الاحتياطية).
        let blob = hex_bytes(concat!(
            "43454231000001137b22666f726d6174223a202263652d6261636b75702d32222c2022736368656d65",
            "223a20224145532d3235362d47434d222c20226b6466223a202270626b6466325f7368613235362431",
            "303030222c202273616c74223a202241414543417751464267634943516f4c4441304f44773d3d222c",
            "2022777261707065645f64656b223a20225130557841514d4441774d4441774d4441774d4441356167",
            "59647a69626175777a5165767a397268566e3159465270555776735a55452f36575962637274684c5a",
            "527646426a36674f54705a3356575862744f6b51513d3d222c2022637265617465645f6174223a202232",
            "3032362d30332d30315430303a30303a30305a222c2022617070223a202274657374227d43453101",
            "030303030303030303030303be003fd262fc3c73ac707c17bd87367e6e33854ae3d270efe9bc00ca",
            "ba2c9cf2aaadbb"
        ));
        let header = read_backup_header(&blob).unwrap();
        assert_eq!(header.get("format").unwrap().as_str(), Some("ce-backup-2"));
        assert_eq!(header.get("scheme").unwrap().as_str(), Some("AES-256-GCM"));
        let (inner, _) = unpack_backup_container(&blob, "كلمة المرور الاحتياطية").unwrap();
        assert_eq!(inner, b"PK\x03\x04inner-zip-bytes");
        assert!(unpack_backup_container(&blob, "عبارة خاطئة").is_err());

        // Rust roundtrips: v2 with passphrase + v1 with keyring.
        let conn = open_memory().unwrap();
        let mut kr = Keyring::new();
        let dek = kr
            .setup_with_iterations(&conn, "عبارة المرور الاحتياطية", 1000)
            .unwrap();
        let meta = JsonValue::Object(vec![(
            "created_at".into(),
            JsonValue::String("2026-03-01T00:00:00Z".into()),
        )]);
        let packed =
            pack_backup_v2_with_passphrase(&dek, "كلمة أي مكان آخر", 1000, b"zipdata", &meta)
                .unwrap();
        let (inner2, hdr2) = unpack_backup_container(&packed, "كلمة أي مكان آخر").unwrap();
        assert_eq!(inner2, b"zipdata");
        assert_eq!(hdr2.get("format").unwrap().as_str(), Some("ce-backup-2"));

        let v1 = pack_backup(&kr, b"zipdata", &meta).unwrap();
        let (inner3, hdr3) = unpack_backup(&kr, &v1).unwrap();
        assert_eq!(inner3, b"zipdata");
        assert_eq!(hdr3.get("format").unwrap().as_str(), Some("ce-backup-1"));
        assert!(
            unpack_backup_container(&v1, "أي شيء").is_err(),
            "v1 refuses passphrase open"
        );
    }

    #[test]
    fn base64_edges() {
        assert_eq!(b64_encode(b""), "");
        assert_eq!(b64_encode(b"f"), "Zg==");
        assert_eq!(b64_encode(b"fo"), "Zm8=");
        assert_eq!(b64_encode(b"foo"), "Zm9v");
        assert_eq!(b64_decode("Zm9vYmFy").unwrap(), b"foobar");
        assert!(b64_decode("Zm9!").is_err());
        assert!(b64_decode("Zg=").is_err());
        assert!(b64_decode("====").is_err());
    }
}
