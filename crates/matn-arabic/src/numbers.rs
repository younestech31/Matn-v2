//! Cardinals and amounts in Arabic words — port of `letters.py`
//! (`number_to_words`, `_under_1000`, `_currency_part`, `amount_to_words`).

use crate::{
    err, format_amount_cents, group_thousands, parse_amount_cents, strip_last_chars, Result,
    MAX_NUMBER,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrammaticalCase {
    Nom,
    Gen,
}

impl GrammaticalCase {
    pub fn parse(s: &str) -> Result<Self> {
        match s {
            "nom" => Ok(Self::Nom),
            "gen" => Ok(Self::Gen),
            _ => err("حالة الإعراب غير مدعومة"),
        }
    }
    pub fn is_gen(self) -> bool {
        matches!(self, Self::Gen)
    }
}

const ONES: [&str; 10] = [
    "صفر",
    "واحد",
    "اثنان",
    "ثلاثة",
    "أربعة",
    "خمسة",
    "ستة",
    "سبعة",
    "ثمانية",
    "تسعة",
];

fn teen(n: i64) -> &'static str {
    match n {
        10 => "عشرة",
        11 => "أحد عشر",
        12 => "اثنا عشر",
        13 => "ثلاثة عشر",
        14 => "أربعة عشر",
        15 => "خمسة عشر",
        16 => "ستة عشر",
        17 => "سبعة عشر",
        18 => "ثمانية عشر",
        19 => "تسعة عشر",
        _ => "",
    }
}

fn tens(n: i64) -> &'static str {
    match n {
        20 => "عشرون",
        30 => "ثلاثون",
        40 => "أربعون",
        50 => "خمسون",
        60 => "ستون",
        70 => "سبعون",
        80 => "ثمانون",
        90 => "تسعون",
        _ => "",
    }
}

fn hundreds(n: i64) -> &'static str {
    match n {
        100 => "مائة",
        200 => "مائتان",
        300 => "ثلاثمائة",
        400 => "أربعمائة",
        500 => "خمسمائة",
        600 => "ستمائة",
        700 => "سبعمائة",
        800 => "ثمانمائة",
        900 => "تسعمائة",
        _ => "",
    }
}

fn under_1000(n: i64, case: GrammaticalCase) -> String {
    let mut parts: Vec<String> = Vec::new();
    let hund = (n / 100) * 100;
    if hund > 0 {
        if hund == 200 && case.is_gen() {
            parts.push("مائتين".to_string());
        } else {
            parts.push(hundreds(hund).to_string());
        }
    }
    let rest = n % 100;
    if rest > 0 {
        if (10..=19).contains(&rest) {
            if rest == 12 && case.is_gen() {
                parts.push("اثني عشر".to_string());
            } else {
                parts.push(teen(rest).to_string());
            }
        } else {
            let unit = rest % 10;
            let ten = (rest / 10) * 10;
            let mut words: Vec<String> = Vec::new();
            if unit > 0 {
                if unit == 2 && case.is_gen() {
                    words.push("اثنين".to_string());
                } else {
                    words.push(ONES[unit as usize].to_string());
                }
            }
            if ten > 0 {
                if case.is_gen() {
                    words.push(format!("{}ين", strip_last_chars(tens(ten), 2)));
                } else {
                    words.push(tens(ten).to_string());
                }
            }
            parts.push(words.join(" و"));
        }
    }
    parts.join(" و")
}

fn dual_genitive(dual: &str) -> String {
    format!("{}ين", strip_last_chars(dual, 2))
}

/// Arabic cardinal words; `with_numbers` appends `(1,250)`-style digits.
pub fn number_to_words(n: i64, case: GrammaticalCase, with_numbers: bool) -> Result<String> {
    if n > MAX_NUMBER || n < -MAX_NUMBER {
        return err("العدد يتجاوز الحد المدعوم للتفقيط");
    }
    let mut text = if n < 0 {
        format!("سالب {}", number_to_words(-n, case, false)?)
    } else if n == 0 {
        "صفر".to_string()
    } else {
        let mut rest = n;
        let mut chunks: Vec<String> = Vec::new();
        for (scale, singular, dual, plural) in [
            (1_000_000_000_000i64, "تريليون", "تريليونان", "تريليونات"),
            (1_000_000_000, "مليار", "ملياران", "مليارات"),
            (1_000_000, "مليون", "مليونان", "ملايين"),
            (1_000, "ألف", "ألفان", "آلاف"),
        ] {
            let count = rest / scale;
            rest %= scale;
            if count == 1 {
                chunks.push(singular.to_string());
            } else if count == 2 {
                chunks.push(if case.is_gen() {
                    dual_genitive(dual)
                } else {
                    dual.to_string()
                });
            } else if count > 0 {
                let noun = if count <= 10 { plural } else { singular };
                chunks.push(format!("{} {}", under_1000(count, case), noun));
            }
        }
        if rest > 0 {
            chunks.push(under_1000(rest, case));
        }
        chunks.join(" و")
    };
    if with_numbers {
        let digits = if n < 0 {
            format!("-{}", group_thousands(n.unsigned_abs() as u128))
        } else {
            group_thousands(n as u128)
        };
        text.push_str(&format!(" ({digits})"));
    }
    Ok(text)
}

