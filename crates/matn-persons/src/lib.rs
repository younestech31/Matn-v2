//! Persons / vehicles registry → entity tags — port of `persons.py`.
//!
//! The same `[…]` syntax as contract variables, but resolved
//! automatically from the registry instead of being typed by the user.

pub mod party;

pub use party::{
    clean_line, format_summary, normalize_members, normalize_rep, snapshot_kind, Member, PartyView,
    Representative,
};

use matn_arabic::GrammaticalCase;
use std::collections::BTreeMap;

pub const NATURAL_TAGS: [&str; 20] = [
    "تشريف",
    "اللقب",
    "الاسم",
    "إبن",
    "الابن",
    "الام",
    "المزداد",
    "تاريخ",
    "مكان",
    "الوطني_حامل",
    "الهوية",
    "الهوية_مفصلة",
    "الاصدار",
    "الاصدار_مفصل",
    "مهنة",
    "جنسية",
    "جنسية_كاملة",
    "القاطن",
    "العنوان",
    "اللاتينية",
];

pub const LEGAL_TAGS: [&str; 15] = [
    "الشكل",
    "الشكل_مختصر",
    "التسمية",
    "التسمية_فر",
    "المدة",
    "المقر",
    "رأس_المال",
    "رأس_المال_رقم",
    "السجل_مركز",
    "السجل_تاريخ",
    "السجل_رقم",
    "التعريف_الجبائي",
    "المادة",
    "التعريف_الاحصائي",
    "الأنشطة_الاقتصادية",
];

pub const VEHICLE_TAGS: [&str; 11] = [
    "رقم_التسجيل",
    "النوع",
    "الصنف",
    "الطراز",
    "الرقم_التسلسلي",
    "الحمولة_المقيدة",
    "عدد_المقاعد",
    "القوة",
    "الطاقة",
    "الهيكل",
    "سنة_اول_استعمال",
];

pub const DEFAULT_NATURAL_TEMPLATE: &str = "السيد [تشريف] [الاسم] [اللقب] ابن [إبن] و [الام]، المزداد بتاريخ [تاريخ] بـ[مكان]، الحامل لبطاقة التعريف الوطنية رقم [الهوية]، مهنته [مهنة]، الجنسية [جنسية]، القاطن بـ[العنوان]";
pub const DEFAULT_LEGAL_TEMPLATE: &str = "الشركة المسماة [التسمية]، [الشكل]، مقرها [المقر]، رأسمالها [رأس_المال] المقيد بالسجل التجاري تحت رقم [السجل_رقم] بتاريخ [السجل_تاريخ]، الرقم الجبائي [التعريف_الجبائي]";

#[derive(Debug, Clone, PartialEq)]
pub struct Person {
    pub id: i64,
    pub kind: String, // natural | legal
    pub first_name: String,
    pub last_name: String,
    pub father_name: String,
    pub mother_name: String,
    pub birth_date: String,
    pub birth_place: String,
    pub id_number: String,
    pub id_issued_at: String,
    pub job: String,
    pub nationality: String,
    pub address: String,
    pub legal_form: String,
    pub legal_name: String,
    pub legal_address: String,
    pub rc_number: String,
    pub rc_date: String,
    pub nif: String,
    pub capital: f64,
    pub nae: String,
    pub extra: BTreeMap<String, String>,
}

impl Default for Person {
    fn default() -> Self {
        Self {
            id: 0,
            kind: "natural".to_string(),
            first_name: String::new(),
            last_name: String::new(),
            father_name: String::new(),
            mother_name: String::new(),
            birth_date: String::new(),
            birth_place: String::new(),
            id_number: String::new(),
            id_issued_at: String::new(),
            job: String::new(),
            nationality: "جزائرية".to_string(),
            address: String::new(),
            legal_form: String::new(),
            legal_name: String::new(),
            legal_address: String::new(),
            rc_number: String::new(),
            rc_date: String::new(),
            nif: String::new(),
            capital: 0.0,
            nae: String::new(),
            extra: BTreeMap::new(),
        }
    }
}

