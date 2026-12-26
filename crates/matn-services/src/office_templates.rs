//! Office template customization — port of `office_template_service.py`
//! (REQ-TPL-02). One office DOCX per official key lives in the vault at
//! `templates/office/<key>.docx`; its activation record (sha256, bytes,
//! imported_at) is the `office_templates.records` setting. The bundled
//! official template is never modified: the effective template is the
//! office one when present and intact (record hash matches the stored
//! bytes), else the bundled default.
//!
//! A candidate file is fully validated before it can replace the active
//! office template: OOXML structure, known/required tokens, balanced
//! control blocks, then a trial render with sample values through the
//! same engine + VAL-01 gate used at approval. Any failure keeps the
//! previous template untouched.

use crate::docx_engine::{parse_xml, zip_entry_data, zip_read_entries, ClauseText, Element, Node};
use matn_storage::audit::append_with_vault as audit_append_with_vault;
use matn_storage::error::{Result, StorageError};
use matn_storage::json::JsonValue;
use matn_storage::repos::misc;
use matn_storage::vault::{Vault, VaultMode};
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet};

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

/// Maximum accepted size for an imported office template (10 MiB) —
/// official templates are all well under 30 KiB.
pub const MAX_OFFICE_TEMPLATE_BYTES: usize = 10 * 1024 * 1024;

/// Settings key of the activation records: {key: {sha256, bytes, imported_at}}.
pub const RECORDS_SETTING: &str = "office_templates.records";

const CONTENT_TYPES_PART: &str = "[Content_Types].xml";
const DOCUMENT_PART: &str = "word/document.xml";
const MC_NS: &str = "http://schemas.openxmlformats.org/markup-compatibility/2006";
const R_NS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Fixed vault path of one document type's office template.
pub fn office_rel_path(key: &str) -> String {
    format!("templates/office/{key}.docx")
}

fn require_official(key: &str) -> Result<()> {
    if matn_templates::OFFICIAL_KEYS.contains(&key) {
        Ok(())
    } else {
        Err(msg(format!(
            "لا يوجد قالب رسمي افتراضي لنوع الوثيقة «{key}»"
        )))
    }
}

// ---------------------------------------------------------------------------
// Activation records (settings JSON)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct OfficeRecord {
    sha256: String,
    bytes: i64,
    imported_at: String,
}

fn obj_str(fields: &[(String, JsonValue)], name: &str) -> String {
    for (k, v) in fields {
        if k == name {
            return match v {
                JsonValue::String(s) => s.clone(),
                _ => String::new(),
            };
        }
    }
    String::new()
}

fn obj_i64(fields: &[(String, JsonValue)], name: &str) -> i64 {
    for (k, v) in fields {
        if k == name {
            return match v {
                JsonValue::Number(n) => *n as i64,
                _ => 0,
            };
        }
    }
    0
}

fn office_records(conn: &Connection) -> Result<BTreeMap<String, OfficeRecord>> {
    let raw = misc::setting_get_json(conn, RECORDS_SETTING, JsonValue::Object(Vec::new()))?;
    let mut out = BTreeMap::new();
    if let JsonValue::Object(pairs) = raw {
        for (key, rec) in pairs {
            if let JsonValue::Object(fields) = rec {
                out.insert(
                    key,
                    OfficeRecord {
                        sha256: obj_str(&fields, "sha256"),
                        bytes: obj_i64(&fields, "bytes"),
                        imported_at: obj_str(&fields, "imported_at"),
                    },
                );
            }
        }
    }
    Ok(out)
}

fn save_office_records(conn: &Connection, records: &BTreeMap<String, OfficeRecord>) -> Result<()> {
    let pairs: Vec<(String, JsonValue)> = records
        .iter()
        .map(|(k, r)| {
            (
                k.clone(),
                JsonValue::Object(vec![
                    ("sha256".to_string(), JsonValue::String(r.sha256.clone())),
                    ("bytes".to_string(), JsonValue::Number(r.bytes as f64)),
                    (
                        "imported_at".to_string(),
                        JsonValue::String(r.imported_at.clone()),
                    ),
                ]),
            )
        })
        .collect();
    misc::setting_set_json(conn, RECORDS_SETTING, &JsonValue::Object(pairs))
}

