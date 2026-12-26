//! Merge-context preparation — `build_context` ported from
//! `rendering_service.py` (office/depot/acte values, Arabic letter
//! expansions, fiscal paragraphs, party paragraphs + entity tags,
//! draft variables, parties list container).
//!
//! The DOCX merge engine itself (`docx_engine.render`, run-aware XML
//! span replacement + container/conditional expansion) and dynamic
//! pagination are the next ports; `render_preview` lands with them.

use crate::approval::resolve_signing;
use crate::numbering::require_depot;
use matn_arabic::numbers::{amount_to_words_full, GrammaticalCase};
use matn_arabic::{format_money_2dp, parse_amount_cents};
use matn_storage::error::{Result, StorageError};
use matn_storage::repos::{actes, depots, drafts, misc, persons as person_rows};
use matn_storage::utcnow;
use matn_tokens::MergeContext;
use matn_validation::RenderReport;
use rusqlite::Connection;
use std::collections::BTreeMap;

fn msg(text: impl Into<String>) -> StorageError {
    StorageError::Message(text.into())
}

/// `date.fromisoformat(value[:10]).strftime("%Y/%m/%d")`, falling back
/// to the raw value when unparsable (reference `_fmt_date`).
pub fn fmt_date(value: &str) -> String {
    let head: String = value.chars().take(10).collect();
    let parts: Vec<&str> = head.split('-').collect();
    if parts.len() == 3
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
    {
        let (y, m, d) = (parts[0], parts[1], parts[2]);
        if m.len() == 2 && d.len() == 2 && y.len() == 4 {
            return format!("{y}/{m}/{d}");
        }
    }
    value.to_string()
}

/// Reference "today": `CE_TODAY` pin (first 10 chars) else local today.
/// Returns ISO `YYYY-MM-DD`.
pub fn today_iso() -> String {
    if let Ok(pinned) = std::env::var("CE_TODAY") {
        let pinned = pinned.trim();
        if pinned.len() >= 10 {
            let head = &pinned[..10];
            if matn_arabic::parse_date(head).is_ok() {
                // Re-emit zero-padded ISO from the parsed date.
                if let Ok(d) = matn_arabic::parse_date(head) {
                    return d.iso();
                }
            }
        }
    }
    utcnow().chars().take(10).collect()
}

fn money_cents(value: f64) -> i128 {
    // Decimal(str(value)) semantics: shortest-repr decimal → exact cents.
    let text = format!("{value}");
    parse_amount_cents(&text).unwrap_or(0)
}

fn money_plain(cents: i128) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    format!("{sign}{}.{:02}", abs / 100, abs % 100)
}

/// `Decimal(value/5)` quantized to 0.01 ROUND_HALF_UP, in cents.
fn khoms_cents(cents: i128) -> i128 {
    // round(cents / 5) half-up (away from zero on .5, matching Decimal).
    let q = (cents.abs() * 2 + 5) / 10;
    if cents < 0 {
        -q
    } else {
        q
    }
}

fn amount_words(cents: i128) -> String {
    amount_to_words_full(
        &money_plain(cents),
        "دينار جزائري",
        true,
        GrammaticalCase::Nom,
    )
    .unwrap_or_default()
}

fn office_values(office: &misc::OfficeRow) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    let put = |values: &mut BTreeMap<String, String>, key: &str, value: &str| {
        values.insert(key.to_string(), value.to_string());
    };
    put(&mut values, "office_name", &office.name_ar);
    put(&mut values, "office_name_fr", &office.name_fr);
    put(&mut values, "office_addr", &office.addr_ar);
    put(&mut values, "office_addr_fr", &office.addr_fr);
    put(&mut values, "office_wilaya", &office.wilaya);
    put(&mut values, "office_baladia", &office.baladia);
    put(&mut values, "office_tasjil", &office.tasjil_office);
    put(&mut values, "office_tel", &office.tel);
    put(&mut values, "office_fax", &office.fax);
    put(&mut values, "office_mail", &office.mail);
    put(&mut values, "notaire_name", &office.name_ar);
    put(
        &mut values,
        "notaire_title",
        &format!("الأستاذ/ {}", office.name_ar),
    );
    put(
        &mut values,
        "notaire_qualite",
        &format!("موثق بـ {}", office.wilaya),
    );
    let tel_fax = format!("{} / {}", office.tel, office.fax)
        .trim_matches(|c| c == ' ' || c == '/')
        .to_string();
    put(&mut values, "office_tel_fax", &tel_fax);
    values
}