/// Python `f"{value:,.2f}"` equivalent (thousands groups, two decimals).
pub fn format_money_2dp(value: f64) -> String {
    let rounded = (value * 100.0).round() / 100.0;
    let negative = rounded < 0.0 || (rounded == 0.0 && value.is_sign_negative() && value != 0.0);
    let abs = rounded.abs();
    let int_part = abs.trunc() as u128;
    let cents = ((abs - int_part as f64) * 100.0).round() as u32;
    let (int_part, cents) = if cents == 100 {
        (int_part + 1, 0)
    } else {
        (int_part, cents)
    };
    let digits = int_part.to_string();
    let mut grouped = String::new();
    for (i, ch) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(ch);
    }
    format!(
        "{}{}.{:02}",
        if negative { "-" } else { "" },
        grouped,
        cents
    )
}

/// Python `str(float)` for the amounts the tafqeet parser accepts
/// (integral values render without a fraction; parse outcome identical).
fn python_float_str(value: f64) -> String {
    if value == value.trunc() && value.abs() < 1e15 {
        format!("{value:.1}")
    } else {
        format!("{value}")
    }
}

impl Person {
    pub fn is_legal(&self) -> bool {
        self.kind == "legal"
    }

    /// Full name used by the typed gate (`find_person_by_full_name`).
    pub fn full_name(&self) -> String {
        if self.is_legal() {
            self.legal_name.clone()
        } else {
            format!("{} {}", self.first_name, self.last_name)
                .trim()
                .to_string()
        }
    }

    /// Entity tags for the merge context (port of `Person.tags()`).
    pub fn tags(&self) -> BTreeMap<String, String> {
        let mut out: BTreeMap<String, String> = BTreeMap::new();
        let mut put = |out: &mut BTreeMap<String, String>, key: &str, value: &str| {
            out.insert(key.to_string(), value.to_string());
        };
        if self.is_legal() {
            let capital_words =
                matn_arabic::amount_to_words(&python_float_str(self.capital)).unwrap_or_default();
            let capital_number = format_money_2dp(self.capital);
            let capital_number = capital_number
                .strip_suffix(".00")
                .unwrap_or(&capital_number);
            let capital_tag = format!("{capital_words} ({capital_number} دج)");
            put(&mut out, "الشكل", &self.legal_form);
            put(&mut out, "الشكل_مختصر", &self.legal_form);
            put(&mut out, "التسمية", &self.legal_name);
            put(&mut out, "التسمية_فر", &self.legal_name);
            put(&mut out, "المقر", &self.legal_address);
            put(&mut out, "رأس_المال", &capital_tag);
            put(&mut out, "رأس_المال_رقم", &format_money_2dp(self.capital));
            put(&mut out, "السجل_رقم", &self.rc_number);
            put(&mut out, "السجل_تاريخ", &self.rc_date);
            put(&mut out, "التعريف_الجبائي", &self.nif);
            put(&mut out, "الأنشطة_الاقتصادية", &self.nae);
            put(&mut out, "السجل_مركز", "");
            put(&mut out, "المادة", "");
            put(&mut out, "التعريف_الاحصائي", "");
            put(&mut out, "المدة", "");
            return out;
        }
        let birth_words = if self.birth_date.is_empty() {
            String::new()
        } else {
            // Reference propagates the error on an invalid stored date;
            // an empty rendering keeps the merge usable instead.
            matn_arabic::date_to_words(&self.birth_date, true, GrammaticalCase::Nom, true)
                .unwrap_or_default()
        };
        put(
            &mut out,
            "تشريف",
            if self.first_name.is_empty() {
                ""
            } else {
                "السيد"
            },
        );
        put(&mut out, "اللقب", &self.last_name);
        put(&mut out, "الاسم", &self.first_name);
        put(&mut out, "إبن", &self.father_name);
        put(&mut out, "الابن", &self.father_name);
        put(&mut out, "الام", &self.mother_name);
        put(&mut out, "المزداد", &birth_words);
        put(&mut out, "تاريخ", &self.birth_date);
        put(&mut out, "مكان", &self.birth_place);
        put(&mut out, "الوطني_حامل", "الحامل لبطاقة التعريف الوطنية");
        put(&mut out, "الهوية", &self.id_number);
        put(
            &mut out,
            "الهوية_مفصلة",
            &format!("بطاقة التعريف الوطنية رقم {}", self.id_number),
        );
        put(&mut out, "الاصدار", &self.id_issued_at);
        put(
            &mut out,
            "الاصدار_مفصل",
            &if self.id_issued_at.is_empty() {
                String::new()
            } else {
                format!("الصادرة بتاريخ {}", self.id_issued_at)
            },
        );
        put(&mut out, "مهنة", &self.job);
        put(&mut out, "جنسية", &self.nationality);
        put(
            &mut out,
            "جنسية_كاملة",
            &format!("الجنسية {}", self.nationality),
        );
        put(&mut out, "القاطن", "القاطن بـ");
        put(&mut out, "العنوان", &self.address);
        put(
            &mut out,
            "اللاتينية",
            &format!("{} {}", self.first_name, self.last_name)
                .trim()
                .to_string(),
        );
        out
    }