// ---------------------------------------------------------------------------
// Office state + effective-template selection
// ---------------------------------------------------------------------------

/// (state, bytes): state ∈ {"none", "active", "damaged"}; bytes only when
/// active. A locked vault is a hard error, exactly like the reference's
/// LockedError propagation.
fn office_state(conn: &Connection, vault: &Vault, key: &str) -> Result<(String, Option<Vec<u8>>)> {
    let records = office_records(conn)?;
    let Some(record) = records.get(key) else {
        return Ok(("none".to_string(), None));
    };
    match vault.read(&office_rel_path(key), None) {
        Ok(data) => {
            if matn_domain::sha256_hex(&data) != record.sha256 || data.len() as i64 != record.bytes
            {
                Ok(("damaged".to_string(), None))
            } else {
                Ok(("active".to_string(), Some(data)))
            }
        }
        Err(e) => {
            if matches!(vault.mode(), VaultMode::Locked) {
                Err(e)
            } else {
                Ok(("damaged".to_string(), None))
            }
        }
    }
}

/// The active office template bytes, or `None` (fall back to the default).
pub fn office_template_bytes(
    conn: &Connection,
    vault: &Vault,
    key: &str,
) -> Result<Option<Vec<u8>>> {
    if !matn_templates::OFFICIAL_KEYS.contains(&key) {
        return Ok(None);
    }
    let (state, data) = office_state(conn, vault, key)?;
    Ok(if state == "active" { data } else { None })
}

/// The pristine bundled official template (hash-verified at build time).
pub fn default_template_bytes(key: &str) -> Result<Vec<u8>> {
    require_official(key)?;
    match matn_templates::bundled_template_bytes(key) {
        Some(bytes) => Ok(bytes.to_vec()),
        None => Err(msg(format!(
            "القالب الافتراضي «{key}» تالف أو غير مطابق للبيان — أعد التثبيت"
        ))),
    }
}

/// The installed default template the engine renders with when no office
/// customization is active.
pub fn default_installed_bytes(key: &str) -> Result<Vec<u8>> {
    match matn_templates::bundled_template_bytes(key) {
        Some(bytes) => Ok(bytes.to_vec()),
        None => Err(msg(format!("القالب «{key}» غير مثبّت — راجع المكتبة"))),
    }
}

/// The template the engine renders now: office when intact, else default.
pub fn effective_template_bytes(conn: &Connection, vault: &Vault, key: &str) -> Result<Vec<u8>> {
    match office_template_bytes(conn, vault, key)? {
        Some(data) => Ok(data),
        None => default_installed_bytes(key),
    }
}

/// SHA-256 of the effective template — sealed at approval and folded
/// into the draft fingerprint.
pub fn template_fingerprint(conn: &Connection, vault: &Vault, key: &str) -> Result<String> {
    Ok(matn_domain::sha256_hex(&effective_template_bytes(
        conn, vault, key,
    )?))
}

