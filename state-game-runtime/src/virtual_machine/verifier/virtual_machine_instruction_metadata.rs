//! Metadata descriptors pairing VM function bodies with their slot, input, and output types.

use super::super::{
    instruction::FunctionIdentifier,
    types::{ConcreteType, GenericIdentifier, TypeExpression},
};

/// Compiler-produced function metadata prior to type inference and lowering.
///
/// # Contract
/// - `slot_types` maps contiguous slot indices `0..slot_types.len()` to
///   expression-level types (which may contain generics).
/// - `input_types` corresponds positionally to initial slots `0..input_types.len()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExpressionFunctionMetadata {
    pub(crate) function_identifier: FunctionIdentifier,
    pub(crate) slot_types: Vec<TypeExpression>,
    pub(crate) input_types: Vec<TypeExpression>,
    pub(crate) output_types: Vec<TypeExpression>,
}

/// Lowered function metadata consumed by the verifier and [`Scheduler`](crate::virtual_machine::scheduler::Scheduler).
///
/// # Contract
/// - `slot_types` defines the exact contiguous slot layout (`0..slot_types.len()`)
///   allocated by `RuntimeTask`.
/// - `input_types` matches slots `0..input_types.len()` in positional order.
///
/// # Intent
/// - `sub_function_identifier` distinguishes lowered variants structurally, while
///   user-defined functions (`DefinedCall`) intentionally select the first matching
///   `function_identifier` without per-call-site specialization because user-defined
///   functions pass values through without inspecting generic types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ConcreteFunctionMetadata {
    pub(crate) function_identifier: FunctionIdentifier,
    pub(crate) sub_function_identifier: FunctionIdentifier,
    pub(crate) slot_types: Vec<ConcreteType>,
    pub(crate) input_types: Vec<ConcreteType>,
    pub(crate) output_types: Vec<ConcreteType>,
    /// Generic parameters retained for call-site contract validation. Runtime
    /// execution does not inspect these parameters.
    pub(crate) generic_parameters: Vec<GenericIdentifier>,
}