fn person_from_row(row: &person_rows::PersonRow) -> matn_persons::Person {
    matn_persons::Person {
        id: row.id,
        kind: row.kind.clone(),
        first_name: row.first_name.clone(),
        last_name: row.last_name.clone(),
        father_name: row.father_name.clone(),
        mother_name: row.mother_name.clone(),
        birth_date: row.birth_date.clone(),
        birth_place: row.birth_place.clone(),
        id_number: row.id_number.clone(),
        id_issued_at: row.id_issued_at.clone(),
        job: row.job.clone(),
        nationality: row.nationality.clone(),
        address: row.address.clone(),
        legal_form: row.legal_form.clone(),
        legal_name: row.legal_name.clone(),
        legal_address: row.legal_address.clone(),
        rc_number: row.rc_number.clone(),
        rc_date: row.rc_date.clone(),
        nif: row.nif.clone(),
        capital: row.capital,
        nae: row.nae.clone(),
        extra: BTreeMap::new(),
    }
}

fn find_person(conn: &Connection, full_name: &str) -> Result<Option<matn_persons::Person>> {
    Ok(person_rows::find_by_full_name(conn, full_name)?.map(|r| person_from_row(&r)))
}

fn party_list(
    conn: &Connection,
    depot: &depots::DepotRow,
) -> Result<Vec<BTreeMap<String, String>>> {
    let mut out = Vec::new();
    for name in [&depot.party1, &depot.party2] {
        if name.is_empty() {
            continue;
        }
        let person = find_person(conn, name)?;
        let mut item = BTreeMap::new();
        item.insert("name".into(), name.clone());
        item.insert(
            "nom".into(),
            person
                .as_ref()
                .map(|p| p.last_name.clone())
                .unwrap_or_default(),
        );
        item.insert(
            "prenom".into(),
            person
                .as_ref()
                .map(|p| p.first_name.clone())
                .unwrap_or_default(),
        );
        item.insert(
            "id_number".into(),
            person
                .as_ref()
                .map(|p| p.id_number.clone())
                .unwrap_or_default(),
        );
        item.insert(
            "paragraph".into(),
            person
                .as_ref()
                .map(|p| p.paragraph(None))
                .unwrap_or_else(|| name.clone()),
        );
        out.push(item);
    }
    Ok(out)
}

fn fiscal_paragraphs(
    conn: &Connection,
    depot: &depots::DepotRow,
    acte: &Option<actes::ActeRow>,
    type_label: &str,
) -> Result<BTreeMap<String, String>> {
    let seller = find_person(conn, &depot.party1)?;
    let buyer = find_person(conn, &depot.party2)?;
    let ref_line = match acte {
        Some(a) => format!(
            "مرجع العقد {} بتاريخ {}",
            a.repertoire,
            fmt_date(&a.act_date)
        ),
        None => format!("إيداع رقم {}/{}", depot.ref_no, depot.year),
    };
    let cents = money_cents(depot.declared_value);
    let mut out = BTreeMap::new();
    out.insert(
        "fiscal_par1".into(),
        format!(
            "عقد {type_label} — القيمة المصرحة {} دج",
            format_money_2dp(cents)
        ),
    );
    out.insert("fiscal_par2".into(), ref_line);
    out.insert(
        "fiscal_par3".into(),
        seller.map(|p| p.paragraph(None)).unwrap_or_default(),
    );
    out.insert(
        "fiscal_par4".into(),
        buyer.map(|p| p.paragraph(None)).unwrap_or_default(),
    );
    out.insert("fiscal_par5".into(), amount_words(cents));
    Ok(out)
}

