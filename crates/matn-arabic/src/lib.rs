//! مَتْن Arabic engine — tafqeet (تفقيط) ported from the original Matn
//! Python core (`contract-engine/core/ce/letters.py`), which is the
//! behavioral reference. Wording is pinned by the same golden tests.
//!
//! Everything here is `std`-only on purpose: the tafqeet rules must be
//! testable and identical everywhere, with no dependency surprises.

pub mod dates;
pub mod linguist;
pub mod numbers;
pub mod pagination;

use std::fmt;

pub use dates::{
    area_to_words, area_to_words_full, date_to_words, day_month_to_words,
    day_month_year_with_digits, parse_date, year_to_words, CalDate,
};
pub use linguist::{agree_phrase, inflect, role_label, tafqeet, ROLE_LABELS_AR};
pub use numbers::{amount_to_words, amount_to_words_full, number_to_words, GrammaticalCase};
pub use pagination::{format_page_label, page_ordinal_feminine, page_ordinal_feminine_with_max};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArabicError(pub String);

impl fmt::Display for ArabicError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ArabicError {}

pub type Result<T> = std::result::Result<T, ArabicError>;

pub fn err<T>(msg: impl Into<String>) -> Result<T> {
    Err(ArabicError(msg.into()))
}

/// Largest supported cardinal (999 trillion), as in the Python reference.
pub const MAX_NUMBER: i64 = 999_999_999_999_999;

/// Cents value of [`MAX_NUMBER`] dinars + 0.99.
pub const MAX_AMOUNT_CENTS: i128 = 99_999_999_999_999_999;

/// Arabic-Indic (٠١٢…) and Persian (۰۱۲…) digits → Western digits.
pub fn normalize_digits(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '٠'..='٩' => char::from_digit(c as u32 - '٠' as u32, 10).unwrap_or(c),
            '۰'..='۹' => char::from_digit(c as u32 - '۰' as u32, 10).unwrap_or(c),
            _ => c,
        })
        .collect()
}

/// A parsed localized decimal: sign, integer part, fraction digits (Western).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecimalParts {
    pub negative: bool,
    pub int_part: i128,
    pub frac: String,
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn validate_groups(int_text: &str, group_sep: char) -> Result<String> {
    let groups: Vec<&str> = int_text.split(group_sep).collect();
    let ok_first = all_digits(groups[0]) && groups[0].len() <= 3;
    let ok_rest = groups[1..].iter().all(|g| g.len() == 3 && all_digits(g));
    if !ok_first || !ok_rest {
        return err("فواصل الرقم غير صالحة");
    }
    Ok(groups.concat())
}

/// Parse a localized numeric string using the reference separator
/// conventions (see `letters.parse_decimal` in the Python original):
/// both `.` and `,` present → the last one is the decimal separator and the
/// other groups thousands; a lone `,` with ≤2 trailing digits is decimal,
/// otherwise thousands; repeated `.` are thousands separators.
pub fn parse_decimal(value: &str) -> Result<DecimalParts> {
    let normalized = normalize_digits(value);
    let mut text: String = normalized.chars().filter(|c| !c.is_whitespace()).collect();
    text = text.replace('\u{66C}', ",").replace('\u{66B}', "."); // ٬ ٫

    let (negative, unsigned) = match text.chars().next() {
        Some('-') => (true, &text[1..]),
        Some('+') => (false, &text[1..]),
        _ => (false, text.as_str()),
    };
    if unsigned.is_empty()
        || !unsigned
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false)
        || !unsigned
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b'.' || b == b',')
    {
        return err("ليست قيمة رقمية صالحة");
    }

    let has_comma = unsigned.contains(',');
    let has_dot = unsigned.contains('.');
    let (int_text, frac): (String, String) = if has_comma && has_dot {
        let dec = if unsigned.rfind(',').unwrap() > unsigned.rfind('.').unwrap() {
            ','
        } else {
            '.'
        };
        let group = if dec == ',' { '.' } else { ',' };
        let pos = unsigned.rfind(dec).unwrap();
        let (integer, fraction) = unsigned.split_at(pos);
        let fraction = &fraction[1..];
        if integer.contains(dec) || !all_digits(fraction) {
            return err("فواصل الرقم غير صالحة");
        }
        (validate_groups(integer, group)?, fraction.to_string())
    } else if has_comma {
        let parts: Vec<&str> = unsigned.split(',').collect();
        if parts.len() == 2
            && !parts[1].is_empty()
            && parts[1].len() <= 2
            && parts.iter().all(|p| all_digits(p))
        {
            (parts[0].to_string(), parts[1].to_string())
        } else if all_digits(parts[0])
            && parts[0].len() <= 3
            && parts[1..].iter().all(|p| p.len() == 3 && all_digits(p))
        {
            (parts[1..].concat(), String::new())
        } else {
            return err("فواصل الرقم غير صالحة");
        }
    } else if unsigned.matches('.').count() > 1 {
        let parts: Vec<&str> = unsigned.split('.').collect();
        if !(all_digits(parts[0])
            && parts[0].len() <= 3
            && parts[1..].iter().all(|p| p.len() == 3 && all_digits(p)))
        {
            return err("فواصل الرقم غير صالحة");
        }
        (parts.concat(), String::new())
    } else {
        match unsigned.split_once('.') {
            Some((i, f)) => (i.to_string(), f.to_string()),
            None => (unsigned.to_string(), String::new()),
        }
    };

    let int_part: i128 = match int_text.parse() {
        Ok(n) => n,
        Err(_) => return err("العدد يتجاوز الحد المدعوم للتفقيط"),
    };
    Ok(DecimalParts {
        negative,
        int_part,
        frac,
    })
}

