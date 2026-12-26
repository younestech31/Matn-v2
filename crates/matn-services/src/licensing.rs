//! Offline, device-bound Ed25519 licensing.
//!
//! The shipped application contains only the public verifying key. License files
//! and transfer receipts live outside OfficeData so office backups do not copy them.

use chrono::{DateTime, NaiveDate, NaiveDateTime, SecondsFormat, Utc};
use matn_storage::crypto::{b64_decode, b64_encode};
use matn_storage::json::{self, JsonValue};
use ring::signature::{self, UnparsedPublicKey};
use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub const LICENSE_FILENAME: &str = "license.dat";
pub const TRANSFERRED_FILENAME: &str = "transferred.json";
pub const FORMAT_VERSION: i64 = 1;
pub const ACTIVATION_REQUEST_TYPE: &str = "matn-activation-request";
pub const DEFAULT_APP_VERSION: &str = "0.3.0";
pub const LICENSE_EDITIONS: [&str; 3] = ["qa", "trial", "commercial"];
pub const DEFAULT_PUBLIC_KEY_B64: &str = "pnKppEYX8lWEG+rSsaG91n3JF/6ME3ghhrrqfqGUpPE=";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineFingerprint {
    pub device_id: String,
    pub device_code: String,
}

fn err(message: impl Into<String>) -> String {
    message.into()
}

fn string(value: impl Into<String>) -> JsonValue {
    JsonValue::String(value.into())
}

fn boolean(value: bool) -> JsonValue {
    JsonValue::Bool(value)
}

fn number(value: i64) -> JsonValue {
    JsonValue::Number(value as f64)
}

fn object_get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    value.get(key)
}

fn string_get<'a>(value: &'a JsonValue, key: &str) -> Option<&'a str> {
    object_get(value, key).and_then(JsonValue::as_str)
}

fn push_field(value: &mut JsonValue, key: &str, field: JsonValue) {
    if let JsonValue::Object(pairs) = value {
        if let Some((_, old)) = pairs.iter_mut().find(|(name, _)| name == key) {
            *old = field;
        } else {
            pairs.push((key.to_string(), field));
        }
    }
}

fn canonicalize(value: &JsonValue) -> std::result::Result<JsonValue, String> {
    match value {
        JsonValue::Array(items) => Ok(JsonValue::Array(
            items
                .iter()
                .map(canonicalize)
                .collect::<std::result::Result<Vec<_>, _>>()?,
        )),
        JsonValue::Object(pairs) => {
            let mut sorted = pairs.clone();
            sorted.sort_by(|a, b| a.0.cmp(&b.0));
            for pair in sorted.windows(2) {
                if pair[0].0 == pair[1].0 {
                    return Err("كائن JSON يحتوي مفتاحًا مكررًا".into());
                }
            }
            let mut canonical = Vec::with_capacity(sorted.len());
            for (key, child) in sorted {
                canonical.push((key, canonicalize(&child)?));
            }
            Ok(JsonValue::Object(canonical))
        }
        other => Ok(other.clone()),
    }
}

/// Canonical UTF-8 JSON compatible with Python json.dumps(sort_keys=True,
/// separators=(",", ":"), ensure_ascii=False).
pub fn canonical_json(value: &JsonValue) -> std::result::Result<String, String> {
    Ok(json::stringify(&canonicalize(value)?))
}

fn digest_hex(value: &JsonValue) -> std::result::Result<String, String> {
    Ok(matn_domain::sha256_hex(canonical_json(value)?.as_bytes()))
}

fn constant_time_equal(a: &str, b: &str) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in a.bytes().zip(b.bytes()) {
        difference |= left ^ right;
    }
    difference == 0
}

fn is_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn normalize_device_id(device_id: &str) -> std::result::Result<String, String> {
    let clean = device_id.trim();
    if clean.to_ascii_uppercase().starts_with("MATN-") {
        return Err(
            "رمز العرض المختصر (MATN-...) لا يكفي لتوقيع الترخيص؛ استخدم معرّف الجهاز الكامل".into(),
        );
    }
    let normalized = clean.to_ascii_lowercase();
    if !is_hex64(&normalized) {
        return Err("معرّف الجهاز يجب أن يكون 64 محرفًا ست عشريًا (hex)".into());
    }
    Ok(normalized)
}

pub fn format_device_code(device_id_hex: &str) -> String {
    let clean = device_id_hex
        .chars()
        .take(16)
        .collect::<String>()
        .to_ascii_uppercase();
    let chars = clean.as_bytes();
    if chars.len() < 16 {
        return "MATN-INVALID".to_string();
    }
    format!(
        "MATN-{}-{}-{}-{}",
        &clean[0..4],
        &clean[4..8],
        &clean[8..12],
        &clean[12..16]
    )
}

