//! The official template library — port of `library.py`.
//!
//! Matn has one official template library: the 17 official DOCX templates
//! in `assets/templates/matn/` are the production source, stored byte for
//! byte and described by `assets/templates/manifest_matn.json`. Nothing
//! generates or rewrites them. Of the 26 registered document types, 17
//! have an official DOCX, 1 declares a path the reference returns 404
//! for, and 8 never received a file — the registry keeps their true
//! status instead of inventing templates.
//!
//! Filesystem scanning (which DOCX files exist where) belongs to the
//! storage/app layer; the verification logic here is pure.

pub mod recipes;

pub use recipes::{get_recipe, list_recipes, DocumentRecipe, RecipeSelection, DOCUMENT_RECIPES};

use std::collections::BTreeMap;

pub const GROUP_MAIN: &str = "الوثائق الرئيسية";
pub const GROUP_ADDITIONAL: &str = "الوثائق الإضافية";
pub const GROUP_OTHERS: &str = "باقي المستندات والوصولات";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocType {
    pub key: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub reference_path: Option<&'static str>,
    pub doc_type: &'static str,
    pub note: &'static str,
}

impl DocType {
    pub const fn new(
        key: &'static str,
        label: &'static str,
        group: &'static str,
        reference_path: Option<&'static str>,
        doc_type: &'static str,
    ) -> Self {
        Self {
            key,
            label,
            group,
            reference_path,
            doc_type,
            note: "",
        }
    }
    pub const fn with_note(
        key: &'static str,
        label: &'static str,
        group: &'static str,
        reference_path: Option<&'static str>,
        doc_type: &'static str,
        note: &'static str,
    ) -> Self {
        Self {
            key,
            label,
            group,
            reference_path,
            doc_type,
            note,
        }
    }
    /// Has a downloadable official file?
    pub fn downloadable(&self) -> bool {
        self.reference_path.is_some()
    }
}

const fn m(
    label: &'static str,
    key: &'static str,
    path: &'static str,
    doc_type: &'static str,
) -> DocType {
    DocType::new(key, label, GROUP_MAIN, Some(path), doc_type)
}
const fn a(
    label: &'static str,
    key: &'static str,
    path: Option<&'static str>,
    doc_type: &'static str,
) -> DocType {
    DocType::new(key, label, GROUP_ADDITIONAL, path, doc_type)
}
const fn o(
    label: &'static str,
    key: &'static str,
    path: Option<&'static str>,
    doc_type: &'static str,
) -> DocType {
    DocType::new(key, label, GROUP_OTHERS, path, doc_type)
}
const fn no_file(label: &'static str, key: &'static str, doc_type: &'static str) -> DocType {
    DocType::with_note(
        key,
        label,
        GROUP_OTHERS,
        None,
        doc_type,
        "بلا قالب رسمي متوفر",
    )
}
const fn no_file_a(label: &'static str, key: &'static str, doc_type: &'static str) -> DocType {
    DocType::with_note(
        key,
        label,
        GROUP_ADDITIONAL,
        None,
        doc_type,
        "بلا قالب رسمي متوفر",
    )
}

