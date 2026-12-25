//! Column classification for encryption at rest — port of the
//! classification tables in `crypto.py`.
//!
//! The rule (kept from the reference): an unclassified table is NOT
//! "no PII" — it is "not yet examined", and the inventory check fails.
//! Every table must be either listed with its sealed (PII) columns or
//! declared structurally PII-free.
//!
//! The cipher itself (AES-256-GCM, `aes-gcm` crate) lands with the
//! Rust toolchain step; this module carries the classification and the
//! seal/no-seal decisions exactly.

/// Sealed columns per table (reference `PII_COLUMNS`).
pub const PII_COLUMNS: &[(&str, &[&str])] = &[
    (
        "depot",
        &[
            "party1",
            "party2",
            "phone1",
            "phone2",
            "note",
            "assigned_to",
        ],
    ),
    (
        "person",
        &[
            "first_name",
            "last_name",
            "father_name",
            "mother_name",
            "birth_date",
            "birth_place",
            "id_number",
            "id_issued_at",
            "address",
            "legal_name",
            "legal_address",
            "rc_number",
            "rc_date",
            "nif",
            "nae",
            "job",
            "nationality",
            "legal_form",
        ],
    ),
    ("vehicle", &["plate", "serial"]),
    ("delivery", &["recipient", "note"]),
    ("integration_ref", &["office_name", "note"]),
    // A client-supplied file name reveals its subject («شهادة ملكية فلان.pdf»).
    ("depot_document", &["label", "original_name"]),
    ("generated_file", &["original_name"]),
    ("depot_followup", &["contact", "note", "channel"]),
    ("signing_date", &["party_label", "note"]),
    ("brouillon", &["markdown", "reason"]),
    ("brouillon_variable", &["value"]),
    ("revision", &["snapshot_md", "diff", "reason"]),
    ("attestation", &["signer", "notes"]),
    ("app_user", &["display_name"]),
    // Audit detail carries party names («أصل العقد ← فلان») — sealed, never plain.
    // The chain hash is computed over the stored form, so the chain
    // verifies with the vault locked.
    ("audit_log", &["detail"]),
];

/// Tables carrying no personal data by construction (reference
/// `NO_PII_TABLES`). A new table must be classified in one list or the
/// other before it ships.
pub const NO_PII_TABLES: &[&str] = &[
    "meta",
    "office",
    "role_permission",
    "type_acte",
    "doc_required",
    "acte",
    "act_modele",
    "clause",
    "archive_item",
    "archive_seal",
    "template_registry",
    "settings",
    "numbering_head",
    "working_copy",
];

/// Tables readable while locked without revealing secrets: sealed
/// values are redacted instead of raising (reference
/// `REDACTED_WHEN_LOCKED`) — audit rows must answer «what happened»
/// even with the vault shut.
pub const REDACTED_WHEN_LOCKED: &[&str] = &["audit_log"];

/// Events recordable while the vault is locked: by construction they
/// carry no personal data (vault open success/failure). Any other
/// event is refused rather than written in plain into a sealed column.
pub const LOCKED_SAFE_ACTIONS: [&str; 2] = ["crypto.unlock_failed", "crypto.unlock"];

/// Sealed columns of a table (empty for PII-free tables).
pub fn sealed_columns(table: &str) -> &'static [&'static str] {
    PII_COLUMNS
        .iter()
        .find(|(t, _)| *t == table)
        .map(|(_, cols)| *cols)
        .unwrap_or(&[])
}

/// True when the table is classified either way (inventory gate).
pub fn is_classified(table: &str) -> bool {
    PII_COLUMNS.iter().any(|(t, _)| *t == table) || NO_PII_TABLES.contains(&table)
}

/// User tables present in the v8 schema that must be classified.
pub const SCHEMA_TABLES: &[&str] = &[
    "act_modele",
    "acte",
    "app_user",
    "archive_item",
    "archive_seal",
    "attestation",
    "audit_log",
    "brouillon",
    "brouillon_variable",
    "clause",
    "delivery",
    "depot",
    "depot_document",
    "depot_followup",
    "doc_required",
    "generated_file",
    "integration_ref",
    "meta",
    "numbering_head",
    "office",
    "person",
    "revision",
    "role_permission",
    "settings",
    "signing_date",
    "template_registry",
    "type_acte",
    "vehicle",
    "working_copy",
];

/// Whether a cell is sealed at rest (reference `encrypt_row` filter:
/// classified column, string value, non-empty).
pub fn should_seal(table: &str, column: &str, value: &str) -> bool {
    !value.is_empty() && sealed_columns(table).contains(&column)
}

/// Additional authenticated data for a sealed cell: `"{table}.{column}"`.
pub fn aad_for(table: &str, column: &str) -> String {
    format!("{table}.{column}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_schema_table_is_classified() {
        // Inventory gate from crypto.py: unclassified != PII-free.
        for table in SCHEMA_TABLES {
            assert!(is_classified(table), "table {table} is not classified");
        }
        assert_eq!(PII_COLUMNS.len(), 15);
        assert_eq!(NO_PII_TABLES.len(), 14);
    }

    #[test]
    fn seal_decisions() {
        assert!(should_seal("audit_log", "detail", "فلان"));
        assert!(!should_seal("audit_log", "detail", ""));
        assert!(!should_seal("audit_log", "action", "depot.create"));
        assert!(!should_seal("acte", "repertoire", "980/2026"));
        assert!(should_seal("brouillon_variable", "value", "أحمد"));
        assert_eq!(aad_for("brouillon", "markdown"), "brouillon.markdown");
        assert!(REDACTED_WHEN_LOCKED.contains(&"audit_log"));
    }
}
