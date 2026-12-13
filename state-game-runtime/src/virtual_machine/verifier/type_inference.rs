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
        ExpressionInstruction, FunctionIdentifier, Instruction, LoweredInstruction,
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
    MissingOutput {
        function_identifier: FunctionIdentifier,
        output: usize,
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
        _ => false,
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
            } => {
                if let Some(inner) = interner.get(*success_type_identifier) {
                    collect(inner, interner, found);
                }
                if let Some(inner) = interner.get(*error_type_identifier) {
                    collect(inner, interner, found);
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
    input_types: Vec<ConcreteType>,
    output_types: Vec<ConcreteType>,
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
            for (slot, _) in metadata.slot_types.iter().enumerate() {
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

                let slot_types: Vec<ConcreteType> = (0..maximum_slot as u64)
                    .map(|i| {
                        variant
                            .slot_map
                            .get(&i)
                            .cloned()
                            .unwrap_or(ConcreteType::Primitive(PrimitiveType::Unit))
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
                        input_types: variant.input_types.clone(),
                        output_types: variant.output_types.clone(),
                    },
                    concrete_instructions,
                ));
            }
        }

        Ok((result, self.generic_interner, self.concrete_interner))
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

        let input_types: Vec<ConcreteType> = metadata
            .input_types
            .iter()
            .enumerate()
            .map(|(i, _)| {
                slot_map
                    .get(&(i as u64))
                    .cloned()
                    .unwrap_or(ConcreteType::Primitive(PrimitiveType::Unit))
            })
            .collect();

        let output_types: Vec<ConcreteType> = metadata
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
                .unwrap_or(ConcreteType::Primitive(PrimitiveType::Unit))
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

        for (slot, expression_type) in inputs.iter().zip(signature_inputs.iter()) {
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
        slot_map: &mut SlotMap,
    ) {
        // Explicit generic arguments take priority (constraint 3)
        if !explicit.is_empty() {
            self.try_apply_explicit(
                parameter_identifiers,
                signature_inputs,
                signature_outputs,
                explicit,
                inputs,
                outputs,
                slot_map,
            );
            return;
        }

        // Infer from already-known slots
        let mut assignments: Vec<Option<ConcreteType>> = vec![None; parameter_identifiers.len()];

        for (slot, expression_type) in inputs.iter().zip(signature_inputs.iter()) {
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

        // Fill remaining unknown slots using inferred assignments
        for (slot, expression_type) in inputs.iter().zip(signature_inputs.iter()) {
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
            .map(|concrete_type| {
                concrete_type.unwrap_or(ConcreteType::Primitive(PrimitiveType::Unit))
            })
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
        slot_map: &SlotMap,
    ) -> Vec<ConcreteType> {
        if parameter_identifiers.is_empty() {
            return vec![];
        }
        // Explicit generic arguments take priority (constraint 3)
        if !explicit.is_empty() {
            return explicit
                .iter()
                .filter_map(|type_expression| {
                    try_concrete(
                        type_expression,
                        &self.generic_interner,
                        &mut self.concrete_interner,
                    )
                })
                .collect();
        }

        let mut assignments: Vec<Option<ConcreteType>> = vec![None; parameter_identifiers.len()];

        for (slot, expression_type) in inputs.iter().zip(signature_inputs.iter()) {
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

        assignments
            .into_iter()
            .map(|option| option.unwrap_or(ConcreteType::Primitive(PrimitiveType::Unit)))
            .collect()
    }
}
