//! Tokens the engine knows how to fill for any export template — the
//! `KNOWN_EXPORT_TOKENS` set from the reference draft service, shared
//! by the draft template inspector and the office-template validator.
//! Control tokens (`${block}`, `${if:…}`, `${each:…}`…) are not data
//! names; they live in `matn_tokens::CONTROL_KEYS` instead.

/// Every data token name the rendering context can supply.
pub const KNOWN_EXPORT_TOKENS: &[&str] = &[
    "office_name", "office_name_fr", "office_addr", "office_addr_fr", "office_wilaya",
    "office_baladia", "office_tasjil", "office_tel", "office_fax", "office_mail",
    "notaire_name", "notaire_title", "notaire_qualite", "office_tel_fax",
    "type_acte", "nom_acte", "c_1", "c_2", "party_1", "party_2", "parties",
    "act_value", "declared_value", "today_date", "today_iso", "today_year", "date",
    "num_acte", "n_anne", "n_anne_year", "repertoire", "repertoire_ar",
    "repertoire_paren", "date_acte", "act_date", "pages_acte", "pages2lettre_acte",
    "date2lettre_acte", "date2lettre_acte_only", "anne2lettre_acte",
    "jourmois2lettre_acte", "act_value_letters", "prix_vente", "khoms_value",
    "valeur_khoms", "total", "total_chiffre", "totalLettre",
    "tasjil_acte", "tasjil_date", "tasjil_tax", "pub_conserv", "pub_conserv_wilaya",
    "pub_tax", "pub_journal", "pub_general", "boal_text_ar", "boal_text_fr",
    "client_name", "client_n", "adresse", "numtolettre", "tva", "espece", "cheque",
    "Motif", "ministere", "unite_travail", "name", "id_f", "index", "index2",
    "sm_f", "taba3", "at3ab", "chahr", "champre", "consultation", "autre",
    "frais_dossier", "fiscal_par1", "fiscal_par2", "fiscal_par3", "fiscal_par4",
    "fiscal_par5", "letters_ar",
];

/// Whether `name` is a data token the engine can fill.
pub fn known_export_token(name: &str) -> bool {
    KNOWN_EXPORT_TOKENS.contains(&name)
}