    /// Render the party paragraph model with this person's tags.
    pub fn paragraph(&self, template: Option<&str>) -> String {
        let tpl = template.unwrap_or(if self.is_legal() {
            DEFAULT_LEGAL_TEMPLATE
        } else {
            DEFAULT_NATURAL_TEMPLATE
        });
        let mut out = tpl.to_string();
        for (name, value) in self.tags() {
            out = out.replace(&format!("[{name}]"), &value);
        }
        out.split_whitespace().collect::<Vec<_>>().join(" ")
    }
}

/// Tags exposed to the merge context, optionally namespaced (`party1.`).
pub fn entity_tags(person: &Person, prefix: &str) -> BTreeMap<String, String> {
    let tags = person.tags();
    if prefix.is_empty() {
        return tags;
    }
    tags.into_iter()
        .map(|(k, v)| (format!("{prefix}{k}"), v))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_legal_tags() {
        // Golden: ce persons.Person(kind="legal", capital=100000).tags()
        let person = Person {
            kind: "legal".into(),
            legal_form: "ذات مسؤولية محدودة".into(),
            legal_name: "شركة الأمل".into(),
            legal_address: "الجزائر العاصمة".into(),
            rc_number: "16/00-1234567".into(),
            rc_date: "2020-01-15".into(),
            nif: "001234567890123".into(),
            capital: 100000.0,
            nae: "تجارة".into(),
            ..Default::default()
        };
        let tags = person.tags();
        assert_eq!(tags["رأس_المال"], "مائة ألف دينار جزائري (100,000 دج)");
        assert_eq!(tags["رأس_المال_رقم"], "100,000.00");
        assert_eq!(tags["التسمية"], "شركة الأمل");
        assert_eq!(tags["المدة"], "");
        assert_eq!(person.paragraph(None).contains("شركة الأمل"), true);
    }

    #[test]
    fn natural_tags_and_paragraph() {
        let person = Person {
            first_name: "أحمد".into(),
            last_name: "بن يوسف".into(),
            father_name: "محمد".into(),
            mother_name: "فاطمة".into(),
            birth_date: "1990-05-12".into(),
            birth_place: "وهران".into(),
            id_number: "123456789".into(),
            job: "مهندس".into(),
            nationality: "جزائرية".into(),
            address: "حي الأمير عبد القادر".into(),
            ..Default::default()
        };
        let tags = person.tags();
        assert_eq!(tags["تشريف"], "السيد");
        assert_eq!(tags["اللقب"], "بن يوسف");
        assert_eq!(tags["الوطني_حامل"], "الحامل لبطاقة التعريف الوطنية");
        assert_eq!(tags["الهوية_مفصلة"], "بطاقة التعريف الوطنية رقم 123456789");
        assert_eq!(tags["جنسية_كاملة"], "الجنسية جزائرية");
        let para = person.paragraph(None);
        assert!(para.starts_with("السيد السيد أحمد بن يوسف"));
        assert!(para.contains("وهران"));
        assert!(!para.contains('['));

        let empty_name = Person::default();
        assert_eq!(empty_name.tags()["تشريف"], "");
        assert_eq!(empty_name.full_name(), "");
    }

    #[test]
    fn money_format() {
        assert_eq!(format_money_2dp(100000.0), "100,000.00");
        assert_eq!(format_money_2dp(1234.5), "1,234.50");
        assert_eq!(format_money_2dp(0.0), "0.00");
        assert_eq!(format_money_2dp(999.999), "1,000.00");
    }
}
