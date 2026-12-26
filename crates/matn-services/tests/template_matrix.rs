//! Official-template matrix (P2): every one of the 17 bundled official
//! templates must (a) be a sound OOXML package, (b) use only known
//! export tokens, (c) render cleanly with a complete synthetic
//! context (no surviving `${…}` tokens), (d) preserve its static
//! Arabic/French text, and (e) take dynamic ordinal pagination where
//! its recipe calls for it.

use matn_services::docx_engine::{
    render, rendered_paragraphs, rendered_text_tokens, template_token_stream, template_tokens,
    ClauseText,
};
use matn_services::docx_pagination::{apply_dynamic_pagination, DEFAULT_MAX_ORDINAL_PAGES};
use matn_services::export_tokens::known_export_token;
use matn_services::office_templates::package_problems;
use matn_templates::{bundled_template_bytes, recipes::get_recipe, OFFICIAL_KEYS};
use matn_tokens::MergeContext;
use std::collections::{BTreeMap, BTreeSet};

const SENTINEL: &str = "أحمد بن يوسف";

fn block_names(stream: &[String]) -> Vec<String> {
    let mut opens = BTreeSet::new();
    let mut closes = BTreeSet::new();
    for tok in stream {
        if let Some(inner) = tok.strip_prefix("${").and_then(|s| s.strip_suffix('}')) {
            if let Some(name) = inner.strip_prefix('/') {
                closes.insert(name.to_string());
            } else if !inner.contains(':') && !inner.contains('|') && !inner.contains(' ') {
                opens.insert(inner.to_string());
            }
        }
    }
    opens.intersection(&closes).cloned().collect()
}

fn build_context(names: &[String], blocks: &[String]) -> MergeContext {
    let mut values = BTreeMap::new();
    for name in names {
        values.insert(name.clone(), SENTINEL.to_string());
    }
    let mut ctx = MergeContext::new(values.clone(), values, BTreeMap::new(), &[]);
    let item: BTreeMap<String, String> = names
        .iter()
        .map(|n| (n.clone(), SENTINEL.to_string()))
        .collect();
    for block in blocks {
        ctx.lists.insert(block.clone(), vec![item.clone()]);
    }
    ctx
}

fn joined_text(docx: &[u8]) -> String {
    match rendered_paragraphs(docx) {
        Ok(paras) => paras
            .iter()
            .map(|p| p.text.as_str())
            .collect::<Vec<_>>()
            .join("\n"),
        Err(e) => format!("<paragraph extraction failed: {e}>"),
    }
}

/// First static (token-free) paragraph fragment of the original, used
/// to prove untouched template text survives rendering.
fn static_fragment(docx: &[u8]) -> Option<String> {
    let paras = rendered_paragraphs(docx).ok()?;
    for p in paras {
        let text = p.text.trim();
        if text.chars().count() >= 20 && !text.contains('$') {
            return Some(text.chars().take(40).collect());
        }
    }
    None
}

fn check(failures: &mut Vec<String>, key: &str, cond: bool, what: String) {
    if !cond {
        failures.push(format!("[{key}] {what}"));
    }
}

