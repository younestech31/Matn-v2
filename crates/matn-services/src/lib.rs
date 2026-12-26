//! Coordination services — the orchestration layer above
//! `matn-storage` repos (reference `ce/services/`).
//!
//! Port order follows the reference lifecycle: numbering/indexing
//! first (`numbering`), then approval, drafting, export, post-acte.
//! Each service takes a `&Connection` plus plain option structs and
//! returns typed rows; audit entries are appended inside the same
//! flow (vault state is `Open` — locked-vault writes go through the
//! crypto keyring flows in `matn-storage::crypto`).

pub mod approval;
pub mod backup;
pub mod depot;
pub mod docx_engine;
pub mod docx_pagination;
pub mod draft;
pub mod export;
pub mod export_tokens;
pub mod numbering;
pub mod office_templates;
pub mod post_acte;
pub mod rendering;
pub mod licensing;
pub mod security;

pub use docx_engine::{
    normalize_template, render, rendered_paragraphs, rendered_text_tokens, template_token_stream,
    template_tokens, ClauseText, NormalizeFinding, RenderedParagraph, RenderedTextTokens,
    TemplateInventory,
};
pub use docx_pagination::{
    apply_dynamic_pagination, build_pagination_paragraph, build_pagination_runs,
    detect_static_page_labels, evaluate_word_fields, field_nesting_depth, inspect_template_layout,
    is_static_page_label, strip_static_page_labels, LayoutInfo, PaginationMeta, StaticLabelHit,
    DEFAULT_MAX_ORDINAL_PAGES,
};
pub use export::{
    current_revision, current_revision_attested, export_document, export_pdf,
    get_generated_file_location, open_file_bytes, render_report_summary, to_pdf, DiagnosticSummary,
    ExportOutcome, GeneratedFileLocation, PdfExportOutcome, RenderReportSummary,
};
pub use export_tokens::{known_export_token, KNOWN_EXPORT_TOKENS};
pub use office_templates::{
    download_office_template_bytes, effective_template_bytes, import_office_template,
    office_rel_path, office_template_bytes, office_template_fingerprints, office_template_status,
    office_template_statuses, package_problems, restore_default_template, structure_problems,
    template_fingerprint, validate_office_template, OfficeTemplateImport, OfficeTemplateStatus,
    StructureProblem, TemplateValidationReport, MAX_OFFICE_TEMPLATE_BYTES, RECORDS_SETTING,
};
pub use rendering::{
    build_context, clauses_for, fmt_date, render_preview, rendered_scan, template_bytes, today_iso,
};

pub use draft::{
    brouillon_view, create_modele, exclusions, modele_labels, restore_snapshot, save_draft,
    set_exclusions, set_variable, simple_diff, snapshot_history, snapshot_view, start_draft,
    variable_values, DraftView,
};

pub use backup::{
    backup, restore_backup, system_info, BackupOutcome, RestoreOutcome, SystemInfo, COUNTED_TABLES,
};

pub use licensing::{build_activation_request, parse_activation_request, LicenseManager, MachineFingerprint};

pub use security::{
    ack_auto_recovery, activate_license, activation_request, audit_trail, auto_recovery_code, can,
    create_user, deactivate_license, enable_users, encrypt_existing_pii, encryption_status,
    export_audit, hash_password, health_check, identity_status, idle_lock_minutes, license_status,
    lock_encryption, locked, login, logout, pii_inventory, remember_auto_vault_passphrase,
    require_active_license, require_permission, rotate_passphrase, save_office_identity,
    set_idle_lock_minutes, setup_auto_vault, setup_encryption, unlock_auto_vault,
    unlock_encryption, users_enabled, verify_audit, verify_password, PiiInventory, FROZEN_BUILD,
    LICENSING_ENFORCEMENT_PAUSED,
};

pub use approval::{
    advance, approve, build_rel_path, compute_draft_fingerprint, evaluate, lifecycle_context,
    next_step, working_copy_status, working_filename, ApproveOutcome,
};

pub use depot::{
    attach_document, confirm_docs_complete, create_depot, create_type, detach_document,
    docs_completeness, document_bytes, followup_settings, mark_document, mime_of,
    missing_documents, search_depots, set_docs_enforced, set_followup_settings, type_docs_enforced,
    verify_attachments, CreateDepotOptions,
};
pub use numbering::{index_acte, numbering_config, verify_numbering_chain, IndexOptions};
pub use post_acte::{
    archive_package, compliance_status, deliver, delivery_receipt, monthly_report, receipt_history,
    receipt_meta, receipt_prints, record_publication, record_registration, revision_history,
    verify_archive, verify_archive_for, ArchiveBadFile, ArchivePackageOutcome,
    ArchiveVerifyOutcome, ComplianceRow, ComplianceStatus, DeliveryReceiptOutcome, MonthlyBucket,
    MonthlyReport, ReceiptMeta, ReceiptPrintInfo, RevisionHistoryEntry,
};
