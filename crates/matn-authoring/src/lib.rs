//! Authoring layer — port of `authoring.py` from the original Matn core.
//!
//! Rules (reference study §2.4):
//! 1. No preamble before «حضر» — the frame lives in the DOCX template
//!    (a preamble is a *warning*, and blocks approval via the gate).
//! 2. `# ` at line start opens a clause.
//! 3. `[اسم المتغير]` marks an interactive variable; repeating a name is
//!    one single fill for every occurrence (fill-once semantics).
//! 4. No dotted separator lines; the closing «إثباتاً لما ذُكر» belongs
//!    to the template — both produce warnings when present.

pub mod editor_ops;
pub mod linguist_review;
pub mod modele;

pub use modele::{
    create_label as modele_create_label, delete_blocked_message, duplicate_label, list_modeles,
    modele_clauses, serialize_summary, update_label as modele_update_label,
    validate_modele_markdown, ModeleRow, ModeleSummary,
};

pub use linguist_review::{
    analyze as linguist_analyze, apply_suggestions, clean_spacing, dedup_prepositions, BoundRole,
    LinguistReport, Suggestion as LinguistSuggestion, VariableTypeInfo,
};

use matn_tokens::{apply_filter, scan_with, Syntax, Token};
use std::collections::BTreeMap;

pub use editor_ops::{
    add_clause, delete_clause, duplicate_clause, effective_exclusions, evaluate_rule, move_clause,
    parse_clauses, remove_variable, rename_variable, serialize_clauses, structured_diff,
    update_clause, variable_occurrences, ClauseDict, Occurrence, Rule, StructuredDiff,
    ALIGN_VALUES, RULE_OPS,
};

/// The 12 semantic variable types (key, Arabic label).
pub const VARIABLE_TYPES: [(&str, &str); 12] = [
    ("text", "نص / رقم"),
    ("number", "عدد"),
    ("amount", "مبلغ"),
    ("date_letters", "تاريخ بالحروف"),
    ("date_digits", "تاريخ بالأرقام فقط"),
    ("duration_months", "مدة بالشهور"),
    ("duration_days", "مدة بالأيام"),
    ("area", "مساحة م²"),
    ("nae", "انشطة اقتصادية"),
    ("person", "شخص طبيعي"),
    ("witness", "شاهد"),
    ("legal_person", "شخص معنوي"),
];

pub const VARIABLE_TYPE_KEYS: [&str; 12] = [
    "text",
    "number",
    "amount",
    "date_letters",
    "date_digits",
    "duration_months",
    "duration_days",
    "area",
    "nae",
    "person",
    "witness",
    "legal_person",
];

