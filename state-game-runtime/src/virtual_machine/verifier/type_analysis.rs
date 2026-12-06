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

use super::super::{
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
pub(super) type ConcreteProgram = Arc<[(ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)]>;

/// Lowered program bundled with the interners required to interpret nested types.
///
/// # Assumptions
/// - Only programs returned via `Ok(AnalyzedProgram)` from [`analyze`] have passed
///   both type inference and contract verification with zero errors.
#[derive(Clone, Debug)]
pub(crate) struct AnalyzedProgram {
    pub(crate) functions: ConcreteProgram,
    pub(crate) generic_interner: GenericTypeInterner,
    pub(crate) concrete_interner: ConcreteTypeInterner,
}

/// Failure payload pairing any partially lowered program with inference or contract diagnostics.
///
/// # Contract
/// - Consumers must never schedule `program` when `inference_errors` or
///   `contract_errors` is non-empty.
#[derive(Debug)]
pub(crate) struct AnalysisFailure {
    pub(crate) program: Option<AnalyzedProgram>,
    pub(crate) inference_errors: Vec<InferenceError>,
    pub(crate) contract_errors: Vec<VerifyError>,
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
pub(crate) fn analyze(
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
