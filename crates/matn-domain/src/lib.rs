//! مَتْن domain core — contracts lifecycle ported from the original
//! Python `contract-engine/core/ce/lifecycle.py` (the behavioral
//! reference), plus deed numbering (`numbering.py`) and attestation
//! numbers (`approval.py`). SHA-256 fingerprinting itself lives in the
//! storage layer; this crate only holds the rules and number formats.

pub mod attestation;
pub mod lifecycle;
pub mod numbering;

pub use attestation::attestation_number;
pub use lifecycle::{
    Actor, Gate, GateContext, GateResult, Lifecycle, State, Transition, SIDE_TRANSITIONS, TRANSITIONS,
};
pub use numbering::{Numbering, NumberingError};
