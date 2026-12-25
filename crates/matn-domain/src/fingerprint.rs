//! Deterministic draft fingerprint — port of
//! `draft_service._compute_draft_fingerprint`: canonical JSON
//! (sorted keys, compact separators, `ensure_ascii=False`, UTF-8)
//! over revision/markdown/variables/exclusions/signing dates/depot,
//! plus office-template fingerprints **only when the office has any**
//! (the key is omitted entirely otherwise, preserving legacy prints).
//! The digest is SHA-256 hex of that canonical encoding.

use crate::sha256::sha256_hex;
use crate::signing::SigningDateEntry;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq)]
pub struct FingerprintVariable {
    pub name: String,
    pub vtype: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DraftFingerprintInput {
    pub revision_no: i64,
    pub markdown: String,
    pub variables: Vec<FingerprintVariable>,
    pub exclusions: Vec<i64>,
    pub signing_dates: Vec<SigningDateEntry>,
    pub signing_date_rule: String,
    pub party1: String,
    pub party2: String,
    pub declared_value: f64,
    pub type_acte_id: Option<i64>,
    pub office_templates: Option<BTreeMap<String, String>>,
}

fn json_escape_into(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn json_string(text: &str) -> String {
    let mut out = String::new();
    json_escape_into(&mut out, text);
    out
}

/// Format an f64 the way Python's `json` does for typical money values
/// (`1000.0`, `0.5`). Exotic magnitudes (≥1e16 integral, exponents)
/// fall back to Rust's shortest display — declared values in deeds
/// never reach them.
fn python_float_json(v: f64) -> String {
    if v == 0.0 {
        return if v.is_sign_negative() {
            "-0.0".into()
        } else {
            "0.0".into()
        };
    }
    if v.fract() == 0.0 && v.abs() < 1e16 {
        return format!("{v:.1}");
    }
    format!("{v}")
}

/// Build the canonical JSON bytes exactly as the reference does.
pub fn canonical_fingerprint_json(input: &DraftFingerprintInput) -> String {
    let mut out = String::new();
    out.push('{');

    // "depot" (keys sorted: declared_value, party1, party2, type_acte_id)
    out.push_str("\"depot\":{");
    out.push_str(&format!(
        "\"declared_value\":{},",
        python_float_json(input.declared_value)
    ));
    out.push_str(&format!("\"party1\":{},", json_string(&input.party1)));
    out.push_str(&format!("\"party2\":{},", json_string(&input.party2)));
    match input.type_acte_id {
        Some(id) => out.push_str(&format!("\"type_acte_id\":{id}")),
        None => out.push_str("\"type_acte_id\":null"),
    }
    out.push_str("},");

    // "exclusions" sorted
    let mut exclusions = input.exclusions.clone();
    exclusions.sort();
    out.push_str("\"exclusions\":[");
    out.push_str(
        &exclusions
            .iter()
            .map(|n| n.to_string())
            .collect::<Vec<_>>()
            .join(","),
    );
    out.push_str("],");

    // "markdown"
    out.push_str(&format!("\"markdown\":{},", json_string(&input.markdown)));

    // "office_templates" — key present only when the office has entries
    if let Some(templates) = &input.office_templates {
        if !templates.is_empty() {
            out.push_str("\"office_templates\":{");
            let parts: Vec<String> = templates
                .iter()
                .map(|(k, v)| format!("{}:{}", json_string(k), json_string(v)))
                .collect();
            out.push_str(&parts.join(","));
            out.push_str("},");
        }
    }

    // "revision_no"
    out.push_str(&format!("\"revision_no\":{},", input.revision_no));

    // "signing_date_rule"
    out.push_str(&format!(
        "\"signing_date_rule\":{},",
        json_string(&input.signing_date_rule)
    ));

    // "signing_dates" (keys sorted: is_designated, party_label, seq, signed_at)
    out.push_str("\"signing_dates\":[");
    let dates: Vec<String> = input
        .signing_dates
        .iter()
        .map(|d| {
            format!(
                "{{\"is_designated\":{},\"party_label\":{},\"seq\":{},\"signed_at\":{}}}",
                if d.is_designated { 1 } else { 0 },
                json_string(&d.party_label),
                d.seq,
                json_string(&d.signed_at)
            )
        })
        .collect();
    out.push_str(&dates.join(","));
    out.push_str("],");

    // "variables" sorted by name (keys sorted: name, value, vtype)
    let mut variables = input.variables.clone();
    variables.sort_by(|a, b| a.name.cmp(&b.name));
    out.push_str("\"variables\":[");
    let vars: Vec<String> = variables
        .iter()
        .map(|v| {
            format!(
                "{{\"name\":{},\"value\":{},\"vtype\":{}}}",
                json_string(&v.name),
                json_string(&v.value),
                json_string(&v.vtype)
            )
        })
        .collect();
    out.push_str(&vars.join(","));
    out.push_str("]}");
    out
}

pub fn draft_fingerprint(input: &DraftFingerprintInput) -> String {
    sha256_hex(canonical_fingerprint_json(input).as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signing::SigningDateEntry;

    fn sample() -> DraftFingerprintInput {
        DraftFingerprintInput {
            revision_no: 1,
            markdown: "# بند\nالثمن [الثمن|amount_letters]".into(),
            variables: vec![FingerprintVariable {
                name: "الثمن".into(),
                vtype: "amount".into(),
                value: "1,5".into(),
            }],
            exclusions: vec![],
            signing_dates: vec![SigningDateEntry {
                seq: 1,
                signed_at: "2026-03-04".into(),
                party_label: String::new(),
                note: String::new(),
                is_designated: true,
            }],
            signing_date_rule: "last".into(),
            party1: "السيد أ".into(),
            party2: String::new(),
            declared_value: 1000.0,
            type_acte_id: Some(3),
            office_templates: None,
        }
    }

    #[test]
    fn golden_canonical_json_and_fingerprint() {
        // Expected values computed with Python json.dumps(..., sort_keys=True,
        // separators=(",", ":"), ensure_ascii=False) + hashlib.sha256.
        let input = sample();
        assert_eq!(
            canonical_fingerprint_json(&input),
            "{\"depot\":{\"declared_value\":1000.0,\"party1\":\"السيد أ\",\"party2\":\"\",\"type_acte_id\":3},\"exclusions\":[],\"markdown\":\"# بند\\nالثمن [الثمن|amount_letters]\",\"revision_no\":1,\"signing_date_rule\":\"last\",\"signing_dates\":[{\"is_designated\":1,\"party_label\":\"\",\"seq\":1,\"signed_at\":\"2026-03-04\"}],\"variables\":[{\"name\":\"الثمن\",\"value\":\"1,5\",\"vtype\":\"amount\"}]}"
        );
        assert_eq!(
            draft_fingerprint(&input),
            "a3f33aa40b88d04e203b400c8636463a3836e254be41bfe46fbb50777c72ebd5"
        );
    }

    #[test]
    fn office_key_omitted_when_empty_and_float_formats() {
        let mut input = sample();
        input.office_templates = Some(BTreeMap::new());
        assert!(!canonical_fingerprint_json(&input).contains("office_templates"));
        assert_eq!(python_float_json(0.0), "0.0");
        assert_eq!(python_float_json(0.5), "0.5");
        assert_eq!(python_float_json(-12.0), "-12.0");
        // Variable order in input does not matter (sorted by name).
        let mut a = sample();
        a.variables.push(FingerprintVariable {
            name: "أ".into(),
            vtype: "text".into(),
            value: "x".into(),
        });
        let mut b = a.clone();
        b.variables.reverse();
        assert_eq!(draft_fingerprint(&a), draft_fingerprint(&b));
    }
}