pub const DOC_TYPES: [DocType; 26] = [
    // ---- main (7)
    m(
        "أصل العقد",
        "acte",
        "outputpdf/act_templates/acte.docx",
        "acte",
    ),
    DocType::with_note(
        "reference",
        "ملف العقد المرجعي",
        GROUP_MAIN,
        Some("outputpdf/rendering/reference.docx"),
        "reference",
        "المسار المعلن في المرجع يعيد 404 — موضع غامض في الدراسة (E25)",
    ),
    m(
        "نسخة العقد",
        "copie_acte",
        "outputpdf/act_templates/copieActe.docx",
        "copie",
    ),
    m(
        "المستخرج",
        "extrait",
        "outputpdf/act_templates/extrait.docx",
        "extrait",
    ),
    m(
        "شهادة البيع",
        "attistation",
        "outputpdf/act_templates/attistation.docx",
        "attestation_vente",
    ),
    m(
        "إجراء الشهر",
        "publication",
        "outputpdf/act_templates/publication.docx",
        "publication",
    ),
    m(
        "الوضعية الجبائية",
        "fiscale",
        "outputpdf/act_templates/fiscale.docx",
        "fiscale",
    ),
    // ---- additional (5)
    a(
        "قيد الرهن",
        "hypoth",
        Some("outputpdf/act_templates/hypoth.docx"),
        "hypotheque",
    ),
    a(
        "BOAL",
        "boal",
        Some("outputpdf/act_templates/BOAL.docx"),
        "boal",
    ),
    no_file_a("محضر إجتماع", "proces_verbal", "proces_verbal"),
    no_file_a("إخطار بالزواج", "avis_mariage", "avis"),
    a(
        "الصيغة التنفيذية",
        "proce_verbal",
        Some("outputpdf/act_templates/proce_verbal.docx"),
        "executoire",
    ),
    // ---- others (14)
    o(
        "مستخرج الهبات",
        "extrait_donation",
        Some("outputpdf/act_templates/extrait_donation.docx"),
        "extrait_donation",
    ),
    o(
        "مستخرج الإيجارات",
        "extrait_location",
        Some("outputpdf/act_templates/extrait_location.docx"),
        "extrait_location",
    ),
    no_file("شهادة الشراء", "certificat_achat", "certificat_achat"),
    no_file("وصل إستلام العقد", "recu_acte", "recu_acte"),
    o(
        "وصل إستلام الوديعة",
        "recu_depot",
        Some("outputpdf/act_templates/recu_depot.docx"),
        "recu_depot",
    ),
    o(
        "وصل حساب العقد",
        "recu_compta",
        Some("outputpdf/act_templates/recu_compta.docx"),
        "recu_compta",
    ),
    o(
        "طلب PR4BIS",
        "br4bis",
        Some("outputpdf/act_templates/br4bis.docx"),
        "br4bis",
    ),
    no_file("جدول الإرسال", "bordereau", "bordereau"),
    no_file("صك زبائن", "cheque_client", "cheque_client"),
    no_file("صك مكتب", "cheque_office", "cheque_office"),
    o(
        "بطاقة الدفع بالعربية (حساب الزبائن/المكتب)",
        "fiche_versement_ar",
        Some("outputpdf/act_templates/fiche_versement_ar.docx"),
        "fiche_versement_ar",
    ),
    o(
        "بطاقة الدفع بالفرنسية (Fiche de Versement)",
        "fiche_versement",
        Some("outputpdf/act_templates/fiche_versement.docx"),
        "fiche_versement",
    ),
    o(
        "قسيمة الإيداع (BULLETIN DE VERSEMENT)",
        "bulletin_versement",
        Some("outputpdf/act_templates/BULLETIN_VERSEMENT.docx"),
        "bulletin_versement",
    ),
    no_file("الإحصائيات الفصلية", "statistiques", "statistiques"),
];

pub fn doc_type_by_key(key: &str) -> Option<&'static DocType> {
    DOC_TYPES.iter().find(|d| d.key == key)
}

/// Document types that have an official DOCX (17).
pub const OFFICIAL_KEYS: [&str; 17] = [
    "acte",
    "copie_acte",
    "extrait",
    "attistation",
    "publication",
    "fiscale",
    "hypoth",
    "boal",
    "proce_verbal",
    "extrait_donation",
    "extrait_location",
    "recu_depot",
    "recu_compta",
    "br4bis",
    "fiche_versement_ar",
    "fiche_versement",
    "bulletin_versement",
];

/// Bundled official template bytes (assets/templates/matn/{key}.docx),
/// embedded at compile time. `None` for non-official keys.
pub fn bundled_template_bytes(key: &str) -> Option<&'static [u8]> {
    Some(match key {
        "acte" => include_bytes!("../assets/templates/matn/acte.docx").as_slice(),
        "copie_acte" => include_bytes!("../assets/templates/matn/copie_acte.docx").as_slice(),
        "extrait" => include_bytes!("../assets/templates/matn/extrait.docx").as_slice(),
        "attistation" => include_bytes!("../assets/templates/matn/attistation.docx").as_slice(),
        "publication" => include_bytes!("../assets/templates/matn/publication.docx").as_slice(),
        "fiscale" => include_bytes!("../assets/templates/matn/fiscale.docx").as_slice(),
        "hypoth" => include_bytes!("../assets/templates/matn/hypoth.docx").as_slice(),
        "boal" => include_bytes!("../assets/templates/matn/boal.docx").as_slice(),
        "proce_verbal" => include_bytes!("../assets/templates/matn/proce_verbal.docx").as_slice(),
        "extrait_donation" => {
            include_bytes!("../assets/templates/matn/extrait_donation.docx").as_slice()
        }
        "extrait_location" => {
            include_bytes!("../assets/templates/matn/extrait_location.docx").as_slice()
        }
        "recu_depot" => include_bytes!("../assets/templates/matn/recu_depot.docx").as_slice(),
        "recu_compta" => include_bytes!("../assets/templates/matn/recu_compta.docx").as_slice(),
        "br4bis" => include_bytes!("../assets/templates/matn/br4bis.docx").as_slice(),
        "fiche_versement_ar" => {
            include_bytes!("../assets/templates/matn/fiche_versement_ar.docx").as_slice()
        }
        "fiche_versement" => {
            include_bytes!("../assets/templates/matn/fiche_versement.docx").as_slice()
        }
        "bulletin_versement" => {
            include_bytes!("../assets/templates/matn/bulletin_versement.docx").as_slice()
        }
        _ => return None,
    })
}

