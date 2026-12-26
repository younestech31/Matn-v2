//! Document production recipes — port of `recipes.py`.
//!
//! Strict separation enforced by Matn: the contract *model* (clauses),
//! the document *template* (fixed DOCX), the transaction *data*, and
//! the production *recipe* declaring which data sources, clause
//! policy, and pagination policy belong to each document type.
//!
//! Terminology guard (from the reference): «بيع على التصاميم» is a
//! contract type, never a template key; templates here are the
//! administrative/notarial output documents.

use super::{doc_type_by_key, DOC_TYPES, GROUP_ADDITIONAL, GROUP_MAIN, GROUP_OTHERS};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentRecipe {
    pub key: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    pub doc_type: &'static str,
    pub include_clauses: bool,
    /// none | full_draft | summary_extract
    pub clause_mode: &'static str,
    pub data_sources: &'static [&'static str],
    pub required_tokens: &'static [&'static str],
    /// arabic_ordinal_footer | preserve_template | none
    pub pagination_policy: &'static str,
    pub template_version: &'static str,
    pub note: &'static str,
}

impl DocumentRecipe {
    pub fn new(
        key: &'static str,
        label: &'static str,
        group: &'static str,
        doc_type: &'static str,
    ) -> Self {
        Self {
            key,
            label,
            group,
            doc_type,
            include_clauses: false,
            clause_mode: "none",
            data_sources: &["office", "depot"],
            required_tokens: &[],
            pagination_policy: "preserve_template",
            template_version: "1.0",
            note: "",
        }
    }
}

/// Explicit production recipes for all 26 document types, in library
/// display order. Administrative/fiscal/receipt documents intentionally
/// exclude clauses unless their fixed template consumes them.
pub const DOCUMENT_RECIPES: [DocumentRecipe; 26] = include!("recipes_table.rs");

/// Result of a recipe lookup: a registered recipe, or the safe default
/// for an unregistered custom template (no clauses, office+depot data).
pub enum RecipeSelection<'a> {
    Registered(&'static DocumentRecipe),
    Default(&'a str),
}

impl<'a> RecipeSelection<'a> {
    pub fn key(&self) -> &str {
        match self {
            RecipeSelection::Registered(r) => r.key,
            RecipeSelection::Default(k) => k,
        }
    }
    pub fn label(&self) -> &str {
        match self {
            RecipeSelection::Registered(r) => r.label,
            RecipeSelection::Default(k) => k,
        }
    }
    pub fn doc_type(&self) -> &str {
        match self {
            RecipeSelection::Registered(r) => r.doc_type,
            RecipeSelection::Default(k) => k,
        }
    }
    pub fn include_clauses(&self) -> bool {
        match self {
            RecipeSelection::Registered(r) => r.include_clauses,
            RecipeSelection::Default(_) => false,
        }
    }
    pub fn clause_mode(&self) -> &'static str {
        match self {
            RecipeSelection::Registered(r) => r.clause_mode,
            RecipeSelection::Default(_) => "none",
        }
    }
    pub fn data_sources(&self) -> &'static [&'static str] {
        match self {
            RecipeSelection::Registered(r) => r.data_sources,
            RecipeSelection::Default(_) => &["office", "depot"],
        }
    }
    pub fn required_tokens(&self) -> &'static [&'static str] {
        match self {
            RecipeSelection::Registered(r) => r.required_tokens,
            RecipeSelection::Default(_) => &[],
        }
    }
    pub fn pagination_policy(&self) -> &'static str {
        match self {
            RecipeSelection::Registered(r) => r.pagination_policy,
            RecipeSelection::Default(_) => "preserve_template",
        }
    }
    pub fn group(&self) -> &'static str {
        match self {
            RecipeSelection::Registered(r) => r.group,
            RecipeSelection::Default(_) => GROUP_OTHERS,
        }
    }
    pub fn note(&self) -> &'static str {
        match self {
            RecipeSelection::Registered(r) => r.note,
            RecipeSelection::Default(_) => "وصفة افتراضية لقالب مخصّص غير مسجّل.",
        }
    }
    pub fn is_registered(&self) -> bool {
        matches!(self, RecipeSelection::Registered(_))
    }
}