/// Fingerprints of the effective templates for keys that have an office
/// record only — so uncustomized offices' draft fingerprints never move.
pub fn office_template_fingerprints(
    conn: &Connection,
    vault: &Vault,
) -> Result<BTreeMap<String, String>> {
    let records = office_records(conn)?;
    let mut out = BTreeMap::new();
    for key in records.keys() {
        if matn_templates::OFFICIAL_KEYS.contains(&key.as_str()) {
            out.insert(key.clone(), template_fingerprint(conn, vault, key)?);
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Status
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficeTemplateStatus {
    pub key: String,
    /// "none" | "active" | "damaged"
    pub office_state: String,
    pub office_imported_at: String,
    /// "office" when active, else "default"
    pub source: String,
}

pub fn office_template_status(
    conn: &Connection,
    vault: &Vault,
    key: &str,
) -> Result<OfficeTemplateStatus> {
    require_official(key)?;
    let (state, _) = office_state(conn, vault, key)?;
    let imported_at = if state != "none" {
        office_records(conn)?
            .get(key)
            .map(|r| r.imported_at.clone())
            .unwrap_or_default()
    } else {
        String::new()
    };
    Ok(OfficeTemplateStatus {
        source: if state == "active" {
            "office".to_string()
        } else {
            "default".to_string()
        },
        key: key.to_string(),
        office_state: state,
        office_imported_at: imported_at,
    })
}

pub fn office_template_statuses(
    conn: &Connection,
    vault: &Vault,
) -> Result<BTreeMap<String, OfficeTemplateStatus>> {
    let mut out = BTreeMap::new();
    for key in matn_templates::OFFICIAL_KEYS {
        out.insert(key.to_string(), office_template_status(conn, vault, key)?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Validation (REQ-TPL-02 steps 1–8)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateValidationReport {
    pub key: String,
    pub ok: bool,
    pub problems: Vec<String>,
    pub warnings: Vec<String>,
    pub tokens: usize,
    pub split_tokens: usize,
}

/// Data-field names (control tokens excluded) mentioned in raw tokens.
fn data_names(raw_tokens: &[String]) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    for raw in raw_tokens {
        for tok in matn_tokens::scan(raw).tokens {
            if !tok.is_control() {
                names.insert(tok.name);
            }
        }
    }
    names
}

/// Python `raw.strip("${}").split("|")[0]`.
fn token_name(raw: &str) -> &str {
    let stripped = raw.trim_matches(|c| c == '$' || c == '{' || c == '}');
    match stripped.find('|') {
        Some(i) => &stripped[..i],
        None => stripped,
    }
}

/// Full pre-activation check of a candidate template. Writes nothing.
pub fn validate_office_template(key: &str, payload: &[u8]) -> Result<TemplateValidationReport> {
    require_official(key)?;
    let mut report = TemplateValidationReport {
        key: key.to_string(),
        ok: false,
        problems: Vec::new(),
        warnings: Vec::new(),
        tokens: 0,
        split_tokens: 0,
    };
    if payload.is_empty() {
        report.problems.push("الملف فارغ".to_string());
        return Ok(report);
    }
    if payload.len() > MAX_OFFICE_TEMPLATE_BYTES {
        report
            .problems
            .push("حجم الملف يتجاوز الحد المسموح".to_string());
        return Ok(report);
    }

    // 1–3: sound DOCX + OOXML structure (parts, rels, XML encoding, ZIP CRCs).
    let structural = package_problems(payload);
    if !structural.is_empty() {
        let shown = &structural[..structural.len().min(3)];
        report
            .problems
            .push(format!("ملف DOCX غير سليم: {}", shown.join("؛ ")));
        return Ok(report);
    }

    // 4: known / unknown / split tokens.
    let (normalized, findings) = crate::docx_engine::normalize_template(payload)?;
    let split: usize = findings.iter().map(|f| f.split_tokens).sum();
    report.split_tokens = split;
    if split > 0 {
        report.warnings.push(format!(
            "{split} رمزًا مجزأً بين مقاطع Word — يُجمَّع تلقائيًا عند التصيير"
        ));
    }
    let tokens: BTreeSet<String> = crate::docx_engine::template_tokens(&normalized)?
        .tokens
        .into_iter()
        .collect();
    report.tokens = tokens.len();
    let (default_norm, _) = crate::docx_engine::normalize_template(&default_template_bytes(key)?)?;
    let default_tokens: BTreeSet<String> = crate::docx_engine::template_tokens(&default_norm)?
        .tokens
        .into_iter()
        .collect();
    let default_names = data_names(&default_tokens.iter().cloned().collect::<Vec<_>>());
    let office_names = data_names(&tokens.iter().cloned().collect::<Vec<_>>());
    let unknown: Vec<String> = office_names
        .difference(&default_names)
        .filter(|n| !crate::export_tokens::known_export_token(n.as_str()))
        .cloned()
        .collect();
    if !unknown.is_empty() {
        report.problems.push(format!(
            "رموز مجهولة لا يعرفها المحرك: {}",
            unknown.join("، ")
        ));
    }

    // 5: required tokens = every literal token of the official template
    //    plus the recipe's required fields.
    let recipe = matn_templates::recipes::get_recipe(key);
    let missing: Vec<String> = default_tokens.difference(&tokens).cloned().collect();
    let office_token_names: BTreeSet<&str> = tokens.iter().map(|t| token_name(t)).collect();
    let missing_names: Vec<&str> = recipe
        .required_tokens()
        .iter()
        .copied()
        .filter(|n| !office_token_names.contains(n))
        .collect();
    if !missing.is_empty() {
        report.problems.push(format!(
            "رموز إلزامية مفقودة أو مُغيَّرة المعنى: {}",
            missing.join("، ")
        ));
    }
    if !missing_names.is_empty() {
        report.problems.push(format!(
            "حقول تحتاجها وصفة الوثيقة غير موجودة: {}",
            missing_names.join("، ")
        ));
    }

    // 6: control blocks balanced and properly nested (over the joined stream).
    let stream: Vec<String> = crate::docx_engine::template_token_stream(&normalized)?
        .iter()
        .map(|t| token_name(t).to_string())
        .collect();
    if !structure_problems(&stream).is_empty() {
        report
            .problems
            .push("كتل التحكم غير متوازنة (${block} / ${if} / ${each})".to_string());
    }

    // 7–8: trial render through the export path, then VAL-01 on the result.
    if report.problems.is_empty() {
        report.problems.extend(trial_render(key, payload));
    }

    report.ok = report.problems.is_empty();
    Ok(report)
}

fn trial_render(key: &str, payload: &[u8]) -> Vec<String> {
    match trial_render_inner(key, payload) {
        Ok(problems) => problems,
        Err(e) => vec![format!("فشل التصيير التجريبي: {e}")],
    }
}

fn trial_render_inner(key: &str, payload: &[u8]) -> Result<Vec<String>> {
    let recipe = matn_templates::recipes::get_recipe(key);
    let (normalized, _) = crate::docx_engine::normalize_template(payload)?;
    let names = crate::docx_engine::template_tokens(&normalized)?.names;
    let values: BTreeMap<String, String> = names
        .iter()
        .map(|n| (n.clone(), "نموذج".to_string()))
        .collect();
    let mut party: BTreeMap<String, String> = BTreeMap::new();
    for f in ["name", "nom", "prenom", "paragraph"] {
        party.insert(f.to_string(), "نموذج".to_string());
    }
    party.insert("id_number".to_string(), "0".to_string());
    let mut lists: BTreeMap<String, Vec<BTreeMap<String, String>>> = BTreeMap::new();
    lists.insert("parties".to_string(), vec![party]);
    let mut context = matn_tokens::MergeContext::new(values, BTreeMap::new(), BTreeMap::new(), &[])
        .with_lists(lists);
    let clauses: Vec<ClauseText> = if recipe.include_clauses() {
        vec![ClauseText {
            title: "نموذج".to_string(),
            body: "نموذج".to_string(),
        }]
    } else {
        Vec::new()
    };
    let (mut out, report) =
        crate::docx_engine::render(payload, &mut context, &clauses, false, &[])?;
    let policy = recipe.pagination_policy();
    if policy == "arabic_ordinal_footer" {
        out = crate::docx_pagination::apply_dynamic_pagination(
            &out,
            policy,
            crate::docx_pagination::DEFAULT_MAX_ORDINAL_PAGES,
            false,
        )?
        .0;
    }
    let scanned = crate::rendering::rendered_scan(&out)?;
    let opts = matn_validation::RenderGateOptions {
        require_index: false,
        require_signing_date: false,
        check_static_page_labels: true,
    };
    let vr = matn_validation::validate_render(&report, Some(&scanned), &opts);
    let mut problems: Vec<String> = vr
        .errors()
        .iter()
        .map(|i| format!("التصيير التجريبي: {}", i.message))
        .collect();
    if !package_problems(&out).is_empty() {
        problems.push("التصيير التجريبي أنتج ملف DOCX غير سليم".to_string());
    }
    Ok(problems)
}

// ---------------------------------------------------------------------------
// Structure analysis of control blocks (mirror of draft_service)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructureProblem {
    pub reason: String,
    pub position: Option<usize>,
    pub token: String,
    /// Stack top(s) involved: the mismatched opener, or the whole
    /// unclosed stack for `unclosed-block`.
    pub open: Vec<String>,
}

fn opener_kind(name: &str) -> &'static str {
    if name.starts_with("if:") || name.starts_with("ifnot:") {
        "if"
    } else if name.starts_with("each:") {
        "each"
    } else if name == "block" {
        "block"
    } else {
        ""
    }
}

/// Structural analysis of control-token order and nesting — not just
/// open/close counting.
pub fn structure_problems(names: &[String]) -> Vec<StructureProblem> {
    let mut stack: Vec<&str> = Vec::new();
    let mut problems = Vec::new();
    for (position, name) in names.iter().enumerate() {
        let name = name.as_str();
        if name == "else" {
            if stack.last().copied() != Some("if") {
                problems.push(StructureProblem {
                    reason: "else-outside-if".to_string(),
                    position: Some(position),
                    token: name.to_string(),
                    open: Vec::new(),
                });
            }
            continue;
        }
        let closer = match name {
            "/if" => "if",
            "/each" => "each",
            "/block" => "block",
            _ => "",
        };
        if !closer.is_empty() {
            match stack.last().copied() {
                None => problems.push(StructureProblem {
                    reason: "close-without-open".to_string(),
                    position: Some(position),
                    token: name.to_string(),
                    open: Vec::new(),
                }),
                Some(top) if top != closer => {
                    problems.push(StructureProblem {
                        reason: "mismatched-nesting".to_string(),
                        position: Some(position),
                        token: name.to_string(),
                        open: vec![top.to_string()],
                    });
                    stack.pop();
                }
                Some(_) => {
                    stack.pop();
                }
            }
            continue;
        }
        let k = opener_kind(name);
        if !k.is_empty() {
            stack.push(k);
        }
    }
    if !stack.is_empty() {
        problems.push(StructureProblem {
            reason: "unclosed-block".to_string(),
            position: None,
            token: String::new(),
            open: stack.iter().map(|s| s.to_string()).collect(),
        });
    }
    problems
}

// ---------------------------------------------------------------------------
// Mutations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OfficeTemplateImport {
    pub key: String,
    pub warnings: Vec<String>,
    pub status: OfficeTemplateStatus,
}

/// Import a customized template: fully validated before it replaces the
/// active office template (rejection leaves the previous one in place).
pub fn import_office_template(
    conn: &Connection,
    vault: &Vault,
    key: &str,
    payload: &[u8],
    actor: &str,
) -> Result<OfficeTemplateImport> {
    require_official(key)?;
    let report = validate_office_template(key, payload)?;
    if !report.ok {
        audit_append_with_vault(
            conn,
            vault,
            actor,
            "office_template.rejected",
            "system",
            "0",
            &format!("{key} problems={}", report.problems.len()),
            "REQ-TPL-02",
        )?;
        return Err(msg(format!(
            "لم يُفعَّل القالب لأنه لم يجتز الفحص؛ بقي القالب السابق كما هو: {}",
            report.problems.join(" | ")
        )));
    }
    let digest = matn_domain::sha256_hex(payload);
    vault.put(&office_rel_path(key), payload, None)?;
    let mut records = office_records(conn)?;
    records.insert(
        key.to_string(),
        OfficeRecord {
            sha256: digest.clone(),
            bytes: payload.len() as i64,
            imported_at: matn_storage::utcnow(),
        },
    );
    save_office_records(conn, &records)?;
    let digest16: String = digest.chars().take(16).collect();
    audit_append_with_vault(
        conn,
        vault,
        actor,
        "office_template.import",
        "system",
        "0",
        &format!("{key} sha256={digest16}…"),
        "REQ-TPL-02",
    )?;
    Ok(OfficeTemplateImport {
        key: key.to_string(),
        warnings: report.warnings,
        status: office_template_status(conn, vault, key)?,
    })
}

/// Remove this type's customization and return to the bundled default.
/// The record goes first (the engine stops using the override at once),
/// then the vault file is deleted.
pub fn restore_default_template(
    conn: &Connection,
    vault: &Vault,
    key: &str,
    actor: &str,
) -> Result<OfficeTemplateStatus> {
    require_official(key)?;
    let mut records = office_records(conn)?;
    if records.remove(key).is_some() {
        save_office_records(conn, &records)?;
        vault.delete(&office_rel_path(key))?;
        audit_append_with_vault(
            conn,
            vault,
            actor,
            "office_template.restore",
            "system",
            "0",
            &format!("{key} → default"),
            "REQ-TPL-02",
        )?;
    }
    office_template_status(conn, vault, key)
}

/// The active office copy for download — refused when no intact
/// customization exists.
pub fn download_office_template_bytes(
    conn: &Connection,
    vault: &Vault,
    key: &str,
) -> Result<Vec<u8>> {
    require_official(key)?;
    match office_template_bytes(conn, vault, key)? {
        Some(data) => Ok(data),
        None => Err(msg("لا يوجد قالب مكتب مفعّل لهذا النوع")),
    }
}

// ---------------------------------------------------------------------------
// OPC package integrity (mirror of docx_package.package_problems)
// ---------------------------------------------------------------------------

fn child_attr<'a>(el: &'a Element, local: &str) -> Option<&'a str> {
    el.attrs
        .iter()
        .find(|(n, _, _)| n.local == local)
        .map(|(_, _, v)| v.as_str())
}