pub fn build_context(conn: &Connection, depot_id: i64, mode: &str) -> Result<MergeContext> {
    let depot = require_depot(conn, depot_id)?;
    let acte = actes::by_depot(conn, depot_id)?;
    let type_label = type_by_id(conn, depot.type_acte_id)?;
    let signing = resolve_signing(conn, &depot)?;
    let act_date = if !signing.date.is_empty() {
        signing.date.clone()
    } else {
        acte.as_ref()
            .map(|a| a.act_date.clone())
            .unwrap_or_default()
    };
    let office = misc::get_office(conn)?;
    let mut values = office_values(&office);

    let cents = money_cents(depot.declared_value);
    let money = format_money_2dp(cents);
    let words = amount_words(cents);
    let khoms_words = amount_words(khoms_cents(cents));
    let today = today_iso();
    let today_parts: Vec<&str> = today.split('-').collect();
    let (today_fmt, today_year) = if today_parts.len() == 3 {
        (
            format!("{}/{}/{}", today_parts[0], today_parts[1], today_parts[2]),
            today_parts[0].to_string(),
        )
    } else {
        (today.clone(), String::new())
    };

    let base: Vec<(&str, String)> = vec![
        ("type_acte", type_label.clone()),
        ("nom_acte", type_label.clone()),
        ("c_1", depot.party1.clone()),
        ("c_2", depot.party2.clone()),
        ("party_1", depot.party1.clone()),
        ("party_2", depot.party2.clone()),
        (
            "parties",
            format!("بين {} و {}", depot.party1, depot.party2)
                .trim()
                .to_string(),
        ),
        ("act_value", money.clone()),
        ("declared_value", money.clone()),
        ("act_value_letters", words.clone()),
        ("prix_vente", words.clone()),
        ("khoms_value", khoms_words.clone()),
        ("valeur_khoms", khoms_words),
        ("total", money.clone()),
        ("total_chiffre", money.clone()),
        ("numtolettre", words.clone()),
        ("totalLettre", words),
        ("today_date", today_fmt.clone()),
        ("today_iso", today.clone()),
        ("today_year", today_year),
        ("date", today_fmt),
        ("client_name", depot.party1.clone()),
        ("client_n", String::new()),
        ("adresse", office.addr_ar.clone()),
        ("boal_text_ar", String::new()),
        ("boal_text_fr", String::new()),
        ("tasjil_acte", String::new()),
        ("tasjil_date", String::new()),
        ("tasjil_tax", String::new()),
        ("pub_conserv", String::new()),
        ("pub_conserv_wilaya", String::new()),
        ("pub_tax", String::new()),
    ];
    for (k, v) in base {
        values.insert(k.to_string(), v);
    }

    if !act_date.is_empty() {
        let formatted = fmt_date(&act_date);
        values.insert("date_acte".into(), formatted.clone());
        values.insert("act_date".into(), formatted);
        values.insert(
            "date2lettre_acte".into(),
            matn_arabic::day_month_year_with_digits(&act_date).unwrap_or_default(),
        );
        values.insert(
            "date2lettre_acte_only".into(),
            matn_arabic::date_to_words(&act_date, true, GrammaticalCase::Nom, true)
                .unwrap_or_default(),
        );
        values.insert(
            "anne2lettre_acte".into(),
            matn_arabic::year_to_words(&act_date, true).unwrap_or_default(),
        );
        values.insert(
            "jourmois2lettre_acte".into(),
            format!(
                "{} ({})",
                matn_arabic::day_month_to_words(&act_date).unwrap_or_default(),
                fmt_date(&act_date)
            ),
        );
    } else if mode == "working" {
        values.insert("date_acte".into(), "[تاريخ الإمضاء]".into());
        values.insert("act_date".into(), "[تاريخ الإمضاء]".into());
        values.insert("date2lettre_acte".into(), "[تاريخ الإمضاء]".into());
        values.insert("date2lettre_acte_only".into(), "[تاريخ الإمضاء]".into());
        values.insert("anne2lettre_acte".into(), "[السنة عند الإمضاء]".into());
        values.insert(
            "jourmois2lettre_acte".into(),
            "[اليوم والشهر عند الإمضاء]".into(),
        );
    } else {
        for key in [
            "date_acte",
            "act_date",
            "date2lettre_acte",
            "date2lettre_acte_only",
            "anne2lettre_acte",
            "jourmois2lettre_acte",
        ] {
            values.insert(key.into(), String::new());
        }
    }

    match &acte {
        Some(a) => {
            values.insert("num_acte".into(), a.repertoire.clone());
            values.insert("n_anne".into(), a.num.to_string());
            values.insert("n_anne_year".into(), a.repertoire.clone());
            values.insert("repertoire".into(), format!("{}/{}", a.year, a.num));
            values.insert("repertoire_ar".into(), a.repertoire.clone());
            values.insert("repertoire_paren".into(), format!("({}/{})", a.year, a.num));
            values.insert("pages_acte".into(), a.pages.to_string());
            let pages_words = matn_arabic::number_to_words(a.pages, GrammaticalCase::Nom, false)
                .unwrap_or_default();
            values.insert(
                "pages2lettre_acte".into(),
                format!("{pages_words} ({})", a.pages),
            );
            for (k, v) in fiscal_paragraphs(conn, &depot, &acte, &type_label)? {
                values.insert(k, v);
            }
            let registrations = actes::integrations_for_acte(conn, a.id, Some("registration"))?;
            if let Some(reg) = registrations.last() {
                values.insert(
                    "tasjil_acte".into(),
                    format!("مسجل بـ{} تحت رقم {}", reg.office_name, reg.ref_no),
                );
                values.insert("tasjil_date".into(), fmt_date(&reg.ref_date));
                values.insert("tasjil_tax".into(), format_money_2dp(money_cents(reg.tax)));
            }
            let publications = actes::integrations_for_acte(conn, a.id, Some("publication"))?;
            if let Some(pub_row) = publications.last() {
                values.insert("pub_conserv".into(), pub_row.office_name.clone());
                values.insert("pub_conserv_wilaya".into(), pub_row.office_name.clone());
                values.insert("pub_tax".into(), format_money_2dp(money_cents(pub_row.tax)));
            }
        }
        None => {
            if mode == "working" {
                values.insert("num_acte".into(), "[يُخصَّص عند الفهرسة]".into());
                values.insert("n_anne".into(), "[قيد الفهرسة]".into());
                values.insert(
                    "n_anne_year".into(),
                    format!("[ملف رقم {}/{}]", depot.ref_no, depot.year),
                );
                values.insert("repertoire".into(), "[غير مفهرس بعد]".into());
                values.insert("repertoire_ar".into(), "[غير مفهرس بعد]".into());
                values.insert("repertoire_paren".into(), "(غير مفهرس بعد)".into());
                values.insert("pages_acte".into(), "—".into());
                values.insert("pages2lettre_acte".into(), "—".into());
            } else {
                for key in [
                    "num_acte",
                    "n_anne",
                    "n_anne_year",
                    "repertoire",
                    "repertoire_ar",
                    "repertoire_paren",
                    "pages_acte",
                    "pages2lettre_acte",
                ] {
                    values.insert(key.into(), String::new());
                }
            }
            for (k, v) in fiscal_paragraphs(conn, &depot, &acte, &type_label)? {
                values.insert(k, v);
            }
        }
    }

    let mut entity_tags: BTreeMap<String, String> = BTreeMap::new();
    for (index, name) in [&depot.party1, &depot.party2].iter().enumerate() {
        if let Some(person) = find_person(conn, name)? {
            entity_tags.extend(matn_persons::entity_tags(
                &person,
                &format!("party{}.", index + 1),
            ));
        }
    }

    let mut lists = BTreeMap::new();
    lists.insert("parties".to_string(), party_list(conn, &depot)?);

    let variables = if drafts::by_depot(conn, depot_id)?.is_some() {
        crate::draft::variable_values(conn, depot_id)?
    } else {
        BTreeMap::new()
    };

    const ALIASES: [(&str, &str); 8] = [
        ("today_date", "تاريخ_اليوم"),
        ("num_acte", "رقم_العقد"),
        ("type_acte", "نوع_العقد"),
        ("office_name", "اسم_المكتب"),
        ("office_addr", "عنوان_المكتب"),
        ("c_1", "الطرف_الأول"),
        ("c_2", "الطرف_الثاني"),
        ("act_value", "قيمة_العقد"),
    ];
    Ok(MergeContext::new(values, variables, entity_tags, &ALIASES).with_lists(lists))
}

