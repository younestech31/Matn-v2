//! Reusable contract models (نموذج العقد) — pure core of
//! `modele_manager.py`.
//!
//! Strict domain separation (kept from the reference): the *template*
//! (القالب المرجعي) is the fixed official `.docx` shell managed by the
//! template library; the *model* is reusable contract wording made of
//! `# بند` clauses and `[متغير]` placeholders with ZERO variable values.
//! Editing or deleting a model never mutates existing drafts.
//!
//! Database rows are inputs here; persistence lands with `matn-storage`.

use crate::{parse, parse_clauses};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModeleRow {
    pub id: i64,
    pub label: String,
    pub type_acte_id: Option<i64>,
    pub direction: Option<String>,
    pub source: Option<String>,
    pub created_at: String,
    pub markdown: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeleSummary {
    pub id: i64,
    pub label: String,
    pub type_acte_id: Option<i64>,
    pub type_label: String,
    pub direction: String,
    pub source: String,
    pub created_at: String,
    pub clause_count: usize,
    pub variable_count: usize,
    pub variables: Vec<String>,
    pub drafts_count: usize,
    pub markdown: String,
}

/// Serialize one model row for display (reference `_serialize_summary`).
pub fn serialize_summary(
    row: &ModeleRow,
    type_map: &BTreeMap<i64, String>,
    drafts_map: &BTreeMap<i64, usize>,
) -> ModeleSummary {
    let doc = parse(&row.markdown, false);
    let type_label = type_map
        .get(&row.type_acte_id.unwrap_or(0))
        .cloned()
        .unwrap_or_else(|| "عام".to_string());
    let direction = row
        .direction
        .as_ref()
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "RTL".to_string());
    let source = row
        .source
        .as_ref()
        .filter(|s| !s.is_empty())
        .cloned()
        .unwrap_or_else(|| "local".to_string());
    ModeleSummary {
        id: row.id,
        label: row.label.clone(),
        type_acte_id: row.type_acte_id,
        type_label,
        direction,
        source,
        created_at: row.created_at.clone(),
        clause_count: doc.clauses.len(),
        variable_count: doc.variables.len(),
        variables: doc.variables.iter().map(|v| v.name.clone()).collect(),
        drafts_count: drafts_map.get(&row.id).copied().unwrap_or(0),
        markdown: row.markdown.clone(),
    }
}

/// List models with the reference filters: exact type-label match and a
/// case-insensitive substring over label + type + markdown; newest first.
pub fn list_modeles(
    rows: &[ModeleRow],
    type_map: &BTreeMap<i64, String>,
    drafts_map: &BTreeMap<i64, usize>,
    query: &str,
    type_label: &str,
) -> Vec<ModeleSummary> {
    let q = query.trim().to_lowercase();
    let t_filter = type_label.trim();
    let mut items: Vec<ModeleSummary> = Vec::new();
    for row in rows {
        let item = serialize_summary(row, type_map, drafts_map);
        if !t_filter.is_empty() && item.type_label != t_filter {
            continue;
        }
        if !q.is_empty() {
            let hay =
                format!("{} {} {}", item.label, item.type_label, item.markdown).to_lowercase();
            if !hay.contains(&q) {
                continue;
            }
        }
        items.push(item);
    }
    items.sort_by(|a, b| b.id.cmp(&a.id));
    items
}

/// Clause-dict view of a model (reference `get_modele`: summary + clauses).
pub fn modele_clauses(markdown: &str) -> Vec<crate::ClauseDict> {
    parse_clauses(markdown)
}

/// Validate model wording: non-empty, at least one `#` clause.
/// Returns the normalized text (trimmed, single trailing newline).
pub fn validate_modele_markdown(markdown: &str) -> Result<String, String> {
    let text = markdown.trim();
    if text.is_empty() {
        return Err("نص النموذج فارغ — أضف بندًا واحدًا على الأقل بصيغة # عنوان البند".to_string());
    }
    if parse_clauses(text).is_empty() {
        return Err("يجب أن يحتوي النموذج على بند واحد على الأقل بصيغة # عنوان البند".to_string());
    }
    Ok(format!("{text}\n"))
}

/// Label for `create_modele` (empty rejected).
pub fn create_label(label: &str) -> Result<String, String> {
    let clean = label.trim();
    if clean.is_empty() {
        return Err("أدخل اسم نموذج العقد".to_string());
    }
    Ok(clean.to_string())
}

