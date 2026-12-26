//! Vault naming rules — pure helpers of `export.py`.
//!
//! Security model (kept from the reference): produced documents live in
//! an application vault outside any served path; the on-disk name is an
//! opaque UUID, and the human name exists only in the database. These
//! helpers enforce both sides without touching the filesystem.

/// A stored vault file's identity (reference `StoredFile`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredFile {
    pub uuid: String,
    pub rel_path: String,
    pub bytes: usize,
    pub sha256: String,
}

fn is_name_char(ch: char) -> bool {
    // Python regex class [\w\u0600-\u06FF-]: word chars, Arabic block, hyphen.
    ch == '_' || ch == '-' || ('\u{0600}'..='\u{06FF}').contains(&ch) || ch.is_alphanumeric()
}

/// Human-facing name kept *in the database only* (never a disk path):
/// invalid runs collapse to `_`, trimmed, capped at 60 chars.
pub fn safe_human_name(acte_label: &str, doc_type: &str, num: i64, year: i64) -> String {
    let mut cleaned = String::new();
    let mut last_was_sep = false;
    for ch in acte_label.chars() {
        if is_name_char(ch) {
            cleaned.push(ch);
            last_was_sep = false;
        } else if !last_was_sep {
            cleaned.push('_');
            last_was_sep = true;
        }
    }
    let trimmed = cleaned.trim_matches('_');
    let capped: String = trimmed.chars().take(60).collect();
    format!("{capped}_{doc_type}_{num}_{year}.docx")
}

/// File name component without its final extension (pathlib `stem`).
pub fn path_stem(rel_path: &str) -> &str {
    let base = rel_path.rsplit('/').next().unwrap_or(rel_path);
    match base.rfind('.') {
        Some(idx) if idx > 0 => &base[..idx],
        _ => base,
    }
}

/// Guard used by tests: no party names/ids in the stored path — the
/// stem must be exactly 32 lowercase hex characters (a UUID hex).
pub fn generated_name_is_opaque(rel_path: &str) -> bool {
    let stem = path_stem(rel_path);
    stem.len() == 32
        && stem
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// Plain paragraphs of a rendered document (reference `docx_text`):
/// joined `w:t` text per `w:p`, whitespace-stripped. Operates on the
/// extracted `word/document.xml` text; the ZIP walk stays with the
/// storage/document layer.
pub fn paragraph_texts(document_xml: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cursor = 0usize;
    while let Some(p_rel) = document_xml[cursor..].find("<w:p") {
        let p_start = cursor + p_rel;
        let Some(p_end_rel) = document_xml[p_start..].find("</w:p>") else {
            break;
        };
        let p_end = p_start + p_end_rel + "</w:p>".len();
        let paragraph = &document_xml[p_start..p_end];
        let mut text = String::new();
        let mut pc = 0usize;
        while pc < paragraph.len() {
            let Some(t_rel) = paragraph[pc..].find("<w:t") else {
                break;
            };
            let t_start = pc + t_rel;
            let Some(gt_rel) = paragraph[t_start..].find('>') else {
                break;
            };
            let inner = t_start + gt_rel + 1;
            let Some(close_rel) = paragraph[inner..].find("</w:t>") else {
                break;
            };
            text.push_str(&xml_unescape(&paragraph[inner..inner + close_rel]));
            pc = inner + close_rel + "</w:t>".len();
        }
        out.push(text.trim().to_string());
        cursor = p_end;
    }
    out
}

fn xml_unescape(text: &str) -> String {
    // Same order as the reference extractors: &amp; first.
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Golden: ce.export.safe_human_name on these exact inputs.
    #[test]
    fn golden_human_names() {
        assert_eq!(
            safe_human_name("بيع عقار", "acte", 980, 2026),
            "بيع_عقار_acte_980_2026.docx"
        );
        assert_eq!(
            safe_human_name("شركة الأمل/فرع: الجزائر", "copie", 12, 2025),
            "شركة_الأمل_فرع_الجزائر_copie_12_2025.docx"
        );
        assert_eq!(
            safe_human_name("  عقد   بيع  ", "acte", 1, 2026),
            "عقد_بيع_acte_1_2026.docx"
        );
        assert_eq!(
            safe_human_name(&"أ".repeat(80), "extrait", 9999, 2024),
            format!("{}_extrait_9999_2024.docx", "أ".repeat(60))
        );
        assert_eq!(
            safe_human_name("Société Civile (SCPI)", "acte", 5, 2026),
            "Société_Civile_SCPI_acte_5_2026.docx"
        );
        assert_eq!(safe_human_name("", "acte", 1, 2026), "_acte_1_2026.docx");
    }

    #[test]
    fn golden_opaque_names() {
        assert!(generated_name_is_opaque(
            "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4.docx"
        ));
        assert!(generated_name_is_opaque(
            "subdir/0123456789abcdef0123456789abcdef"
        ));
        assert!(!generated_name_is_opaque("report.pdf"));
        assert!(!generated_name_is_opaque(&"x".repeat(32)));
        assert!(!generated_name_is_opaque(
            "A1B2C3D4E5F6A1B2C3D4E5F6A1B2C3D4"
        ));
        assert_eq!(path_stem("a/b/c.doc.docx"), "c.doc");
        assert_eq!(path_stem("plain"), "plain");
    }

    #[test]
    fn paragraphs_extracted() {
        let xml = "<w:document><w:body><w:p><w:r><w:t>أول &amp; سطر</w:t></w:r><w:r><w:t> تابع</w:t></w:r></w:p><w:p><w:r><w:t xml:space=\"preserve\">  ثانٍ  </w:t></w:r></w:p></w:body></w:document>";
        assert_eq!(paragraph_texts(xml), vec!["أول & سطر تابع", "ثانٍ"]);
        assert!(paragraph_texts("").is_empty());
    }
}
