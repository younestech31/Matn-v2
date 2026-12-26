//! Deterministic offline linguistic reviewer — port of the `analyze` /
//! `apply_suggestions` part of `arabic_linguist.py`.
//!
//! Zero network, zero AI: punctuation spacing cleanup and duplicated
//! preposition removal, never touching `[variables]`. Suggestions that
//! touch a sensitive clause (person/amount/date-bound variables) need
//! explicit confirmation before applying.

use crate::editor_ops::{parse_clauses, serialize_clauses, ClauseDict};
use std::collections::{BTreeMap, BTreeSet};

pub const SENSITIVE_VTYPES: [&str; 7] = [
    "person",
    "witness",
    "legal_person",
    "amount",
    "date_letters",
    "date_digits",
    "area",
];

const DUP_PREPS: [&str; 8] = ["في", "من", "على", "إلى", "عن", "أن", "أو", "مع"];

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VariableTypeInfo {
    pub name: String,
    pub vtype: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BoundRole {
    /// Snapshot kind of the bound entity ("group", "natural", ...).
    pub snapshot_kind: String,
    pub role_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub id: String,
    pub clause_pos: usize,
    pub clause_title: String,
    pub kind: String,
    pub severity: String,
    pub title: String,
    pub reason: String,
    pub before: String,
    pub after: String,
    pub sensitive: bool,
    pub sensitive_labels: Vec<String>,
    pub applicable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinguistReport {
    pub count: usize,
    pub applicable_count: usize,
    pub sensitive_count: usize,
    pub suggestions: Vec<Suggestion>,
}

// ---------------------------------------------------------------------------
// Token-protected segment mapping (TOKEN_OR_BOLD_RE split)
// ---------------------------------------------------------------------------

/// Split into (segment, protected) parts: `[...]` tokens (inner 1–60 chars,
/// no brackets/newline) and literal `**` markers are protected.
fn split_protected(text: &str) -> Vec<(String, bool)> {
    let bytes = text.as_bytes();
    let mut parts: Vec<(String, bool)> = Vec::new();
    let mut cur_start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'[' {
            if let Some(close_rel) = text[i + 1..].find(']') {
                let inner = &text[i + 1..i + 1 + close_rel];
                let inner_chars = inner.chars().count();
                if (1..=60).contains(&inner_chars) && !inner.contains('[') && !inner.contains('\n')
                {
                    if cur_start < i {
                        parts.push((text[cur_start..i].to_string(), false));
                    }
                    let end = i + 1 + close_rel + 1;
                    parts.push((text[i..end].to_string(), true));
                    i = end;
                    cur_start = i;
                    continue;
                }
            }
        }
        if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'*') {
            if let Some(close_rel) = text[i + 2..].find("**") {
                if cur_start < i {
                    parts.push((text[cur_start..i].to_string(), false));
                }
                let end = i + 2 + close_rel + 2;
                parts.push((text[i..end].to_string(), true));
                i = end;
                cur_start = i;
                continue;
            }
            // An unmatched bold marker is preserved as a protected token;
            // do not run whitespace normalization across the marker.
            if cur_start < i {
                parts.push((text[cur_start..i].to_string(), false));
            }
            parts.push(("**".to_string(), true));
            i += 2;
            cur_start = i;
            continue;
        }
        // Advance one UTF-8 char.
        let ch_len = text[i..].chars().next().map(|c| c.len_utf8()).unwrap_or(1);
        i += ch_len;
    }
    if cur_start < text.len() {
        parts.push((text[cur_start..].to_string(), false));
    }
    parts
}

fn map_outside_tokens(text: &str, f: &dyn Fn(&str) -> String) -> String {
    let mut out = String::new();
    for (seg, protected) in split_protected(text) {
        if protected || seg.is_empty() {
            out.push_str(&seg);
        } else {
            out.push_str(&f(&seg));
        }
    }
    out
}

const SPACE_BEFORE_PUNCT: [char; 6] = ['،', '؛', '.', '؟', '!', ':'];