fn platform_name() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Windows"
    }
    #[cfg(target_os = "macos")]
    {
        "Darwin"
    }
    #[cfg(target_os = "linux")]
    {
        "Linux"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        std::env::consts::OS
    }
}

fn output_text(command: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(command).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn read_raw_machine_source() -> String {
    #[cfg(target_os = "windows")]
    {
        if let Some(output) = output_text(
            "reg",
            &[
                "query",
                r"HKLM\SOFTWARE\Microsoft\Cryptography",
                "/v",
                "MachineGuid",
            ],
        ) {
            if let Some(value) = output
                .lines()
                .find(|line| line.contains("MachineGuid"))
                .and_then(|line| line.split_whitespace().last())
            {
                if !value.trim().is_empty() {
                    return format!("win-guid:{}", value.trim());
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(output) = output_text("ioreg", &["-rd1", "-c", "IOPlatformExpertDevice"]) {
            for line in output.lines() {
                if line.contains("IOPlatformUUID") {
                    if let Some((_, raw)) = line.split_once('=') {
                        let value = raw.trim().trim_matches('"');
                        if !value.is_empty() {
                            return format!("mac-uuid:{value}");
                        }
                    }
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
            if let Ok(value) = fs::read_to_string(path) {
                let value = value.trim();
                if !value.is_empty() {
                    return format!("linux-id:{value}");
                }
            }
        }
    }

    let hostname = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown-host".to_string());

    #[cfg(target_os = "windows")]
    let node = output_text("getmac", &["/fo", "csv", "/nh"])
        .unwrap_or_default()
        .lines()
        .next()
        .unwrap_or("")
        .trim()
        .to_string();

    #[cfg(target_os = "macos")]
    let node = output_text("ifconfig", &["-a"])
        .unwrap_or_default()
        .lines()
        .find(|line| line.trim_start().starts_with("ether "))
        .map(|line| line.trim().trim_start_matches("ether ").to_string())
        .unwrap_or_default();

    #[cfg(target_os = "linux")]
    let node = fs::read_dir("/sys/class/net")
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy() != "lo")
        .find_map(|entry| fs::read_to_string(entry.path().join("address")).ok())
        .map(|value| value.trim().to_string())
        .unwrap_or_default();

    format!("fallback:{hostname}:{node}")
}

pub fn machine_fingerprint(raw_source: Option<&str>, frozen_build: bool) -> MachineFingerprint {
    let source = if frozen_build {
        read_raw_machine_source()
    } else if let Some(raw) = raw_source.filter(|value| !value.trim().is_empty()) {
        raw.to_string()
    } else if let Ok(seed) = std::env::var("MATN_DEVICE_SEED") {
        if seed.trim().is_empty() {
            read_raw_machine_source()
        } else {
            format!("env:{}", seed.trim())
        }
    } else {
        read_raw_machine_source()
    };

    let digest = matn_domain::sha256_hex(format!("matn-device-v1:{source}").as_bytes());
    MachineFingerprint {
        device_code: format_device_code(&digest),
        device_id: digest,
    }
}

pub fn validate_public_key_b64(key_b64: &str) -> std::result::Result<Vec<u8>, String> {
    let clean = key_b64.trim();
    if clean.is_empty() {
        return Err("مفتاح التحقق العمومي (Ed25519) فارغ".into());
    }
    let raw = b64_decode(clean).map_err(|_| "صيغة base64 لمفتاح التحقق غير صالحة")?;
    if raw.len() != 32 {
        return Err(format!(
            "طول مفتاح التحقق Ed25519 يجب أن يكون 32 بايت (المستلم: {})",
            raw.len()
        ));
    }
    Ok(raw)
}

/// Resolve the active verifier. Packaged builds are pinned to the embedded key.
pub fn resolve_public_key(
    public_key_b64: Option<&str>,
    frozen_build: bool,
) -> std::result::Result<String, String> {
    let caller_key = public_key_b64.unwrap_or("").trim();
    let env_key = std::env::var("MATN_LICENSE_PUBLIC_KEY").unwrap_or_default();
    let env_key = env_key.trim();

    if frozen_build {
        if (!caller_key.is_empty() && caller_key != DEFAULT_PUBLIC_KEY_B64)
            || (!env_key.is_empty() && env_key != DEFAULT_PUBLIC_KEY_B64)
        {
            return Err("مفتاح التحقق الخارجي غير مسموح به في النسخة المجمّعة".into());
        }
        validate_public_key_b64(DEFAULT_PUBLIC_KEY_B64)?;
        return Ok(DEFAULT_PUBLIC_KEY_B64.to_string());
    }

    let selected = if !caller_key.is_empty() {
        caller_key
    } else if !env_key.is_empty() {
        env_key
    } else {
        DEFAULT_PUBLIC_KEY_B64
    };
    validate_public_key_b64(selected)?;
    Ok(selected.to_string())
}

pub fn licensing_enforced(
    enforcement_paused: bool,
    frozen_build: bool,
    explicit: Option<bool>,
) -> bool {
    if enforcement_paused {
        return false;
    }
    if frozen_build {
        return true;
    }
    if let Some(value) = explicit {
        return value;
    }
    matches!(
        std::env::var("MATN_ENFORCE_LICENSE")
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase()
            .as_str(),
        "1" | "true" | "yes" | "on"
    )
}

pub fn build_activation_request(
    office_name: &str,
    app_version: &str,
    raw_source: Option<&str>,
    frozen_build: bool,
) -> std::result::Result<JsonValue, String> {
    let fingerprint = machine_fingerprint(raw_source, frozen_build);
    let mut payload = JsonValue::Object(vec![
        ("type".into(), string(ACTIVATION_REQUEST_TYPE)),
        ("v".into(), number(FORMAT_VERSION)),
        ("device_id".into(), string(&fingerprint.device_id)),
        ("device_code".into(), string(&fingerprint.device_code)),
        ("office_name".into(), string(office_name.trim())),
        ("platform".into(), string(platform_name())),
        (
            "app_version".into(),
            string(if app_version.trim().is_empty() {
                DEFAULT_APP_VERSION
            } else {
                app_version.trim()
            }),
        ),
        (
            "created_at".into(),
            string(Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)),
        ),
    ]);
    let digest = digest_hex(&payload)?;
    push_field(&mut payload, "request_sha256", string(digest));
    Ok(payload)
}

pub fn parse_activation_request(raw_content: &str) -> std::result::Result<JsonValue, String> {
    let data =
        json::parse(raw_content).map_err(|_| "ملف طلب التفعيل ليس JSON صالحًا".to_string())?;
    if string_get(&data, "type") != Some(ACTIVATION_REQUEST_TYPE) {
        return Err("صيغة ملف طلب التفعيل غير معروفة".into());
    }
    if object_get(&data, "v").and_then(JsonValue::as_i64) != Some(FORMAT_VERSION) {
        return Err("إصدار طلب التفعيل غير مدعوم".into());
    }
    let device_id = normalize_device_id(
        string_get(&data, "device_id").ok_or("معرّف الجهاز مفقود في طلب التفعيل")?,
    )?;
    let expected_code = format_device_code(&device_id);
    let given_code = string_get(&data, "device_code")
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    if given_code.is_empty() {
        return Err("رمز عرض الجهاز مفقود في طلب التفعيل".into());
    }
    if given_code != expected_code {
        return Err("عدم تطابق رمز العرض المختصر مع معرّف الجهاز الكامل".into());
    }
    let digest = string_get(&data, "request_sha256")
        .ok_or("بصمة السلامة request_sha256 مفقودة")?
        .trim()
        .to_ascii_lowercase();
    if !is_hex64(&digest) {
        return Err("بصمة السلامة request_sha256 غير صالحة".into());
    }

    let unsigned_for_integrity = if let JsonValue::Object(pairs) = &data {
        JsonValue::Object(
            pairs
                .iter()
                .filter(|(key, _)| key != "request_sha256")
                .cloned()
                .collect(),
        )
    } else {
        return Err("صيغة ملف طلب التفعيل غير معروفة".into());
    };
    let expected = digest_hex(&unsigned_for_integrity)?;
    if !constant_time_equal(&digest, &expected) {
        return Err("تعذّر التحقق من سلامة ملف طلب التفعيل (تعديل أو تلف في SHA-256)".into());
    }

    // Legacy fields are accepted for integrity compatibility but are not part
    // of the normalized activation-request contract.
    let mut normalized = if let JsonValue::Object(pairs) = unsigned_for_integrity {
        JsonValue::Object(
            pairs
                .into_iter()
                .filter(|(key, _)| key != "channel" && key != "edition_requested")
                .collect(),
        )
    } else {
        return Err("صيغة ملف طلب التفعيل غير معروفة".into());
    };
    push_field(&mut normalized, "device_id", string(device_id));
    push_field(&mut normalized, "device_code", string(expected_code));
    push_field(&mut normalized, "request_sha256", string(digest));
    Ok(normalized)
}

fn base_info(current_device_id: &str) -> JsonValue {
    JsonValue::Object(vec![
        ("licensed".into(), boolean(false)),
        ("status".into(), string("invalid")),
        ("device_id".into(), string(current_device_id)),
        (
            "device_code".into(),
            string(format_device_code(current_device_id)),
        ),
        ("license_id".into(), string("")),
        ("office_name".into(), string("")),
        ("edition".into(), string("")),
        ("max_devices".into(), number(0)),
        ("max_devices_enforced".into(), boolean(false)),
        ("issued_at".into(), string("")),
        ("expires_at".into(), JsonValue::Null),
        ("error".into(), string("")),
    ])
}

fn invalid_status(mut info: JsonValue, status: Option<&str>, message: &str) -> JsonValue {
    if let Some(status) = status {
        push_field(&mut info, "status", string(status));
    }
    push_field(&mut info, "error", string(message));
    info
}

fn parse_expiration(raw: &str) -> Option<DateTime<Utc>> {
    if let Ok(value) = DateTime::parse_from_rfc3339(raw) {
        return Some(value.with_timezone(&Utc));
    }
    let normalized = raw.replace(' ', "T");
    if let Ok(value) = NaiveDateTime::parse_from_str(&normalized, "%Y-%m-%dT%H:%M:%S%.f") {
        return Some(value.and_utc());
    }
    if let Ok(value) = NaiveDate::parse_from_str(&normalized, "%Y-%m-%d") {
        return value.and_hms_opt(0, 0, 0).map(|date| date.and_utc());
    }
    None
}

pub fn verify_license_token(
    raw_content: &str,
    current_device_id: &str,
    public_key_b64: Option<&str>,
    now_utc: Option<DateTime<Utc>>,
    transferred_ids: &BTreeSet<String>,
    frozen_build: bool,
) -> JsonValue {
    let mut info = base_info(current_device_id);

    let public_key = match resolve_public_key(public_key_b64, frozen_build)
        .and_then(|value| validate_public_key_b64(&value))
    {
        Ok(key) => key,
        Err(message) => {
            return invalid_status(info, Some("external_key_rejected"), &message);
        }
    };

    let envelope = match json::parse(raw_content) {
        Ok(value) => value,
        Err(_) => return invalid_status(info, None, "ملف ترخيص غير صالح: JSON غير صحيح"),
    };
    if string_get(&envelope, "alg") != Some("ed25519") {
        return invalid_status(info, None, "تنسيق ملف الترخيص غير صالح");
    }
    let payload = match object_get(&envelope, "payload") {
        Some(JsonValue::Object(pairs)) => JsonValue::Object(pairs.clone()),
        _ => return invalid_status(info, None, "حقول الترخيص ناقصة"),
    };
    let signature_b64 = match string_get(&envelope, "signature_b64") {
        Some(value) => value,
        None => return invalid_status(info, None, "حقول الترخيص ناقصة"),
    };
    let signature_bytes = match b64_decode(signature_b64) {
        Ok(bytes) if bytes.len() == 64 => bytes,
        _ => return invalid_status(info, None, "توقيع الترخيص غير صالح"),
    };
    let canonical = match canonical_json(&payload) {
        Ok(value) => value,
        Err(_) => return invalid_status(info, None, "محتوى الترخيص غير صالح"),
    };
    let verifier = UnparsedPublicKey::new(&signature::ED25519, &public_key);
    if verifier
        .verify(canonical.as_bytes(), &signature_bytes)
        .is_err()
    {
        return invalid_status(info, None, "التوقيع الرقمي للترخيص غير صالح");
    }

    let license_id = string_get(&payload, "license_id").unwrap_or("").to_string();
    let edition = string_get(&payload, "edition")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if !edition.is_empty() && !LICENSE_EDITIONS.contains(&edition.as_str()) {
        return invalid_status(info, None, &format!("نوع الترخيص غير مدعوم: {edition}"));
    }

    let max_devices = object_get(&payload, "max_devices")
        .and_then(JsonValue::as_i64)
        .unwrap_or(1)
        .max(1);
    push_field(&mut info, "license_id", string(&license_id));
    push_field(
        &mut info,
        "office_name",
        string(string_get(&payload, "office_name").unwrap_or("")),
    );
    push_field(&mut info, "edition", string(edition));
    push_field(&mut info, "max_devices", number(max_devices));
    push_field(
        &mut info,
        "issued_at",
        string(string_get(&payload, "issued_at").unwrap_or("")),
    );
    push_field(
        &mut info,
        "expires_at",
        object_get(&payload, "expires_at")
            .cloned()
            .unwrap_or(JsonValue::Null),
    );

    if !license_id.is_empty() && transferred_ids.contains(&license_id) {
        return invalid_status(
            info,
            Some("transferred"),
            "تم إلغاء تفعيل هذا الترخيص محليًا تمهيدًا لنقله إلى جهاز آخر",
        );
    }

    let target_device = string_get(&payload, "device_id")
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if target_device != current_device_id.to_ascii_lowercase() {
        return invalid_status(
            info,
            Some("device_mismatch"),
            "الترخيص مربوط بجهاز مختلف عن هذا الجهاز",
        );
    }

    if let Some(expires_at) = string_get(&payload, "expires_at").filter(|value| !value.is_empty()) {
        let Some(expiration) = parse_expiration(expires_at) else {
            return invalid_status(info, None, "تاريخ انتهاء الترخيص غير صالح");
        };
        if expiration <= now_utc.unwrap_or_else(Utc::now) {
            return invalid_status(info, Some("expired"), "انتهت صلاحية الترخيص");
        }
    }

    push_field(&mut info, "licensed", boolean(true));
    push_field(&mut info, "status", string("active"));
    push_field(&mut info, "error", string(""));
    info
}

pub fn resolve_license_dir(data_dir: &Path, frozen_build: bool) -> PathBuf {
    if !frozen_build {
        if let Ok(override_path) = std::env::var("MATN_LICENSE_DIR") {
            if !override_path.trim().is_empty() {
                return PathBuf::from(override_path);
            }
        }
    }
    for part in data_dir.ancestors() {
        if part
            .file_name()
            .map(|name| name.to_string_lossy().eq_ignore_ascii_case("OfficeData"))
            .unwrap_or(false)
        {
            return part
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join("License");
        }
    }
    data_dir.join("license")
}

fn read_transfer_history(path: &Path) -> std::result::Result<Vec<JsonValue>, String> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("تعذّر قراءة سجل نقل التراخيص: {error}")),
    };
    if metadata.len() > 2 * 1024 * 1024 {
        return Err("سجل نقل التراخيص يتجاوز الحجم الأقصى".into());
    }
    let text = fs::read_to_string(path)
        .map_err(|error| format!("تعذّر قراءة سجل نقل التراخيص: {error}"))?;
    let items = match json::parse(&text) {
        Ok(JsonValue::Array(items)) => items,
        _ => {
            return Err(
                "سجل نقل التراخيص تالف؛ أُوقف التفعيل منعًا لإعادة استخدام ترخيص منقول".into(),
            );
        }
    };

    for receipt in &items {
        let pairs = match receipt {
            JsonValue::Object(pairs) => pairs,
            _ => return Err("سجل نقل التراخيص يحتوي إيصالًا غير صالح".into()),
        };
        let license_id = string_get(receipt, "license_id")
            .filter(|value| !value.trim().is_empty())
            .ok_or("سجل نقل التراخيص يحتوي إيصالًا بلا معرّف ترخيص")?;
        let stored_digest =
            string_get(receipt, "receipt_sha256").ok_or("إيصال نقل الترخيص يفتقد بصمة السلامة")?;
        if !is_hex64(stored_digest) {
            return Err("بصمة إيصال نقل الترخيص غير صالحة".into());
        }
        let unsigned = JsonValue::Object(
            pairs
                .iter()
                .filter(|(key, _)| key != "receipt_sha256")
                .cloned()
                .collect(),
        );
        let expected = digest_hex(&unsigned)?;
        if !constant_time_equal(stored_digest, &expected) {
            return Err(format!(
                "بصمة إيصال نقل الترخيص غير مطابقة للترخيص {license_id}"
            ));
        }
    }
    Ok(items)
}

fn transferred_ids(path: &Path) -> std::result::Result<BTreeSet<String>, String> {
    Ok(read_transfer_history(path)?
        .iter()
        .filter_map(|item| string_get(item, "license_id").map(str::to_string))
        .filter(|value| !value.is_empty())
        .collect())
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::result::Result<(), String> {
    let parent = path.parent().ok_or("مسار الترخيص غير صالح")?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let base_name = path
        .file_name()
        .ok_or("اسم ملف الترخيص غير صالح")?
        .to_string_lossy();
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temp = parent.join(format!(".{base_name}.{}.{}.tmp", std::process::id(), nonce));

    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(|error| error.to_string())?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        replace_file(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map_err(|error| error.to_string())
}

#[cfg(not(target_os = "windows"))]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::rename(from, to)
}

#[cfg(target_os = "windows")]
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    #[link(name = "Kernel32")]
    extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let from_w: Vec<u16> = from
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let to_w: Vec<u16> = to
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe {
        MoveFileExW(
            from_w.as_ptr(),
            to_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn append_license_path(mut info: JsonValue, path: &Path) -> JsonValue {
    push_field(
        &mut info,
        "license_path",
        string(path.to_string_lossy().into_owned()),
    );
    info
}

pub struct LicenseManager {
    license_dir: PathBuf,
    license_file: PathBuf,
    transferred_file: PathBuf,
    frozen_build: bool,
}

impl LicenseManager {
    pub fn new(data_dir: impl AsRef<Path>, frozen_build: bool) -> Self {
        let license_dir = resolve_license_dir(data_dir.as_ref(), frozen_build);
        Self::with_license_dir(license_dir, frozen_build)
    }

    pub fn with_license_dir(license_dir: impl AsRef<Path>, frozen_build: bool) -> Self {
        let license_dir = license_dir.as_ref().to_path_buf();
        Self {
            license_file: license_dir.join(LICENSE_FILENAME),
            transferred_file: license_dir.join(TRANSFERRED_FILENAME),
            license_dir,
            frozen_build,
        }
    }

    pub fn status(
        &self,
        public_key_b64: Option<&str>,
        raw_source: Option<&str>,
    ) -> std::result::Result<JsonValue, String> {
        let fingerprint = machine_fingerprint(raw_source, self.frozen_build);
        if !self.license_file.is_file() {
            let mut info = base_info(&fingerprint.device_id);
            push_field(&mut info, "status", string("unlicensed"));
            return Ok(append_license_path(info, &self.license_file));
        }
        let metadata = fs::metadata(&self.license_file).map_err(|error| error.to_string())?;
        if metadata.len() > 1024 * 1024 {
            return Ok(append_license_path(
                invalid_status(
                    base_info(&fingerprint.device_id),
                    None,
                    "ملف الترخيص يتجاوز الحجم الأقصى",
                ),
                &self.license_file,
            ));
        }
        let raw = fs::read_to_string(&self.license_file).map_err(|error| error.to_string())?;
        let transferred = transferred_ids(&self.transferred_file)?;
        let info = verify_license_token(
            &raw,
            &fingerprint.device_id,
            public_key_b64,
            None,
            &transferred,
            self.frozen_build,
        );
        Ok(append_license_path(info, &self.license_file))
    }

    pub fn activate(
        &self,
        content: &str,
        public_key_b64: Option<&str>,
        raw_source: Option<&str>,
    ) -> std::result::Result<JsonValue, String> {
        if content.len() > 1024 * 1024 {
            return Err("ملف الترخيص يتجاوز الحجم الأقصى (1 MiB)".into());
        }
        let fingerprint = machine_fingerprint(raw_source, self.frozen_build);
        let transferred = transferred_ids(&self.transferred_file)?;
        let info = verify_license_token(
            content,
            &fingerprint.device_id,
            public_key_b64,
            None,
            &transferred,
            self.frozen_build,
        );
        if object_get(&info, "licensed").and_then(JsonValue::as_bool) != Some(true) {
            return Err(string_get(&info, "error")
                .filter(|message| !message.is_empty())
                .unwrap_or("تعذّر تفعيل الترخيص")
                .to_string());
        }
        write_atomic(&self.license_file, content.as_bytes())?;
        Ok(append_license_path(info, &self.license_file))
    }

    pub fn deactivate(
        &self,
        public_key_b64: Option<&str>,
        raw_source: Option<&str>,
    ) -> std::result::Result<JsonValue, String> {
        let current = self.status(public_key_b64, raw_source)?;
        if !self.license_file.is_file() {
            return Err("لا يوجد ترخيص مفعّل لإلغائه".into());
        }

        let fingerprint = machine_fingerprint(raw_source, self.frozen_build);
        let license_id = string_get(&current, "license_id").unwrap_or("").to_string();
        let mut receipt = JsonValue::Object(vec![
            ("license_id".into(), string(&license_id)),
            ("device_id".into(), string(&fingerprint.device_id)),
            ("device_code".into(), string(&fingerprint.device_code)),
            (
                "deactivated_at".into(),
                string(Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true)),
            ),
        ]);
        let receipt_digest = digest_hex(&receipt)?;
        push_field(&mut receipt, "receipt_sha256", string(receipt_digest));

        if !license_id.is_empty() {
            let mut history = read_transfer_history(&self.transferred_file)?;
            history.push(receipt.clone());
            let history_bytes = format!("{}\n", json::stringify_pretty(&JsonValue::Array(history)));
            write_atomic(&self.transferred_file, history_bytes.as_bytes())?;
        }

        fs::remove_file(&self.license_file).map_err(|error| error.to_string())?;
        let remaining = self.status(public_key_b64, raw_source)?;
        Ok(JsonValue::Object(vec![
            ("transfer_receipt".into(), receipt),
            ("license".into(), remaining),
        ]))
    }

    pub fn license_file(&self) -> &Path {
        &self.license_file
    }

    pub fn license_dir(&self) -> &Path {
        &self.license_dir
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{Ed25519KeyPair, KeyPair};

    #[test]
    fn frozen_build_pins_public_key_and_enforces_licensing_when_unpaused() {
        assert_eq!(
            resolve_public_key(Some(DEFAULT_PUBLIC_KEY_B64), true).unwrap(),
            DEFAULT_PUBLIC_KEY_B64
        );
        assert!(
            resolve_public_key(Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="), true).is_err()
        );
        assert!(licensing_enforced(false, true, None));
        assert!(!licensing_enforced(true, true, None));
        assert!(!licensing_enforced(false, false, Some(false)));
    }

    #[test]
    fn canonical_json_sorts_nested_objects_and_keeps_utf8() {
        let value =
            json::parse(r#"{"z":1,"a":{"ث":2,"b":"مَتْن"},"items":[{"y":true,"x":null}]}"#).unwrap();
        assert_eq!(
            canonical_json(&value).unwrap(),
            r#"{"a":{"b":"مَتْن","ث":2},"items":[{"x":null,"y":true}],"z":1}"#
        );
    }

    #[test]
    fn machine_fingerprint_is_stable_and_uses_the_reference_prefix() {
        let first = machine_fingerprint(Some("unit-test-machine"), false);
        let second = machine_fingerprint(Some("unit-test-machine"), false);
        assert_eq!(first, second);
        assert_eq!(first.device_id.len(), 64);
        assert!(first.device_code.starts_with("MATN-"));
        assert_eq!(
            first.device_id,
            matn_domain::sha256_hex(b"matn-device-v1:unit-test-machine")
        );
    }

    #[test]
    fn license_signature_is_verified_and_device_bound() {
        let seed = [7u8; 32];
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        let fingerprint = machine_fingerprint(Some("licensing-test-machine"), false);
        let payload = JsonValue::Object(vec![
            ("v".into(), number(1)),
            ("license_id".into(), string("TEST-LIC-0001")),
            ("office_name".into(), string("مكتب اختبار")),
            ("device_id".into(), string(&fingerprint.device_id)),
            ("max_devices".into(), number(1)),
            ("edition".into(), string("trial")),
            ("issued_at".into(), string("2026-01-01T00:00:00Z")),
            ("expires_at".into(), JsonValue::Null),
        ]);
        let message = canonical_json(&payload).unwrap();
        let signature = b64_encode(pair.sign(message.as_bytes()).as_ref());
        let envelope = JsonValue::Object(vec![
            ("alg".into(), string("ed25519")),
            ("payload".into(), payload.clone()),
            ("signature_b64".into(), string(signature)),
        ]);
        let raw = json::stringify(&envelope);
        let public_key = b64_encode(pair.public_key().as_ref());
        let status = verify_license_token(
            &raw,
            &fingerprint.device_id,
            Some(&public_key),
            None,
            &BTreeSet::new(),
            false,
        );
        assert_eq!(
            object_get(&status, "licensed").and_then(JsonValue::as_bool),
            Some(true)
        );
        assert_eq!(string_get(&status, "status"), Some("active"));

        let wrong_device = verify_license_token(
            &raw,
            &"a".repeat(64),
            Some(&public_key),
            None,
            &BTreeSet::new(),
            false,
        );
        assert_eq!(string_get(&wrong_device, "status"), Some("device_mismatch"));
    }

    #[test]
    fn activation_request_integrity_is_checked() {
        let request =
            build_activation_request("مكتب اختبار", "0.1.0", Some("test-seed"), false).unwrap();
        let raw = json::stringify(&request);
        assert!(parse_activation_request(&raw).is_ok());

        let mut tampered = request;
        push_field(&mut tampered, "office_name", string("مكتب آخر"));
        assert!(parse_activation_request(&json::stringify(&tampered)).is_err());
    }

    #[test]
    fn legacy_activation_fields_are_verified_then_removed() {
        let mut request =
            build_activation_request("مكتب اختبار", "0.1.0", Some("legacy-request-seed"), false)
                .unwrap();
        push_field(&mut request, "channel", string("legacy"));
        push_field(&mut request, "edition_requested", string("trial"));
        let mut unsigned = request.clone();
        if let JsonValue::Object(pairs) = &mut unsigned {
            pairs.retain(|(key, _)| key != "request_sha256");
        }
        let digest = digest_hex(&unsigned).unwrap();
        push_field(&mut request, "request_sha256", string(digest));

        let normalized = parse_activation_request(&json::stringify(&request)).unwrap();
        assert!(object_get(&normalized, "channel").is_none());
        assert!(object_get(&normalized, "edition_requested").is_none());
        assert!(object_get(&normalized, "request_sha256").is_some());
    }

    #[test]
    fn manager_activates_deactivates_and_blocks_transferred_license() {
        let seed = [11u8; 32];
        let pair = Ed25519KeyPair::from_seed_unchecked(&seed).unwrap();
        let public_key = b64_encode(pair.public_key().as_ref());
        let fingerprint = machine_fingerprint(Some("license-manager-test"), false);

        let payload = JsonValue::Object(vec![
            ("v".into(), number(1)),
            ("license_id".into(), string("TRANSFER-TEST-01")),
            ("office_name".into(), string("مكتب اختبار")),
            ("device_id".into(), string(&fingerprint.device_id)),
            ("max_devices".into(), number(1)),
            ("edition".into(), string("trial")),
            ("issued_at".into(), string("2026-01-01T00:00:00Z")),
            ("expires_at".into(), JsonValue::Null),
        ]);
        let message = canonical_json(&payload).unwrap();
        let envelope = JsonValue::Object(vec![
            ("alg".into(), string("ed25519")),
            ("payload".into(), payload),
            (
                "signature_b64".into(),
                string(b64_encode(pair.sign(message.as_bytes()).as_ref())),
            ),
        ]);
        let raw = json::stringify(&envelope);

        let root = std::env::temp_dir().join(format!(
            "matn-license-manager-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let manager = LicenseManager::with_license_dir(&root, false);

        let activated = manager
            .activate(&raw, Some(&public_key), Some("license-manager-test"))
            .unwrap();
        assert_eq!(
            object_get(&activated, "licensed").and_then(JsonValue::as_bool),
            Some(true)
        );
        assert!(manager.license_file().is_file());

        let deactivated = manager
            .deactivate(Some(&public_key), Some("license-manager-test"))
            .unwrap();
        let receipt = object_get(&deactivated, "transfer_receipt").unwrap();
        assert_eq!(string_get(receipt, "license_id"), Some("TRANSFER-TEST-01"));
        assert!(!manager.license_file().exists());
        assert!(manager.transferred_file.is_file());

        let reactivation = manager.activate(&raw, Some(&public_key), Some("license-manager-test"));
        assert!(
            reactivation.is_err(),
            "transferred licences cannot be reactivated"
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn corrupt_transfer_history_fails_closed() {
        let root = std::env::temp_dir().join(format!(
            "matn-license-transfer-corrupt-{}",
            std::process::id()
        ));
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join(LICENSE_FILENAME), "not-a-license").unwrap();
        fs::write(root.join(TRANSFERRED_FILENAME), "{ broken json").unwrap();
        let manager = LicenseManager::with_license_dir(&root, false);

        assert!(manager.status(None, Some("corrupt-history-test")).is_err());
        assert!(manager
            .activate("{}", None, Some("corrupt-history-test"))
            .is_err());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn transfer_history_rejects_receipts_with_invalid_digests() {
        let receipt = JsonValue::Object(vec![
            ("license_id".into(), string("TRANSFER-INVALID-DIGEST")),
            ("device_id".into(), string("a".repeat(64))),
            ("device_code".into(), string("MATN-AAAA-BBBB-CCCC-DDDD")),
            ("deactivated_at".into(), string("2026-01-01T00:00:00Z")),
            ("receipt_sha256".into(), string("0".repeat(64))),
        ]);
        let root =
            std::env::temp_dir().join(format!("matn-license-transfer-hash-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let path = root.join(TRANSFERRED_FILENAME);
        fs::write(&path, json::stringify(&JsonValue::Array(vec![receipt]))).unwrap();

        assert!(read_transfer_history(&path).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn office_data_license_directory_is_a_sibling_not_a_child() {
        let dir = PathBuf::from("/tmp/Matn/OfficeData/office-1");
        let license = resolve_license_dir(&dir, true);
        assert_eq!(license, PathBuf::from("/tmp/Matn/License"));
    }
}