fn walk_elements<'a>(el: &'a Element, out: &mut Vec<&'a Element>) {
    out.push(el);
    for c in &el.children {
        if let Node::Element(child) = c {
            walk_elements(child, out);
        }
    }
}

/// POSIX path normalization for relative relationship targets.
fn normpath_posix(path: &str) -> String {
    let absolute = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().map_or(false, |p| *p != "..") {
                    parts.pop();
                } else if !absolute {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let joined = parts.join("/");
    if absolute {
        format!("/{joined}")
    } else if joined.is_empty() {
        ".".to_string()
    } else {
        joined
    }
}

fn root_problems(name: &str, data: &[u8]) -> Vec<String> {
    let doc = match parse_xml(data) {
        Ok(d) => d,
        Err(e) => return vec![format!("{name}: malformed XML ({e})")],
    };
    let declared: BTreeSet<&str> = doc.root.decls.iter().map(|(p, _)| p.as_str()).collect();
    let mut problems = Vec::new();
    for (qname, prefix, value) in &doc.root.attrs {
        if qname.local == "Ignorable" && (qname.uri == MC_NS || prefix == "mc") {
            for p in value.split_whitespace() {
                if !declared.contains(p) {
                    problems.push(format!("{name}: undeclared mc:Ignorable prefix {p}"));
                }
            }
        }
    }
    problems
}

/// Structural defects that make Word refuse or repair the file; `[]` if sound.
pub fn package_problems(payload: &[u8]) -> Vec<String> {
    let entries = match zip_read_entries(payload) {
        Ok(e) => e,
        Err(_) => return vec!["not a ZIP archive".to_string()],
    };
    let mut problems: Vec<String> = Vec::new();
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for e in &entries {
        *counts.entry(e.name.as_str()).or_default() += 1;
    }
    for (name, count) in &counts {
        if *count > 1 {
            problems.push(format!("{name}: duplicate part"));
        }
    }
    let names: BTreeSet<&str> = counts.keys().copied().collect();
    for required in [CONTENT_TYPES_PART, DOCUMENT_PART] {
        if !names.contains(required) {
            problems.push(format!("{required}: missing part"));
        }
    }
    for e in &entries {
        if e.name.ends_with('/') {
            continue;
        }
        let ok = match zip_entry_data(e) {
            Ok(d) => crate::docx_engine::crc32(&d) == e.crc,
            Err(_) => false,
        };
        if !ok {
            problems.push(format!("{}: CRC error", e.name));
            break;
        }
    }
    if !problems.is_empty() {
        return problems;
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for e in &entries {
        if e.name.ends_with('/') {
            continue;
        }
        if let Ok(data) = zip_entry_data(e) {
            files.entry(e.name.clone()).or_insert(data);
        }
    }
    for (name, data) in &files {
        if name.ends_with(".xml") || name.ends_with(".rels") {
            problems.extend(root_problems(name, data));
        }
    }
    if !problems.is_empty() {
        return problems;
    }

    // Content types: every override must name a real part, and every part
    // must be declared (by override or by extension default).
    let (mut defaults, mut overrides) = (BTreeSet::new(), BTreeSet::new());
    if let Ok(doc) = parse_xml(&files[CONTENT_TYPES_PART]) {
        for child in &doc.root.children {
            if let Node::Element(el) = child {
                match el.name.local.as_str() {
                    "Default" => {
                        if let Some(ext) = child_attr(el, "Extension") {
                            defaults.insert(ext.to_lowercase());
                        }
                    }
                    "Override" => {
                        if let Some(pn) = child_attr(el, "PartName") {
                            overrides.insert(pn.trim_start_matches('/').to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    let file_set: BTreeSet<String> = files.keys().cloned().collect();
    for name in overrides.difference(&file_set) {
        problems.push(format!("{name}: content type declared for a missing part"));
    }
    for name in &file_set {
        if name == CONTENT_TYPES_PART || overrides.contains(name) {
            continue;
        }
        let ext = name.rsplit('.').next().unwrap_or("").to_lowercase();
        if !defaults.contains(&ext) {
            problems.push(format!("{name}: no content type"));
        }
    }

    // Relationships: targets must exist; ids used by the owner part must
    // be declared in its rels.
    let rels_names: Vec<String> = files
        .keys()
        .filter(|n| n.ends_with(".rels"))
        .cloned()
        .collect();
    for name in &rels_names {
        let data = &files[name];
        let Some(idx) = name.rfind("_rels/") else {
            continue;
        };
        let folder = &name[..idx];
        let leaf = &name[idx + 6..];
        let owner_name = format!("{folder}{}", leaf.strip_suffix(".rels").unwrap_or(leaf));
        let doc = match parse_xml(data) {
            Ok(d) => d,
            Err(_) => continue,
        };
        let mut ids: BTreeSet<String> = BTreeSet::new();
        for child in &doc.root.children {
            if let Node::Element(el) = child {
                if el.name.local != "Relationship" {
                    continue;
                }
                let id = child_attr(el, "Id").unwrap_or("").to_string();
                ids.insert(id.clone());
                let target = child_attr(el, "Target").unwrap_or("");
                let mode = child_attr(el, "TargetMode").unwrap_or("");
                if mode == "External" || target.is_empty() {
                    continue;
                }
                let path = if target.starts_with('/') {
                    target.trim_start_matches('/').to_string()
                } else {
                    normpath_posix(&format!("{folder}{target}"))
                };
                if !file_set.contains(&path) {
                    problems.push(format!("{name}: {id} points to missing {path}"));
                }
            }
        }
        if let Some(owner_data) = files.get(&owner_name) {
            if let Ok(owner_doc) = parse_xml(owner_data) {
                let mut all: Vec<&Element> = Vec::new();
                walk_elements(&owner_doc.root, &mut all);
                let mut used: BTreeSet<String> = BTreeSet::new();
                for el in all {
                    for (qname, prefix, value) in &el.attrs {
                        if qname.uri == R_NS || prefix == "r" {
                            used.insert(value.clone());
                        }
                    }
                }
                for rid in used.difference(&ids) {
                    if !rid.is_empty() {
                        problems.push(format!("{owner_name}: unresolved relationship {rid}"));
                    }
                }
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;
    use matn_storage::open_memory;
    use std::path::PathBuf;

    fn setup(tag: &str) -> (Connection, Vault, PathBuf) {
        let conn = open_memory().unwrap();
        let base =
            std::env::temp_dir().join(format!("matn-office-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let vault = Vault::plain(base.join("vault")).unwrap();
        (conn, vault, base)
    }

    #[test]
    fn bundled_acte_validates_and_roundtrips() {
        let (conn, vault, base) = setup("roundtrip");
        let acte = matn_templates::bundled_template_bytes("acte")
            .unwrap()
            .to_vec();

        let report = validate_office_template("acte", &acte).unwrap();
        assert!(report.ok, "problems: {:?}", report.problems);
        assert_eq!(
            office_template_status(&conn, &vault, "acte")
                .unwrap()
                .source,
            "default"
        );
        assert!(office_template_fingerprints(&conn, &vault)
            .unwrap()
            .is_empty());
        assert!(download_office_template_bytes(&conn, &vault, "acte").is_err());

        let imported = import_office_template(&conn, &vault, "acte", &acte, "local").unwrap();
        assert_eq!(imported.status.office_state, "active");
        assert_eq!(imported.status.source, "office");
        assert_eq!(
            effective_template_bytes(&conn, &vault, "acte").unwrap(),
            acte
        );
        let fps = office_template_fingerprints(&conn, &vault).unwrap();
        assert_eq!(
            fps.get("acte").map(|s| s.as_str()),
            Some(matn_domain::sha256_hex(&acte).as_str())
        );
        assert_eq!(
            download_office_template_bytes(&conn, &vault, "acte").unwrap(),
            acte
        );

        let status = restore_default_template(&conn, &vault, "acte", "local").unwrap();
        assert_eq!(status.source, "default");
        assert_eq!(status.office_state, "none");
        assert!(office_template_fingerprints(&conn, &vault)
            .unwrap()
            .is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn garbage_and_corrupt_payloads_rejected() {
        let (conn, vault, base) = setup("reject");
        let report = validate_office_template("acte", b"not a zip at all").unwrap();
        assert!(!report.ok);
        assert!(
            report.problems[0].starts_with("ملف DOCX غير سليم"),
            "unexpected: {:?}",
            report.problems
        );
        assert!(
            import_office_template(&conn, &vault, "acte", b"not a zip at all", "local").is_err()
        );
        assert_eq!(
            office_template_status(&conn, &vault, "acte")
                .unwrap()
                .office_state,
            "none"
        );

        // Corrupt one byte mid-archive → CRC/structure failure, still rejected.
        let mut corrupt = matn_templates::bundled_template_bytes("acte")
            .unwrap()
            .to_vec();
        let mid = corrupt.len() / 3;
        corrupt[mid] ^= 0xFF;
        let report = validate_office_template("acte", &corrupt).unwrap();
        assert!(
            !report.ok,
            "corrupt payload unexpectedly validated: {:?}",
            report.problems
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn structure_problems_mirror() {
        let names = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(structure_problems(&names(&["block", "titre", "clause", "/block"])).is_empty());
        let p = structure_problems(&names(&["if:x", "block", "/if"]));
        assert_eq!(p[0].reason, "mismatched-nesting");
        assert_eq!(p[0].open, vec!["block".to_string()]);
        let p = structure_problems(&names(&["block"]));
        assert_eq!(p[0].reason, "unclosed-block");
        assert_eq!(p[0].open, vec!["block".to_string()]);
        let p = structure_problems(&names(&["else"]));
        assert_eq!(p[0].reason, "else-outside-if");
        let p = structure_problems(&names(&["/each"]));
        assert_eq!(p[0].reason, "close-without-open");
    }
}