/// Label for `update_modele` (empty rejected).
pub fn update_label(label: &str) -> Result<String, String> {
    let clean = label.trim();
    if clean.is_empty() {
        return Err("اسم نموذج العقد لا يمكن أن يكون فارغًا".to_string());
    }
    Ok(clean.to_string())
}

/// Duplicate naming: explicit label wins, else «<label> (نسخة)».
pub fn duplicate_label(source_label: &str, new_label: &str) -> String {
    let clean = new_label.trim();
    if clean.is_empty() {
        format!("{source_label} (نسخة)")
    } else {
        clean.to_string()
    }
}

/// Refusal message when drafts still reference the model.
pub fn delete_blocked_message(drafts_count: usize) -> String {
    format!(
        "لا يمكن حذف هذا النموذج لأن {drafts_count} مسوّدة تعتمد عليه مرجعيًا — يمكنك نسخه أو إنشاء نموذج جديد بدلًا من ذلك."
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn golden_row() -> ModeleRow {
        ModeleRow {
            id: 7,
            label: "بيع عقار".into(),
            type_acte_id: Some(3),
            direction: Some("RTL".into()),
            source: Some("local".into()),
            created_at: "2026-01-01".into(),
            markdown: "# حضر\nحضر [البائع] و [المشتري] بثمن [الثمن|amount_letters]".into(),
        }
    }

    // Golden: ce.modele_manager._serialize_summary on this exact row.
    #[test]
    fn golden_summary() {
        let type_map = BTreeMap::from([(3i64, "بيع".to_string())]);
        let drafts = BTreeMap::from([(7i64, 2usize)]);
        let s = serialize_summary(&golden_row(), &type_map, &drafts);
        assert_eq!(s.type_label, "بيع");
        assert_eq!(s.clause_count, 1);
        assert_eq!(s.variable_count, 3);
        assert_eq!(s.variables, vec!["البائع", "المشتري", "الثمن"]);
        assert_eq!(s.drafts_count, 2);

        let s2 = serialize_summary(
            &ModeleRow {
                type_acte_id: Some(99),
                direction: None,
                ..golden_row()
            },
            &BTreeMap::new(),
            &BTreeMap::new(),
        );
        assert_eq!(s2.type_label, "عام");
        assert_eq!(s2.direction, "RTL");
        assert_eq!(s2.source, "local");
    }

    #[test]
    fn golden_validate_and_labels() {
        assert_eq!(validate_modele_markdown(" # أ\nنص ").unwrap(), "# أ\nنص\n");
        assert_eq!(
            validate_modele_markdown("").unwrap_err(),
            "نص النموذج فارغ — أضف بندًا واحدًا على الأقل بصيغة # عنوان البند"
        );
        assert_eq!(
            validate_modele_markdown("نص بلا بند").unwrap_err(),
            "يجب أن يحتوي النموذج على بند واحد على الأقل بصيغة # عنوان البند"
        );
        assert_eq!(duplicate_label("بيع عقار", ""), "بيع عقار (نسخة)");
        assert_eq!(duplicate_label("بيع عقار", "  نسخة بيع "), "نسخة بيع");
        assert_eq!(
            delete_blocked_message(3),
            "لا يمكن حذف هذا النموذج لأن 3 مسوّدة تعتمد عليه مرجعيًا — يمكنك نسخه أو إنشاء نموذج جديد بدلًا من ذلك."
        );
        assert!(create_label("  ").is_err());
        assert!(update_label("").is_err());
    }

    #[test]
    fn list_filters() {
        let rows = vec![
            golden_row(),
            ModeleRow {
                id: 9,
                label: "إيجار محل".to_string(),
                type_acte_id: Some(4),
                ..golden_row()
            },
        ];
        let type_map = BTreeMap::from([(3i64, "بيع".to_string()), (4i64, "إيجار".to_string())]);
        let all = list_modeles(&rows, &type_map, &BTreeMap::new(), "", "");
        assert_eq!(all.iter().map(|s| s.id).collect::<Vec<_>>(), vec![9, 7]);

        let by_type = list_modeles(&rows, &type_map, &BTreeMap::new(), "", "بيع");
        assert_eq!(by_type.len(), 1);
        assert_eq!(by_type[0].label, "بيع عقار");

        let by_query = list_modeles(&rows, &type_map, &BTreeMap::new(), "المشتري", "");
        assert_eq!(by_query.len(), 2); // both markdowns contain [المشتري]

        let by_label = list_modeles(&rows, &type_map, &BTreeMap::new(), "إيجار محل", "");
        assert_eq!(by_label.len(), 1);
        assert_eq!(by_label[0].id, 9);
    }
}
