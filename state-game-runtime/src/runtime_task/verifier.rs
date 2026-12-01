//! Static type inference, lowering, and contract verification pipeline.
//!
//! # Intent
//! Separates the legacy compatibility path (`preprocessing`, `instruction_verifier`)
//! from the replacement structured pipeline (`type_inference`, `contract_verifier`,
//! `type_analysis`) sharing `signature` and `virtual_machine_instruction_metadata`.

pub mod instruction_verifier;
pub mod preprocessing;
pub mod contract_verifier;
pub mod signature;
pub mod type_inference;
pub mod type_analysis;
pub mod virtual_machine_instruction_metadata;