/// Figure stated in the reference study (section-headings count).
pub const STUDY_CLAIMED_COUNT: usize = 28;

pub const MANIFEST_NAME: &str = "manifest_matn.json";

// ---------------------------------------------------------------------------
// Manifest verification (pure core of check_library / verified_original)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManifestRow {
    pub key: String,
    pub file: String,
    pub sha256: String,
    pub bytes: Option<usize>,
    pub original_sha256: String,
    pub transformations: Vec<String>,
}

impl ManifestRow {
    pub fn has_documented_transformations(&self) -> bool {
        !self.transformations.is_empty()
    }
}

/// Why an official file must be refused, or "" when it is accepted.
pub fn file_problem(key: &str, row: Option<&ManifestRow>, data: Option<&[u8]>) -> &'static str {
    let Some(row) = row else {
        return "not-in-manifest";
    };
    if row.sha256.is_empty() || row.file != format!("{key}.docx") {
        return "not-in-manifest";
    }
    let Some(data) = data else {
        return "missing-file";
    };
    if row.bytes.map(|n| n != data.len()).unwrap_or(false) {
        return "size-mismatch";
    }
    if matn_domain::sha256_hex(data) != row.sha256 {
        return "hash-mismatch";
    }
    if row.sha256 != row.original_sha256 && !row.has_documented_transformations() {
        return "undocumented-change";
    }
    ""
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFingerprint {
    pub sha256: String,
    pub bytes: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryCheck {
    pub expected: usize,
    pub verified: usize,
    pub files: BTreeMap<String, FileFingerprint>,
    pub problems: BTreeMap<String, String>,
    pub complete: bool,
}

/// Pure core of `check_library`: `present` maps file names found in the
/// templates directory to their bytes; `unlisted` carries relative paths
/// of DOCX files found elsewhere (discovered by the caller's scan).
pub fn check_library(
    manifest: &BTreeMap<String, ManifestRow>,
    present: &BTreeMap<String, Vec<u8>>,
    unlisted: &[String],
) -> LibraryCheck {
    let mut problems: BTreeMap<String, String> = BTreeMap::new();
    let mut files: BTreeMap<String, FileFingerprint> = BTreeMap::new();
    for key in OFFICIAL_KEYS {
        let data = present.get(&format!("{key}.docx")).map(|v| v.as_slice());
        let problem = file_problem(key, manifest.get(key), data);
        if !problem.is_empty() {
            problems.insert(key.to_string(), problem.to_string());
        }
        if let Some(data) = data {
            files.insert(
                format!("{key}.docx"),
                FileFingerprint {
                    sha256: matn_domain::sha256_hex(data),
                    bytes: data.len(),
                },
            );
        }
    }
    for key in manifest.keys() {
        if !OFFICIAL_KEYS.contains(&key.as_str()) {
            problems.insert(key.clone(), "unknown-key".to_string());
        }
    }
    for rel in unlisted {
        problems.insert(rel.clone(), "unlisted-file".to_string());
    }
    let verified_keys = OFFICIAL_KEYS
        .iter()
        .filter(|k| !problems.contains_key(**k))
        .count();
    LibraryCheck {
        expected: OFFICIAL_KEYS.len(),
        verified: verified_keys,
        files,
        problems: problems.clone(),
        complete: problems.is_empty(),
    }
}

/// The shipped official bytes for `key`, verified against the manifest row.
pub fn verified_original<'a>(
    key: &str,
    row: Option<&ManifestRow>,
    data: Option<&'a [u8]>,
) -> Result<&'a [u8], &'static str> {
    if !OFFICIAL_KEYS.contains(&key) {
        return Err("no-official-template");
    }
    let problem = file_problem(key, row, data);
    if !problem.is_empty() {
        return Err(problem);
    }
    Ok(data.unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Golden fingerprints of the shipped files (sha256 over the exact bytes
    // in assets/templates/matn/, cross-checked against manifest_matn.json).
    const ACTE_SHA256: &str = "32f6791dd7d65aaf0f50d18963d51b3c983403851191a112d81c75df9647e3c8";
    const BOAL_SHA256: &str = "96c49aea9ee58807face224691bdacbbbca6680f4bcd7b22d20877a096ea53c2";
    const ACTE_BYTES: &[u8] = include_bytes!("../assets/templates/matn/acte.docx");
    const BOAL_BYTES: &[u8] = include_bytes!("../assets/templates/matn/boal.docx");

    fn row(key: &str, data: &[u8]) -> ManifestRow {
        let sha = matn_domain::sha256_hex(data);
        ManifestRow {
            key: key.into(),
            file: format!("{key}.docx"),
            sha256: sha.clone(),
            bytes: Some(data.len()),
            original_sha256: sha,
            transformations: vec![],
        }
    }

    #[test]
    fn catalogue_counts() {
        assert_eq!(DOC_TYPES.len(), 26);
        assert_eq!(OFFICIAL_KEYS.len(), 17);
        assert_eq!(DOC_TYPES.iter().filter(|d| d.downloadable()).count(), 18); // 17 official + reference (404)
        assert_eq!(doc_type_by_key("acte").unwrap().doc_type, "acte");
        assert_eq!(
            doc_type_by_key("attistation").unwrap().doc_type,
            "attestation_vente"
        );
        assert!(doc_type_by_key("proces_verbal")
            .unwrap()
            .reference_path
            .is_none());
        assert!(doc_type_by_key("nope").is_none());
        for key in OFFICIAL_KEYS {
            assert!(
                doc_type_by_key(key).unwrap().downloadable(),
                "{key} must be downloadable"
            );
        }
    }

    #[test]
    fn shipped_files_match_golden_fingerprints() {
        assert_eq!(matn_domain::sha256_hex(ACTE_BYTES), ACTE_SHA256);
        assert_eq!(matn_domain::sha256_hex(BOAL_BYTES), BOAL_SHA256);
        assert_eq!(ACTE_BYTES.len(), 18316);
        assert_eq!(BOAL_BYTES.len(), 7979);
    }

    #[test]
    fn file_problem_reasons() {
        assert_eq!(
            file_problem("acte", None, Some(ACTE_BYTES)),
            "not-in-manifest"
        );
        assert_eq!(
            file_problem("acte", Some(&row("acte", ACTE_BYTES)), Some(ACTE_BYTES)),
            ""
        );
        assert_eq!(
            file_problem("acte", Some(&row("acte", ACTE_BYTES)), None),
            "missing-file"
        );

        let mut tampered = row("acte", ACTE_BYTES);
        tampered.bytes = Some(1);
        assert_eq!(
            file_problem("acte", Some(&tampered), Some(ACTE_BYTES)),
            "size-mismatch"
        );

        let mut altered = row("acte", ACTE_BYTES);
        altered.sha256 = "0".repeat(64);
        assert_eq!(
            file_problem("acte", Some(&altered), Some(ACTE_BYTES)),
            "hash-mismatch"
        );

        // Hash matches but differs from original without documented transformation.
        let mut undocumented = row("acte", ACTE_BYTES);
        undocumented.original_sha256 = "f".repeat(64);
        assert_eq!(
            file_problem("acte", Some(&undocumented), Some(ACTE_BYTES)),
            "undocumented-change"
        );
        undocumented.transformations = vec!["renamed styles".into()];
        assert_eq!(
            file_problem("acte", Some(&undocumented), Some(ACTE_BYTES)),
            ""
        );

        assert_eq!(
            verified_original("reference", None, None),
            Err("no-official-template")
        );
        assert!(
            verified_original("acte", Some(&row("acte", ACTE_BYTES)), Some(ACTE_BYTES)).is_ok()
        );
    }

    #[test]
    fn check_library_core() {
        let mut manifest: BTreeMap<String, ManifestRow> = BTreeMap::new();
        let mut present: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        manifest.insert("acte".into(), row("acte", ACTE_BYTES));
        present.insert("acte.docx".into(), ACTE_BYTES.to_vec());
        manifest.insert("boal".into(), row("boal", BOAL_BYTES));
        manifest.insert("ghost".into(), row("ghost", BOAL_BYTES));

        let check = check_library(&manifest, &present, &[]);
        assert_eq!(check.expected, 17);
        assert_eq!(check.verified, 1);
        assert!(!check.complete);
        assert_eq!(
            check.problems.get("ghost").map(|s| s.as_str()),
            Some("unknown-key")
        );
        assert_eq!(
            check.problems.get("boal").map(|s| s.as_str()),
            Some("missing-file")
        );
        assert_eq!(check.files.get("acte.docx").unwrap().sha256, ACTE_SHA256);
    }
}
