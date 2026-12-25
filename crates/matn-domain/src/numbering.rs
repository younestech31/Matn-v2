//! Deed numbering engine — port of `numbering.py` (REQ-NUM-01):
//! `{num}/{year}`, `{num}/{letters}/{year}`, dashed and reversed
//! patterns, zero padding, the "Bis" (مكرر) form and the
//! no-duplicate-index guard.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumberingError(pub String);

impl fmt::Display for NumberingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for NumberingError {}

pub type Result<T> = std::result::Result<T, NumberingError>;

fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(NumberingError(msg.into()))
}

pub const PATTERN_STANDARD: &str = "{num}/{year}";
pub const PATTERN_TRIPLE: &str = "{num}/{letters}/{year}";
pub const PATTERN_DASHED: &str = "{num} - {letters} - {year}";
pub const PATTERN_REVERSED: &str = "{year}/{letters}/{num}";

const PLACEHOLDERS: [&str; 4] = ["num", "year", "letters", "letters_fr"];
const BIS_SUFFIX: &str = " مكرر";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Numbering {
    pub pattern: String,
    pub pad: u32,
    pub letters_ar: String,
    pub letters_fr: String,
    pub allow_duplicate: bool,
}

impl Default for Numbering {
    fn default() -> Self {
        Self {
            pattern: PATTERN_STANDARD.to_string(),
            pad: 0,
            letters_ar: String::new(),
            letters_fr: String::new(),
            allow_duplicate: false,
        }
    }
}

fn placeholders_in(pattern: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = pattern;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        match after.find('}') {
            Some(close) => {
                found.push(after[..close].to_string());
                rest = &after[close + 1..];
            }
            None => break,
        }
    }
    found
}

fn collapse_whitespace_runs(text: &str) -> String {
    let mut out = String::new();
    let mut in_run = false;
    for c in text.chars() {
        if c.is_whitespace() {
            if !in_run {
                out.push(' ');
                in_run = true;
            }
        } else {
            out.push(c);
            in_run = false;
        }
    }
    out.trim().to_string()
}

fn replace_first(text: &str, needle: &str, replacement: &str) -> String {
    match text.find(needle) {
        Some(pos) => format!(
            "{}{}{}",
            &text[..pos],
            replacement,
            &text[pos + needle.len()..]
        ),
        None => text.to_string(),
    }
}

impl Numbering {
    pub fn validate(&self) -> Result<()> {
        let found = placeholders_in(&self.pattern);
        let unknown: Vec<String> = found
            .iter()
            .filter(|p| !PLACEHOLDERS.contains(&p.as_str()))
            .cloned()
            .collect();
        if !unknown.is_empty() {
            return err(format!("unknown placeholders: {unknown:?}"));
        }
        if !found.iter().any(|p| p == "num") {
            return err("pattern must contain {num}");
        }
        if self.pad > 6 {
            return err("pad must be within 0..6");
        }
        Ok(())
    }

    fn padded_num(&self, num: i64) -> String {
        let digits = num.abs().to_string();
        let padded = if (digits.len() as u32) < self.pad {
            format!("{:0>width$}", digits, width = self.pad as usize)
        } else {
            digits
        };
        if num < 0 {
            format!("-{padded}")
        } else {
            padded
        }
    }

    pub fn format(&self, num: i64, year: i64, bis: i64, french: bool) -> Result<String> {
        self.validate()?;
        let letters = if french {
            &self.letters_fr
        } else {
            &self.letters_ar
        };
        let number = self.padded_num(num);
        let letters_fr = if self.letters_fr.is_empty() {
            letters.as_str()
        } else {
            self.letters_fr.as_str()
        };
        let mut text = self.pattern.clone();
        text = text.replace("{num}", &number);
        text = text.replace("{year}", &year.to_string());
        text = text.replace("{letters_fr}", letters_fr);
        text = text.replace("{letters}", letters);
        text = collapse_whitespace_runs(&text);
        if bis != 0 {
            text = replace_first(&text, &number, &format!("{number}{BIS_SUFFIX}"));
        }
        Ok(text)
    }

