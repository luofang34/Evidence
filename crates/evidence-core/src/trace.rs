//! Traceability types and functions for DO-178C-style requirements
//! linkage: HLR → LLR → Test, plus optional Derived requirements.
//!
//! The module is split across private sibling files under `trace/`:
//!
//! | Sub-module   | Concern                                                   |
//! |--------------|-----------------------------------------------------------|
//! | `entries`        | TOML data types (`HlrEntry`, `LlrEntry`, `TestEntry`, …)  |
//! | `read`           | Reading TOML files into those types                       |
//! | `evidence_state` | Shared adoption-state evaluation behind an assurance claim |
//! | `uuid`           | Assigning + back-filling UUIDs on entries                 |
//! | `validation`     | Cross-tier link validation with policy gates              |
//! | `selector_check` | Optional resolution of `test_selector` vs workspace source |
//! | `matrix`         | Deterministic Markdown traceability matrix generation     |
//!
//! Re-exports below keep the crate's public API flat — every
//! consumer can continue to `use evidence_core::trace::HlrEntry` without
//! caring about the split.

mod assurance;
mod discovery;
mod entries;
mod evidence_state;
mod matrix;
mod read;
mod requirement_report;
mod selector_check;
mod surfaces;
mod test_backlinks;
mod uuid;
mod validation;

pub use assurance::{AssuranceBijections, BijectionDiff};
pub use discovery::default_trace_roots;
pub use entries::{
    DerivedEntry, DerivedFile, HlrEntry, HlrFile, LlrEntry, LlrFile, Schema, TestEntry, TestsFile,
    TraceMeta,
};
pub use evidence_state::{TraceEvidenceEval, TraceEvidenceState, evaluate_trace_evidence};
pub use matrix::{generate_corpus_traceability_matrix, generate_traceability_matrix};
pub use read::{TraceFiles, TraceReadError, read_all_trace_files, read_toml};
pub use requirement_report::{
    RequirementReportError, RequirementStatus, build_corpus_requirement_report,
    build_requirement_report, unlinked_failed_tests,
};
pub use selector_check::{UnresolvedSelector, resolve_test_selectors};
pub use surfaces::KNOWN_SURFACES;
pub use test_backlinks::resolve_llr_backlinks;
pub use uuid::{
    assign_valid_uuids_derived, assign_valid_uuids_hlr, assign_valid_uuids_llr,
    assign_valid_uuids_test, backfill_uuids,
};
pub use validation::{
    LinkError, TraceValidationError, validate_trace_links, validate_trace_links_with_policy,
};