fn clean_line(line: &str) -> String {
    // 1) Collapse runs of 2+ ASCII spaces to one.
    let mut collapsed = String::with_capacity(line.len());
    let mut prev_space = false;
    for ch in line.chars() {
        if ch == ' ' {
            if prev_space {
                continue;
            }
            prev_space = true;
        } else {
            prev_space = false;
        }
        collapsed.push(ch);
    }
    // 2) Remove spaces before Arabic punctuation.
    let chars: Vec<char> = collapsed.chars().collect();
    let mut step2 = String::with_capacity(collapsed.len());
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == ' ' {
            let mut j = i;
            while j < chars.len() && chars[j] == ' ' {
                j += 1;
            }
            if j < chars.len() && SPACE_BEFORE_PUNCT.contains(&chars[j]) {
                // drop the space run
            } else {
                for _ in i..j {
                    step2.push(' ');
                }
            }
            i = j;
            continue;
        }
        step2.push(chars[i]);
        i += 1;
    }
    // 3) Add a space after ،/؛ when the next char is in the Arabic block.
    let chars: Vec<char> = step2.chars().collect();
    let mut out = String::with_capacity(step2.len() + 4);
    for (idx, ch) in chars.iter().enumerate() {
        out.push(*ch);
        if (*ch == '،' || *ch == '؛') {
            if let Some(next) = chars.get(idx + 1) {
                if ('\u{0600}'..='\u{06FF}').contains(next) {
                    out.push(' ');
                }
            }
        }
    }
    out
}

/// ضبط المسافات وعلامات الترقيم العربية (خارج الرموز المحمية).
pub fn clean_spacing(text: &str) -> String {
    map_outside_tokens(text, &|seg: &str| {
        seg.split('\n')
            .map(clean_line)
            .collect::<Vec<_>>()
            .join("\n")
    })
}

/// حذف تكرار حرف الجر أو الأداة المتجاور (مثل «في في» → «في»).
pub fn dedup_prepositions(text: &str) -> String {
    map_outside_tokens(text, &|seg: &str| dedup_segment(seg))
}

fn is_ws(ch: char) -> bool {
    ch.is_whitespace()
}

fn dedup_segment(seg: &str) -> String {
    let chars: Vec<char> = seg.chars().collect();
    let mut out: Vec<char> = Vec::with_capacity(chars.len());
    let mut i = 0usize;
    while i < chars.len() {
        // Prefix: start, whitespace, ، or ؛
        let prefix_ok = i == 0 || is_ws(chars[i - 1]) || chars[i - 1] == '،' || chars[i - 1] == '؛';
        let mut matched: Option<(usize, usize, usize)> = None; // (word_end, dup_end, _)
        if prefix_ok {
            for prep in DUP_PREPS {
                let plen = prep.chars().count();
                if i + plen > chars.len() {
                    continue;
                }
                let word: String = chars[i..i + plen].iter().collect();
                if word != prep {
                    continue;
                }
                // \s+ then the same word again.
                let mut j = i + plen;
                let ws_start = j;
                while j < chars.len() && is_ws(chars[j]) {
                    j += 1;
                }
                if j == ws_start || j + plen > chars.len() {
                    continue;
                }
                let dup: String = chars[j..j + plen].iter().collect();
                if dup != prep {
                    continue;
                }
                // Lookahead: end, whitespace, ، ؛ .
                let after = j + plen;
                let look_ok = after >= chars.len()
                    || is_ws(chars[after])
                    || chars[after] == '،'
                    || chars[after] == '؛'
                    || chars[after] == '.';
                if look_ok {
                    matched = Some((i + plen, after, 0));
                    break;
                }
            }
        }
        match matched {
            Some((word_end, dup_end, _)) => {
                out.extend_from_slice(&chars[i..word_end]);
                i = dup_end;
            }
            None => {
                out.push(chars[i]);
                i += 1;
            }
        }
    }
    out.into_iter().collect()
}

// ---------------------------------------------------------------------------
// Group agreement check
// ---------------------------------------------------------------------------

struct AgreementNote {
    singular: &'static str,
    suggested: &'static str,
    message: String,
}

fn check_group_agreement(
    body: &str,
    bound_roles: &BTreeMap<String, BoundRole>,
) -> Vec<AgreementNote> {
    const PATTERNS: [(&str, &str, &str); 6] = [
        ("seller", "البائع", "البائعون / البائعين"),
        ("buyer", "المشتري", "المشترون / المشترين"),
        ("owner", "المؤجر", "المؤجرون / المؤجرين"),
        ("tenant", "المستأجر", "المستأجرون / المستأجرين"),
        ("debtor", "المدين", "المدينون / المدينين"),
        ("lender", "الدائن", "الدائنون / الدائنين"),
    ];
    let mut notes = Vec::new();
    for (_key, singular, suggested) in PATTERNS {
        let bare = singular.strip_prefix("ال").unwrap_or(singular);
        let has_group = bound_roles
            .values()
            .any(|b| b.snapshot_kind == "group" && b.role_label.contains(bare));
        if has_group && body.contains(singular) {
            notes.push(AgreementNote {
                singular,
                suggested,
                message: format!(
                    "تم ربط مجموعة/شركاء بهذا الدور لكن البند يستخدم المفرد «{singular}» — يُنصح بمراجعته إلى «{suggested}»."
                ),
            });
        }
    }
    notes
}

