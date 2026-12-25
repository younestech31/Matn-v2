//! Feminine page ordinals and the mandatory Matn page label —
//! port of the pagination section of `letters.py`.

use crate::{err, Result};

const FEM_UNITS: [&str; 10] = [
    "",
    "الأولى",
    "الثانية",
    "الثالثة",
    "الرابعة",
    "الخامسة",
    "السادسة",
    "السابعة",
    "الثامنة",
    "التاسعة",
];
const FEM_UNITS_COMPOUND: [&str; 10] = [
    "",
    "الحادية",
    "الثانية",
    "الثالثة",
    "الرابعة",
    "الخامسة",
    "السادسة",
    "السابعة",
    "الثامنة",
    "التاسعة",
];
const FEM_TENS: [(i64, &str); 8] = [
    (20, "العشرون"),
    (30, "الثلاثون"),
    (40, "الأربعون"),
    (50, "الخمسون"),
    (60, "الستون"),
    (70, "السبعون"),
    (80, "الثمانون"),
    (90, "التسعون"),
];
const FEM_HUNDREDS: [(i64, &str); 9] = [
    (100, "المائة"),
    (200, "المائتان"),
    (300, "الثلاثمائة"),
    (400, "الأربعمائة"),
    (500, "الخمسمائة"),
    (600, "الستمائة"),
    (700, "السبعمائة"),
    (800, "الثمانمائة"),
    (900, "التسعمائة"),
];

fn fem_tens_word(t: i64) -> &'static str {
    FEM_TENS
        .iter()
        .find(|(n, _)| *n == t)
        .map(|(_, w)| *w)
        .unwrap_or("")
}

/// 1 → الأولى, 11 → الحادية عشرة, 21 → الحادية والعشرون, 111 → المائة والحادية عشرة
pub fn page_ordinal_feminine_with_max(number: i64, max_supported: i64) -> Result<String> {
    if number < 1 {
        return err("رقم الصفحة يجب أن يكون 1 على الأقل");
    }
    let limit = 999.min(max_supported.max(1));
    if number > limit {
        return err(format!("رقم الصفحة {number} يتجاوز الحد المدعوم ({limit})"));
    }
    let mut parts: Vec<String> = Vec::new();
    let hund = (number / 100) * 100;
    if hund > 0 {
        parts.push(
            FEM_HUNDREDS
                .iter()
                .find(|(n, _)| *n == hund)
                .map(|(_, w)| *w)
                .unwrap_or("")
                .to_string(),
        );
    }
    let rest = number % 100;
    if rest > 0 {
        if rest <= 9 {
            parts.push(FEM_UNITS[rest as usize].to_string());
        } else if rest == 10 {
            parts.push("العاشرة".to_string());
        } else if rest < 20 {
            parts.push(format!("{} عشرة", FEM_UNITS_COMPOUND[(rest - 10) as usize]));
        } else {
            let unit = rest % 10;
            let ten = (rest / 10) * 10;
            if unit == 0 {
                parts.push(fem_tens_word(ten).to_string());
            } else {
                parts.push(format!(
                    "{} و{}",
                    FEM_UNITS_COMPOUND[unit as usize],
                    fem_tens_word(ten)
                ));
            }
        }
    }
    Ok(parts.join(" و"))
}

pub fn page_ordinal_feminine(number: i64) -> Result<String> {
    page_ordinal_feminine_with_max(number, 999)
}

/// 1 page → «الصفحة الأولى والأخيرة»; last → «… والأخيرة»; else «… ../..».
pub fn format_page_label(current_page: i64, total_pages: i64) -> Result<String> {
    if total_pages < 1 {
        return err("إجمالي الصفحات يجب أن يكون عددًا صحيحًا موجبًا");
    }
    if current_page < 1 {
        return err("رقم الصفحة الحالية يجب أن يكون عددًا صحيحًا موجبًا");
    }
    if current_page > total_pages {
        return err("رقم الصفحة الحالية لا يتجاوز إجمالي الصفحات");
    }
    let ordinal = if current_page <= 999 {
        page_ordinal_feminine(current_page)?
    } else {
        current_page.to_string()
    };
    let suffix = if current_page == total_pages {
        "والأخيرة"
    } else {
        "../.."
    };
    Ok(format!("الصفحة {ordinal} {suffix}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_page_ordinals() {
        let cases: &[(i64, &str)] = &[
            (1, "الأولى"),
            (2, "الثانية"),
            (10, "العاشرة"),
            (11, "الحادية عشرة"),
            (12, "الثانية عشرة"),
            (13, "الثالثة عشرة"),
            (20, "العشرون"),
            (21, "الحادية والعشرون"),
            (30, "الثلاثون"),
            (100, "المائة"),
            (101, "المائة والأولى"),
            (111, "المائة والحادية عشرة"),
            (200, "المائتان"),
            (999, "التسعمائة والتاسعة والتسعون"),
        ];
        for (n, expected) in cases {
            assert_eq!(page_ordinal_feminine(*n).unwrap(), *expected, "n={n}");
        }
        assert!(page_ordinal_feminine(0).is_err());
        assert!(page_ordinal_feminine(1000).is_err());
    }

    #[test]
    fn golden_page_labels() {
        assert_eq!(format_page_label(1, 1).unwrap(), "الصفحة الأولى والأخيرة");
        assert_eq!(format_page_label(3, 5).unwrap(), "الصفحة الثالثة ../..");
        assert_eq!(format_page_label(5, 5).unwrap(), "الصفحة الخامسة والأخيرة");
        assert!(format_page_label(6, 5).is_err());
        assert!(format_page_label(0, 5).is_err());
    }
}
