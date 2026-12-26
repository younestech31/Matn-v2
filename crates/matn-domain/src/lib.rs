//! مَتْن domain core — contracts lifecycle ported from the original
//! Python `contract-engine/core/ce/lifecycle.py` (the behavioral
//! reference), plus deed numbering (`numbering.py`) and attestation
//! numbers (`approval.py`). SHA-256 fingerprinting itself lives in the
//! storage layer; this crate only holds the rules and number formats.

pub mod attestation;
pub mod chain;
pub mod fingerprint;
pub mod lifecycle;
pub mod limits;
pub mod numbering;
pub mod sha256;
pub mod signing;
pub mod vault_names;

pub use attestation::{attestation_number, build_attestation, ActeRef, AttestationPayload};
pub use chain::{
    verify_audit_chain, verify_numbering_chain, AuditEntry, ChainedActe, NumberingHead,
};
pub use fingerprint::{
    canonical_fingerprint_json, draft_fingerprint, DraftFingerprintInput, FingerprintVariable,
};
pub use lifecycle::{
    Actor, Gate, GateContext, GateResult, Lifecycle, State, Transition, SIDE_TRANSITIONS,
    TRANSITIONS,
};
pub use limits::{limits_as_markdown, limits_catalogue, limits_counts, LimitEntry};
pub use numbering::{Numbering, NumberingError};
pub use sha256::sha256_hex;
pub use signing::{
    clean_signing_dates, resolve_signing_date, ResolvedSigning, SigningDateEntry, SigningDateInput,
};
pub use vault_names::{generated_name_is_opaque, paragraph_texts, safe_human_name, StoredFile};