// ---------------------------------------------------------------------------
// analyze / apply
// ---------------------------------------------------------------------------

fn clause_var_names(body: &str) -> Vec<String> {
    crate::bracket_tokens(body)
        .iter()
        .map(|t| t.name.clone())
        .collect()
}

pub fn analyze(
    markdown: &str,
    variables: &[VariableTypeInfo],
    bound_roles: &BTreeMap<String, BoundRole>,
) -> LinguistReport {
    let vtype_by_name: BTreeMap<String, String> = variables
        .iter()
        .map(|v| {
            (
                v.name.clone(),
                if v.vtype.is_empty() {
                    "text".to_string()
                } else {
                    v.vtype.clone()
                },
            )
        })
        .collect();
    let bound_set: BTreeSet<&str> = bound_roles.keys().map(|k| k.as_str()).collect();
    let clauses = parse_clauses(markdown);
    let mut suggestions: Vec<Suggestion> = Vec::new();

    for clause in &clauses {
        let pos = clause.position;
        let title = if clause.title.is_empty() {
            format!("البند {}", pos + 1)
        } else {
            clause.title.clone()
        };
        let body = &clause.body;
        let var_names = clause_var_names(body);
        let sensitive_labels: Vec<String> = {
            let mut set: BTreeSet<String> = BTreeSet::new();
            for vn in &var_names {
                let vtype = vtype_by_name.get(vn).map(|s| s.as_str()).unwrap_or("text");
                if SENSITIVE_VTYPES.contains(&vtype) || bound_set.contains(vn.as_str()) {
                    set.insert(vn.clone());
                }
            }
            set.into_iter().collect()
        };
        let sensitive = !sensitive_labels.is_empty();

        let punct_fixed = clean_spacing(body);
        if punct_fixed != *body {
            suggestions.push(Suggestion {
                id: format!("c{pos}:punctuation"),
                clause_pos: pos,
                clause_title: title.clone(),
                kind: "punctuation".into(),
                severity: "suggest".into(),
                title: "ضبط المسافات وعلامات الترقيم العربية".into(),
                reason: "إزالة الفراغات المكررة أو السابقة لعلامات الترقيم مع إبقاء [المتغيرات] ثابتة تمامًا.".into(),
                before: body.clone(),
                after: punct_fixed,
                sensitive,
                sensitive_labels: sensitive_labels.clone(),
                applicable: true,
            });
        }

        let dedup_fixed = dedup_prepositions(body);
        if dedup_fixed != *body {
            suggestions.push(Suggestion {
                id: format!("c{pos}:repetition"),
                clause_pos: pos,
                clause_title: title.clone(),
                kind: "repetition".into(),
                severity: "suggest".into(),
                title: "حذف تكرار حرف الجر أو الأداة".into(),
                reason:
                    "تم رصد تكرار متجاور (مثل «في في» أو «من من») مع إبقاء [المتغيرات] دون مساس."
                        .into(),
                before: body.clone(),
                after: dedup_fixed,
                sensitive,
                sensitive_labels: sensitive_labels.clone(),
                applicable: true,
            });
        }

        for note in check_group_agreement(body, bound_roles) {
            suggestions.push(Suggestion {
                id: format!("c{pos}:agreement:{}", note.singular),
                clause_pos: pos,
                clause_title: title.clone(),
                kind: "agreement".into(),
                severity: "warn".into(),
                title: format!("مراجعة المطابقة العددية لـ «{}»", note.singular),
                reason: note.message,
                before: body.clone(),
                after: body.clone(),
                sensitive: true,
                sensitive_labels: if sensitive_labels.is_empty() {
                    vec![note.singular.to_string()]
                } else {
                    sensitive_labels.clone()
                },
                applicable: false,
            });
        }
    }

    let applicable_count = suggestions.iter().filter(|s| s.applicable).count();
    let sensitive_count = suggestions.iter().filter(|s| s.sensitive).count();
    LinguistReport {
        count: suggestions.len(),
        applicable_count,
        sensitive_count,
        suggestions,
    }
}