pub fn get_recipe<'a>(template_key: &'a str) -> RecipeSelection<'a> {
    match DOCUMENT_RECIPES.iter().find(|r| r.key == template_key) {
        Some(r) => RecipeSelection::Registered(r),
        None => RecipeSelection::Default(template_key),
    }
}

/// Serialized recipes in library display order (all 26 registered keys).
pub fn list_recipes() -> Vec<&'static DocumentRecipe> {
    DOC_TYPES
        .iter()
        .filter_map(|dt| DOCUMENT_RECIPES.iter().find(|r| r.key == dt.key))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_complete_and_aligned() {
        assert_eq!(DOCUMENT_RECIPES.len(), 26);
        // Every library type has a recipe, in the same display order.
        let listed = list_recipes();
        assert_eq!(listed.len(), 26);
        for (i, dt) in DOC_TYPES.iter().enumerate() {
            assert_eq!(listed[i].key, dt.key, "recipe order must follow DOC_TYPES");
            assert_eq!(listed[i].label, dt.label);
            assert_eq!(listed[i].group, dt.group);
            assert_eq!(listed[i].doc_type, dt.doc_type);
        }
    }

    #[test]
    fn golden_acte_recipe() {
        // Golden: ce.recipes.DOCUMENT_RECIPES["acte"].as_dict()
        let r = get_recipe("acte");
        assert!(r.is_registered());
        assert_eq!(r.label(), "أصل العقد");
        assert_eq!(r.group(), GROUP_MAIN);
        assert!(r.include_clauses());
        assert_eq!(r.clause_mode(), "full_draft");
        assert_eq!(
            r.data_sources(),
            &[
                "office",
                "depot",
                "acte",
                "signing_dates",
                "parties",
                "draft_clauses",
                "registration"
            ]
        );
        assert_eq!(
            r.required_tokens(),
            &[
                "office_name",
                "office_addr",
                "type_acte",
                "num_acte",
                "date_acte"
            ]
        );
        assert_eq!(r.pagination_policy(), "arabic_ordinal_footer");
        assert_eq!(
            r.note(),
            "أصل العقد الرسمي — يستقبل كامل بنود المسودة المعتمدة مع ترقيم ديناميكي للصفحات."
        );
    }

    #[test]
    fn clause_consumers_and_pagination() {
        // Only main-deed style documents consume clauses.
        let consumers: Vec<&str> = DOCUMENT_RECIPES
            .iter()
            .filter(|r| r.include_clauses)
            .map(|r| r.key)
            .collect();
        assert_eq!(
            consumers,
            vec![
                "acte",
                "copie_acte",
                "extrait",
                "attistation",
                "publication",
                "extrait_donation"
            ]
        );
        // Receipts/slips never paginate; the deed policies are explicit.
        assert_eq!(doc_type_by_key("boal").unwrap().doc_type, "boal");
        assert_eq!(get_recipe("boal").pagination_policy(), "none");
        assert_eq!(get_recipe("fiscale").clause_mode(), "none");
        assert_eq!(
            get_recipe("fiscale").required_tokens(),
            &["office_name", "num_acte", "act_value", "c_1", "c_2"]
        );
        assert_eq!(
            get_recipe("statistiques").data_sources(),
            &["office", "statistics"]
        );
    }

    #[test]
    fn unregistered_default_is_safe() {
        let r = get_recipe("custom_x");
        assert!(!r.is_registered());
        assert_eq!(r.key(), "custom_x");
        assert_eq!(r.label(), "custom_x");
        assert_eq!(r.doc_type(), "custom_x");
        assert!(!r.include_clauses());
        assert_eq!(r.clause_mode(), "none");
        assert_eq!(r.data_sources(), &["office", "depot"]);
        assert_eq!(r.pagination_policy(), "preserve_template");
        assert_eq!(r.note(), "وصفة افتراضية لقالب مخصّص غير مسجّل.");
    }
}
