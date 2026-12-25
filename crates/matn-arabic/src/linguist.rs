//! Deterministic Arabic legal grammar helpers — port of the `inflect`,
//! `agree_phrase` and `tafqeet` parts of `arabic_linguist.py`.
//! The linguistic reviewer (`analyze`/`apply_suggestions`) is inventoried
//! for Phase 3 (`docs/PHASE-1.5-INVENTORY-AR.md`) and not ported yet.

use crate::numbers::GrammaticalCase;
use crate::{
    area_to_words_full, date_to_words, err, number_to_words, parse_decimal, year_to_words, Result,
};

#[derive(Debug, Clone, Copy)]
pub struct GenderForms {
    pub sg: &'static str,
    pub def_sg: Option<&'static str>,
    pub du_nom: &'static str,
    pub du_acc: &'static str,
    pub pl_nom: &'static str,
    pub pl_acc: &'static str,
}

#[derive(Debug, Clone, Copy)]
pub struct RoleForms {
    pub m: GenderForms,
    pub f: GenderForms,
}

const fn g(
    sg: &'static str,
    du_nom: &'static str,
    du_acc: &'static str,
    pl_nom: &'static str,
    pl_acc: &'static str,
) -> GenderForms {
    GenderForms {
        sg,
        def_sg: None,
        du_nom,
        du_acc,
        pl_nom,
        pl_acc,
    }
}

static SELLER: RoleForms = RoleForms {
    m: g("بائع", "بائعان", "بائعين", "بائعون", "بائعين"),
    f: g("بائعة", "بائعتان", "بائعتين", "بائعات", "بائعات"),
};
static BUYER: RoleForms = RoleForms {
    m: GenderForms {
        def_sg: Some("مشتري"),
        ..g("مشترٍ", "مشتريان", "مشتريين", "مشترون", "مشترين")
    },
    f: GenderForms {
        def_sg: Some("مشترية"),
        ..g("مشترية", "مشتريتان", "مشتريتين", "مشتريات", "مشتريات")
    },
};
static OWNER: RoleForms = RoleForms {
    m: g("مؤجر", "مؤجران", "مؤجرين", "مؤجرون", "مؤجرون"),
    f: g("مؤجرة", "مؤجرتان", "مؤجرتين", "مؤجرات", "مؤجرات"),
};
static TENANT: RoleForms = RoleForms {
    m: g("مستأجر", "مستأجران", "مستأجرين", "مستأجرون", "مستأجرون"),
    f: g("مستأجرة", "مستأجرتان", "مستأجرتين", "مستأجرات", "مستأجرات"),
};
static DEBTOR: RoleForms = RoleForms {
    m: g("مدين", "مدينان", "مدينين", "مدينون", "مدينون"),
    f: g("مدينة", "مدينتان", "مدينتين", "مدينات", "مدينات"),
};
static LENDER: RoleForms = RoleForms {
    m: g("دائن", "دائنان", "دائنين", "دائنون", "دائنين"),
    f: g("دائنة", "دائنتان", "دائنتين", "دائنات", "دائنات"),
};
static GUARANTOR: RoleForms = RoleForms {
    m: g("كفيل", "كفيلان", "كفيلين", "كفلاء", "كفلاء"),
    f: g("كفيلة", "كفيلتان", "كفيلتين", "كفيلات", "كفيلات"),
};
static PARTY: RoleForms = RoleForms {
    m: g("طرف", "طرفان", "طرفين", "أطراف", "أطراف"),
    f: g("طرف", "طرفان", "طرفين", "أطراف", "أطراف"),
};
static AGENT: RoleForms = RoleForms {
    m: g("وكيل", "وكيلان", "وكيلين", "وكلاء", "وكلاء"),
    f: g("وكيلة", "وكيلتان", "وكيلتين", "وكيلات", "وكيلات"),
};
static PRESENT: RoleForms = RoleForms {
    m: g("حاضر", "حاضران", "حاضرين", "حاضرون", "حاضرين"),
    f: g("حاضرة", "حاضرتان", "حاضرتين", "حاضرات", "حاضرات"),
};

/// Role inflection table (seller/buyer/owner/tenant/debtor/lender/
/// guarantor/party/agent/present), exactly as in the reference.
pub fn role_forms(key: &str) -> Option<&'static RoleForms> {
    Some(match key {
        "seller" => &SELLER,
        "buyer" => &BUYER,
        "owner" => &OWNER,
        "tenant" => &TENANT,
        "debtor" => &DEBTOR,
        "lender" => &LENDER,
        "guarantor" => &GUARANTOR,
        "party" => &PARTY,
        "agent" => &AGENT,
        "present" => &PRESENT,
        _ => return None,
    })
}

pub const ROLE_LABELS_AR: [(&str, &str); 10] = [
    ("seller", "البائع"),
    ("buyer", "المشتري"),
    ("owner", "المؤجر"),
    ("tenant", "المستأجر"),
    ("debtor", "المدين"),
    ("lender", "الدائن"),
    ("guarantor", "الكفيل"),
    ("party", "الطرف"),
    ("agent", "الوكيل"),
    ("present", "الحاضر"),
];

pub fn role_label(key: &str) -> &'static str {
    ROLE_LABELS_AR
        .iter()
        .find(|(k, _)| *k == key)
        .map(|(_, l)| *l)
        .unwrap_or("")
}