const TYPE_HINTS: &[(&[&str], &str)] = &[
    (&["تاريخ", "يوم", "date"], "date_letters"),
    (
        &["مبلغ", "ثمن", "سعر", "رأسمال", "أجرة", "montant", "prix"],
        "amount",
    ),
    (&["مساحة", "surface"], "area"),
    (&["عدد", "رقم ", "nombre"], "number"),
    (&["مدة", "duree", "durée"], "duration_months"),
    (&["شاهد"], "witness"),
    (&["شركة", "مؤسسة", "societe"], "legal_person"),
    (
        &["السيد", "الطرف", "بائع", "مشتري", "الشريك", "المصفي"],
        "person",
    ),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Clause {
    pub position: usize,
    pub title: String,
    pub body: String,
    pub include_default: bool,
}

impl Clause {
    pub fn new(position: usize, title: String, body: String) -> Self {
        Self {
            position,
            title,
            body,
            include_default: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub occurrences: usize,
    pub vtype: String,
    pub value: String,
    pub clauses: Vec<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedDocument {
    pub markdown: String,
    pub clauses: Vec<Clause>,
    pub variables: Vec<Variable>,
    pub warnings: Vec<String>,
}

impl ParsedDocument {
    pub fn variable_index(&self) -> BTreeMap<&str, &Variable> {
        self.variables
            .iter()
            .map(|v| (v.name.as_str(), v))
            .collect()
    }
}

/// Pre-guess a semantic type from the variable name (user may override).
pub fn guess_type(name: &str) -> &'static str {
    let lowered = name.trim();
    for (needles, vtype) in TYPE_HINTS {
        for needle in *needles {
            if lowered.contains(needle) {
                return vtype;
            }
        }
    }
    "text"
}

fn bracket_tokens(text: &str) -> Vec<Token> {
    scan_with(text, &[Syntax::Bracket], true).tokens
}

/// Parse a contract body into clauses and unique interactive variables.
pub fn parse(markdown: &str, keep_preamble: bool) -> ParsedDocument {
    let mut doc = ParsedDocument {
        markdown: markdown.to_string(),
        ..Default::default()
    };
    let mut bodies: Vec<Vec<String>> = Vec::new();
    let mut preamble: Vec<String> = Vec::new();
    let mut current: Option<usize> = None;

    for line in markdown.lines() {
        let title = clause_title(line);
        if let Some(title) = title {
            doc.clauses
                .push(Clause::new(doc.clauses.len(), title, String::new()));
            bodies.push(Vec::new());
            current = Some(bodies.len() - 1);
            continue;
        }
        match current {
            None => preamble.push(line.to_string()),
            Some(i) => bodies[i].push(line.to_string()),
        }
    }
    for (clause, body) in doc.clauses.iter_mut().zip(bodies.iter()) {
        clause.body = body.join("\n").trim_matches('\n').to_string();
    }

    if preamble.iter().any(|l| !l.trim().is_empty()) {
        if keep_preamble {
            let body = preamble.join("\n").trim().to_string();
            doc.clauses.insert(0, Clause::new(0, String::new(), body));
            for (i, c) in doc.clauses.iter_mut().enumerate() {
                c.position = i;
            }
        } else {
            doc.warnings.push(
                "PREAMBLE_PRESENT: نص قبل أول بند (#) — الديباجة يضيفها القالب، احذفها من النص كما ينصّ دليل الصياغة".into(),
            );
        }
    }

    // Variables — deduplicated by name, occurrence counter kept for the UI.
    let mut index: BTreeMap<String, Variable> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    for clause in &doc.clauses {
        for token in bracket_tokens(&clause.body) {
            let name = token.name.clone();
            if name.starts_with("وسم:") {
                continue;
            }
            if !index.contains_key(&name) {
                order.push(name.clone());
                index.insert(
                    name.clone(),
                    Variable {
                        name: name.clone(),
                        occurrences: 0,
                        vtype: guess_type(&name).to_string(),
                        value: String::new(),
                        clauses: Vec::new(),
                    },
                );
            }
            let var = index.get_mut(&name).unwrap();
            var.occurrences += 1;
            if !var.clauses.contains(&clause.position) {
                var.clauses.push(clause.position);
            }
        }
    }
    doc.variables = order.iter().map(|n| index.remove(n).unwrap()).collect();

    for needle in ["------", "......"] {
        if doc.markdown.contains(needle) {
            let msg = "SEPARATOR_PRESENT: خطوط منقّطة/فواصل زائدة";
            if !doc.warnings.iter().any(|w| w == msg) {
                doc.warnings.push(msg.to_string());
            }
        }
    }
    if doc.markdown.contains("إثباتا لما ذكر") || doc.markdown.contains("إثباتاً لما ذُكر")
    {
        doc.warnings
            .push("CLOSING_PRESENT: «إثباتاً لما ذكر» مضمنة في القالب الرسمي".into());
    }
    doc
}

fn clause_title(line: &str) -> Option<String> {
    let rest = line.strip_prefix('#')?;
    let first = rest.chars().next()?;
    if !first.is_whitespace() {
        return None;
    }
    let title = rest.trim();
    if title.is_empty() {
        None
    } else {
        Some(title.to_string())
    }
}

/// Substitute interactive variables inside one clause body.
/// Unfilled variables stay verbatim; a filter error becomes the visible
/// marker `⟦خطأ في قيمة {name}⟧` (the typed gate blocks export).
pub fn render_clause_body(body: &str, values: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut cursor = 0usize;
    for token in bracket_tokens(body) {
        out.push_str(&body[cursor..token.start]);
        let name = token.name.clone();
        match values.get(&name) {
            None => out.push_str(&token.raw),
            Some(value) if value.is_empty() => out.push_str(&token.raw),
            Some(value) => {
                let mut current = value.clone();
                let mut failed = false;
                for spec in &token.filters {
                    match apply_filter(&current, spec) {
                        Ok(rendered) => current = rendered,
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
                if failed {
                    out.push_str(&format!("⟦خطأ في قيمة {name}⟧"));
                } else {
                    out.push_str(&current);
                }
            }
        }
        cursor = token.end;
    }
    out.push_str(&body[cursor..]);
    out
}

// ---------------------------------------------------------------------------
// Body segments for the editor UI (Python owns the syntax).
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Text {
        text: String,
    },
    Strong {
        text: String,
    },
    Ref {
        text: String,
        raw: String,
    },
    Variable {
        name: String,
        raw: String,
        filters: Vec<String>,
        tafqeet_kind: String,
        value: String,
        filled: bool,
    },
}

fn strong_at(body: &str, pos: usize) -> Option<(usize, String)> {
    let rest = &body[pos..];
    if !rest.starts_with("**") {
        return None;
    }
    let after = &rest[2..];
    let close = after.find("**")?;
    let inner = &after[..close];
    if inner.is_empty() || inner.contains('*') || inner.contains('\n') {
        return None;
    }
    Some((pos + 2 + close + 2, inner.to_string()))
}

fn bracket_at(body: &str, pos: usize) -> Option<(usize, String)> {
    let rest = &body[pos..];
    if !rest.starts_with('[') {
        return None;
    }
    let close = rest.find(']')?;
    let inner = &rest[1..close];
    let count = inner.chars().count();
    if count == 0 || count > 60 || inner.contains('[') || inner.contains('\n') {
        return None;
    }
    Some((pos + close + 1, inner.trim().to_string()))
}

pub fn body_segments(body: &str, values: Option<&BTreeMap<String, String>>) -> Vec<Segment> {
    let empty = BTreeMap::new();
    let values = values.unwrap_or(&empty);
    let mut segments: Vec<Segment> = Vec::new();
    let mut seg_start = 0usize;
    let mut pos = 0usize;
    let flush_text = |segments: &mut Vec<Segment>, body: &str, from: usize, to: usize| {
        if to > from {
            segments.push(Segment::Text {
                text: body[from..to].to_string(),
            });
        }
    };
    while pos < body.len() {
        if let Some((end, inner)) = strong_at(body, pos) {
            flush_text(&mut segments, body, seg_start, pos);
            segments.push(Segment::Strong { text: inner });
            pos = end;
            seg_start = pos;
            continue;
        }
        if let Some((end, inner)) = bracket_at(body, pos) {
            flush_text(&mut segments, body, seg_start, pos);
            if let Some(tag) = inner.strip_prefix("وسم:") {
                let _ = tag;
                segments.push(Segment::Ref {
                    text: inner.clone(),
                    raw: inner,
                });
            } else {
                let parts: Vec<String> = inner.split('|').map(|p| p.trim().to_string()).collect();
                let name = parts[0].clone();
                let filters: Vec<String> = parts[1..].to_vec();
                let value = values.get(&name).cloned().unwrap_or_default();
                let kind = if filters.is_empty() {
                    String::new()
                } else {
                    matn_tokens::tafqeet_kind_for_filter(&filters[0]).to_string()
                };
                let filled = !value.trim().is_empty();
                segments.push(Segment::Variable {
                    name,
                    raw: inner,
                    filters,
                    tafqeet_kind: kind,
                    value,
                    filled,
                });
            }
            pos = end;
            seg_start = pos;
            continue;
        }
        let next = body[pos..]
            .chars()
            .next()
            .map(|c| c.len_utf8())
            .unwrap_or(1);
        pos += next;
    }
    flush_text(&mut segments, body, seg_start, body.len());
    segments
}

/// Names of variables still appearing verbatim in a rendered text.
pub fn unresolved_in(markdown: &str, values: &BTreeMap<String, String>) -> Vec<String> {
    let mut left: Vec<String> = Vec::new();
    for token in bracket_tokens(markdown) {
        let name = token.name;
        let filled = values.get(&name).map(|v| !v.is_empty()).unwrap_or(false);
        if !filled && !left.contains(&name) {
            left.push(name);
        }
    }
    left
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClauseOut {
    pub title: String,
    pub body: String,
    pub position: usize,
}

/// Clause list consumed by the DOCX engine; unfilled stays `[name]`.
pub fn to_clauses(
    markdown: &str,
    values: &BTreeMap<String, String>,
    excluded_positions: &[usize],
) -> Vec<ClauseOut> {
    let doc = parse(markdown, true);
    let mut out = Vec::new();
    for clause in &doc.clauses {
        if excluded_positions.contains(&clause.position) {
            continue;
        }
        out.push(ClauseOut {
            title: clause.title.clone(),
            body: render_clause_body(&clause.body, values),
            position: clause.position,
        });
    }
    out
}

/// Markdown preview with variables filled (review screen).
pub fn preview_markdown(markdown: &str, values: &BTreeMap<String, String>) -> String {
    let doc = parse(markdown, true);
    let mut chunks: Vec<String> = Vec::new();
    for c in &doc.clauses {
        if !c.title.is_empty() {
            chunks.push(format!("# {}", c.title));
        }
        chunks.push(render_clause_body(&c.body, values));
    }
    chunks.join("\n")
}

/// Shared localized decimal parser (None retains the legacy API).
pub fn parse_number(value: &str) -> Option<matn_arabic::DecimalParts> {
    matn_arabic::parse_decimal(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "# حضر\nحضر السيد [البائع] و السيد [المشتري]، بموجب [نوع العقد].\n# التصريح\nيصرح الطرفان أن الثمن [الثمن] دج، وقد قبض [البائع] الثمن.\n# إثباتا لما ذكر\n";

    fn vals(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    // Golden cases from ce/tests/test_authoring.py
    #[test]
    fn clause_split_and_fill_once() {
        let doc = parse(MD, false);
        let titles: Vec<&str> = doc.clauses.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, vec!["حضر", "التصريح", "إثباتا لما ذكر"]);
        let var = doc.variable_index()["البائع"].clone();
        assert_eq!(var.occurrences, 2);
        assert_eq!(var.clauses, vec![0, 1]);
        assert_eq!(doc.variable_index()["الثمن"].vtype, "amount");
        assert_eq!(doc.variable_index()["البائع"].vtype, "person");
    }

    #[test]
    fn preamble_and_closing_warnings() {
        let doc = parse("نص قبل البند\n# حضر\nحضر [س]\n", false);
        assert!(doc
            .warnings
            .iter()
            .any(|w| w.starts_with("PREAMBLE_PRESENT")));
        let doc2 = parse(MD, false);
        assert!(doc2
            .warnings
            .iter()
            .any(|w| w.starts_with("CLOSING_PRESENT")));
    }

    #[test]
    fn fill_once_and_unfilled_visible() {
        let md = "# أ\n[الاسم] ثم [الاسم]\n";
        let out = to_clauses(md, &vals(&[("الاسم", "أحمد")]), &[]);
        assert_eq!(out[0].body, "أحمد ثم أحمد");

        let md2 = "# أ\n[الاسم] و [آخر]\n";
        let out2 = to_clauses(md2, &vals(&[("الاسم", "أحمد")]), &[]);
        assert!(out2[0].body.contains("[آخر]"));
        assert_eq!(
            unresolved_in(&out2[0].body, &vals(&[("الاسم", "أحمد")])),
            vec!["آخر"]
        );
    }

    #[test]
    fn golden_preview_with_tafqeet_filter() {
        // Golden: ce authoring.preview_markdown on this exact template.
        let md = "# حضر\nحضر [البائع]\n# الثمن\nقبض [البائع] الثمن [الثمن|amount_letters]";
        let out = preview_markdown(md, &vals(&[("البائع", "أحمد"), ("الثمن", "1,5")]));
        assert_eq!(
            out,
            "# حضر\nحضر أحمد\n# الثمن\nقبض أحمد الثمن دينار جزائري واحد وخمسون سنتيم (1.5 دج)"
        );
    }

    #[test]
    fn golden_segments_and_guess_type() {
        let segs = body_segments(
            "نص **مهم** [الثمن|amount_letters] و [وسم:party1.اللقب]",
            None,
        );
        assert_eq!(segs.len(), 6);
        assert_eq!(
            segs[1],
            Segment::Strong {
                text: "مهم".into()
            }
        );
        match &segs[3] {
            Segment::Variable {
                name,
                tafqeet_kind,
                filled,
                ..
            } => {
                assert_eq!(name, "الثمن");
                assert_eq!(tafqeet_kind, "amount");
                assert!(!filled);
            }
            other => panic!("expected variable segment, got {other:?}"),
        }
        assert_eq!(
            segs[5],
            Segment::Ref {
                text: "وسم:party1.اللقب".into(),
                raw: "وسم:party1.اللقب".into()
            }
        );

        assert_eq!(guess_type("تاريخ الإمضاء"), "date_letters");
        assert_eq!(guess_type("مساحة العقار"), "area");
        assert_eq!(guess_type("عدد النسخ"), "number");
        assert_eq!(guess_type("الشاهد الأول"), "witness");
        assert_eq!(guess_type("شركة الأمل"), "legal_person");
        assert_eq!(guess_type("المشتري"), "person");
        assert_eq!(guess_type("موضوع العقد"), "text");
    }

    #[test]
    fn filter_error_marker_visible() {
        let md = "# أ\nالمبلغ [الثمن|amount_letters]";
        let out = to_clauses(md, &vals(&[("الثمن", "abc")]), &[]);
        assert_eq!(out[0].body, "المبلغ ⟦خطأ في قيمة الثمن⟧");
    }
}
