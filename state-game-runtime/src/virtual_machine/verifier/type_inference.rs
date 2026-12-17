//! Replacement type inference and lowering pass returning structured errors.
//!
//! # Intent
//! Performs definite and fixed-point generic slot inference and lowers
//! [`ExpressionFunctionMetadata`]/[`ExpressionInstruction`] to concrete forms.
//!
//! # Contract & Differences from Legacy `Preprocessing`
//! - Fails with `Err(Vec<InferenceError>)` whenever any slot, input, or output
//!   type remains unresolved rather than silently substituting `PrimitiveType::Unit`.
//! - Emits one `Variant` per function without specializing `DefinedFunction`
//!   bodies per call site (user-defined functions pass values through without
//!   inspecting generic types).

use std::{collections::HashMap, sync::Arc};

use super::super::{
    instruction::{
        ExpressionInstruction, FunctionIdentifier, Functions, Instruction, LoweredInstruction,
        NotVerifiedInstruction,
    },
    types::{
        ConcreteType, ConcreteTypeInterner, GenericIdentifier, GenericTypeInterner, PrimitiveType,
        TypeExpression,
    },
    verifier::{
        signature::{BuiltinFunction, resolve_signature},
        virtual_machine_instruction_metadata::{
            ConcreteFunctionMetadata, ExpressionFunctionMetadata,
        },
    },
};

/// Mapping from slot index to inferred [`ConcreteType`].
type SlotMap = HashMap<u64, ConcreteType>;

/// Structured inference errors reported when lowering fails to resolve a
/// concrete type for a slot, input, or output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum InferenceError {
    UnresolvedSlot {
        function_identifier: FunctionIdentifier,
        slot: u64,
    },
    UnresolvedInput {
        function_identifier: FunctionIdentifier,
        input: usize,
    },
    InputSlotTypeMismatch {
        function_identifier: FunctionIdentifier,
        slot: u64,
        declared_slot_type: ConcreteType,
        input_type: ConcreteType,
    },
    MissingOutput {
        function_identifier: FunctionIdentifier,
        output: usize,
    },
    GenericArgumentCountMismatch {
        function_identifier: FunctionIdentifier,
        instruction_pointer: usize,
        expected: usize,
        found: usize,
    },
    UnresolvedGenericArgument {
        function_identifier: FunctionIdentifier,
        instruction_pointer: usize,
        generic_index: usize,
        resolved_generics: Vec<(usize, ConcreteType)>,
    },
    GenericInferenceConflict {
        function_identifier: FunctionIdentifier,
        instruction_pointer: usize,
        generic_index: usize,
        existing: ConcreteType,
        inferred: ConcreteType,
        resolved_generics: Vec<(usize, ConcreteType)>,
    },
    InvalidGenericType {
        function_identifier: FunctionIdentifier,
        instruction_pointer: usize,
        generic_index: usize,
    },
    UnknownBuiltinFunction {
        function_identifier: FunctionIdentifier,
        instruction_pointer: usize,
        builtin: String,
    },
    TupleIndexOutOfBounds {
        function_identifier: FunctionIdentifier,
        instruction_pointer: usize,
        index: usize,
        tuple_length: usize,
    },
}

/// Converts a [`TypeExpression`] to a [`ConcreteType`], returning `None` if any
/// unresolved [`TypeExpression::Generic`] or dangling interner ID is encountered.
fn try_concrete(
    expression: &TypeExpression,
    generic_interner: &GenericTypeInterner,
    concrete_interner: &mut ConcreteTypeInterner,
) -> Option<ConcreteType> {
    match expression {
        TypeExpression::Primitive(p) => Some(ConcreteType::Primitive(*p)),
        TypeExpression::Generic(_) => None,
        TypeExpression::Vector(generic_identifier) => {
            let inner_type_expression = generic_interner.get(*generic_identifier)?;
            let inner_concrete_type =
                try_concrete(inner_type_expression, generic_interner, concrete_interner)?;
            let inner_identifier = concrete_interner.intern(inner_concrete_type);
            Some(ConcreteType::Vector(inner_identifier))
        }
        TypeExpression::Option(generic_identifier) => {
            let inner_type_expression = generic_interner.get(*generic_identifier)?;
            let inner_concrete_type =
                try_concrete(inner_type_expression, generic_interner, concrete_interner)?;
            let inner_identifier = concrete_interner.intern(inner_concrete_type);
            Some(ConcreteType::Option(inner_identifier))
        }
        TypeExpression::Result {
            ok: ok_generic_type_identifier,
            error: error_generic_type_identifier,
        } => {
            let ok_type_expression = generic_interner.get(*ok_generic_type_identifier)?;
            let error_type_expression = generic_interner.get(*error_generic_type_identifier)?;
            let ok_concrete_type =
                try_concrete(ok_type_expression, generic_interner, concrete_interner)?;
            let error_concrete_type =
                try_concrete(error_type_expression, generic_interner, concrete_interner)?;
            let ok_identifier = concrete_interner.intern(ok_concrete_type);
            let error_identifier = concrete_interner.intern(error_concrete_type);
            Some(ConcreteType::Result {
                ok: ok_identifier,
                error: error_identifier,
            })
        }
        TypeExpression::Map {
            key: key_generic_type_identifier,
            value: value_generic_type_identifier,
        } => {
            let key_type_expression = generic_interner.get(*key_generic_type_identifier)?;
            let value_type_expression = generic_interner.get(*value_generic_type_identifier)?;
            let key_concrete_type =
                try_concrete(key_type_expression, generic_interner, concrete_interner)?;
            let value_concrete_type =
                try_concrete(value_type_expression, generic_interner, concrete_interner)?;
            let key_identifier = concrete_interner.intern(key_concrete_type);
            let value_identifier = concrete_interner.intern(value_concrete_type);
            Some(ConcreteType::Map {
                key: key_identifier,
                value: value_identifier,
            })
        }
        TypeExpression::Tuple(elements) => {
            let mut concrete_elements = Vec::with_capacity(elements.len());
            for element_identifier in elements {
                let element_expression = generic_interner.get(*element_identifier)?;
                let element_concrete =
                    try_concrete(element_expression, generic_interner, concrete_interner)?;
                concrete_elements.push(concrete_interner.intern(element_concrete));
            }
            Some(ConcreteType::Tuple(concrete_elements))
        }
    }
}

