//! مَتْن CLI smoke tool (Phase 0).
//!
//! ```text
//! matn tafqeet amount 5888.64        -> tafqeet with digits
//! matn tafqeet number 125
//! matn tafqeet date 2026-03-04
//! matn tafqeet area 132.46 [gen]
//! matn page 3 5                      -> الصفحة الثالثة ../..
//! matn tabs                          -> the six Matn workspace tabs
//! matn sample                        -> a rendered contract clause
//! ```

use std::collections::BTreeMap;
use std::process::ExitCode;

use matn_arabic::GrammaticalCase;
use matn_tokens::{scan, MergeContext};

const USAGE: &str = "\
مَتْن — أداة تحقق سريعة (المرحلة 0)
  matn tafqeet amount <value> [nom|gen]
  matn tafqeet number <value> [nom|gen]
  matn tafqeet date   <YYYY-MM-DD|DD/MM/YYYY>
  matn tafqeet year   <date>
  matn tafqeet area   <value> [nom|gen]
  matn page <current> <total>
  matn tabs
  matn sample
";

fn tafqeet(args: &[String]) -> Result<String, String> {
    let kind = args.first().map(|s| s.as_str()).unwrap_or("");
    let value = args.get(1).ok_or_else(|| "قيمة مفقودة".to_string())?;
    let case = match args.get(2).map(|s| s.as_str()) {
        None | Some("nom") => GrammaticalCase::Nom,
        Some("gen") => GrammaticalCase::Gen,
        Some(other) => return Err(format!("حالة إعراب غير مدعومة: {other}")),
    };
    match kind {
        "amount" => Ok(
            matn_arabic::amount_to_words_full(value, "دينار جزائري", true, case)
                .map_err(|e| e.0)?,
        ),
        "number" => {
            let parts = matn_arabic::parse_decimal(value).map_err(|e| e.0)?;
            if !parts.is_integral() {
                return Err("أدخل عددًا صحيحًا".to_string());
            }
            let n = parts.int_part;
            let signed = if parts.negative { -n } else { n };
            let as_i64: i64 = signed
                .try_into()
                .map_err(|_| "العدد يتجاوز الحد المدعوم للتفقيط".to_string())?;
            Ok(matn_arabic::number_to_words(as_i64, case, true).map_err(|e| e.0)?)
        }
        "date" => Ok(
            matn_arabic::date_to_words(value, true, GrammaticalCase::Nom, true).map_err(|e| e.0)?,
        ),
        "year" => Ok(matn_arabic::year_to_words(value, true).map_err(|e| e.0)?),
        "area" => Ok(matn_arabic::area_to_words_full(value, case, true).map_err(|e| e.0)?),
        _ => Err(format!("نوع تفقيط غير مدعوم: {kind}")),
    }
}

fn sample() -> Result<String, String> {
    let variables: BTreeMap<String, String> = [
        ("الثمن", "5888.64"),
        ("التاريخ", "04/03/2026"),
        ("المساحة", "132.46"),
        ("العدد", "125"),
    ]
    .iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let mut ctx = MergeContext::new(BTreeMap::new(), variables, BTreeMap::new(), &[]);

    let template = "# البند الأول — الثمن\n\
        اتفق الطرفان على ثمن قدره [الثمن|amount_letters]،\n\
        حرر بتاريخ [التاريخ|date_letters]، عن عقار مساحته [المساحة|area_letters] (عدد [العدد|number_letters]).";

    let report = scan(template);
    let mut out = String::new();
    let mut cursor = 0usize;
    for token in &report.tokens {
        out.push_str(&template[cursor..token.start]);
        let resolved = ctx.resolve(token, true).map_err(|e| e.0)?;
        out.push_str(&resolved.value);
        cursor = token.end;
    }
    out.push_str(&template[cursor..]);
    if !ctx.missing.is_empty() {
        return Err(format!("متغيرات غير محلولة: {}", ctx.missing.join("، ")));
    }
    Ok(out)
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let result: Result<String, String> = match argv.first().map(|s| s.as_str()) {
        Some("tafqeet") => tafqeet(&argv[1..]),
        Some("page") => (|| -> Result<String, String> {
            let current: i64 = argv
                .get(1)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| "رقم صفحة حالية غير صالح".to_string())?;
            let total: i64 = argv
                .get(2)
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| "إجمالي صفحات غير صالح".to_string())?;
            matn_arabic::format_page_label(current, total).map_err(|e| e.0)
        })(),
        Some("tabs") => {
            let mut out = String::new();
            for tab in matn_workspace::matn_tabs() {
                out.push_str(&format!("{}:\n", tab.label_ar));
                for group in &tab.groups {
                    out.push_str(&format!("  [{}]\n", group.title_ar));
                    for cmd in &group.commands {
                        let origin = if cmd.matn_new { "مَتْن" } else { "engine" };
                        out.push_str(&format!("    {} — {} ({origin})\n", cmd.label_ar, cmd.id));
                    }
                }
            }
            Ok(out)
        }
        Some("sample") => sample(),
        _ => {
            return {
                print!("{USAGE}");
                ExitCode::from(2)
            }
        }
    };

    match result {
        Ok(text) => {
            println!("{text}");
            ExitCode::SUCCESS
        }
        Err(message) => {
            eprintln!("خطأ: {message}");
            ExitCode::FAILURE
        }
    }
}
