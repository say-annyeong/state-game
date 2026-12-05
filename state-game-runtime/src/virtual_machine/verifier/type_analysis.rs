//! Orchestrates expression type inference, lowering, and concrete contract checks.
//!
//! # Intent
//! Provides a unified entry point (`analyze`) combining [`TypeInference`] and
//! [`ContractVerifier`] while leaving the legacy `preprocessing` and
//! `instruction_verifier` modules intact for compatibility.
//!
//! # Exclusions
//! - Does not register functions into `Scheduler` or execute bytecode.

use std::sync::Arc;

use crate::virtual_machine::{
    instruction::{ConcreteInstruction, ExpressionInstruction},
    types::{ConcreteTypeInterner, GenericTypeInterner},
    verifier::{
        contract_verifier::{ContractVerifier, VerifyError},
        type_inference::{InferenceError, TypeInference},
        virtual_machine_instruction_metadata::{
            ConcreteFunctionMetadata, ExpressionFunctionMetadata,
        },
    },
};

/// Verified or lowered program table pairing concrete function metadata with
/// its instruction slice.
pub type ConcreteProgram = Arc<[(ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)]>;

/// Lowered program bundled with the interners required to interpret nested types.
///
/// # Assumptions
/// - Only programs returned via `Ok(AnalyzedProgram)` from [`analyze`] have passed
///   both type inference and contract verification with zero errors.
#[derive(Clone, Debug)]
pub struct AnalyzedProgram {
    pub functions: ConcreteProgram,
    pub generic_interner: GenericTypeInterner,
    pub concrete_interner: ConcreteTypeInterner,
}

/// Failure payload pairing any partially lowered program with inference or contract diagnostics.
///
/// # Contract
/// - Consumers must never schedule `program` when `inference_errors` or
///   `contract_errors` is non-empty.
#[derive(Debug)]
pub struct AnalysisFailure {
    pub program: Option<AnalyzedProgram>,
    pub inference_errors: Vec<InferenceError>,
    pub contract_errors: Vec<VerifyError>,
}

/// Runs type inference/lowering followed by concrete contract verification.
///
/// # Contract
/// - Returns `Err(AnalysisFailure { program: None, .. })` if type inference fails
///   before verification.
/// - Returns `Err(AnalysisFailure { program: Some(..), contract_errors, .. })`
///   if inference succeeds but contract verification reports violations.
/// - Returns `Ok(AnalyzedProgram)` only when zero inference and zero contract
///   errors occur.
pub fn analyze(
    expression_functions: &[(ExpressionFunctionMetadata, Arc<[ExpressionInstruction]>)],
    generic_interner: GenericTypeInterner,
) -> Result<AnalyzedProgram, AnalysisFailure> {
    let (functions, generic_interner, concrete_interner) =
        match TypeInference::with_interner(expression_functions, generic_interner).infer() {
            Ok(result) => result,
            Err(inference_errors) => {
                return Err(AnalysisFailure {
                    program: None,
                    inference_errors,
                    contract_errors: Vec::new(),
                });
            }
        };
    let program = AnalyzedProgram {
        functions: Arc::from(functions),
        generic_interner,
        concrete_interner,
    };

    let verifier = ContractVerifier::new(
        program.functions.clone(),
        program.generic_interner.clone(),
        program.concrete_interner.clone(),
    );
    let errors = verifier.verify();
    if errors.is_empty() {
        Ok(program)
    } else {
        Err(AnalysisFailure {
            program: Some(program),
            inference_errors: Vec::new(),
            contract_errors: errors,
        })
    }
}
