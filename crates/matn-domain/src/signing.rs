//! Signing dates — ordered signing-date list per depot with a
//! configurable selection rule. Port of the pure parts of
//! `approval_service.py` (`signing_date_rule`, `set_signing_dates`
//! cleaning, `resolve_signing_date`).

use matn_arabic::parse_date;

pub const SIGNING_DATE_RULES: [&str; 3] = ["last", "first", "designated"];

pub fn signing_date_rule_label(rule: &str) -> &'static str {
    match rule {
        "last" => "آخر تاريخ إمضاء",
        "first" => "أول تاريخ إمضاء",
        "designated" => "التاريخ المعيّن (المحدَّد)",
        _ => "",
    }
}

pub fn sanitize_rule(rule: &str) -> &'static str {
    match rule {
        "first" => "first",
        "designated" => "designated",
        _ => "last",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigningDateEntry {
    pub seq: i64,
    pub signed_at: String,
    pub party_label: String,
    pub note: String,
    pub is_designated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SigningDateInput {
    pub signed_at: String,
    pub party_label: String,
    pub note: String,
    pub is_designated: bool,
}

/// Clean a raw signing-date list exactly as `set_signing_dates` does:
/// digits normalized, each date must parse, only the first designated
/// flag sticks, party_label ≤120 chars, note ≤300 chars.
pub fn clean_signing_dates(inputs: &[SigningDateInput]) -> Result<Vec<SigningDateEntry>, String> {
    let mut cleaned: Vec<SigningDateEntry> = Vec::new();
    let mut designated_seen = false;
    for (idx, item) in inputs.iter().enumerate() {
        let n = idx + 1;
        let raw_date = matn_arabic::normalize_digits(item.signed_at.trim());
        if raw_date.is_empty() {
            return Err(format!("تاريخ الإمضاء #{n} فارغ"));
        }
        let parsed =
            parse_date(&raw_date).map_err(|_| format!("تاريخ الإمضاء #{n} غير صالح: {raw_date}"))?;
        let is_des = item.is_designated && !designated_seen;
        if is_des {
            designated_seen = true;
        }
        cleaned.push(SigningDateEntry {
            seq: n as i64,
            signed_at: parsed.iso(),
            party_label: item.party_label.trim().chars().take(120).collect(),
            note: item.note.trim().chars().take(300).collect(),
            is_designated: is_des,
        });
    }
    Ok(cleaned)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSigning {
    pub date: String,
    pub rule: String,
    pub rule_label: String,
    pub office_default_rule: String,
    pub override_rule: String,
    /// "signing_date" | "acte" | ""
    pub source: String,
    pub selected_index: Option<usize>,
    pub missing_designated: bool,
}

/// Port of `resolve_signing_date` (without the depot/acte lookups —
/// the caller passes the already-loaded rows).
pub fn resolve_signing_date(
    office_default_rule: &str,
    override_rule: &str,
    dates: &[SigningDateEntry],
    acte_date: Option<&str>,
) -> ResolvedSigning {
    let default_rule = sanitize_rule(office_default_rule).to_string();
    let override_clean = override_rule.trim().to_string();
    let rule = if SIGNING_DATE_RULES.contains(&override_clean.as_str()) {
        override_clean.clone()
    } else {
        default_rule.clone()
    };

    let mut selected_index: Option<usize> = None;
    let mut missing_designated = false;
    if !dates.is_empty() {
        if rule == "first" {
            selected_index = Some(0);
        } else if rule == "designated" {
            selected_index = dates.iter().position(|d| d.is_designated);
            if selected_index.is_none() {
                missing_designated = true;
            }
        } else {
            selected_index = Some(dates.len() - 1);
        }
    }

    let base = |date: String, source: &str, sel: Option<usize>, missing: bool| ResolvedSigning {
        date,
        rule: rule.clone(),
        rule_label: signing_date_rule_label(&rule).to_string(),
        office_default_rule: default_rule.clone(),
        override_rule: override_clean.clone(),
        source: source.to_string(),
        selected_index: sel,
        missing_designated: missing,
    };

    if let Some(i) = selected_index {
        return base(dates[i].signed_at.clone(), "signing_date", Some(i), false);
    }
    if !missing_designated {
        if let Some(d) = acte_date {
            if !d.trim().is_empty() {
                return base(d.to_string(), "acte", None, false);
            }
        }
    }
    base(String::new(), "", None, missing_designated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(seq: i64, date: &str, designated: bool) -> SigningDateEntry {
        SigningDateEntry {
            seq,
            signed_at: date.into(),
            party_label: String::new(),
            note: String::new(),
            is_designated: designated,
        }
    }

    #[test]
    fn rules_first_last_designated() {
        let dates = vec![
            entry(1, "2026-01-01", false),
            entry(2, "2026-02-02", true),
            entry(3, "2026-03-03", false),
        ];
        assert_eq!(
            resolve_signing_date("last", "", &dates, None).date,
            "2026-03-03"
        );
        assert_eq!(
            resolve_signing_date("first", "", &dates, None).date,
            "2026-01-01"
        );
        let r = resolve_signing_date("last", "designated", &dates, None);
        assert_eq!(r.date, "2026-02-02");
        assert_eq!(r.source, "signing_date");
        assert_eq!(r.rule, "designated");
        assert_eq!(r.rule_label, "التاريخ المعيّن (المحدَّد)");
        // Unknown override falls back to the office default.
        assert_eq!(
            resolve_signing_date("first", "bogus", &dates, None).date,
            "2026-01-01"
        );
        // Unknown default sanitizes to "last".
        assert_eq!(
            resolve_signing_date("bogus", "", &dates, None).date,
            "2026-03-03"
        );
    }

    #[test]
    fn designated_missing_blocks_acte_fallback() {
        let dates = vec![entry(1, "2026-01-01", false)];
        let r = resolve_signing_date("designated", "", &dates, Some("2025-12-31"));
        assert_eq!(r.date, "");
        assert!(r.missing_designated);
        // With rule=last the acte date is only a fallback when no dates exist.
        let r = resolve_signing_date("last", "", &[], Some("2025-12-31"));
        assert_eq!(r.date, "2025-12-31");
        assert_eq!(r.source, "acte");
        let r = resolve_signing_date("last", "", &[], None);
        assert_eq!(r.date, "");
        assert_eq!(r.source, "");
    }

    #[test]
    fn cleaning_validates_and_dedupes_designated() {
        let inputs = vec![
            SigningDateInput {
                signed_at: "04/03/2026".into(),
                party_label: " الطرف الأول ".into(),
                note: String::new(),
                is_designated: true,
            },
            SigningDateInput {
                signed_at: "2026-03-05".into(),
                party_label: String::new(),
                note: String::new(),
                is_designated: true,
            },
        ];
        let cleaned = clean_signing_dates(&inputs).unwrap();
        assert_eq!(cleaned[0].signed_at, "2026-03-04");
        assert_eq!(cleaned[0].party_label, "الطرف الأول");
        assert!(cleaned[0].is_designated);
        assert!(!cleaned[1].is_designated);

        let bad = vec![SigningDateInput {
            signed_at: "2026-13-01".into(),
            party_label: String::new(),
            note: String::new(),
            is_designated: false,
        }];
        assert!(clean_signing_dates(&bad).unwrap_err().contains("غير صالح"));
        let empty = vec![SigningDateInput {
            signed_at: "  ".into(),
            party_label: String::new(),
            note: String::new(),
            is_designated: false,
        }];
        assert!(clean_signing_dates(&empty).unwrap_err().contains("فارغ"));
    }
}