    pub fn preview(&self, num: i64, year: i64) -> Result<(String, String, String)> {
        Ok((
            self.format(num, year, 0, false)?,
            self.format(num, year, 0, true)?,
            self.format(num, year, 1, false)?,
        ))
    }
}

/// Next free yearly number (`exists(num)` → bool).
pub fn next_number<E: Fn(i64) -> bool>(exists: E) -> i64 {
    let mut num = 1;
    while exists(num) {
        num += 1;
    }
    num
}

/// Honour the duplicate policy. `exists(year, num, bis)` mirrors the
/// reference callback shape. Returns `(num, bis)` to use.
pub fn assign<E: Fn(i64, i64, i64) -> bool>(
    exists: E,
    year: i64,
    numbering: &Numbering,
    requested: Option<i64>,
    bis: i64,
) -> Result<(i64, i64)> {
    match requested {
        None => Ok((next_number(|n| exists(year, n, 0)), 0)),
        Some(req) => {
            if exists(year, req, bis) {
                if !numbering.allow_duplicate {
                    return err(format!(
                        "الفهرس {} مستعمل — منع التكرار مفعّل",
                        numbering.format(req, year, bis, false)?
                    ));
                }
                let mut level = 0;
                while exists(year, req, level) {
                    level += 1;
                }
                Ok((req, level))
            } else {
                Ok((req, bis))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_and_bis() {
        let std = Numbering::default();
        assert_eq!(std.format(980, 2026, 0, false).unwrap(), "980/2026");
        assert_eq!(std.format(764, 2026, 1, false).unwrap(), "764 مكرر/2026");

        let triple = Numbering {
            pattern: PATTERN_TRIPLE.into(),
            letters_ar: "ج م ص".into(),
            letters_fr: "TEL".into(),
            ..Default::default()
        };
        assert_eq!(
            triple.format(980, 2026, 0, false).unwrap(),
            "980/ج م ص/2026"
        );
        assert_eq!(triple.format(980, 2026, 0, true).unwrap(), "980/TEL/2026");

        let dashed = Numbering {
            pattern: PATTERN_DASHED.into(),
            letters_ar: "ج م ص".into(),
            ..Default::default()
        };
        assert_eq!(
            dashed.format(980, 2026, 0, false).unwrap(),
            "980 - ج م ص - 2026"
        );

        let reversed = Numbering {
            pattern: PATTERN_REVERSED.into(),
            letters_ar: "ج م ص".into(),
            ..Default::default()
        };
        assert_eq!(
            reversed.format(980, 2026, 0, false).unwrap(),
            "2026/ج م ص/980"
        );

        let padded = Numbering {
            pad: 4,
            ..Default::default()
        };
        assert_eq!(padded.format(7, 2026, 0, false).unwrap(), "0007/2026");

        let mut bad = Numbering::default();
        bad.pattern = "{bogus}/{num}".into();
        assert!(bad.format(1, 2026, 0, false).is_err());
        bad.pattern = "{year}".into();
        assert!(bad.format(1, 2026, 0, false).is_err());
        let bad_pad = Numbering {
            pad: 7,
            ..Default::default()
        };
        assert!(bad_pad.format(1, 2026, 0, false).is_err());
    }

    #[test]
    fn assign_duplicate_policy() {
        let numbering = Numbering::default();
        let exists = |year: i64, num: i64, bis: i64| year == 2026 && num == 5 && bis == 0;
        assert_eq!(assign(exists, 2026, &numbering, None, 0).unwrap(), (1, 0));
        assert!(assign(exists, 2026, &numbering, Some(5), 0).is_err());
        let dup_ok = Numbering {
            allow_duplicate: true,
            ..Default::default()
        };
        assert_eq!(assign(exists, 2026, &dup_ok, Some(5), 0).unwrap(), (5, 1));
        assert_eq!(
            assign(exists, 2026, &numbering, Some(9), 0).unwrap(),
            (9, 0)
        );
    }
}