/// Substitute generic parameters in a TypeExpression and convert to ConcreteType.
/// `parameter_identifiers` — ordered list of formal generic parameter IDs.
/// `assignments` — concrete type for each parameter (None = unresolved).
fn substitute(
    expression: &TypeExpression,
    parameter_identifiers: &[GenericIdentifier],
    assignments: &[Option<ConcreteType>],
    generic_interner: &GenericTypeInterner,
    concrete_interner: &mut ConcreteTypeInterner,
) -> Option<ConcreteType> {
    match expression {
        TypeExpression::Primitive(p) => Some(ConcreteType::Primitive(*p)),
        TypeExpression::Generic(generic_identifier) => {
            let position = parameter_identifiers
                .iter()
                .position(|generic_parameter| generic_parameter == generic_identifier)?;
            assignments.get(position).and_then(|option| option.clone())
        }
        TypeExpression::Vector(generic_identifier) => {
            let inner_type_expression = generic_interner.get(*generic_identifier)?;
            let inner_concrete_type = substitute(
                inner_type_expression,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )?;
            let inner_identifier = concrete_interner.intern(inner_concrete_type);
            Some(ConcreteType::Vector(inner_identifier))
        }
        TypeExpression::Option(generic_identifier) => {
            let inner_type_expression = generic_interner.get(*generic_identifier)?;
            let inner_concrete_type = substitute(
                inner_type_expression,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )?;
            let inner_identifier = concrete_interner.intern(inner_concrete_type);
            Some(ConcreteType::Option(inner_identifier))
        }
        TypeExpression::Result {
            ok: ok_generic_type_identifier,
            error: error_generic_type_identifier,
        } => {
            let ok_type_expression = generic_interner.get(*ok_generic_type_identifier)?;
            let error_type_expression = generic_interner.get(*error_generic_type_identifier)?;
            let ok_concrete_type = substitute(
                ok_type_expression,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )?;
            let error_concrete_type = substitute(
                error_type_expression,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )?;
            let ok_identifier = concrete_interner.intern(ok_concrete_type);
            let error_identifier = concrete_interner.intern(error_concrete_type);
            Some(ConcreteType::Result {
                ok: ok_identifier,
                error: error_identifier,
            })
        }
        TypeExpression::Map {
            key: key_generic_type_identifier,
            value: value_generic_type_identifier,
        } => {
            let key_type_expression = generic_interner.get(*key_generic_type_identifier)?;
            let value_type_expression = generic_interner.get(*value_generic_type_identifier)?;
            let key_concrete_type = substitute(
                key_type_expression,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )?;
            let value_concrete_type = substitute(
                value_type_expression,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )?;
            let key_identifier = concrete_interner.intern(key_concrete_type);
            let value_identifier = concrete_interner.intern(value_concrete_type);
            Some(ConcreteType::Map {
                key: key_identifier,
                value: value_identifier,
            })
        }
        TypeExpression::Tuple(elements) => {
            let mut concrete_elements = Vec::with_capacity(elements.len());
            for element_identifier in elements {
                let element_expression = generic_interner.get(*element_identifier)?;
                let element_concrete = substitute(
                    element_expression,
                    parameter_identifiers,
                    assignments,
                    generic_interner,
                    concrete_interner,
                )?;
                concrete_elements.push(concrete_interner.intern(element_concrete));
            }
            Some(ConcreteType::Tuple(concrete_elements))
        }
    }
}

/// Infer generic assignments by matching a concrete type against a TypeExpression template.
/// Writes into `assignments`; returns false on contradiction.
fn infer_generics(
    template: &TypeExpression,
    concrete: &ConcreteType,
    parameter_identifiers: &[GenericIdentifier],
    assignments: &mut Vec<Option<ConcreteType>>,
    generic_interner: &GenericTypeInterner,
    concrete_interner: &ConcreteTypeInterner,
) -> bool {
    match (template, concrete) {
        (TypeExpression::Generic(generic_identifier), _) => {
            if let Some(position) = parameter_identifiers
                .iter()
                .position(|generic_parameter| generic_parameter == generic_identifier)
            {
                if assignments.len() <= position {
                    assignments.resize(position + 1, None);
                }
                match &assignments[position] {
                    None => {
                        assignments[position] = Some(concrete.clone());
                        true
                    }
                    Some(existing) => existing == concrete,
                }
            } else {
                false
            }
        }
        (TypeExpression::Primitive(p), ConcreteType::Primitive(c)) => p == c,
        (
            TypeExpression::Vector(generic_identifier),
            ConcreteType::Vector(non_generic_identifier),
        ) => {
            let Some(inner_type_expression) = generic_interner.get(*generic_identifier) else {
                return false;
            };
            let Some(inner_concrete_type) = concrete_interner.get(*non_generic_identifier) else {
                return false;
            };
            infer_generics(
                inner_type_expression,
                inner_concrete_type,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )
        }
        (
            TypeExpression::Option(generic_identifier),
            ConcreteType::Option(non_generic_identifier),
        ) => {
            let Some(inner_type_expression) = generic_interner.get(*generic_identifier) else {
                return false;
            };
            let Some(inner_concrete_type) = concrete_interner.get(*non_generic_identifier) else {
                return false;
            };
            infer_generics(
                inner_type_expression,
                inner_concrete_type,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )
        }
        (
            TypeExpression::Result {
                ok: ok_generic_type_identifier,
                error: error_generic_type_identifier,
            },
            ConcreteType::Result {
                ok: ok_non_generic_type_identifier,
                error: error_non_generic_type_identifier,
            },
        ) => {
            let Some(ok_type_expression) = generic_interner.get(*ok_generic_type_identifier) else {
                return false;
            };
            let Some(error_type_expression) = generic_interner.get(*error_generic_type_identifier)
            else {
                return false;
            };
            let Some(ok_concrete_type) = concrete_interner.get(*ok_non_generic_type_identifier)
            else {
                return false;
            };
            let Some(error_concrete_type) =
                concrete_interner.get(*error_non_generic_type_identifier)
            else {
                return false;
            };
            infer_generics(
                ok_type_expression,
                ok_concrete_type,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            ) && infer_generics(
                error_type_expression,
                error_concrete_type,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )
        }
        (
            TypeExpression::Map {
                key: key_generic_type_identifier,
                value: value_generic_type_identifier,
            },
            ConcreteType::Map {
                key: key_non_generic_type_identifier,
                value: value_non_generic_type_identifier,
            },
        ) => {
            let Some(key_type_expression) = generic_interner.get(*key_generic_type_identifier)
            else {
                return false;
            };
            let Some(value_type_expression) = generic_interner.get(*value_generic_type_identifier)
            else {
                return false;
            };
            let Some(key_concrete_type) = concrete_interner.get(*key_non_generic_type_identifier)
            else {
                return false;
            };
            let Some(value_concrete_type) =
                concrete_interner.get(*value_non_generic_type_identifier)
            else {
                return false;
            };
            infer_generics(
                key_type_expression,
                key_concrete_type,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            ) && infer_generics(
                value_type_expression,
                value_concrete_type,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )
        }
        (TypeExpression::Tuple(generic_elements), ConcreteType::Tuple(concrete_elements)) => {
            if generic_elements.len() != concrete_elements.len() {
                return false;
            }
            for (generic_identifier, non_generic_identifier) in
                generic_elements.iter().zip(concrete_elements.iter())
            {
                let Some(element_expression) = generic_interner.get(*generic_identifier) else {
                    return false;
                };
                let Some(element_concrete) = concrete_interner.get(*non_generic_identifier) else {
                    return false;
                };
                if !infer_generics(
                    element_expression,
                    element_concrete,
                    parameter_identifiers,
                    assignments,
                    generic_interner,
                    concrete_interner,
                ) {
                    return false;
                }
            }
            true
        }
        _ => false,
    }
}