impl DecimalParts {
    pub fn is_zero(&self) -> bool {
        self.int_part == 0 && self.frac.bytes().all(|b| b == b'0')
    }
    pub fn is_integral(&self) -> bool {
        self.frac.bytes().all(|b| b == b'0')
    }
    /// Fraction reduced to at most 2 significant digits, else `None`.
    fn cents_frac(&self) -> Option<i128> {
        let trimmed = self.frac.trim_end_matches('0');
        if trimmed.len() > 2 {
            return None;
        }
        let mut padded = trimmed.to_string();
        while padded.len() < 2 {
            padded.push('0');
        }
        padded.parse().ok()
    }
}

/// Parse a dinar amount to cents, enforcing the reference rules:
/// non-negative, ≤ 2 effective decimal places, within the supported max.
pub fn parse_amount_cents(value: &str) -> Result<i128> {
    let parts = parse_decimal(value)?;
    if parts.negative && !parts.is_zero() {
        return err("المبلغ لا يكون سالبًا");
    }
    let frac_cents = match parts.cents_frac() {
        Some(c) => c,
        None => return err("المبلغ يتجاوز خانتين عشريتين"),
    };
    let cents = parts.int_part * 100 + frac_cents;
    if cents > MAX_AMOUNT_CENTS {
        return err("المبلغ يتجاوز الحد المدعوم للتفقيط");
    }
    Ok(cents)
}

/// `1,234.5`-style grouping for a non-negative integer.
pub fn group_thousands(mut n: u128) -> String {
    if n == 0 {
        return "0".to_string();
    }
    let mut chunks: Vec<String> = Vec::new();
    while n > 0 {
        let chunk = n % 1000;
        n /= 1000;
        chunks.push(if n == 0 {
            chunk.to_string()
        } else {
            format!("{chunk:03}")
        });
    }
    chunks.reverse();
    chunks.join(",")
}

/// Reference `_fmt_amount`: grouped, 2dp, trailing zeros/dot stripped
/// (`1.50` → `1.5`, `2000000` → `2,000,000`).
pub fn format_amount_cents(cents: i128) -> String {
    let negative = cents < 0;
    let abs = cents.unsigned_abs();
    let int_part = group_thousands(abs / 100);
    let frac = abs % 100;
    let sign = if negative { "-" } else { "" };
    if frac == 0 {
        format!("{sign}{int_part}")
    } else if frac % 10 == 0 {
        format!("{sign}{int_part}.{}", frac / 10)
    } else {
        format!("{sign}{int_part}.{frac:02}")
    }
}

/// Money filter format: always exactly 2 decimal places, grouped.
pub fn format_money_2dp(cents: i128) -> String {
    let negative = cents < 0;
    let abs = cents.unsigned_abs();
    let sign = if negative { "-" } else { "" };
    format!("{sign}{}.{:02}", group_thousands(abs / 100), abs % 100)
}

