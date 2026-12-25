//! Template token layer — port of `tokens.py` from the original Matn
//! core: four token syntaxes scanned left-to-right, resolution order
//! context → Arabic alias → variable → entity → default → unresolved
//! (always reported, never silently emptied), and the filter set whose
//! tafqeet filters always render words + digits inside contract bodies.
//!
//! Offsets are **byte** offsets (the Python reference counts characters);
//! everything else matches.

pub mod resolve;

pub use resolve::{
    apply_filter, tafqeet_kind_for_filter, MergeContext, Resolved, ResolvedSource, TokensError,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syntax {
    Primary,
    LegacyBrace,
    Brace,
    Bracket,
}

impl Syntax {
    pub fn code(self) -> &'static str {
        match self {
            Syntax::Primary => "primary",
            Syntax::LegacyBrace => "legacy_brace",
            Syntax::Brace => "brace",
            Syntax::Bracket => "bracket",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token {
    pub raw: String,
    pub inner: String,
    pub name: String,
    pub filters: Vec<String>,
    pub start: usize,
    pub end: usize,
    pub syntax: Syntax,
}

pub const CONTROL_KEYS: [&str; 7] = ["block", "/block", "titre", "clause", "else", "/if", "/each"];

impl Token {
    pub fn is_control(&self) -> bool {
        if CONTROL_KEYS.contains(&self.name.as_str()) {
            return true;
        }
        let inner = &self.inner;
        if let Some(rest) = inner.strip_prefix("if:") {
            return !rest.is_empty();
        }
        if let Some(rest) = inner.strip_prefix("ifnot:") {
            return !rest.is_empty();
        }
        if let Some(rest) = inner.strip_prefix("each:") {
            return !rest.is_empty()
                && rest.chars().all(|c| {
                    c.is_alphanumeric()
                        || c == '_'
                        || c == '.'
                        || ('\u{600}'..='\u{6FF}').contains(&c)
                });
        }
        false
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub tokens: Vec<Token>,
}

impl ScanReport {
    /// Non-control variable names in first-appearance order.
    pub fn names(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for t in &self.tokens {
            if !t.is_control() && !out.contains(&t.name) {
                out.push(t.name.clone());
            }
        }
        out
    }
}

fn next_char_boundary(text: &str, mut pos: usize) -> usize {
    if pos >= text.len() {
        return text.len();
    }
    while !text.is_char_boundary(pos) {
        pos += 1;
    }
    pos
}

/// Generic pair scanner. `open` is matched inspection-first; the inner
/// text must be 1..=max_chars chars and contain none of `forbidden`.
fn scan_pairs(
    text: &str,
    open: &str,
    close: char,
    max_chars: usize,
    forbidden: &[char],
) -> Vec<(usize, usize, String)> {
    // `forbidden` carries the syntax-specific exclusions: `{` for the
    // `${…}`/`{$…}` syntaxes, `[` for brackets. Newline is always excluded.
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(rel) = text[pos..].find(open) else {
            break;
        };
        let start = pos + rel;
        let inner_start = start + open.len();
        let Some(rel_close) = text[inner_start..].find(close) else {
            break;
        };
        let inner_end = inner_start + rel_close;
        let inner = &text[inner_start..inner_end];
        let valid = inner.chars().count() >= 1
            && inner.chars().count() <= max_chars
            && !inner.contains(close)
            && !inner.chars().any(|c| c == '\n' || forbidden.contains(&c));
        if valid {
            out.push((
                start,
                inner_end + close.len_utf8(),
                inner.trim().to_string(),
            ));
            pos = inner_end + close.len_utf8();
        } else {
            // Regex-style resumption: retry just after the opening token.
            pos = next_char_boundary(text, start + 1);
        }
    }
    out
}

fn scan_brace(text: &str) -> Vec<(usize, usize, String)> {
    // `{inner}` not preceded by `$`, inner excludes `{`, `}`, `$`, newline.
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < text.len() {
        let Some(rel) = text[pos..].find('{') else {
            break;
        };
        let start = pos + rel;
        let preceded_by_dollar = start > 0 && text[..start].ends_with('$');
        let inner_start = start + 1;
        let Some(rel_close) = text[inner_start..].find('}') else {
            break;
        };
        let inner_end = inner_start + rel_close;
        let inner = &text[inner_start..inner_end];
        let valid = !preceded_by_dollar
            && inner.chars().count() >= 1
            && inner.chars().count() <= 80
            && !inner
                .chars()
                .any(|c| c == '{' || c == '}' || c == '$' || c == '\n');
        if valid {
            out.push((start, inner_end + 1, inner.trim().to_string()));
            pos = inner_end + 1;
        } else {
            pos = next_char_boundary(text, start + 1);
        }
    }
    out
}

/// Scan text for tokens of the enabled syntaxes, non-overlapping, in
/// the reference priority order: primary, legacy_brace, brace, bracket.
pub fn scan_with(text: &str, syntaxes: &[Syntax], allow_brackets: bool) -> ScanReport {
    let enabled = |s: Syntax| syntaxes.contains(&s) && (allow_brackets || s != Syntax::Bracket);
    let mut taken: Vec<(usize, usize)> = Vec::new();
    let mut report = ScanReport::default();

    let mut add = |found: Vec<(usize, usize, String)>,
                   syntax: Syntax,
                   taken: &mut Vec<(usize, usize)>,
                   report: &mut ScanReport| {
        for (start, end, inner) in found {
            if inner.is_empty() {
                continue;
            }
            if taken.iter().any(|(a, b)| !(end <= *a || start >= *b)) {
                continue;
            }
            let parts: Vec<String> = inner.split('|').map(|p| p.trim().to_string()).collect();
            let name = parts.first().cloned().unwrap_or_default();
            let filters = if parts.len() > 1 {
                parts[1..].to_vec()
            } else {
                Vec::new()
            };
            report.tokens.push(Token {
                raw: text[start..end].to_string(),
                inner,
                name,
                filters,
                start,
                end,
                syntax,
            });
            taken.push((start, end));
        }
    };

    if enabled(Syntax::Primary) {
        let found = scan_pairs(text, "${", '}', 80, &['{']);
        add(found, Syntax::Primary, &mut taken, &mut report);
    }
    if enabled(Syntax::LegacyBrace) {
        let found = scan_pairs(text, "{$", '}', 80, &['{']);
        add(found, Syntax::LegacyBrace, &mut taken, &mut report);
    }
    if enabled(Syntax::Brace) {
        let found = scan_brace(text);
        add(found, Syntax::Brace, &mut taken, &mut report);
    }
    if enabled(Syntax::Bracket) {
        let found = scan_pairs(text, "[", ']', 60, &['[']);
        add(found, Syntax::Bracket, &mut taken, &mut report);
    }

    report.tokens.sort_by_key(|t| t.start);
    report
}

/// Default scan: all four syntaxes, brackets allowed.
pub fn scan(text: &str) -> ScanReport {
    scan_with(
        text,
        &[
            Syntax::Primary,
            Syntax::LegacyBrace,
            Syntax::Brace,
            Syntax::Bracket,
        ],
        true,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_scan_all_syntaxes() {
        // From ce/tests/test_tokens.py::test_scan_all_four_syntaxes
        let text = "A ${office_name} B {$x} C {num_acte} D [المشتري] E ${/block}";
        let rep = scan(text);
        let syntaxes: Vec<&str> = rep.tokens.iter().map(|t| t.syntax.code()).collect();
        assert!(syntaxes.contains(&"primary"));
        assert!(syntaxes.contains(&"legacy_brace"));
        assert!(syntaxes.contains(&"brace"));
        assert!(syntaxes.contains(&"bracket"));
        let names: Vec<String> = rep
            .tokens
            .iter()
            .filter(|t| !t.is_control())
            .map(|t| t.name.clone())
            .collect();
        assert_eq!(names, vec!["office_name", "x", "num_acte", "المشتري"]);
        assert!(rep.tokens.last().map(|t| t.is_control()).unwrap_or(false));
        assert_eq!(rep.names(), names);
    }

    #[test]
    fn golden_filters_are_parsed() {
        let rep = scan("${total|money} et ${total|letters}");
        assert_eq!(rep.tokens[0].filters, vec!["money"]);
        assert_eq!(rep.tokens[1].filters, vec!["letters"]);
    }

    #[test]
    fn control_detection() {
        let rep = scan("${if:flag} ${each:items} ${/block}");
        assert!(rep.tokens.iter().all(|t| t.is_control()));
        assert!(rep.names().is_empty());
    }
}
