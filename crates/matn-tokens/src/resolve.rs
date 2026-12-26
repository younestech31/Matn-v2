//! Resolution context and filters — port of the second half of
//! `tokens.py` (MergeContext + apply_filter + TAFQEET_KINDS).

use crate::{Syntax, Token};
use matn_arabic::{date_to_words, number_to_words, year_to_words, GrammaticalCase};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokensError(pub String);

impl fmt::Display for TokensError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TokensError {}

impl From<matn_arabic::ArabicError> for TokensError {
    fn from(e: matn_arabic::ArabicError) -> Self {
        TokensError(e.0)
    }
}

pub type Result<T> = std::result::Result<T, TokensError>;

fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(TokensError(msg.into()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedSource {
    Context,
    Alias,
    Variable,
    Entity,
    Default,
    Unresolved,
}

impl ResolvedSource {
    pub fn code(self) -> &'static str {
        match self {
            ResolvedSource::Context => "context",
            ResolvedSource::Alias => "alias",
            ResolvedSource::Variable => "variable",
            ResolvedSource::Entity => "entity",
            ResolvedSource::Default => "default",
            ResolvedSource::Unresolved => "unresolved",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    pub value: String,
    pub source: ResolvedSource,
    pub note: String,
}

/// Everything a document can be rendered from. `aliases` maps the Latin
/// key → Arabic alias (`{"num_acte": "رقم_العقد"}`); the Arabic form wins
/// when both are present, as documented in the reference.
#[derive(Debug, Clone, Default)]
pub struct MergeContext {
    pub values: BTreeMap<String, String>,
    pub variables: BTreeMap<String, String>,
    pub entity_tags: BTreeMap<String, String>,
    /// Repeatable containers (reference `lists`, e.g. `parties`): each
    /// item is a field→text map consumed by container expansion.
    pub lists: BTreeMap<String, Vec<BTreeMap<String, String>>>,
    arabic_aliases: BTreeMap<String, String>, // arabic → latin
    pub missing: Vec<String>,
    pub empty: Vec<String>,
    pub used_from: BTreeMap<String, String>,
}

impl MergeContext {
    pub fn new(
        values: BTreeMap<String, String>,
        variables: BTreeMap<String, String>,
        entity_tags: BTreeMap<String, String>,
        aliases: &[(&str, &str)],
    ) -> Self {
        let arabic_aliases = aliases
            .iter()
            .map(|(latin, arabic)| (arabic.to_string(), latin.to_string()))
            .collect();
        Self {
            values,
            variables,
            entity_tags,
            lists: BTreeMap::new(),
            arabic_aliases,
            missing: Vec::new(),
            empty: Vec::new(),
            used_from: BTreeMap::new(),
        }
    }

    pub fn with_lists(mut self, lists: BTreeMap<String, Vec<BTreeMap<String, String>>>) -> Self {
        self.lists = lists;
        self
    }

    fn lookup(&self, name: &str) -> Option<(String, ResolvedSource)> {
        if let Some(v) = self.values.get(name) {
            return Some((v.clone(), ResolvedSource::Context));
        }
        if let Some(latin) = self.arabic_aliases.get(name) {
            if let Some(v) = self.values.get(latin) {
                return Some((v.clone(), ResolvedSource::Alias));
            }
        }
        None
    }

    fn apply_filters(&mut self, name: &str, value: &str, filters: &[String]) -> Result<String> {
        let mut out = value.to_string();
        for f in filters {
            if f.starts_with("default=") {
                continue;
            }
            out = apply_filter(&out, f)?;
        }
        let kind = if filters.is_empty() {
            "plain"
        } else {
            "filtered"
        };
        self.used_from.insert(name.to_string(), kind.to_string());
        Ok(out)
    }

    pub fn resolve(&mut self, token: &Token, strict_variables: bool) -> Result<Resolved> {
        let name = token.name.clone();

        // 1) export-bound context (primary / brace / legacy syntaxes)
        if token.syntax != Syntax::Bracket || !strict_variables {
            if let Some((value, source)) = self.lookup(&name) {
                if !value.is_empty() {
                    let rendered = self.apply_filters(&name, &value, &token.filters)?;
                    return Ok(Resolved {
                        value: rendered,
                        source,
                        note: String::new(),
                    });
                }
                self.empty.push(name.clone());
                return Ok(Resolved {
                    value: String::new(),
                    source,
                    note: "empty-value".to_string(),
                });
            }
        }

        // 2) interactive variable (brackets)
        if let Some(value) = self.variables.get(&name).cloned() {
            if !value.is_empty() {
                let rendered = self.apply_filters(&name, &value, &token.filters)?;
                return Ok(Resolved {
                    value: rendered,
                    source: ResolvedSource::Variable,
                    note: String::new(),
                });
            }
        }

        // 3) entity tags from the registry (returned unfiltered, as in the reference)
        if let Some(value) = self.entity_tags.get(&name).cloned() {
            if !value.is_empty() {
                return Ok(Resolved {
                    value,
                    source: ResolvedSource::Entity,
                    note: String::new(),
                });
            }
        }

        // 4) explicit default filter
        for f in &token.filters {
            if let Some(default_value) = f.strip_prefix("default=") {
                return Ok(Resolved {
                    value: default_value.to_string(),
                    source: ResolvedSource::Default,
                    note: String::new(),
                });
            }
        }

        // 5) unknown — reported per symbol, never silently emptied upstream
        if token.syntax != Syntax::Bracket {
            self.missing.push(name);
        }
        Ok(Resolved {
            value: String::new(),
            source: ResolvedSource::Unresolved,
            note: "unresolved".to_string(),
        })
    }
}

/// Single source of truth: tafqeet filter name → UI "kind".
pub const TAFQEET_KINDS: [(&str, &str); 12] = [
    ("letters", "amount"),
    ("amount_letters", "amount"),
    ("amount_words_with_digits", "amount"),
    ("date_ar", "date"),
    ("date_letters", "date"),
    ("date_words_with_digits", "date"),
    ("year_letters", "year"),
    ("area", "area"),
    ("area_letters", "area"),
    ("area_words_with_digits", "area"),
    ("number_letters", "number"),
    ("number_words_with_digits", "number"),
];

pub fn tafqeet_kind_for_filter(spec: &str) -> &'static str {
    let kind = spec.split('=').next().unwrap_or("").trim();
    TAFQEET_KINDS
        .iter()
        .find(|(name, _)| *name == kind)
        .map(|(_, k)| *k)
        .unwrap_or("")
}

/// Apply one filter. Every tafqeet filter renders words + digits.
/// Unknown filters stay visible as `[filter:kind?value]`, as in the reference.
pub fn apply_filter(value: &str, spec: &str) -> Result<String> {
    let (kind_raw, arg_raw) = match spec.split_once('=') {
        Some((k, a)) => (k, a),
        None => (spec, ""),
    };
    let kind = kind_raw.trim();
    let arg = arg_raw.trim();
    let case_str = if arg.is_empty() { "nom" } else { arg };
    let case = GrammaticalCase::parse(case_str).map_err(TokensError::from)?;

    match kind {
        "money" => {
            let cents = matn_arabic::parse_amount_cents(value)?;
            Ok(matn_arabic::format_money_2dp(cents))
        }
        "int" => {
            let parts = matn_arabic::parse_decimal(value)?;
            let truncated = if parts.negative {
                -parts.int_part
            } else {
                parts.int_part
            };
            Ok(truncated.to_string())
        }
        "letters" | "amount_letters" | "amount_words_with_digits" => Ok(
            matn_arabic::amount_to_words_full(value, "دينار جزائري", true, case)?,
        ),
        "date_ar" | "date_letters" | "date_words_with_digits" => {
            Ok(date_to_words(value, true, case, true)?)
        }
        "year_letters" => Ok(year_to_words(value, true)?),
        "area" | "area_letters" | "area_words_with_digits" => {
            Ok(matn_arabic::area_to_words_full(value, case, true)?)
        }
        "number_letters" | "number_words_with_digits" => {
            let parts = matn_arabic::parse_decimal(value)?;
            if !parts.is_integral() {
                return err("أدخل عددًا صحيحًا");
            }
            let n = parts.int_part;
            let signed = if parts.negative { -n } else { n };
            let as_i64: i64 = signed
                .try_into()
                .map_err(|_| TokensError("العدد يتجاوز الحد المدعوم للتفقيط".to_string()))?;
            Ok(number_to_words(as_i64, case, true)?)
        }
        "upper" => Ok(value.to_uppercase()),
        "lower" => Ok(value.to_lowercase()),
        "trim" => Ok(value.trim().to_string()),
        "arabic_digits" => Ok(value
            .chars()
            .map(|c| {
                if c.is_ascii_digit() {
                    char::from_u32(0x660 + c.to_digit(10).unwrap()).unwrap()
                } else {
                    c
                }
            })
            .collect()),
        "or" => Ok(if value.is_empty() {
            arg.to_string()
        } else {
            value.to_string()
        }),
        _ => Ok(format!("[filter:{kind}?]{value}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan;
    use std::collections::BTreeMap;

    fn ctx(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn golden_resolution_order() {
        // From ce/tests/test_tokens.py::test_resolution_order_...
        let mut mc = MergeContext::new(
            ctx(&[("office_name", "مكتب أ"), ("num_acte", "12/2026")]),
            ctx(&[("المشتري", "سعاد")]),
            ctx(&[("party1.اللقب", "الاختبار")]),
            &[("num_acte", "رقم_العقد")],
        );
        let r = mc.resolve(&scan("${office_name}").tokens[0], true).unwrap();
        assert_eq!(r.source, ResolvedSource::Context);
        assert_eq!(r.value, "مكتب أ");
        let r = mc.resolve(&scan("[المشتري]").tokens[0], true).unwrap();
        assert_eq!(r.source, ResolvedSource::Variable);
        assert_eq!(r.value, "سعاد");
        let r = mc.resolve(&scan("[party1.اللقب]").tokens[0], true).unwrap();
        assert_eq!(r.source, ResolvedSource::Entity);
        assert_eq!(r.value, "الاختبار");
        let r = mc.resolve(&scan("${رقم_العقد}").tokens[0], true).unwrap();
        assert_eq!(r.source, ResolvedSource::Alias);
        assert_eq!(r.value, "12/2026");
        let r = mc
            .resolve(&scan("${motif|default=بدون}").tokens[0], true)
            .unwrap();
        assert_eq!(r.source, ResolvedSource::Default);
        assert_eq!(r.value, "بدون");
    }

    #[test]
    fn golden_unresolved_reported() {
        let mut mc = MergeContext::default();
        let rep = scan("${a} ${b} ${a}");
        for t in &rep.tokens {
            assert_eq!(
                mc.resolve(t, true).unwrap().source,
                ResolvedSource::Unresolved
            );
        }
        assert_eq!(mc.missing, vec!["a", "b", "a"]);
        let rep2 = scan("${office_name} ${office_name_fr}");
        let mut mc2 = MergeContext::new(
            ctx(&[("office_name", "مكتب"), ("office_name_fr", "Etude")]),
            ctx(&[]),
            ctx(&[]),
            &[],
        );
        assert_eq!(mc2.resolve(&rep2.tokens[0], true).unwrap().value, "مكتب");
        assert_eq!(mc2.resolve(&rep2.tokens[1], true).unwrap().value, "Etude");
    }

    #[test]
    fn golden_tafqeet_filters_words_and_digits() {
        let cases: &[(&str, &str, &str)] = &[
            ("letters", "1,5", "دينار جزائري واحد وخمسون سنتيم (1.5 دج)"),
            (
                "amount_letters",
                "1000.75",
                "ألف دينار جزائري وخمسة وسبعون سنتيم (1,000.75 دج)",
            ),
            (
                "amount_words_with_digits",
                "2 000 000,00",
                "مليونان دينار جزائري (2,000,000 دج)",
            ),
            (
                "date_letters",
                "1998-12-12",
                "الثاني عشر ديسمبر عام ألف وتسعمائة وثمانية وتسعون (1998-12-12)",
            ),
            (
                "date_ar",
                "04/03/2026",
                "الرابع مارس عام ألفان وستة وعشرون (2026-03-04)",
            ),
            (
                "date_words_with_digits",
                "٢٠٢٦/١٢/٢٢",
                "الثاني والعشرون ديسمبر عام ألفان وستة وعشرون (2026-12-22)",
            ),
            ("year_letters", "2026-03-04", "ألفان وستة وعشرون (2026)"),
            (
                "area_letters",
                "132.46",
                "مائة واثنان وثلاثون متر مربع وستة وأربعون ديسيمتر مربع (132.46 م²)",
            ),
            (
                "area_words_with_digits",
                "0.01",
                "ديسيمتر مربع واحد (0.01 م²)",
            ),
            ("number_letters", "125", "مائة وخمسة وعشرون (125)"),
            (
                "number_words_with_digits",
                "1,250",
                "ألف ومائتان وخمسون (1,250)",
            ),
        ];
        for (spec, value, expected) in cases {
            assert_eq!(
                apply_filter(value, spec).unwrap(),
                *expected,
                "spec={spec} value={value}"
            );
        }
        assert_eq!(
            apply_filter("2.02", "amount_letters=gen").unwrap(),
            "دينارين جزائريين وسنتيمين (2.02 دج)"
        );
        assert_eq!(
            apply_filter("2", "area_letters=gen").unwrap(),
            "مترين مربعين (2 م²)"
        );
        for (spec, value) in [
            ("amount_letters", "0.001"),
            ("date_letters", "abc"),
            ("area_letters", "-1"),
            ("area_letters", "1.001"),
            ("number_letters", "1.5"),
            ("year_letters", "2026-13-01"),
        ] {
            assert!(
                apply_filter(value, spec).is_err(),
                "spec={spec} value={value}"
            );
        }
        assert_eq!(tafqeet_kind_for_filter("amount_letters=gen"), "amount");
        assert_eq!(tafqeet_kind_for_filter("money"), "");
        assert_eq!(
            apply_filter("x", "nosuchfilter").unwrap(),
            "[filter:nosuchfilter?]x"
        );
    }
}