#[test]
fn official_template_matrix() {
    assert_eq!(OFFICIAL_KEYS.len(), 17);
    let mut failures: Vec<String> = Vec::new();

    for key in OFFICIAL_KEYS {
        let Some(bytes) = bundled_template_bytes(key) else {
            failures.push(format!("[{key}] bundled bytes missing"));
            continue;
        };
        // (a) sound OOXML package as shipped.
        let problems = package_problems(bytes);
        check(
            &mut failures,
            key,
            problems.is_empty(),
            format!("package_problems: {problems:?}"),
        );

        let inventory = match template_tokens(bytes) {
            Ok(inv) => inv,
            Err(e) => {
                failures.push(format!("[{key}] template_tokens failed: {e}"));
                continue;
            }
        };
        check(
            &mut failures,
            key,
            inventory.parts.contains_key("word/document.xml"),
            "word/document.xml part missing".to_string(),
        );
        // (b) only known export tokens. Legacy exception: the bundled
        // recu_compta receipt template still carries ${c}/${tasjil},
        // which the product render context never provided (receipts
        // are built by matn-receipt now) and which Python's
        // KNOWN_EXPORT_TOKENS never listed — that set guards imported
        // office templates (REQ-TPL-02), not bundled ones.
        let legacy: &[&str] = if key == "recu_compta" {
            &["c", "tasjil"]
        } else {
            &[]
        };
        let unknown: Vec<&String> = inventory
            .names
            .iter()
            .filter(|n| !known_export_token(n) && !legacy.contains(&n.as_str()))
            .collect();
        check(
            &mut failures,
            key,
            unknown.is_empty(),
            format!("unknown tokens: {unknown:?}"),
        );

        // (c) full render with a complete synthetic context.
        let stream = template_token_stream(bytes).unwrap_or_default();
        let blocks = block_names(&stream);
        let mut ctx = build_context(&inventory.names, &blocks);
        let clauses = [ClauseText {
            title: SENTINEL.to_string(),
            body: SENTINEL.to_string(),
        }];
        let rendered = match render(bytes, &mut ctx, &clauses, false, &[]) {
            Ok((out, _report)) => out,
            Err(e) => {
                failures.push(format!("[{key}] render failed: {e}"));
                continue;
            }
        };
        let problems = package_problems(&rendered);
        check(
            &mut failures,
            key,
            problems.is_empty(),
            format!("rendered package_problems: {problems:?}"),
        );
        match rendered_text_tokens(&rendered) {
            Ok(toks) => check(
                &mut failures,
                key,
                toks.dollar_tokens.is_empty(),
                format!("unresolved tokens after render: {:?}", toks.dollar_tokens),
            ),
            Err(e) => failures.push(format!("[{key}] rendered_text_tokens failed: {e}")),
        }
        let rendered_text = joined_text(&rendered);
        if !inventory.names.is_empty() {
            check(
                &mut failures,
                key,
                rendered_text.contains(SENTINEL),
                "Arabic sentinel value missing from rendered text".to_string(),
            );
        }
        // (d) static template text (Arabic/French legal prose) survives.
        if let Some(fragment) = static_fragment(bytes) {
            check(
                &mut failures,
                key,
                rendered_text.contains(&fragment),
                format!("static fragment lost: {fragment:?}"),
            );
        }
        let original_text = joined_text(bytes);
        let has_french_mark = original_text
            .chars()
            .any(|c| matches!(c, 'é' | 'è' | 'ê' | 'à' | 'ç' | 'ù' | 'ô' | 'î' | 'ï'));
        if has_french_mark {
            check(
                &mut failures,
                key,
                rendered_text
                    .chars()
                    .any(|c| matches!(c, 'é' | 'è' | 'ê' | 'à' | 'ç' | 'ù' | 'ô' | 'î' | 'ï')),
                "French diacritics lost in render".to_string(),
            );
        }

        // (e) dynamic ordinal pagination where the recipe demands it.
        let recipe = get_recipe(key);
        if recipe.pagination_policy() == "arabic_ordinal_footer" {
            match apply_dynamic_pagination(
                &rendered,
                recipe.pagination_policy(),
                DEFAULT_MAX_ORDINAL_PAGES,
                false,
            ) {
                Ok((paginated, meta)) => {
                    // Product behavior (rendering_service): a footer
                    // without a PAGE field is a documented no-op
                    // (applied == false with a reason); only an applied
                    // pagination must materialize the ordinal footer.
                    if meta.applied {
                        let text = joined_text(&paginated);
                        check(
                            &mut failures,
                            key,
                            text.contains("الصفحة"),
                            "ordinal footer text missing after pagination".to_string(),
                        );
                    } else {
                        check(
                            &mut failures,
                            key,
                            meta.reason.is_some(),
                            "pagination skipped without a reason".to_string(),
                        );
                    }
                    check(
                        &mut failures,
                        key,
                        package_problems(&paginated).is_empty(),
                        "paginated package_problems not empty".to_string(),
                    );
                }
                Err(e) => failures.push(format!("[{key}] pagination failed: {e}")),
            }
        }
    }

    assert!(
        failures.is_empty(),
        "{} matrix failure(s):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Convert every official template through LibreOffice, not just the
/// acte master. CI retains the PDFs and rasterized pages as review
/// artifacts; contributor machines without LibreOffice skip cleanly.
#[test]
fn pdf_smoke_official_template_matrix() {
    let require = std::env::var("MATN_REQUIRE_LIBREOFFICE").as_deref() == Ok("1");
    let output_dir = std::env::var_os("MATN_PDF_SMOKE_DIR").map(std::path::PathBuf::from);
    if let Some(dir) = &output_dir {
        std::fs::create_dir_all(dir).expect("create PDF smoke artifact directory");
    }

    let mut converted = 0usize;
    for key in OFFICIAL_KEYS {
        let bytes = bundled_template_bytes(key).expect("official template listed");
        let inventory = template_tokens(bytes).expect("template token inventory");
        let stream = template_token_stream(bytes).expect("template token stream");
        let blocks = block_names(&stream);
        let mut ctx = build_context(&inventory.names, &blocks);
        let clauses = [ClauseText {
            title: SENTINEL.to_string(),
            body: SENTINEL.to_string(),
        }];
        let (docx, _report) = render(bytes, &mut ctx, &clauses, false, &[])
            .unwrap_or_else(|e| panic!("{key}: DOCX render failed before PDF conversion: {e}"));

        match matn_services::export::to_pdf(&docx) {
            Ok((pdf, renderer)) => {
                assert_eq!(renderer, "libreoffice", "{key}: unexpected PDF renderer");
                assert!(pdf.starts_with(b"%PDF-"), "{key}: output is not a PDF");
                assert!(
                    pdf.windows(b"%%EOF".len()).any(|window| window == b"%%EOF"),
                    "{key}: PDF trailer marker missing"
                );
                assert!(
                    pdf.len() > 1024,
                    "{key}: suspiciously small PDF: {} bytes",
                    pdf.len()
                );
                if let Some(dir) = &output_dir {
                    std::fs::write(dir.join(format!("{key}.pdf")), &pdf)
                        .unwrap_or_else(|e| panic!("{key}: could not retain PDF artifact: {e}"));
                }
                converted += 1;
            }
            Err(e) => {
                assert!(
                    !require,
                    "{key}: LibreOffice required (MATN_REQUIRE_LIBREOFFICE=1) but conversion failed: {e}"
                );
                // A missing local converter is a single environmental
                // skip, not 17 identical failures on a contributor machine.
                return;
            }
        }
    }

    if require {
        assert_eq!(
            converted,
            OFFICIAL_KEYS.len(),
            "CI must convert every official template to PDF"
        );
    }
}
