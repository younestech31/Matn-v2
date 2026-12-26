//! Clause-level editing, variable refactoring, conditional rules and
//! structured diffs — port of `editor_ops.py`.
//!
//! Deferred: the `difflib`-style unified diff text in
//! `structured_diff` (the clause-aware items + summary are complete;
//! the unified body is left empty rather than faked).

use crate::{bracket_tokens, parse};
use matn_arabic::DecimalParts;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};

pub const ALIGN_VALUES: [&str; 4] = ["right", "center", "left", "justify"];
pub const RULE_OPS: [&str; 8] = ["nonempty", "empty", "eq", "neq", "gt", "gte", "lt", "lte"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClauseDict {
    pub position: usize,
    pub title: String,
    pub body: String,
    pub include_default: bool,
}

/// Serialize ordered clause dicts back into clean contract Markdown.
pub fn serialize_clauses(clauses: &[ClauseDict], allow_untitled: bool) -> String {
    let mut blocks: Vec<String> = Vec::new();
    for clause in clauses {
        let raw_title = clause.title.replace('\n', " ").trim().to_string();
        let body = clause.body.trim_matches('\n').to_string();
        if raw_title.is_empty() && allow_untitled {
            if !body.is_empty() {
                blocks.push(body);
            }
            continue;
        }
        let title = if raw_title.is_empty() {
            "بند جديد".to_string()
        } else {
            raw_title
        };
        if body.is_empty() {
            blocks.push(format!("# {title}"));
        } else {
            blocks.push(format!("# {title}\n{body}"));
        }
    }
    let joined = blocks.join("\n\n").trim().to_string();
    if joined.is_empty() {
        String::new()
    } else {
        format!("{joined}\n")
    }
}

pub fn parse_clauses(markdown: &str) -> Vec<ClauseDict> {
    let doc = parse(markdown, false);
    doc.clauses
        .iter()
        .map(|c| ClauseDict {
            position: c.position,
            title: c.title.clone(),
            body: c.body.clone(),
            include_default: c.include_default,
        })
        .collect()
}

fn new_clause(title: &str, body: &str) -> ClauseDict {
    let t = title.trim();
    ClauseDict {
        position: 0,
        title: if t.is_empty() {
            "بند جديد".into()
        } else {
            t.to_string()
        },
        body: body.trim_matches('\n').to_string(),
        include_default: true,
    }
}

pub fn add_clause(markdown: &str, title: &str, body: &str, after_pos: Option<i64>) -> String {
    let mut clauses = parse_clauses(markdown);
    let item = new_clause(title, body);
    match after_pos {
        Some(p) if p >= 0 && (p as usize) < clauses.len() => clauses.insert(p as usize + 1, item),
        _ => clauses.push(item),
    }
    serialize_clauses(&clauses, false)
}

pub fn update_clause(
    markdown: &str,
    pos: usize,
    title: Option<&str>,
    body: Option<&str>,
) -> Result<String, String> {
    let mut clauses = parse_clauses(markdown);
    if pos >= clauses.len() {
        return Err(format!("رقم البند غير صالح: {pos}"));
    }
    if let Some(t) = title {
        let cleaned = t.replace('\n', " ").trim().to_string();
        if !cleaned.is_empty() {
            clauses[pos].title = cleaned;
        }
    }
    if let Some(b) = body {
        clauses[pos].body = b.trim_matches('\n').to_string();
    }
    Ok(serialize_clauses(&clauses, false))
}

pub fn duplicate_clause(markdown: &str, pos: usize) -> Result<String, String> {
    let mut clauses = parse_clauses(markdown);
    if pos >= clauses.len() {
        return Err(format!("رقم البند غير صالح: {pos}"));
    }
    let src = clauses[pos].clone();
    clauses.insert(
        pos + 1,
        ClauseDict {
            position: 0,
            title: format!("{} (نسخة)", src.title),
            body: src.body,
            include_default: src.include_default,
        },
    );
    Ok(serialize_clauses(&clauses, false))
}

pub fn delete_clause(markdown: &str, pos: usize) -> Result<String, String> {
    let mut clauses = parse_clauses(markdown);
    if pos >= clauses.len() {
        return Err(format!("رقم البند غير صالح: {pos}"));
    }
    if clauses.len() <= 1 {
        return Err("لا يمكن حذف آخر بند في العقد".to_string());
    }
    clauses.remove(pos);
    Ok(serialize_clauses(&clauses, false))
}

pub fn move_clause(markdown: &str, from_pos: usize, to_pos: usize) -> Result<String, String> {
    let mut clauses = parse_clauses(markdown);
    if from_pos >= clauses.len() || to_pos >= clauses.len() {
        return Err("موضع البند خارج النطاق".to_string());
    }
    if from_pos != to_pos {
        let item = clauses.remove(from_pos);
        clauses.insert(to_pos, item);
    }
    Ok(serialize_clauses(&clauses, false))
}

// ---------------------------------------------------------------------------
// Variable refactoring
// ---------------------------------------------------------------------------

/// Rename `[old]` → `[new]` everywhere (filters preserved verbatim).
pub fn rename_variable(
    markdown: &str,
    old_name: &str,
    new_name: &str,
) -> Result<(String, usize), String> {
    let old_clean = old_name.trim();
    let new_clean = new_name.trim();
    if old_clean.is_empty() || new_clean.is_empty() {
        return Err("اسم المتغير لا يمكن أن يكون فارغًا".to_string());
    }
    if new_clean
        .chars()
        .any(|c| c == '[' || c == ']' || c == '|' || c == '\n')
    {
        return Err("اسم المتغير لا يجب أن يحتوي أقواسًا مربعة أو أسطرًا جديدة".to_string());
    }
    if old_clean == new_clean {
        return Ok((markdown.to_string(), 0));
    }
    let mut count = 0usize;
    let mut out = String::new();
    let mut cursor = 0usize;
    for token in bracket_tokens(markdown) {
        out.push_str(&markdown[cursor..token.start]);
        let inner = token.inner.trim();
        let (name_part, filters_part) = match inner.split_once('|') {
            Some((n, f)) => (n, Some(f)),
            None => (inner, None),
        };
        if name_part.trim() == old_clean {
            count += 1;
            match filters_part {
                Some(f) => out.push_str(&format!("[{new_clean}|{f}]")),
                None => out.push_str(&format!("[{new_clean}]")),
            }
        } else {
            out.push_str(&token.raw);
        }
        cursor = token.end;
    }
    out.push_str(&markdown[cursor..]);
    Ok((out, count))
}

/// Remove `[name]` placeholders, optionally replacing with static text.
pub fn remove_variable(
    markdown: &str,
    name: &str,
    replace_with: &str,
) -> Result<(String, usize), String> {
    let target = name.trim();
    if target.is_empty() {
        return Err("اسم المتغير مطلوب".to_string());
    }
    let mut count = 0usize;
    let mut out = String::new();
    let mut cursor = 0usize;
    for token in bracket_tokens(markdown) {
        out.push_str(&markdown[cursor..token.start]);
        if token.name == target {
            count += 1;
            out.push_str(replace_with);
        } else {
            out.push_str(&token.raw);
        }
        cursor = token.end;
    }
    out.push_str(&markdown[cursor..]);
    Ok((out, count))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub clause_pos: usize,
    pub clause_title: String,
    pub occurrence_in_clause: usize,
    pub snippet: String,
}

/// Every clause index & snippet where `[name]` appears (28-char radius).
pub fn variable_occurrences(markdown: &str, name: &str) -> Vec<Occurrence> {
    let target = name.trim();
    let mut out = Vec::new();
    for clause in parse_clauses(markdown) {
        let body_chars: Vec<char> = clause.body.chars().collect();
        for (idx, token) in bracket_tokens(&clause.body).into_iter().enumerate() {
            if token.name != target {
                continue;
            }
            let start_c = clause.body[..token.start].chars().count();
            let end_c = clause.body[..token.end].chars().count();
            let lo = start_c.saturating_sub(28);
            let hi = (end_c + 28).min(body_chars.len());
            let snippet: String = body_chars[lo..hi]
                .iter()
                .collect::<String>()
                .replace('\n', " ");
            out.push(Occurrence {
                clause_pos: clause.position,
                clause_title: clause.title.clone(),
                occurrence_in_clause: idx,
                snippet,
            });
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Conditional rules
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub var: String,
    pub op: String,
    pub value: String,
}

impl Default for Rule {
    fn default() -> Self {
        Self {
            var: String::new(),
            op: "nonempty".into(),
            value: String::new(),
        }
    }
}

fn decimal_cmp(a: &DecimalParts, b: &DecimalParts) -> Ordering {
    let a_neg = a.negative && !a.is_zero();
    let b_neg = b.negative && !b.is_zero();
    if a_neg != b_neg {
        return if a_neg {
            Ordering::Less
        } else {
            Ordering::Greater
        };
    }
    let mut ord = a.int_part.cmp(&b.int_part);
    if ord == Ordering::Equal {
        let width = a.frac.len().max(b.frac.len());
        let fa = format!("{:0>width$}", a.frac, width = width);
        let fb = format!("{:0>width$}", b.frac, width = width);
        ord = fa.cmp(&fb);
    }
    if a_neg {
        ord.reverse()
    } else {
        ord
    }
}

/// True when the clause should be VISIBLE under the rule (None rule → visible).
pub fn evaluate_rule(rule: Option<&Rule>, values: &BTreeMap<String, String>) -> bool {
    let Some(rule) = rule else { return true };
    let var_name = rule.var.trim();
    let op = if rule.op.trim().is_empty() {
        "nonempty"
    } else {
        rule.op.trim()
    };
    let expected = rule.value.trim();
    if var_name.is_empty() {
        return true;
    }
    let actual = values
        .get(var_name)
        .map(|v| v.trim().to_string())
        .unwrap_or_default();
    if op == "nonempty" {
        return !actual.is_empty();
    }
    if op == "empty" {
        return actual.is_empty();
    }
    if op == "eq" {
        return actual == expected;
    }
    if op == "neq" {
        return actual != expected;
    }
    let a_num = crate::parse_number(&actual);
    let b_num = crate::parse_number(expected);
    let (Some(a_num), Some(b_num)) = (a_num, b_num) else {
        return false;
    };
    let ord = decimal_cmp(&a_num, &b_num);
    match op {
        "gt" => ord == Ordering::Greater,
        "gte" => ord != Ordering::Less,
        "lt" => ord == Ordering::Less,
        "lte" => ord != Ordering::Greater,
        _ => true,
    }
}

/// (combined_excluded, rule_hidden), both sorted.
pub fn effective_exclusions(
    markdown: &str,
    manual_excluded: &[i64],
    rules: &BTreeMap<String, Rule>,
    values: &BTreeMap<String, String>,
) -> (Vec<i64>, Vec<i64>) {
    let manual: HashSet<i64> = manual_excluded.iter().copied().collect();
    let mut rule_hidden: HashSet<i64> = HashSet::new();
    for clause in parse_clauses(markdown) {
        let pos = clause.position as i64;
        if let Some(rule) = rules.get(&pos.to_string()) {
            if !evaluate_rule(Some(rule), values) {
                rule_hidden.insert(pos);
            }
        }
    }
    let mut combined: Vec<i64> = manual.union(&rule_hidden).copied().collect();
    combined.sort();
    let mut hidden: Vec<i64> = rule_hidden.into_iter().collect();
    hidden.sort();
    (combined, hidden)
}

// ---------------------------------------------------------------------------
// Structured diff
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffItem {
    pub status: String, // added | modified | unchanged | removed
    pub title: String,
    pub before: String,
    pub after: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DiffSummary {
    pub added: usize,
    pub modified: usize,
    pub unchanged: usize,
    pub removed: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructuredDiff {
    pub summary: DiffSummary,
    /// Non-unchanged items only (as in the reference).
    pub items: Vec<DiffItem>,
    /// Deferred: `difflib` unified text is not ported; see module doc.
    pub unified: String,
}

pub fn structured_diff(before_md: &str, after_md: &str) -> StructuredDiff {
    let before_clauses = parse_clauses(before_md);
    let after_clauses = parse_clauses(after_md);
    let mut before_map: HashMap<String, String> = HashMap::new();
    for c in &before_clauses {
        before_map.insert(c.title.clone(), c.body.clone());
    }

    let mut summary = DiffSummary::default();
    let mut items: Vec<DiffItem> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for c in &after_clauses {
        seen.insert(c.title.clone());
        match before_map.get(&c.title) {
            None => {
                summary.added += 1;
                items.push(DiffItem {
                    status: "added".into(),
                    title: c.title.clone(),
                    before: String::new(),
                    after: c.body.clone(),
                });
            }
            Some(prev) if prev.trim() != c.body.trim() => {
                summary.modified += 1;
                items.push(DiffItem {
                    status: "modified".into(),
                    title: c.title.clone(),
                    before: prev.clone(),
                    after: c.body.clone(),
                });
            }
            Some(_) => {
                summary.unchanged += 1;
            }
        }
    }
    for c in &before_clauses {
        if !seen.contains(&c.title) {
            summary.removed += 1;
            items.push(DiffItem {
                status: "removed".into(),
                title: c.title.clone(),
                before: c.body.clone(),
                after: String::new(),
            });
        }
    }
    StructuredDiff {
        summary,
        items,
        unified: String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    const MD: &str = "# حضر\nحضر [البائع]\n# الثمن\nقبض [البائع] الثمن [الثمن|amount_letters]";

    fn vals(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    // Golden cases computed from ce.editor_ops on this exact MD.
    #[test]
    fn golden_rename_and_occurrences() {
        let (renamed, count) = rename_variable(MD, "البائع", "السيد البائع").unwrap();
        assert_eq!(count, 2);
        assert_eq!(
            renamed,
            "# حضر\nحضر [السيد البائع]\n# الثمن\nقبض [السيد البائع] الثمن [الثمن|amount_letters]"
        );

        let occ = variable_occurrences(MD, "البائع");
        assert_eq!(occ.len(), 2);
        assert_eq!(occ[0].clause_pos, 0);
        assert_eq!(occ[0].clause_title, "حضر");
        assert_eq!(occ[1].clause_pos, 1);
        assert_eq!(occ[1].snippet, "قبض [البائع] الثمن [الثمن|amount_letters");
    }

    #[test]
    fn golden_rules() {
        let rule = Rule {
            var: "الثمن".into(),
            op: "gt".into(),
            value: "1,4".into(),
        };
        assert!(evaluate_rule(Some(&rule), &vals(&[("الثمن", "1,5")])));
        assert!(!evaluate_rule(Some(&rule), &vals(&[("الثمن", "1,4")])));
        assert!(evaluate_rule(None, &vals(&[])));
        let nonempty = Rule {
            var: "x".into(),
            op: "nonempty".into(),
            value: String::new(),
        };
        assert!(!evaluate_rule(Some(&nonempty), &vals(&[])));
        let eq = Rule {
            var: "x".into(),
            op: "eq".into(),
            value: "نعم".into(),
        };
        assert!(evaluate_rule(Some(&eq), &vals(&[("x", " نعم ")])));
        // Non-numeric comparison operand → hidden (false).
        let gt = Rule {
            var: "x".into(),
            op: "gt".into(),
            value: "abc".into(),
        };
        assert!(!evaluate_rule(Some(&gt), &vals(&[("x", "5")])));
    }

    #[test]
    fn clause_crud() {
        let added = add_clause(MD, "أحكام", "نص جديد", Some(1));
        assert!(added.contains("# أحكام"));
        assert!(added.find("# أحكام").unwrap() > added.find("# الثمن").unwrap());

        let updated = update_clause(MD, 0, Some("الحضور"), None).unwrap();
        assert!(updated.contains("# الحضور"));

        let dup = duplicate_clause(MD, 1).unwrap();
        assert!(dup.contains("# الثمن (نسخة)"));

        let deleted = delete_clause(MD, 1).unwrap();
        assert!(!deleted.contains("# الثمن"));

        assert!(delete_clause("# وحيد\nنص", 0).is_err());
        assert!(update_clause(MD, 9, Some("x"), None).is_err());

        let removed = remove_variable(MD, "البائع", "؟").unwrap();
        assert_eq!(removed.1, 2);
        assert!(!removed.0.contains("[البائع]"));
    }

    #[test]
    fn structured_diff_counts() {
        let after = "# حضر\nحضر [البائع]\n# الثمن\nمبلغ جديد\n# ختام\nنهاية";
        let diff = structured_diff(MD, after);
        assert_eq!(diff.summary.unchanged, 1);
        assert_eq!(diff.summary.modified, 1);
        assert_eq!(diff.summary.added, 1);
        assert_eq!(diff.items.len(), 2);
    }
}