/// Apply explicitly selected deterministic suggestions. Refuses sensitive
/// ones without confirmation. Returns (new markdown, applied count).
pub fn apply_suggestions(
    markdown: &str,
    suggestion_ids: &[String],
    confirmed_sensitive: bool,
    variables: &[VariableTypeInfo],
) -> Result<(String, usize), String> {
    let report = analyze(markdown, variables, &BTreeMap::new());
    let wanted: BTreeSet<&str> = suggestion_ids.iter().map(|s| s.as_str()).collect();
    let mut clauses: Vec<ClauseDict> = parse_clauses(markdown);
    let mut applied = 0usize;

    for item in &report.suggestions {
        if !wanted.contains(item.id.as_str()) || !item.applicable {
            continue;
        }
        if item.sensitive && !confirmed_sensitive {
            return Err(format!(
                "الاقتراح في «{}» يمسّ بندًا حساسًا — يتطلب تأكيدًا صريحًا.",
                item.clause_title
            ));
        }
        let pos = item.clause_pos;
        if pos < clauses.len() {
            if item.kind == "punctuation" {
                clauses[pos].body = clean_spacing(&clauses[pos].body);
                applied += 1;
            } else if item.kind == "repetition" {
                clauses[pos].body = dedup_prepositions(&clauses[pos].body);
                applied += 1;
            }
        }
    }
    Ok((serialize_clauses(&clauses, false), applied))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Golden: ce.arabic_linguist on this exact markdown/variables.
    const MD: &str = "# حضر\nحضر السيد  [البائع] في في وهران ،ثم قبض الثمن [الثمن].\n# أحكام\nنص من منظم  مع زيادة.";

    fn vars() -> Vec<VariableTypeInfo> {
        vec![
            VariableTypeInfo {
                name: "الثمن".into(),
                vtype: "amount".into(),
            },
            VariableTypeInfo {
                name: "البائع".into(),
                vtype: "person".into(),
            },
        ]
    }

    #[test]
    fn golden_analyze() {
        let report = analyze(MD, &vars(), &BTreeMap::new());
        assert_eq!(report.count, 3);
        assert_eq!(report.applicable_count, 3);
        assert_eq!(report.sensitive_count, 2);

        let s0 = &report.suggestions[0];
        assert_eq!(s0.id, "c0:punctuation");
        assert_eq!(s0.kind, "punctuation");
        assert!(s0.sensitive);
        assert_eq!(s0.sensitive_labels, vec!["البائع", "الثمن"]);
        assert_eq!(
            s0.after,
            "حضر السيد [البائع] في في وهران، ثم قبض الثمن [الثمن]."
        );

        let s1 = &report.suggestions[1];
        assert_eq!(s1.id, "c0:repetition");
        assert_eq!(
            s1.after,
            "حضر السيد  [البائع] في وهران ،ثم قبض الثمن [الثمن]."
        );

        let s2 = &report.suggestions[2];
        assert_eq!(s2.id, "c1:punctuation");
        assert!(!s2.sensitive);
        assert_eq!(s2.after, "نص من منظم مع زيادة.");
    }

    #[test]
    fn golden_apply() {
        let ids = vec!["c0:punctuation".to_string(), "c0:repetition".to_string()];
        let (out, n) = apply_suggestions(MD, &ids, true, &vars()).unwrap();
        assert_eq!(n, 2);
        assert_eq!(out, "# حضر\nحضر السيد [البائع] في وهران، ثم قبض الثمن [الثمن].\n\n# أحكام\nنص من منظم  مع زيادة.\n");

        let err =
            apply_suggestions(MD, &["c0:punctuation".to_string()], false, &vars()).unwrap_err();
        assert_eq!(err, "الاقتراح في «حضر» يمسّ بندًا حساسًا — يتطلب تأكيدًا صريحًا.");
    }

    #[test]
    fn golden_group_agreement() {
        let mut bound = BTreeMap::new();
        bound.insert(
            "party1".to_string(),
            BoundRole {
                snapshot_kind: "group".into(),
                role_label: "البائعون".into(),
            },
        );
        let report = analyze("# أ\nحضر البائع اليوم", &[], &bound);
        assert_eq!(report.suggestions.len(), 1);
        let s = &report.suggestions[0];
        assert_eq!(s.id, "c0:agreement:البائع");
        assert_eq!(s.kind, "agreement");
        assert!(!s.applicable);
        assert!(s.sensitive);
    }

    #[test]
    fn protected_tokens_untouched() {
        // Double spaces inside [..] and ** are never modified.
        assert_eq!(
            clean_spacing("نص [اسم  متغير] و **نص  مهم** عادي"),
            "نص [اسم  متغير] و **نص  مهم** عادي"
        );
        assert_eq!(
            dedup_prepositions("[في في] في في المدينة"),
            "[في في] في المدينة"
        );
    }
}
