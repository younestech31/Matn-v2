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
pub mod depot;
pub mod numbering;

pub use approval::{
    advance, build_rel_path, compute_draft_fingerprint, evaluate, lifecycle_context, next_step,
    working_copy_status, working_filename,
};

pub use depot::{
    attach_document, confirm_docs_complete, create_depot, create_type, detach_document, document_bytes,
    docs_completeness, followup_settings, mark_document, mime_of, missing_documents, search_depots,
    set_docs_enforced, set_followup_settings, type_docs_enforced, verify_attachments, CreateDepotOptions,
};
pub use numbering::{index_acte, numbering_config, verify_numbering_chain, IndexOptions};