pub(crate) fn type_by_id(conn: &Connection, type_acte_id: i64) -> Result<String> {
    if type_acte_id == 0 {
        return Ok(String::new());
    }
    let label: Option<String> = conn
        .query_row(
            "SELECT label_ar FROM type_acte WHERE id = ?1",
            rusqlite::params![type_acte_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .ok()
        .flatten();
    Ok(label.unwrap_or_default())
}

/// Effective template bytes: office-custom templates land with the
/// office-template service port; until then the pinned bundled default
/// is the effective template (reference `template_bytes`).
use matn_storage::vault::Vault;

/// The template the engine renders with: the office customization when
/// active and intact, else the bundled official default.
pub fn template_bytes(conn: &Connection, vault: &Vault, key: &str) -> Result<Vec<u8>> {
    crate::office_templates::effective_template_bytes(conn, vault, key)
}

/// Extract the VAL-01 rendered scan of a produced DOCX (mirror of the
/// extraction `validation.validate_render` performs on the payload):
/// leftover dollar/bracket tokens, visible paragraph texts, and static
/// legacy page labels.
pub fn rendered_scan(payload: &[u8]) -> Result<matn_validation::RenderedScan> {
    let toks = crate::docx_engine::rendered_text_tokens(payload)?;
    let paras = crate::docx_engine::rendered_paragraphs(payload)?;
    let statics = crate::docx_pagination::detect_static_page_labels(payload)?;
    Ok(matn_validation::RenderedScan {
        dollar_tokens: toks.dollar_tokens,
        bracket_vars: toks.bracket_vars,
        paragraph_texts: paras.into_iter().map(|p| p.text).collect(),
        static_page_labels: statics.into_iter().map(|h| h.text).collect(),
    })
}

/// Render a preview document with recipe-driven dynamic pagination
/// (reference `render_preview`).
pub fn render_preview(
    conn: &Connection,
    vault: &Vault,
    depot_id: i64,
    template_key: &str,
    mode: &str,
    apply_pagination: Option<bool>,
) -> Result<(Vec<u8>, RenderReport)> {
    let recipe = matn_templates::recipes::get_recipe(template_key);
    let mut context = build_context(conn, depot_id, mode)?;
    let clauses: Vec<crate::docx_engine::ClauseText> = if recipe.include_clauses() {
        clauses_for(conn, depot_id)?
            .iter()
            .map(crate::docx_engine::ClauseText::from)
            .collect()
    } else {
        Vec::new()
    };
    let (payload, report) = crate::docx_engine::render(
        &template_bytes(conn, vault, template_key)?,
        &mut context,
        &clauses,
        false,
        &[],
    )?;
    let should_paginate =
        apply_pagination.unwrap_or_else(|| recipe.pagination_policy() == "arabic_ordinal_footer");
    let payload = if should_paginate {
        crate::docx_pagination::apply_dynamic_pagination(
            &payload,
            recipe.pagination_policy(),
            crate::docx_pagination::DEFAULT_MAX_ORDINAL_PAGES,
            false,
        )?
        .0
    } else {
        payload
    };
    Ok((payload, report))
}

/// Clauses of the current draft with variables expanded and exclusions
/// applied (reference `_clauses_for`).
pub fn clauses_for(conn: &Connection, depot_id: i64) -> Result<Vec<matn_authoring::ClauseOut>> {
    let markdown = drafts::by_depot(conn, depot_id)?
        .map(|d| d.markdown)
        .unwrap_or_default();
    let values = crate::draft::variable_values(conn, depot_id)?;
    let excluded: Vec<usize> = crate::draft::exclusions(conn, depot_id)?
        .into_iter()
        .filter_map(|p| usize::try_from(p).ok())
        .collect();
    Ok(matn_authoring::to_clauses(&markdown, &values, &excluded))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::depot::{create_depot, CreateDepotOptions};
    use matn_storage::open_memory;
    use matn_storage::repos::persons as person_rows;

    fn seed_person(conn: &Connection) {
        person_rows::create(
            conn,
            &person_rows::PersonRow {
                id: 0,
                kind: "natural".into(),
                first_name: "أحمد".into(),
                last_name: "بن يوسف".into(),
                father_name: "يوسف".into(),
                mother_name: String::new(),
                birth_date: "1990-05-17".into(),
                birth_place: "وهران".into(),
                id_number: "123456".into(),
                id_issued_at: String::new(),
                job: "موظف".into(),
                nationality: "جزائرية".into(),
                address: "حي 100 مسكن".into(),
                legal_form: String::new(),
                legal_name: String::new(),
                legal_address: String::new(),
                rc_number: String::new(),
                rc_date: String::new(),
                nif: String::new(),
                capital: 0.0,
                nae: String::new(),
                created_at: "2026-03-01T00:00:00Z".into(),
            },
        )
        .unwrap();
    }

    #[test]
    fn context_official_unindexed() {
        let conn = open_memory().unwrap();
        seed_person(&conn);
        let depot_id = create_depot(
            &conn,
            &Vault::plain(std::env::temp_dir().join("matn-rendering-test-vault")).unwrap(),
            "أحمد بن يوسف",
            "محمد الأمين",
            "بيع عقار",
            &CreateDepotOptions {
                declared_value: 5888.64,
                received_at: Some("2026-03-01".into()),
                ..Default::default()
            },
        )
        .unwrap();
        // Signing date supplies act_date context.
        depots::replace_signing_dates(
            &conn,
            depot_id,
            &[depots::SigningDateInput {
                seq: None,
                signed_at: "2026-03-04".into(),
                party_label: String::new(),
                note: String::new(),
                is_designated: true,
            }],
        )
        .unwrap();
        conn.execute(
            "UPDATE depot SET signing_date_rule = 'designated' WHERE id = ?1",
            rusqlite::params![depot_id],
        )
        .unwrap();

        let ctx = build_context(&conn, depot_id, "official").unwrap();
        let v = &ctx.values;
        assert_eq!(v["type_acte"], "بيع عقار");
        assert_eq!(v["c_1"], "أحمد بن يوسف");
        assert_eq!(v["parties"], "بين أحمد بن يوسف و محمد الأمين");
        assert_eq!(v["act_value"], "5,888.64");
        assert!(
            v["act_value_letters"].contains("دينار جزائري"),
            "{}",
            v["act_value_letters"]
        );
        assert!(
            v["act_value_letters"].contains("(5,888.64 دج)"),
            "{}",
            v["act_value_letters"]
        );
        assert_eq!(v["date_acte"], "2026/03/04");
        assert!(
            v["date2lettre_acte"].contains("2026-03-04"),
            "{}",
            v["date2lettre_acte"]
        );
        assert_eq!(
            v["num_acte"], "",
            "official unindexed leaves numbering empty"
        );
        assert_eq!(v["fiscal_par2"], "إيداع رقم 1/2026");
        assert!(
            v["fiscal_par3"].contains("أحمد"),
            "party paragraph: {}",
            v["fiscal_par3"]
        );
        assert_eq!(v["fiscal_par4"], "", "unknown buyer has no paragraph");
        assert!(
            ctx.entity_tags.contains_key("party1.الاسم"),
            "tags: {:?}",
            ctx.entity_tags.keys().collect::<Vec<_>>()
        );
        let parties = &ctx.lists["parties"];
        assert_eq!(parties.len(), 2);
        assert_eq!(parties[0]["nom"], "بن يوسف");
        assert_eq!(parties[1]["paragraph"], "محمد الأمين");

        // Working mode: placeholders instead of blanks.
        let ctx_w = build_context(&conn, depot_id, "working").unwrap();
        assert_eq!(ctx_w.values["num_acte"], "[يُخصَّص عند الفهرسة]");
        assert_eq!(ctx_w.values["n_anne_year"], "[ملف رقم 1/2026]");
        assert_eq!(ctx_w.values["pages_acte"], "—");
    }

    #[test]
    fn context_working_no_signing_date() {
        let conn = open_memory().unwrap();
        let depot_id = create_depot(
            &conn,
            &Vault::plain(std::env::temp_dir().join("matn-rendering-test-vault")).unwrap(),
            "أ",
            "ب",
            "بيع",
            &CreateDepotOptions {
                declared_value: 100.0,
                received_at: Some("2026-01-02".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let ctx = build_context(&conn, depot_id, "working").unwrap();
        assert_eq!(ctx.values["date_acte"], "[تاريخ الإمضاء]");
        assert_eq!(ctx.values["anne2lettre_acte"], "[السنة عند الإمضاء]");
        let ctx = build_context(&conn, depot_id, "official").unwrap();
        assert_eq!(ctx.values["date_acte"], "");
    }

    #[test]
    fn fmt_and_money_helpers() {
        assert_eq!(fmt_date("2026-03-04"), "2026/03/04");
        assert_eq!(fmt_date("2026-03-04T10:00:00Z"), "2026/03/04");
        assert_eq!(fmt_date(""), "");
        assert_eq!(fmt_date("04/03/2026"), "04/03/2026");
        assert_eq!(money_plain(588864), "5888.64");
        assert_eq!(format_money_2dp(588864), "5,888.64");
        assert_eq!(khoms_cents(588864), 117773); // 5888.64/5 = 1177.728 → 1177.73
        assert_eq!(money_cents(500000.0), 50000000);
    }
}