fn resolved_list(assignments: &[Option<ConcreteType>]) -> Vec<(usize, ConcreteType)> {
    assignments
        .iter()
        .enumerate()
        .filter_map(|(index, value)| value.clone().map(|value| (index, value)))
        .collect()
}

fn first_generic_conflict(
    template: &TypeExpression,
    actual: &ConcreteType,
    parameter_identifiers: &[GenericIdentifier],
    assignments: &[Option<ConcreteType>],
    generic_interner: &GenericTypeInterner,
    concrete_interner: &ConcreteTypeInterner,
) -> Option<(usize, ConcreteType, ConcreteType)> {
    match (template, actual) {
        (TypeExpression::Generic(identifier), _) => {
            let index = parameter_identifiers
                .iter()
                .position(|candidate| candidate == identifier)?;
            let existing = assignments.get(index)?.as_ref()?.clone();
            (existing != *actual).then_some((index, existing, actual.clone()))
        }
        (TypeExpression::Vector(generic), ConcreteType::Vector(concrete))
        | (TypeExpression::Option(generic), ConcreteType::Option(concrete)) => {
            first_generic_conflict(
                generic_interner.get(*generic)?,
                concrete_interner.get(*concrete)?,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )
        }
        (
            TypeExpression::Result { ok, error },
            ConcreteType::Result {
                ok: actual_ok,
                error: actual_error,
            },
        ) => first_generic_conflict(
            generic_interner.get(*ok)?,
            concrete_interner.get(*actual_ok)?,
            parameter_identifiers,
            assignments,
            generic_interner,
            concrete_interner,
        )
        .or_else(|| {
            first_generic_conflict(
                generic_interner.get(*error)?,
                concrete_interner.get(*actual_error)?,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )
        }),
        (
            TypeExpression::Map { key, value },
            ConcreteType::Map {
                key: actual_key,
                value: actual_value,
            },
        ) => first_generic_conflict(
            generic_interner.get(*key)?,
            concrete_interner.get(*actual_key)?,
            parameter_identifiers,
            assignments,
            generic_interner,
            concrete_interner,
        )
        .or_else(|| {
            first_generic_conflict(
                generic_interner.get(*value)?,
                concrete_interner.get(*actual_value)?,
                parameter_identifiers,
                assignments,
                generic_interner,
                concrete_interner,
            )
        }),
        (TypeExpression::Tuple(templates), ConcreteType::Tuple(actuals)) => templates
            .iter()
            .zip(actuals)
            .find_map(|(template, actual)| {
                first_generic_conflict(
                    generic_interner.get(*template)?,
                    concrete_interner.get(*actual)?,
                    parameter_identifiers,
                    assignments,
                    generic_interner,
                    concrete_interner,
                )
            }),
        _ => None,
    }
}

/// Collects distinct formal [`GenericIdentifier`] parameters occurring in a
/// function's declared input and output type expressions in traversal order.
fn generic_identifiers_for(
    metadata: &ExpressionFunctionMetadata,
    interner: &GenericTypeInterner,
) -> Vec<GenericIdentifier> {
    fn collect(
        expression: &TypeExpression,
        interner: &GenericTypeInterner,
        found: &mut Vec<GenericIdentifier>,
    ) {
        match expression {
            TypeExpression::Generic(generic_identifier) => {
                if !found.contains(generic_identifier) {
                    found.push(*generic_identifier);
                }
            }
            TypeExpression::Vector(type_identifier) | TypeExpression::Option(type_identifier) => {
                if let Some(inner) = interner.get(*type_identifier) {
                    collect(inner, interner, found);
                }
            }
            TypeExpression::Result {
                ok: success_type_identifier,
                error: error_type_identifier,
            }
            | TypeExpression::Map {
                key: success_type_identifier,
                value: error_type_identifier,
            } => {
                if let Some(inner) = interner.get(*success_type_identifier) {
                    collect(inner, interner, found);
                }
                if let Some(inner) = interner.get(*error_type_identifier) {
                    collect(inner, interner, found);
                }
            }
            TypeExpression::Tuple(elements) => {
                for element_identifier in elements {
                    if let Some(inner) = interner.get(*element_identifier) {
                        collect(inner, interner, found);
                    }
                }
            }
            TypeExpression::Primitive(_) => {}
        }
    }
    let mut found = Vec::new();
    for expression in metadata
        .input_types
        .iter()
        .chain(metadata.output_types.iter())
    {
        collect(expression, interner, &mut found);
    }
    found
}

/// Lowered metadata snapshot for one expression function prior to emitting
/// `ConcreteFunctionMetadata` and `ConcreteInstruction` records.
#[derive(Clone)]
struct Variant {
    sub_function_identifier: FunctionIdentifier,
    slot_map: SlotMap,
    input_types: Vec<Option<ConcreteType>>,
    output_types: Vec<Option<ConcreteType>>,
}

/// Replacement type inference and lowering engine returning [`InferenceError`]
/// diagnostics when types cannot be resolved to concrete representations.
///
/// # Assumptions
/// - Callers with nested [`TypeExpression`] nodes in metadata or instructions
///   supply the matching [`GenericTypeInterner`] via [`TypeInference::with_interner`].
///
/// # Exclusions
/// - Does not check CFG initialization paths or generic `Constraint` bounds.
pub(super) struct TypeInference<'a> {
    expression_function_metadata:
        &'a [(ExpressionFunctionMetadata, Arc<[ExpressionInstruction]>)],
    generic_interner: GenericTypeInterner,
    concrete_interner: ConcreteTypeInterner,
}

