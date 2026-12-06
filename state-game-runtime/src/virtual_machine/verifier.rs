//! Static type inference, lowering, and contract verification pipeline.
//!
//! # Intent
//! Separates the legacy compatibility modules (`preprocessing`, `instruction_verifier`)
//! from the active pipeline (`type_inference`, `contract_verifier`, `type_analysis`)
//! sharing `signature` and `virtual_machine_instruction_metadata`.
//!
//! # Active pipeline
//! Use [`type_analysis::analyze`] as the single entry point: it runs
//! [`type_inference::TypeInference`] to lower expression instructions to concrete form,
//! then [`contract_verifier::ContractVerifier`] to validate slot bounds, signatures,
//! jump targets, and return contracts.
//!
//! # Legacy modules
//! `preprocessing` and `instruction_verifier` are retained for reference only and
//! are no longer used by any production or test code.

pub(super) mod contract_verifier;
pub(super) mod instruction_verifier;
pub(super) mod preprocessing;
pub(super) mod signature;
pub(super) mod type_analysis;
pub(super) mod type_inference;
pub(super) mod virtual_machine_instruction_metadata;

#[cfg(test)]
mod test;