pub(crate) fn currency_part_pub(
    n: i64,
    singular: &str,
    dual: &str,
    plural: &str,
    case: GrammaticalCase,
    dual_gen: Option<&str>,
) -> Result<String> {
    currency_part(n, singular, dual, plural, case, dual_gen)
}

fn currency_part(
    n: i64,
    singular: &str,
    dual: &str,
    plural: &str,
    case: GrammaticalCase,
    dual_gen: Option<&str>,
) -> Result<String> {
    if n == 1 {
        return Ok(format!("{singular} واحد"));
    }
    if n == 2 {
        return Ok(if case.is_gen() {
            dual_gen.unwrap_or(dual).to_string()
        } else {
            dual.to_string()
        });
    }
    let noun = if (3..=10).contains(&n) {
        plural
    } else {
        singular
    };
    Ok(format!("{} {}", number_to_words(n, case, false)?, noun))
}

/// Full amount control (currency / digits / grammatical case).
pub fn amount_to_words_full(
    value: &str,
    currency: &str,
    with_numbers: bool,
    case: GrammaticalCase,
) -> Result<String> {
    let cents = parse_amount_cents(value)?;
    let dinars = (cents / 100) as i64;
    let cent_part = (cents % 100) as i64;

    let main = if currency == "دينار جزائري" {
        currency_part(
            dinars,
            "دينار جزائري",
            "ديناران جزائريان",
            "دنانير جزائرية",
            case,
            Some("دينارين جزائريين"),
        )?
    } else {
        format!("{} {}", number_to_words(dinars, case, false)?, currency)
    };

    let mut parts: Vec<String> = Vec::new();
    if dinars > 0 || cent_part == 0 {
        parts.push(main);
    }
    if cent_part > 0 {
        parts.push(currency_part(
            cent_part,
            "سنتيم",
            "سنتيمان",
            "سنتيمات",
            case,
            Some("سنتيمين"),
        )?);
    }
    let mut text = parts.join(" و");
    if with_numbers {
        let label = if currency == "دينار جزائري" {
            "دج"
        } else {
            currency
        };
        text.push_str(&format!(" ({} {})", format_amount_cents(cents), label));
    }
    Ok(text)
}

/// Default amount words (Algerian dinar, nominative, no digits) —
/// mirrors the Python default call used across the original tests.
pub fn amount_to_words(value: &str) -> Result<String> {
    amount_to_words_full(value, "دينار جزائري", false, GrammaticalCase::Nom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_numbers_and_genitive() {
        assert_eq!(
            number_to_words(0, GrammaticalCase::Nom, false).unwrap(),
            "صفر"
        );
        assert_eq!(
            number_to_words(7, GrammaticalCase::Nom, false).unwrap(),
            "سبعة"
        );
        assert!(number_to_words(2026, GrammaticalCase::Nom, false)
            .unwrap()
            .starts_with("ألفان"));
        assert!(number_to_words(2_000_000, GrammaticalCase::Nom, false)
            .unwrap()
            .contains("مليون"));
        assert_eq!(
            number_to_words(30, GrammaticalCase::Gen, false).unwrap(),
            "ثلاثين"
        );
        assert_eq!(
            number_to_words(2212, GrammaticalCase::Gen, false).unwrap(),
            "ألفين ومائتين واثني عشر"
        );
        assert_eq!(
            number_to_words(125, GrammaticalCase::Nom, true).unwrap(),
            "مائة وخمسة وعشرون (125)"
        );
        assert_eq!(
            amount_to_words_full("2.02", "دينار جزائري", false, GrammaticalCase::Gen).unwrap(),
            "دينارين جزائريين وسنتيمين"
        );
    }
}
