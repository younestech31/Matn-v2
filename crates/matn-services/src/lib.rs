//! Coordination services — the orchestration layer above
//! `matn-storage` repos (reference `ce/services/`).
//!
//! Port order follows the reference lifecycle: numbering/indexing
//! first (`numbering`), then approval, drafting, export, post-acte.
//! Each service takes a `&Connection` plus plain option structs and
//! returns typed rows; audit entries are appended inside the same
//! flow (vault state is `Open` — locked-vault writes go through the
//! crypto keyring flows in `matn-storage::crypto`).

pub mod numbering;

pub use numbering::{index_acte, numbering_config, verify_numbering_chain, IndexOptions};
