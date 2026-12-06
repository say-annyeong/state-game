//! Shared lookup for built-in function contracts used during type inference and verification.
//!
//! # Intent
//! Ensures `preprocessing`/`type_inference` and `instruction_verifier`/`contract_verifier`
//! resolve built-in signatures from the exact same `FUNCTION_REGISTRY` and
//! `SPECIAL_FUNCTIONS_REGISTRY` definitions.

use super::super::{
    instruction::{
        FUNCTION_REGISTRY, FunctionRegistry, FunctionSignature, Functions,
        SPECIAL_FUNCTIONS_REGISTRY, SpecialFunctions,
    },
    types::GenericTypeInterner,
};

/// Identifies which built-in contract registry should be queried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BuiltinFunction {
    Function(Functions),
    Special(SpecialFunctions),
}

/// Builds a registry signature using the caller's [`GenericTypeInterner`].
///
/// # Contract
/// - Callers must keep the `interner` passed here when inspecting compound types
///   in the returned [`FunctionSignature`].
/// - Returns `None` only if the enum discriminant exceeds registry bounds.
pub(super) fn resolve_signature(
    function: BuiltinFunction,
    interner: &mut GenericTypeInterner,
) -> Option<FunctionSignature> {
    match function {
        BuiltinFunction::Function(function) => {
            build(&FUNCTION_REGISTRY, function as usize, interner)
        }
        BuiltinFunction::Special(function) => {
            build(&SPECIAL_FUNCTIONS_REGISTRY, function as usize, interner)
        }
    }
}

fn build<const N: usize>(
    registry: &FunctionRegistry<N>,
    index: usize,
    interner: &mut GenericTypeInterner,
) -> Option<FunctionSignature> {
    registry.build(index, interner)
}
