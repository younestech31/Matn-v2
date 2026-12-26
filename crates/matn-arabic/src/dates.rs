//! Dates, years and areas in Arabic words — port of the date/area
//! sections of `letters.py`. Calendar rules are implemented directly
//! (month lengths + leap years); no date library is needed.

use crate::numbers::{currency_part_pub, number_to_words, GrammaticalCase};
use crate::{err, format_amount_cents, normalize_digits, parse_amount_cents, Result};

pub const MONTHS: [&str; 12] = [
    "جانفي",
    "فيفري",
    "مارس",
    "أفريل",
    "ماي",
    "جوان",
    "جويلية",
    "أوت",
    "سبتمبر",
    "أكتوبر",
    "نوفمبر",
    "ديسمبر",
];

const DAYS_ORDINAL: [&str; 32] = [
    "",
    "الأول",
    "الثاني",
    "الثالث",
    "الرابع",
    "الخامس",
    "السادس",
    "السابع",
    "الثامن",
    "التاسع",
    "العاشر",
    "الحادي عشر",
    "الثاني عشر",
    "الثالث عشر",
    "الرابع عشر",
    "الخامس عشر",
    "السادس عشر",
    "السابع عشر",
    "الثامن عشر",
    "التاسع عشر",
    "العشرون",
    "الحادي والعشرون",
    "الثاني والعشرون",
    "الثالث والعشرون",
    "الرابع والعشرون",
    "الخامس والعشرون",
    "السادس والعشرون",
    "السابع والعشرون",
    "الثامن والعشرون",
    "التاسع والعشرون",
    "الثلاثون",
    "الحادي والثلاثون",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CalDate {
    pub year: i64,
    pub month: u32,
    pub day: u32,
}

fn is_leap(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

impl CalDate {
    pub fn iso(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// Accept `YYYY-MM-DD`, `DD/MM/YYYY`, `YYYY/MM/DD` (also with an ISO
/// timestamp suffix after the 10th character), Arabic/Persian digits ok.
pub fn parse_date(value: &str) -> Result<CalDate> {
    let no_ws: String = normalize_digits(value)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let chars: Vec<char> = no_ws.chars().collect();
    let text: String = if chars.len() > 10 && (chars[10] == 'T' || chars[10] == ' ') {
        chars[..10].iter().collect()
    } else {
        no_ws
    };

    let bad = || crate::ArabicError("تاريخ غير صالح — استعمل YYYY-MM-DD أو DD/MM/YYYY".to_string());
    let parse_parts = |sep: char| -> Option<CalDate> {
        let parts: Vec<&str> = text.split(sep).collect();
        if parts.len() != 3
            || !parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        let (year, month, day) = if parts[0].len() == 4 {
            (
                parts[0].parse::<i64>().ok()?,
                parts[1].parse::<u32>().ok()?,
                parts[2].parse::<u32>().ok()?,
            )
        } else if parts[2].len() == 4 {
            (
                parts[2].parse::<i64>().ok()?,
                parts[1].parse::<u32>().ok()?,
                parts[0].parse::<u32>().ok()?,
            )
        } else {
            return None;
        };
        if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month) {
            return None;
        }
        Some(CalDate { year, month, day })
    };

    if text.contains('-') {
        parse_parts('-').ok_or_else(bad)
    } else {
        parse_parts('/').ok_or_else(bad)
    }
}

/// `2026-12-18` → `الثامن عشر ديسمبر عام ألفان وستة وعشرون`
pub fn date_to_words(
    value: &str,
    day_ordinal: bool,
    case: GrammaticalCase,
    with_numbers: bool,
) -> Result<String> {
    let d = parse_date(value)?;
    let mut day = if day_ordinal {
        DAYS_ORDINAL[d.day as usize].to_string()
    } else {
        number_to_words(d.day as i64, case, false)?
    };
    if day_ordinal && case.is_gen() {
        day = day
            .replace("العشرون", "العشرين")
            .replace("الثلاثون", "الثلاثين");
    }
    let year_words = number_to_words(d.year, case, false)?;
    let mut text = format!(
        "{} {} عام {}",
        day,
        MONTHS[(d.month - 1) as usize],
        year_words
    );
    if with_numbers {
        text.push_str(&format!(" ({})", d.iso()));
    }
    Ok(text)
}

pub fn year_to_words(value: &str, with_numbers: bool) -> Result<String> {
    let d = parse_date(value)?;
    let mut text = number_to_words(d.year, GrammaticalCase::Nom, false)?;
    if with_numbers {
        text.push_str(&format!(" ({})", d.year));
    }
    Ok(text)
}

pub fn day_month_to_words(value: &str) -> Result<String> {
    let d = parse_date(value)?;
    Ok(format!(
        "{} {}",
        DAYS_ORDINAL[d.day as usize],
        MONTHS[(d.month - 1) as usize]
    ))
}

pub fn day_month_year_with_digits(value: &str) -> Result<String> {
    let d = parse_date(value)?;
    Ok(format!(
        "{} ({})",
        date_to_words(value, true, GrammaticalCase::Nom, false)?,
        d.iso()
    ))
}

/// Square metres (+ hundredths as square decimetres), as in the reference.
pub fn area_to_words_full(
    value: &str,
    case: GrammaticalCase,
    with_numbers: bool,
) -> Result<String> {
    let cents = parse_amount_cents(value)
        .map_err(|e| crate::ArabicError(e.0.replace("المبلغ", "المساحة")))?;
    let metres = (cents / 100) as i64;
    let dm = (cents % 100) as i64;
    let mut parts: Vec<String> = Vec::new();
    if metres > 0 || dm == 0 {
        parts.push(currency_part_pub(
            metres,
            "متر مربع",
            "متران مربعان",
            "أمتار مربعة",
            case,
            Some("مترين مربعين"),
        )?);
    }
    if dm > 0 {
        parts.push(currency_part_pub(
            dm,
            "ديسيمتر مربع",
            "ديسيمتران مربعان",
            "ديسيمترات مربعة",
            case,
            Some("ديسيمترين مربعين"),
        )?);
    }
    let mut text = parts.join(" و");
    if with_numbers {
        text.push_str(&format!(" ({} م²)", format_amount_cents(cents)));
    }
    Ok(text)
}

/// Default area words (nominative, no digits).
pub fn area_to_words(value: &str) -> Result<String> {
    area_to_words_full(value, GrammaticalCase::Nom, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_dates() {
        assert_eq!(
            date_to_words("2026-03-04", true, GrammaticalCase::Nom, false).unwrap(),
            "الرابع مارس عام ألفان وستة وعشرون"
        );
        assert_eq!(
            date_to_words("2026-03-04", true, GrammaticalCase::Nom, true).unwrap(),
            "الرابع مارس عام ألفان وستة وعشرون (2026-03-04)"
        );
        assert_eq!(
            date_to_words("04/03/2026", true, GrammaticalCase::Nom, true).unwrap(),
            "الرابع مارس عام ألفان وستة وعشرون (2026-03-04)"
        );
        assert_eq!(
            date_to_words("٢٠٢٦/٠٣/٠٤", true, GrammaticalCase::Nom, true).unwrap(),
            "الرابع مارس عام ألفان وستة وعشرون (2026-03-04)"
        );
        assert_eq!(
            date_to_words("1998-12-12", true, GrammaticalCase::Nom, false).unwrap(),
            "الثاني عشر ديسمبر عام ألف وتسعمائة وثمانية وتسعون"
        );
        assert_eq!(
            date_to_words("2026-12-22", true, GrammaticalCase::Gen, false).unwrap(),
            "الثاني والعشرين ديسمبر عام ألفين وستة وعشرين"
        );
        assert_eq!(
            year_to_words("2026-03-04", true).unwrap(),
            "ألفان وستة وعشرون (2026)"
        );
        assert_eq!(day_month_to_words("2026-03-04").unwrap(), "الرابع مارس");
        assert!(date_to_words("2026-13-01", true, GrammaticalCase::Nom, false).is_err());
        assert!(date_to_words("2023-02-29", true, GrammaticalCase::Nom, false).is_err());
        assert!(parse_date("2024-02-29").is_ok());
        let _ = err::<()>("x");
    }

    #[test]
    fn golden_areas() {
        assert_eq!(
            area_to_words_full("132.46", GrammaticalCase::Gen, false).unwrap(),
            "مائة واثنين وثلاثين متر مربع وستة وأربعين ديسيمتر مربع"
        );
        assert_eq!(
            area_to_words_full("132.46", GrammaticalCase::Nom, false).unwrap(),
            "مائة واثنان وثلاثون متر مربع وستة وأربعون ديسيمتر مربع"
        );
        assert_eq!(area_to_words("0.01").unwrap(), "ديسيمتر مربع واحد");
        assert_eq!(
            area_to_words_full("0.02", GrammaticalCase::Gen, false).unwrap(),
            "ديسيمترين مربعين"
        );
        assert_eq!(
            area_to_words_full("2", GrammaticalCase::Gen, false).unwrap(),
            "مترين مربعين"
        );
        assert_eq!(area_to_words("3").unwrap(), "ثلاثة أمتار مربعة");
        assert_eq!(area_to_words("٠٫٥٠").unwrap(), "خمسون ديسيمتر مربع");
        assert_eq!(
            area_to_words_full("132.46", GrammaticalCase::Nom, true).unwrap(),
            "مائة واثنان وثلاثون متر مربع وستة وأربعون ديسيمتر مربع (132.46 م²)"
        );
        assert_eq!(
            area_to_words_full("2", GrammaticalCase::Gen, true).unwrap(),
            "مترين مربعين (2 م²)"
        );
        for invalid in ["-1", "1.001", "abc"] {
            assert!(area_to_words(invalid).is_err(), "value={invalid}");
        }
    }
}