pub(crate) fn strip_last_chars(s: &str, count: usize) -> String {
    let keep = s.chars().count().saturating_sub(count);
    s.chars().take(keep).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn amount_map() -> HashMap<String, String> {
        // Golden vectors from ce/tests/test_letters.py::test_exact_money_words
        let mut m = HashMap::new();
        m.insert("0".to_string(), "صفر دينار جزائري".to_string());
        m.insert("1".to_string(), "دينار جزائري واحد".to_string());
        m.insert("2".to_string(), "ديناران جزائريان".to_string());
        m.insert("3".to_string(), "ثلاثة دنانير جزائرية".to_string());
        m.insert("11".to_string(), "أحد عشر دينار جزائري".to_string());
        m.insert("1000".to_string(), "ألف دينار جزائري".to_string());
        m.insert(
            "1000.01".to_string(),
            "ألف دينار جزائري وسنتيم واحد".to_string(),
        );
        m.insert(
            "1000.50".to_string(),
            "ألف دينار جزائري وخمسون سنتيم".to_string(),
        );
        m.insert(
            "1000.75".to_string(),
            "ألف دينار جزائري وخمسة وسبعون سنتيم".to_string(),
        );
        m.insert(
            "12500000.00".to_string(),
            "اثنا عشر مليون وخمسمائة ألف دينار جزائري".to_string(),
        );
        m.insert(
            "12500000.50".to_string(),
            "اثنا عشر مليون وخمسمائة ألف دينار جزائري وخمسون سنتيم".to_string(),
        );
        m.insert("0.01".to_string(), "سنتيم واحد".to_string());
        m.insert("0.50".to_string(), "خمسون سنتيم".to_string());
        m.insert(
            "1.01".to_string(),
            "دينار جزائري واحد وسنتيم واحد".to_string(),
        );
        m.insert(
            "1.50".to_string(),
            "دينار جزائري واحد وخمسون سنتيم".to_string(),
        );
        m.insert("1000000000".to_string(), "مليار دينار جزائري".to_string());
        m.insert("999999999999999.99".to_string(), "تسعمائة وتسعة وتسعون تريليون وتسعمائة وتسعة وتسعون مليار وتسعمائة وتسعة وتسعون مليون وتسعمائة وتسعة وتسعون ألف وتسعمائة وتسعة وتسعون دينار جزائري وتسعة وتسعون سنتيم".to_string());
        m
    }

    #[test]
    fn golden_money_words() {
        for (value, expected) in amount_map() {
            assert_eq!(amount_to_words(&value).unwrap(), expected, "value={value}");
        }
    }

    #[test]
    fn golden_money_normalization() {
        let cases: &[(&str, &str)] = &[
            ("1,5", "1.50"),
            ("2,000", "2000.00"),
            ("2.000.000,50", "2000000.50"),
            ("2,000,000.50", "2000000.50"),
            ("٢٬٠٠٠٬٠٠٠٫٥٠", "2000000.50"),
            ("۲٬۰۰۰٬۰۰۰٫۵۰", "2000000.50"),
            ("2\u{a0}000\u{202f}000,50", "2000000.50"),
            ("1.5000", "1.50"),
        ];
        for (value, expected_cents) in cases {
            let expected: i128 = expected_cents.replace('.', "").parse().unwrap();
            // expected_cents has exactly 2dp, removing '.' yields cents (sign-safe here)
            assert_eq!(
                parse_amount_cents(value).unwrap(),
                expected,
                "value={value:?}"
            );
        }
    }

    #[test]
    fn golden_money_errors() {
        for value in ["abc", "-1", "0.001", "1.2345", "1000000000000000", "1,2,3"] {
            assert!(
                amount_to_words(value).is_err(),
                "value={value} must be rejected"
            );
        }
    }

    #[test]
    fn golden_amount_with_digits() {
        assert_eq!(
            amount_to_words_with("2000000", true).unwrap(),
            "مليونان دينار جزائري (2,000,000 دج)"
        );
        assert_eq!(
            amount_to_words_with("5888.64", true).unwrap(),
            "خمسة آلاف وثمانمائة وثمانية وثمانون دينار جزائري وأربعة وستون سنتيم (5,888.64 دج)"
        );
        assert_eq!(
            crate::numbers::amount_to_words_full("1", "يورو", true, GrammaticalCase::Nom).unwrap(),
            "واحد يورو (1 يورو)"
        );
    }

    fn amount_to_words_with(value: &str, with_numbers: bool) -> Result<String> {
        crate::numbers::amount_to_words_full(
            value,
            "دينار جزائري",
            with_numbers,
            GrammaticalCase::Nom,
        )
    }
}