/// Inflect a role noun. `gender`: "f" → feminine, anything else masculine.
/// `count`: "dual" | "plural" | singular. `case`: "acc" accusative, else nominative.
pub fn inflect(
    role_key: &str,
    gender: &str,
    count: &str,
    grammatical_case: &str,
    definite: bool,
) -> Result<String> {
    let entry = match role_forms(role_key) {
        Some(e) => e,
        None => return err(format!("صفة غير معروفة: {role_key}")),
    };
    let g = if gender == "f" { &entry.f } else { &entry.m };
    let acc = grammatical_case == "acc";
    let form = if count == "dual" {
        if acc {
            g.du_acc
        } else {
            g.du_nom
        }
    } else if count == "plural" {
        if acc {
            g.pl_acc
        } else {
            g.pl_nom
        }
    } else if definite && g.def_sg.is_some() {
        g.def_sg.unwrap()
    } else {
        g.sg
    };
    Ok(if definite {
        format!("ال{form}")
    } else {
        form.to_string()
    })
}

/// e.g. `agree_phrase("seller", "m", "dual", "nom")` → «البائعان المذكوران المشار إليهما».
pub fn agree_phrase(
    role_key: &str,
    gender: &str,
    count: &str,
    grammatical_case: &str,
    definite: bool,
) -> Result<String> {
    let noun = inflect(role_key, gender, count, grammatical_case, definite)?;
    let feminine = gender == "f";
    let acc = grammatical_case == "acc";
    // (sg, duNom, duAcc, plNom, plAcc) adjective forms
    let adj_all = if feminine {
        (
            "المذكورة",
            "المذكورتان",
            "المذكورتين",
            "المذكورات",
            "المذكورات",
        )
    } else {
        (
            "المذكور",
            "المذكوران",
            "المذكورين",
            "المذكورون",
            "المذكورين",
        )
    };
    let pron_all = if feminine {
        ("إليها", "إليهما", "إليهن")
    } else {
        ("إليه", "إليهما", "إليهم")
    };
    let (adj, pron) = if count == "dual" {
        (if acc { adj_all.2 } else { adj_all.1 }, pron_all.1)
    } else if count == "plural" {
        (if acc { adj_all.4 } else { adj_all.3 }, pron_all.2)
    } else {
        (adj_all.0, pron_all.0)
    };
    Ok(format!("{noun} {adj} المشار {pron}"))
}

/// The `tafqeet` tool API: kind amount|area|date|year|number, always
/// words + digits (except year digits parenthetical), trimmed input.
pub fn tafqeet(kind: &str, raw_value: &str, grammatical_case: &str) -> Result<String> {
    let text = raw_value.trim();
    if text.is_empty() {
        return err("أدخل قيمة للتحويل");
    }
    let case = GrammaticalCase::parse(grammatical_case)?;
    match kind {
        "amount" => crate::amount_to_words_full(text, "دينار جزائري", true, case),
        "area" => area_to_words_full(text, case, true),
        "date" => date_to_words(text, true, case, true).map_err(|_| {
            crate::ArabicError("تاريخ غير صالح — استعمل YYYY-MM-DD أو DD/MM/YYYY".to_string())
        }),
        "year" => year_to_words(text, true).map_err(|_| {
            crate::ArabicError("تاريخ غير صالح — استعمل YYYY-MM-DD أو DD/MM/YYYY".to_string())
        }),
        "number" => {
            let parts = parse_decimal(text)?;
            if !parts.is_integral() {
                return err("أدخل عددًا صحيحًا");
            }
            let signed = if parts.negative {
                -parts.int_part
            } else {
                parts.int_part
            };
            let n: i64 = signed
                .try_into()
                .map_err(|_| crate::ArabicError("العدد يتجاوز الحد المدعوم للتفقيط".to_string()))?;
            number_to_words(n, case, true)
        }
        _ => err(format!("نوع تفقيط غير مدعوم: {kind}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_inflection() {
        assert_eq!(
            inflect("seller", "m", "singular", "nom", true).unwrap(),
            "البائع"
        );
        assert_eq!(
            inflect("seller", "m", "singular", "nom", false).unwrap(),
            "بائع"
        );
        assert_eq!(
            inflect("buyer", "m", "singular", "nom", true).unwrap(),
            "المشتري"
        );
        assert_eq!(
            inflect("buyer", "f", "dual", "acc", true).unwrap(),
            "المشتريتين"
        );
        assert_eq!(
            inflect("party", "m", "plural", "nom", true).unwrap(),
            "الأطراف"
        );
        assert!(inflect("nobody", "m", "singular", "nom", true).is_err());
        assert_eq!(
            agree_phrase("seller", "m", "dual", "nom", true).unwrap(),
            "البائعان المذكوران المشار إليهما"
        );
        assert_eq!(
            agree_phrase("seller", "f", "singular", "nom", true).unwrap(),
            "البائعة المذكورة المشار إليها"
        );
    }

    #[test]
    fn golden_tafqeet_tool() {
        assert_eq!(
            tafqeet("amount", "1,5", "nom").unwrap(),
            "دينار جزائري واحد وخمسون سنتيم (1.5 دج)"
        );
        assert_eq!(
            tafqeet("number", "125", "nom").unwrap(),
            "مائة وخمسة وعشرون (125)"
        );
        assert_eq!(
            tafqeet("date", "04/03/2026", "nom").unwrap(),
            "الرابع مارس عام ألفان وستة وعشرون (2026-03-04)"
        );
        assert!(tafqeet("date", "abc", "nom")
            .unwrap_err()
            .0
            .contains("تاريخ غير صالح"));
        assert!(tafqeet("number", "1.5", "nom").is_err());
        assert!(tafqeet("bogus", "1", "nom").is_err());
        assert!(tafqeet("amount", "  ", "nom").is_err());
    }
}