impl<'a> TypeInference<'a> {
    /// Creates a [`TypeInference`] pass initialized with an empty [`GenericTypeInterner`].
    pub(super) fn new(
        expression_function_metadata: &'a [(
            ExpressionFunctionMetadata,
            Arc<[ExpressionInstruction]>,
        )],
    ) -> Self {
        Self::with_interner(expression_function_metadata, GenericTypeInterner::new())
    }

    /// Creates a [`TypeInference`] pass seeded with the caller's `generic_interner`.
    pub(super) fn with_interner(
        expression_function_metadata: &'a [(
            ExpressionFunctionMetadata,
            Arc<[ExpressionInstruction]>,
        )],
        generic_interner: GenericTypeInterner,
    ) -> Self {
        Self {
            expression_function_metadata,
            generic_interner,
            concrete_interner: ConcreteTypeInterner::new(),
        }
    }

    /// Infers slot types and lowers expression instructions to concrete instructions.
    ///
    /// # Contract
    /// - Validates that every declared slot, input, and output has a resolved
    ///   concrete type before building lowered outputs.
    pub(super) fn infer(
        mut self,
    ) -> Result<
        (
            Vec<(ConcreteFunctionMetadata, Arc<[LoweredInstruction]>)>,
            GenericTypeInterner,
            ConcreteTypeInterner,
        ),
        Vec<InferenceError>,
    > {
        let mut all_variants: Vec<(FunctionIdentifier, Vec<Variant>)> = Vec::new();
        let mut next_sub_function_identifier: FunctionIdentifier = 0;

        for (metadata, instructions) in self.expression_function_metadata.iter() {
            let variant =
                self.infer_variant(metadata, instructions, &mut next_sub_function_identifier);
            all_variants.push((metadata.function_identifier, variant));
        }

        let mut inference_errors = Vec::new();
        for ((_, variants), (metadata, instructions)) in all_variants
            .iter()
            .zip(self.expression_function_metadata.iter())
        {
            let Some(variant) = variants.first() else {
                continue;
            };
            for (slot, input_expression) in metadata.input_types.iter().enumerate() {
                let declared = metadata.slot_types.get(slot).and_then(|expression| {
                    try_concrete(
                        expression,
                        &self.generic_interner,
                        &mut self.concrete_interner,
                    )
                });
                let input_type = try_concrete(
                    input_expression,
                    &self.generic_interner,
                    &mut self.concrete_interner,
                )
                .or_else(|| variant.slot_map.get(&(slot as u64)).cloned());
                if let (Some(declared_slot_type), Some(input_type)) = (declared, input_type)
                    && declared_slot_type != input_type
                {
                    inference_errors.push(InferenceError::InputSlotTypeMismatch {
                        function_identifier: metadata.function_identifier,
                        slot: slot as u64,
                        declared_slot_type,
                        input_type,
                    });
                }
            }
            for (instruction_pointer, instruction) in instructions.iter().enumerate() {
                self.validate_call_generics(
                    metadata.function_identifier,
                    instruction_pointer,
                    instruction,
                    &variant.slot_map,
                    &mut inference_errors,
                );
            }
            for (slot, _) in metadata.slot_types.iter().enumerate() {
                if !variant.slot_map.contains_key(&(slot as u64)) {
                    inference_errors.push(InferenceError::UnresolvedSlot {
                        function_identifier: metadata.function_identifier,
                        slot: slot as u64,
                    });
                }
            }
            let maximum_slot = metadata.slot_types.len().max(
                variant
                    .slot_map
                    .keys()
                    .copied()
                    .map(|slot| slot as usize + 1)
                    .max()
                    .unwrap_or(0),
            );
            for slot in metadata.slot_types.len()..maximum_slot {
                if !variant.slot_map.contains_key(&(slot as u64)) {
                    inference_errors.push(InferenceError::UnresolvedSlot {
                        function_identifier: metadata.function_identifier,
                        slot: slot as u64,
                    });
                }
            }
            for (input, _) in metadata.input_types.iter().enumerate() {
                if !variant.slot_map.contains_key(&(input as u64)) {
                    inference_errors.push(InferenceError::UnresolvedInput {
                        function_identifier: metadata.function_identifier,
                        input,
                    });
                }
            }
            for (output, expression) in metadata.output_types.iter().enumerate() {
                let direct = try_concrete(
                    expression,
                    &self.generic_interner,
                    &mut self.concrete_interner,
                )
                .is_some();
                let returned = instructions
                    .iter()
                    .find_map(|instruction| {
                        if let Instruction::ReturnDefinedCall {
                            function_identifier,
                            outputs,
                        } = instruction
                            && *function_identifier == metadata.function_identifier
                        {
                            return outputs
                                .get(output)
                                .and_then(|slot| variant.slot_map.get(slot));
                        }
                        None
                    })
                    .is_some();
                if !direct && !returned {
                    inference_errors.push(InferenceError::MissingOutput {
                        function_identifier: metadata.function_identifier,
                        output,
                    });
                }
            }
        }
        if !inference_errors.is_empty() {
            return Err(inference_errors);
        }

        let mut result: Vec<(ConcreteFunctionMetadata, Arc<[LoweredInstruction]>)> = Vec::new();

        for ((function_identifier, variants), (metadata, instructions)) in all_variants
            .iter()
            .zip(self.expression_function_metadata.iter())
        {
            for variant in variants {
                let maximum_slot = metadata.slot_types.len().max(
                    variant
                        .slot_map
                        .keys()
                        .copied()
                        .map(|k| k as usize + 1)
                        .max()
                        .unwrap_or(0),
                );

                // Do not manufacture a Unit type for a hole in the slot table.
                if (0..maximum_slot as u64).any(|slot| !variant.slot_map.contains_key(&slot)) {
                    continue;
                }

                let slot_types: Vec<ConcreteType> = (0..maximum_slot as u64)
                    .map(|i| {
                        variant
                            .slot_map
                            .get(&i)
                            .cloned()
                            .expect("slot completeness was checked before lowering")
                    })
                    .collect();

                let concrete_instructions: Arc<[LoweredInstruction]> = instructions
                    .iter()
                    .map(|instruction| {
                        NotVerifiedInstruction::new(
                            self.concretize_instruction(instruction, variant),
                        )
                    })
                    .collect();

                result.push((
                    ConcreteFunctionMetadata {
                        function_identifier: *function_identifier,
                        sub_function_identifier: variant.sub_function_identifier,
                        slot_types,
                        input_types: variant
                            .input_types
                            .iter()
                            .cloned()
                            .collect::<Option<Vec<_>>>()
                            .expect("input types were checked before lowering"),
                        output_types: variant
                            .output_types
                            .iter()
                            .cloned()
                            .collect::<Option<Vec<_>>>()
                            .expect("output types were checked before lowering"),
                        generic_parameters: generic_identifiers_for(
                            metadata,
                            &self.generic_interner,
                        ),
                    },
                    concrete_instructions,
                ));
            }
        }

        Ok((result, self.generic_interner, self.concrete_interner))
    }

    fn validate_call_generics(
        &mut self,
        caller: FunctionIdentifier,
        instruction_pointer: usize,
        instruction: &ExpressionInstruction,
        slot_map: &SlotMap,
        errors: &mut Vec<InferenceError>,
    ) {
        let (ids, explicit, inputs, outputs, input_types, output_types, tuple_index): (
            Vec<GenericIdentifier>,
            &[TypeExpression],
            &[u64],
            &[u64],
            Vec<TypeExpression>,
            Vec<TypeExpression>,
            bool,
        ) = match instruction {
            Instruction::Call {
                function_name,
                generic_arguments,
                inputs,
                outputs,
            } => {
                let builtin = BuiltinFunction::Function(*function_name);
                let Some(signature) = resolve_signature(builtin, &mut self.generic_interner) else {
                    errors.push(InferenceError::UnknownBuiltinFunction {
                        function_identifier: caller,
                        instruction_pointer,
                        builtin: format!("{builtin:?}"),
                    });
                    return;
                };
                (
                    signature
                        .generics
                        .iter()
                        .map(|generic| generic.identifier)
                        .collect(),
                    generic_arguments.as_ref(),
                    inputs.as_ref(),
                    outputs.as_ref(),
                    signature.inputs,
                    signature.outputs,
                    function_name.has_tuple_index_input(),
                )
            }
            Instruction::SpecialCall {
                function_name,
                generic_arguments,
                inputs,
                outputs,
            } => {
                let builtin = BuiltinFunction::Special(*function_name);
                let Some(signature) = resolve_signature(builtin, &mut self.generic_interner) else {
                    errors.push(InferenceError::UnknownBuiltinFunction {
                        function_identifier: caller,
                        instruction_pointer,
                        builtin: format!("{builtin:?}"),
                    });
                    return;
                };
                (
                    signature
                        .generics
                        .iter()
                        .map(|generic| generic.identifier)
                        .collect(),
                    generic_arguments.as_ref(),
                    inputs.as_ref(),
                    outputs.as_ref(),
                    signature.inputs,
                    signature.outputs,
                    false,
                )
            }
            Instruction::DefinedCall {
                function_identifier,
                generic_arguments,
                inputs,
                outputs,
            } => {
                let Some((callee, _)) = self
                    .expression_function_metadata
                    .iter()
                    .find(|(metadata, _)| metadata.function_identifier == *function_identifier)
                else {
                    return;
                };
                (
                    generic_identifiers_for(callee, &self.generic_interner),
                    generic_arguments.as_ref(),
                    inputs.as_ref(),
                    outputs.as_ref(),
                    callee.input_types.clone(),
                    callee.output_types.clone(),
                    false,
                )
            }
            _ => return,
        };

        if ids.len() != explicit.len() && !explicit.is_empty() {
            errors.push(InferenceError::GenericArgumentCountMismatch {
                function_identifier: caller,
                instruction_pointer,
                expected: ids.len(),
                found: explicit.len(),
            });
            return;
        }
        let mut assignments = vec![None; ids.len()];
        if !explicit.is_empty() {
            for (generic_index, expression) in explicit.iter().enumerate() {
                assignments[generic_index] = try_concrete(
                    expression,
                    &self.generic_interner,
                    &mut self.concrete_interner,
                );
                if assignments[generic_index].is_none() {
                    errors.push(InferenceError::InvalidGenericType {
                        function_identifier: caller,
                        instruction_pointer,
                        generic_index,
                    });
                }
            }
        }
        for (position, (slot, template)) in inputs.iter().zip(&input_types).enumerate() {
            if tuple_index && position == 1 {
                continue;
            }
            let Some(actual) = slot_map.get(slot) else {
                continue;
            };
            let before = assignments.clone();
            if !infer_generics(
                template,
                actual,
                &ids,
                &mut assignments,
                &self.generic_interner,
                &self.concrete_interner,
            ) && explicit.is_empty()
            {
                if let Some((generic_index, existing, inferred)) = first_generic_conflict(
                    template,
                    actual,
                    &ids,
                    &before,
                    &self.generic_interner,
                    &self.concrete_interner,
                ) {
                    errors.push(InferenceError::GenericInferenceConflict {
                        function_identifier: caller,
                        instruction_pointer,
                        generic_index,
                        existing,
                        inferred,
                        resolved_generics: resolved_list(&before),
                    });
                }
            }
        }
        for (slot, template) in outputs.iter().zip(&output_types) {
            let Some(actual) = slot_map.get(slot) else {
                continue;
            };
            let before = assignments.clone();
            if !infer_generics(
                template,
                actual,
                &ids,
                &mut assignments,
                &self.generic_interner,
                &self.concrete_interner,
            ) && explicit.is_empty()
            {
                if let Some((generic_index, existing, inferred)) = first_generic_conflict(
                    template,
                    actual,
                    &ids,
                    &before,
                    &self.generic_interner,
                    &self.concrete_interner,
                ) {
                    errors.push(InferenceError::GenericInferenceConflict {
                        function_identifier: caller,
                        instruction_pointer,
                        generic_index,
                        existing,
                        inferred,
                        resolved_generics: resolved_list(&before),
                    });
                }
            }
        }
        if tuple_index && ids.len() > 1 {
            if let (Some(tuple_slot), Some(index)) =
                (inputs.first(), inputs.get(1).map(|slot| *slot as usize))
            {
                if let Some(ConcreteType::Tuple(elements)) = slot_map.get(tuple_slot) {
                    if let Some(element) = elements
                        .get(index)
                        .and_then(|identifier| self.concrete_interner.get(*identifier))
                        .cloned()
                    {
                        assignments[1] = Some(element);
                    } else {
                        errors.push(InferenceError::TupleIndexOutOfBounds {
                            function_identifier: caller,
                            instruction_pointer,
                            index,
                            tuple_length: elements.len(),
                        });
                    }
                }
            }
        }
        for (generic_index, assignment) in assignments.iter().enumerate() {
            if assignment.is_none() {
                errors.push(InferenceError::UnresolvedGenericArgument {
                    function_identifier: caller,
                    instruction_pointer,
                    generic_index,
                    resolved_generics: resolved_list(&assignments),
                });
            }
        }
    }

    /// Infers a single [`Variant`] for one function body using declared seeds
    /// followed by definite and fixed-point generic passes.
    fn infer_variant(
        &mut self,
        metadata: &ExpressionFunctionMetadata,
        instructions: &[ExpressionInstruction],
        next_sub_function_identifier: &mut FunctionIdentifier,
    ) -> Vec<Variant> {
        let sub_function_identifier = *next_sub_function_identifier;
        *next_sub_function_identifier += 1;

        let mut slot_map: SlotMap = HashMap::new();

        for (i, slot_type) in metadata.slot_types.iter().enumerate() {
            if let Some(concrete_type) = try_concrete(
                slot_type,
                &self.generic_interner,
                &mut self.concrete_interner,
            ) {
                slot_map.insert(i as u64, concrete_type);
            }
        }

        for (i, input_type) in metadata.input_types.iter().enumerate() {
            if let Some(concrete_type) = try_concrete(
                input_type,
                &self.generic_interner,
                &mut self.concrete_interner,
            ) {
                slot_map.insert(i as u64, concrete_type);
            }
        }

        self.pass_definite(instructions, &mut slot_map);
        self.pass_generic(instructions, &mut slot_map);

        let input_types: Vec<Option<ConcreteType>> = metadata
            .input_types
            .iter()
            .enumerate()
            .map(|(i, _)| slot_map.get(&(i as u64)).cloned())
            .collect();

        let output_types: Vec<Option<ConcreteType>> = metadata
            .output_types
            .iter()
            .enumerate()
            .map(|(index, expression_type)| {
                try_concrete(
                    expression_type,
                    &self.generic_interner,
                    &mut self.concrete_interner,
                )
                .or_else(|| {
                    instructions.iter().find_map(|instruction| {
                        if let Instruction::ReturnDefinedCall {
                            function_identifier,
                            outputs,
                        } = instruction
                            && *function_identifier == metadata.function_identifier
                        {
                            return outputs
                                .get(index)
                                .and_then(|slot| slot_map.get(slot).cloned());
                        }
                        None
                    })
                })
            })
            .collect();

        vec![Variant {
            sub_function_identifier,
            slot_map,
            input_types,
            output_types,
        }]
    }

    /// Pass 1: records definite non-generic slot types (`Bind` > concrete signatures
    /// > explicit generic arguments > `ConditionalJump` boolean conditions).
    fn pass_definite(&mut self, instructions: &[ExpressionInstruction], slot_map: &mut SlotMap) {
        for instruction in instructions.iter() {
            if let ExpressionInstruction::Bind {
                slot, type_name, ..
            } = instruction
            {
                slot_map.insert(*slot, ConcreteType::Primitive(*type_name));
            }
        }

        for instruction in instructions.iter() {
            match instruction {
                ExpressionInstruction::Call {
                    function_name,
                    generic_arguments,
                    inputs,
                    outputs,
                } => {
                    if let Some(signature) = resolve_signature(
                        BuiltinFunction::Function(*function_name),
                        &mut self.generic_interner,
                    ) {
                        let parameter_identifiers: Vec<GenericIdentifier> = signature
                            .generics
                            .iter()
                            .map(|generic_parameter| generic_parameter.identifier)
                            .collect();
                        if parameter_identifiers.is_empty() {
                            self.apply_concrete_signature(
                                &signature.inputs,
                                &signature.outputs,
                                inputs,
                                outputs,
                                slot_map,
                            );
                        } else {
                            self.try_apply_explicit(
                                &parameter_identifiers,
                                &signature.inputs,
                                &signature.outputs,
                                generic_arguments,
                                inputs,
                                outputs,
                                function_name.has_tuple_index_input(),
                                slot_map,
                            );
                        }
                    }
                }
                ExpressionInstruction::SpecialCall {
                    function_name,
                    generic_arguments,
                    inputs,
                    outputs,
                } => {
                    if let Some(signature) = resolve_signature(
                        BuiltinFunction::Special(*function_name),
                        &mut self.generic_interner,
                    ) {
                        let parameter_identifiers: Vec<GenericIdentifier> = signature
                            .generics
                            .iter()
                            .map(|generic_parameter| generic_parameter.identifier)
                            .collect();
                        if parameter_identifiers.is_empty() {
                            self.apply_concrete_signature(
                                &signature.inputs,
                                &signature.outputs,
                                inputs,
                                outputs,
                                slot_map,
                            );
                        } else {
                            self.try_apply_explicit(
                                &parameter_identifiers,
                                &signature.inputs,
                                &signature.outputs,
                                generic_arguments,
                                inputs,
                                outputs,
                                false,
                                slot_map,
                            );
                        }
                    }
                }
                ExpressionInstruction::ConditionalJump { condition, .. } => {
                    slot_map
                        .entry(*condition)
                        .or_insert(ConcreteType::Primitive(PrimitiveType::Boolean));
                }
                _ => {}
            }
        }
    }

    /// Apply a fully-concrete (generic-free) signature to the slot map.
    fn apply_concrete_signature(
        &mut self,
        signature_inputs: &[TypeExpression],
        signature_outputs: &[TypeExpression],
        inputs: &[u64],
        outputs: &[u64],
        slot_map: &mut SlotMap,
    ) {
        for (slot, expression_type) in inputs.iter().zip(signature_inputs.iter()) {
            if let Some(concrete_type) = try_concrete(
                expression_type,
                &self.generic_interner,
                &mut self.concrete_interner,
            ) {
                slot_map.entry(*slot).or_insert(concrete_type);
            }
        }
        for (slot, expression_type) in outputs.iter().zip(signature_outputs) {
            if let Some(concrete_type) = try_concrete(
                expression_type,
                &self.generic_interner,
                &mut self.concrete_interner,
            ) {
                slot_map.entry(*slot).or_insert(concrete_type);
            }
        }
    }

    /// Applies explicit `generic_arguments` (e.g., `fn f<Int>(42)`).
    fn try_apply_explicit(
        &mut self,
        parameter_identifiers: &[GenericIdentifier],
        signature_inputs: &[TypeExpression],
        signature_outputs: &[TypeExpression],
        explicit: &[TypeExpression],
        inputs: &[u64],
        outputs: &[u64],
        has_tuple_index_input: bool,
        slot_map: &mut SlotMap,
    ) {
        if explicit.is_empty() {
            return;
        }
        let assignments: Vec<Option<ConcreteType>> = explicit
            .iter()
            .map(|type_expression| {
                try_concrete(
                    type_expression,
                    &self.generic_interner,
                    &mut self.concrete_interner,
                )
            })
            .collect();

        for (position, (slot, expression_type)) in
            inputs.iter().zip(signature_inputs.iter()).enumerate()
        {
            if has_tuple_index_input && position == 1 {
                continue;
            }
            if let Some(concrete_type) = substitute(
                expression_type,
                parameter_identifiers,
                &assignments,
                &self.generic_interner,
                &mut self.concrete_interner,
            ) {
                slot_map.entry(*slot).or_insert(concrete_type);
            }
        }
        for (slot, expression_type) in outputs.iter().zip(signature_outputs) {
            if let Some(concrete_type) = substitute(
                expression_type,
                parameter_identifiers,
                &assignments,
                &self.generic_interner,
                &mut self.concrete_interner,
            ) {
                slot_map.entry(*slot).or_insert(concrete_type);
            }
        }
    }

    /// Pass 2: iteratively propagates generic parameter bindings until `slot_map`
    /// reaches a fixed point.
    fn pass_generic(&mut self, instructions: &[ExpressionInstruction], slot_map: &mut SlotMap) {
        loop {
            let snapshot = slot_map.clone();

            for instruction in instructions.iter() {
                match instruction {
                    ExpressionInstruction::Call {
                        function_name,
                        generic_arguments,
                        inputs,
                        outputs,
                    } => {
                        if let Some(signature) = resolve_signature(
                            BuiltinFunction::Function(*function_name),
                            &mut self.generic_interner,
                        ) {
                            let parameter_identifiers: Vec<GenericIdentifier> = signature
                                .generics
                                .iter()
                                .map(|generic_parameter| generic_parameter.identifier)
                                .collect();
                            if !parameter_identifiers.is_empty() {
                                self.infer_from_generic_signature(
                                    &parameter_identifiers,
                                    &signature.inputs,
                                    &signature.outputs,
                                    generic_arguments,
                                    inputs,
                                    outputs,
                                    Some(*function_name),
                                    slot_map,
                                );
                            }
                        }
                    }
                    ExpressionInstruction::SpecialCall {
                        function_name,
                        generic_arguments,
                        inputs,
                        outputs,
                    } => {
                        if let Some(signature) = resolve_signature(
                            BuiltinFunction::Special(*function_name),
                            &mut self.generic_interner,
                        ) {
                            let parameter_identifiers: Vec<GenericIdentifier> = signature
                                .generics
                                .iter()
                                .map(|generic_parameter| generic_parameter.identifier)
                                .collect();
                            if !parameter_identifiers.is_empty() {
                                self.infer_from_generic_signature(
                                    &parameter_identifiers,
                                    &signature.inputs,
                                    &signature.outputs,
                                    generic_arguments,
                                    inputs,
                                    outputs,
                                    None,
                                    slot_map,
                                );
                            }
                        }
                    }
                    ExpressionInstruction::DefinedCall {
                        function_identifier,
                        generic_arguments,
                        inputs,
                        outputs,
                    } => {
                        self.infer_from_defined_call(
                            *function_identifier,
                            generic_arguments,
                            inputs,
                            outputs,
                            slot_map,
                        );
                    }
                    _ => {}
                }
            }

            if *slot_map == snapshot {
                break;
            }
        }
    }

    /// Infer generic assignments from known slots, then fill remaining slots.
    fn infer_from_generic_signature(
        &mut self,
        parameter_identifiers: &[GenericIdentifier],
        signature_inputs: &[TypeExpression],
        signature_outputs: &[TypeExpression],
        explicit: &[TypeExpression],
        inputs: &[u64],
        outputs: &[u64],
        builtin_function: Option<Functions>,
        slot_map: &mut SlotMap,
    ) {
        let has_tuple_index_input = builtin_function.is_some_and(Functions::has_tuple_index_input);
        let uses_tuple_element_generic =
            builtin_function.is_some_and(Functions::uses_tuple_element_generic);

        // Explicit generic arguments take priority (constraint 3)
        if !explicit.is_empty() {
            self.try_apply_explicit(
                parameter_identifiers,
                signature_inputs,
                signature_outputs,
                explicit,
                inputs,
                outputs,
                has_tuple_index_input,
                slot_map,
            );
            return;
        }

        // Infer from already-known slots
        let mut assignments: Vec<Option<ConcreteType>> = vec![None; parameter_identifiers.len()];

        for (position, (slot, expression_type)) in
            inputs.iter().zip(signature_inputs.iter()).enumerate()
        {
            if has_tuple_index_input && position == 1 {
                continue;
            }
            if let Some(concrete_type) = slot_map.get(slot).cloned() {
                infer_generics(
                    expression_type,
                    &concrete_type,
                    parameter_identifiers,
                    &mut assignments,
                    &self.generic_interner,
                    &self.concrete_interner,
                );
            }
        }
        for (slot, expression_type) in outputs.iter().zip(signature_outputs) {
            if let Some(concrete_type) = slot_map.get(slot).cloned() {
                infer_generics(
                    expression_type,
                    &concrete_type,
                    parameter_identifiers,
                    &mut assignments,
                    &self.generic_interner,
                    &self.concrete_interner,
                );
            }
        }

        if uses_tuple_element_generic
            && let Some(Some(ConcreteType::Tuple(elements))) = assignments.first()
            && let Some(index) = inputs.get(1).map(|slot| *slot as usize)
            && let Some(element_identifier) = elements.get(index)
            && let Some(element_concrete) = self.concrete_interner.get(*element_identifier).cloned()
            && assignments.get(1).is_some_and(Option::is_none)
        {
            assignments[1] = Some(element_concrete);
        }

        // Fill remaining unknown slots using inferred assignments
        for (position, (slot, expression_type)) in
            inputs.iter().zip(signature_inputs.iter()).enumerate()
        {
            if has_tuple_index_input && position == 1 {
                continue;
            }
            if !slot_map.contains_key(slot)
                && let Some(concrete_type) = substitute(
                    expression_type,
                    parameter_identifiers,
                    &assignments,
                    &self.generic_interner,
                    &mut self.concrete_interner,
                )
            {
                slot_map.insert(*slot, concrete_type);
            }
        }
        for (slot, expression_type) in outputs.iter().zip(signature_outputs) {
            if !slot_map.contains_key(slot)
                && let Some(concrete_type) = substitute(
                    expression_type,
                    parameter_identifiers,
                    &assignments,
                    &self.generic_interner,
                    &mut self.concrete_interner,
                )
            {
                slot_map.insert(*slot, concrete_type);
            }
        }
    }

    /// Infer types for a DefinedCall from the callee's declared signature.
    fn infer_from_defined_call(
        &mut self,
        function_identifier: FunctionIdentifier,
        generic_arguments: &[TypeExpression],
        inputs: &[u64],
        outputs: &[u64],
        slot_map: &mut SlotMap,
    ) {
        let callee = self
            .expression_function_metadata
            .iter()
            .find(|(m, _)| m.function_identifier == function_identifier);

        let Some((callee_metadata, _)) = callee else {
            return;
        };

        let callee_inputs = callee_metadata.input_types.clone();
        let callee_outputs = callee_metadata.output_types.clone();
        let generic_identifiers = generic_identifiers_for(callee_metadata, &self.generic_interner);
        let mut assignments: Vec<Option<ConcreteType>> = generic_arguments
            .iter()
            .map(|expression_type| {
                try_concrete(
                    expression_type,
                    &self.generic_interner,
                    &mut self.concrete_interner,
                )
            })
            .collect();
        assignments.resize(generic_identifiers.len(), None);

        for (slot, formal) in inputs.iter().zip(&callee_inputs) {
            if let Some(actual) = slot_map.get(slot) {
                infer_generics(
                    formal,
                    actual,
                    &generic_identifiers,
                    &mut assignments,
                    &self.generic_interner,
                    &self.concrete_interner,
                );
            }
        }
        for (slot, formal) in outputs.iter().zip(&callee_outputs) {
            if let Some(actual) = slot_map.get(slot) {
                infer_generics(
                    formal,
                    actual,
                    &generic_identifiers,
                    &mut assignments,
                    &self.generic_interner,
                    &self.concrete_interner,
                );
            }
        }
        for (slot, formal) in inputs
            .iter()
            .zip(&callee_inputs)
            .chain(outputs.iter().zip(&callee_outputs))
        {
            if let Some(concrete_type) = substitute(
                formal,
                &generic_identifiers,
                &assignments,
                &self.generic_interner,
                &mut self.concrete_interner,
            ) {
                slot_map.entry(*slot).or_insert(concrete_type);
            }
        }
    }

    /// Lowers a single [`ExpressionInstruction`] to a [`ConcreteInstruction`]
    /// using the concrete slot assignments recorded in `variant`.
    fn concretize_instruction(
        &mut self,
        instruction: &ExpressionInstruction,
        variant: &Variant,
    ) -> Instruction<ConcreteType> {
        match instruction {
            Instruction::Bind {
                slot,
                type_name,
                value,
            } => Instruction::Bind {
                slot: *slot,
                type_name: *type_name,
                value: value.clone(),
            },
            Instruction::Call {
                function_name,
                generic_arguments,
                inputs,
                outputs,
            } => {
                let signature = resolve_signature(
                    BuiltinFunction::Function(*function_name),
                    &mut self.generic_interner,
                );
                let concrete_generics = if let Some(signature) = signature {
                    let parameter_identifiers: Vec<GenericIdentifier> = signature
                        .generics
                        .iter()
                        .map(|generic_parameter| generic_parameter.identifier)
                        .collect();
                    self.resolve_generic_argument(
                        &parameter_identifiers,
                        generic_arguments,
                        inputs,
                        outputs,
                        &signature.inputs,
                        &signature.outputs,
                        Some(*function_name),
                        &variant.slot_map,
                    )
                } else {
                    vec![]
                };
                Instruction::Call {
                    function_name: *function_name,
                    generic_arguments: concrete_generics.into_boxed_slice(),
                    inputs: inputs.clone(),
                    outputs: outputs.clone(),
                }
            }
            Instruction::SpecialCall {
                function_name,
                generic_arguments,
                inputs,
                outputs,
            } => {
                let signature = resolve_signature(
                    BuiltinFunction::Special(*function_name),
                    &mut self.generic_interner,
                );
                let concrete_generics = if let Some(signature) = signature {
                    let parameter_identifiers: Vec<GenericIdentifier> = signature
                        .generics
                        .iter()
                        .map(|generic_parameter| generic_parameter.identifier)
                        .collect();
                    self.resolve_generic_argument(
                        &parameter_identifiers,
                        generic_arguments,
                        inputs,
                        outputs,
                        &signature.inputs,
                        &signature.outputs,
                        None,
                        &variant.slot_map,
                    )
                } else {
                    vec![]
                };
                Instruction::SpecialCall {
                    function_name: *function_name,
                    generic_arguments: concrete_generics.into_boxed_slice(),
                    inputs: inputs.clone(),
                    outputs: outputs.clone(),
                }
            }
            Instruction::DefinedCall {
                function_identifier,
                generic_arguments,
                inputs,
                outputs,
            } => {
                let concrete_generics = self.resolve_defined_generic_arguments(
                    *function_identifier,
                    generic_arguments,
                    inputs,
                    outputs,
                    &variant.slot_map,
                );
                Instruction::DefinedCall {
                    function_identifier: *function_identifier,
                    generic_arguments: concrete_generics.into_boxed_slice(),
                    inputs: inputs.clone(),
                    outputs: outputs.clone(),
                }
            }
            Instruction::Jump { target_position } => Instruction::Jump {
                target_position: *target_position,
            },
            Instruction::ConditionalJump {
                condition,
                true_target_position,
                false_target_position,
            } => Instruction::ConditionalJump {
                condition: *condition,
                true_target_position: *true_target_position,
                false_target_position: *false_target_position,
            },
            Instruction::ReturnDefinedCall {
                function_identifier,
                outputs,
            } => Instruction::ReturnDefinedCall {
                function_identifier: *function_identifier,
                outputs: outputs.clone(),
            },
        }
    }

    fn resolve_defined_generic_arguments(
        &mut self,
        function_identifier: FunctionIdentifier,
        explicit: &[TypeExpression],
        inputs: &[u64],
        outputs: &[u64],
        slot_map: &SlotMap,
    ) -> Vec<ConcreteType> {
        let Some((callee, _)) = self
            .expression_function_metadata
            .iter()
            .find(|(metadata, _)| metadata.function_identifier == function_identifier)
        else {
            return Vec::new();
        };
        let callee = callee.clone();
        let generic_identifiers = generic_identifiers_for(&callee, &self.generic_interner);
        let mut assignments: Vec<Option<ConcreteType>> = explicit
            .iter()
            .map(|expression_type| {
                try_concrete(
                    expression_type,
                    &self.generic_interner,
                    &mut self.concrete_interner,
                )
            })
            .collect();
        assignments.resize(generic_identifiers.len(), None);
        for (slot, formal) in inputs
            .iter()
            .zip(&callee.input_types)
            .chain(outputs.iter().zip(&callee.output_types))
        {
            if let Some(actual) = slot_map.get(slot) {
                infer_generics(
                    formal,
                    actual,
                    &generic_identifiers,
                    &mut assignments,
                    &self.generic_interner,
                    &self.concrete_interner,
                );
            }
        }
        assignments
            .into_iter()
            .map(|value| value.expect("generic completeness checked before lowering"))
            .collect()
    }

    fn resolve_generic_argument(
        &mut self,
        parameter_identifiers: &[GenericIdentifier],
        explicit: &[TypeExpression],
        inputs: &[u64],
        outputs: &[u64],
        signature_inputs: &[TypeExpression],
        signature_outputs: &[TypeExpression],
        builtin_function: Option<Functions>,
        slot_map: &SlotMap,
    ) -> Vec<ConcreteType> {
        if parameter_identifiers.is_empty() {
            return vec![];
        }
        // Explicit generic arguments take priority (constraint 3)
        if !explicit.is_empty() {
            return explicit
                .iter()
                .map(|type_expression| {
                    try_concrete(
                        type_expression,
                        &self.generic_interner,
                        &mut self.concrete_interner,
                    )
                    .expect("explicit generic types checked before lowering")
                })
                .collect();
        }

        let has_tuple_index_input = builtin_function.is_some_and(Functions::has_tuple_index_input);
        let uses_tuple_element_generic =
            builtin_function.is_some_and(Functions::uses_tuple_element_generic);

        let mut assignments: Vec<Option<ConcreteType>> = vec![None; parameter_identifiers.len()];

        for (position, (slot, expression_type)) in
            inputs.iter().zip(signature_inputs.iter()).enumerate()
        {
            if has_tuple_index_input && position == 1 {
                continue;
            }
            if let Some(concrete_type) = slot_map.get(slot).cloned() {
                infer_generics(
                    expression_type,
                    &concrete_type,
                    parameter_identifiers,
                    &mut assignments,
                    &self.generic_interner,
                    &self.concrete_interner,
                );
            }
        }
        for (slot, expression_type) in outputs.iter().zip(signature_outputs) {
            if let Some(concrete_type) = slot_map.get(slot).cloned() {
                infer_generics(
                    expression_type,
                    &concrete_type,
                    parameter_identifiers,
                    &mut assignments,
                    &self.generic_interner,
                    &self.concrete_interner,
                );
            }
        }

        if uses_tuple_element_generic
            && let Some(Some(ConcreteType::Tuple(elements))) = assignments.first()
            && let Some(index) = inputs.get(1).map(|slot| *slot as usize)
            && let Some(element_identifier) = elements.get(index)
            && let Some(element_concrete) = self.concrete_interner.get(*element_identifier).cloned()
            && assignments.len() > 1
        {
            assignments[1] = Some(element_concrete);
        }

        assignments
            .into_iter()
            .map(|value| value.expect("generic completeness checked before lowering"))
            .collect()
    }
}
