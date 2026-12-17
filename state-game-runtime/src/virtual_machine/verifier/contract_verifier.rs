//! Replacement contract verifier for lowered concrete instructions and metadata.
//!
//! # Intent
//! Verifies slot bounds, CFG-based definite initialization, built-in and defined
//! call signatures, jump targets, and `ReturnDefinedCall` function identity.
//!
//! # Exclusions
//! - Definite initialization is checked across every reachable CFG path.
//! - Intentionally allows functions to terminate by reaching the end of the
//!   instruction stream without requiring `ReturnDefinedCall`.
//! - Checks `DefinedCall.generic_arguments` against retained generic arity. The
//!   runtime body does not inspect these arguments; call-site type inference
//!   and concrete input/output contracts establish their static validity.

use std::sync::Arc;

use super::super::{
    instruction::{
        ConcreteInstruction, FunctionIdentifier, Functions, Instruction, Literal,
        LoweredInstruction, Slot, VerifiedInstruction,
    },
    types::{
        ConcreteType, ConcreteTypeInterner, GenericTypeInterner, PrimitiveType, TypeExpression,
    },
    verifier::{
        signature::{BuiltinFunction, resolve_signature},
        virtual_machine_instruction_metadata::ConcreteFunctionMetadata,
    },
};

/// Structured contract and type-checking diagnostics produced by [`ContractVerifier::verify`].
#[derive(Debug, PartialEq, Eq, Clone)]
pub(crate) enum VerifyError {
    UnboundSlot {
        instruction_pointer: usize,
        slot: Slot,
    },
    SlotOutOfBounds {
        instruction_pointer: usize,
        slot: Slot,
        slot_count: usize,
    },
    TypeMismatch {
        instruction_pointer: usize,
        slot: Slot,
        expected: ConcreteType,
        found: ConcreteType,
    },
    SignatureTypeMismatch {
        instruction_pointer: usize,
        slot: Slot,
        expected: TypeExpression,
        found: ConcreteType,
    },
    InvalidLiteral {
        instruction_pointer: usize,
        slot: Slot,
    },
    JumpOutOfBounds {
        instruction_pointer: usize,
        target: usize,
    },
    ArgumentCountMismatch {
        instruction_pointer: usize,
        expected: usize,
        found: usize,
    },
    OutputCountMismatch {
        instruction_pointer: usize,
        expected: usize,
        found: usize,
    },
    GenericArgumentCountMismatch {
        function_identifier: FunctionIdentifier,
        instruction_pointer: usize,
        expected: usize,
        found: usize,
    },
    UnknownBuiltinFunction {
        instruction_pointer: usize,
    },
    CanNotFoundDefinedFunction {
        instruction_pointer: usize,
        function_identifier: FunctionIdentifier,
    },
    DefinedFunctionArgumentCountMismatch {
        instruction_pointer: usize,
        expected: usize,
        found: usize,
    },
    DefinedFunctionReturnCountMismatch {
        instruction_pointer: usize,
        expected: usize,
        found: usize,
    },
    ReturnFunctionMismatch {
        instruction_pointer: usize,
        expected: FunctionIdentifier,
        found: FunctionIdentifier,
    },
    ExpectedTupleType {
        instruction_pointer: usize,
        found: ConcreteType,
    },
    TupleIndexOutOfBounds {
        instruction_pointer: usize,
        index: usize,
        length: usize,
    },
    TupleElementTypeMismatch {
        instruction_pointer: usize,
        index: usize,
        expected: ConcreteType,
        found: ConcreteType,
    },
    MissingReturn {
        function_identifier: FunctionIdentifier,
        instruction_pointer: usize,
        output_count: usize,
    },
}

/// Replacement verifier for contracts on concrete instructions and function metadata.
///
/// # Contract
/// - Execution must be refused whenever [`ContractVerifier::verify`] returns
///   one or more [`VerifyError`] entries.
/// - `write_slot` marks destination slots initialized even after recording a
///   `TypeMismatch` so subsequent instructions can still be validated in one pass.
pub(super) struct ContractVerifier {
    functions: Arc<[(ConcreteFunctionMetadata, Arc<[LoweredInstruction]>)]>,
    /// Shared interner used to resolve nested [`TypeExpression`] IDs.
    generic_interner: GenericTypeInterner,
    /// Shared interner used to resolve nested [`ConcreteType`] IDs.
    concrete_interner: ConcreteTypeInterner,
}

impl ContractVerifier {
    /// Creates a [`ContractVerifier`] over lowered `functions` and their type interners.
    pub(super) fn new(
        functions: Arc<[(ConcreteFunctionMetadata, Arc<[LoweredInstruction]>)]>,
        generic_interner: GenericTypeInterner,
        concrete_interner: ConcreteTypeInterner,
    ) -> Self {
        Self {
            functions,
            generic_interner,
            concrete_interner,
        }
    }

    /// Checks every function body against its concrete metadata and returns all errors.
    pub(super) fn verify(
        &self,
    ) -> Result<Vec<(ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)>, Vec<VerifyError>> {
        let mut errors = Vec::new();
        for (metadata, instructions) in self.functions.iter() {
            self.verify_function(metadata, instructions, &mut errors);
        }
        if !errors.is_empty() {
            return Err(errors);
        }

        Ok(self
            .functions
            .iter()
            .map(|(metadata, instructions)| {
                let verified_instructions = instructions
                    .iter()
                    .cloned()
                    .map(|instruction| {
                        VerifiedInstruction::from_verified(instruction.into_instruction())
                    })
                    .collect::<Vec<_>>();
                (metadata.clone(), Arc::from(verified_instructions))
            })
            .collect())
    }

    /// Performs a linear single-pass contract check over `instructions`.
    ///
    /// # Assumptions
    /// - Input slots occupy contiguous indices `0..metadata.input_types.len()`.
    /// - Built-in signatures are resolved into a cloned `temporary_interner` per
    ///   call so `verify(&self)` stays immutable while supporting nested types.
    fn verify_function(
        &self,
        metadata: &ConcreteFunctionMetadata,
        instructions: &[LoweredInstruction],
        errors: &mut Vec<VerifyError>,
    ) {
        if !metadata.output_types.is_empty() && concrete_can_reach_end(instructions) {
            errors.push(VerifyError::MissingReturn {
                function_identifier: metadata.function_identifier,
                instruction_pointer: instructions.len(),
                output_count: metadata.output_types.len(),
            });
        }
        let mut entry_initialized = vec![false; metadata.slot_types.len()];

        // Seed input slots as initialized.
        for i in 0..metadata.input_types.len() {
            match (metadata.slot_types.get(i), entry_initialized.get_mut(i)) {
                (Some(slot_type), Some(bound)) => {
                    *bound = true;
                    if slot_type != &metadata.input_types[i] {
                        errors.push(VerifyError::TypeMismatch {
                            instruction_pointer: 0,
                            slot: i as Slot,
                            expected: metadata.input_types[i].clone(),
                            found: slot_type.clone(),
                        });
                    }
                }
                _ => errors.push(VerifyError::SlotOutOfBounds {
                    instruction_pointer: 0,
                    slot: i as Slot,
                    slot_count: metadata.slot_types.len(),
                }),
            }
        }

        let initialized_at = definite_initialization_states(metadata, instructions);

        for (instruction_pointer, instruction) in instructions.iter().enumerate() {
            let mut initialized = initialized_at
                .get(instruction_pointer)
                .cloned()
                .flatten()
                .unwrap_or_else(|| vec![true; metadata.slot_types.len()]);
            let instruction = instruction.as_instruction();
            match instruction {
                Instruction::Bind {
                    slot,
                    type_name,
                    value,
                } => {
                    if !literal_matches_type(value, type_name) {
                        errors.push(VerifyError::InvalidLiteral {
                            instruction_pointer,
                            slot: *slot,
                        });
                    }
                    self.write_slot(
                        metadata,
                        &mut initialized,
                        instruction_pointer,
                        *slot,
                        &ConcreteType::Primitive(*type_name),
                        errors,
                    );
                }
                Instruction::Call {
                    function_name,
                    generic_arguments,
                    inputs,
                    outputs,
                } => {
                    let mut temporary_interner = self.generic_interner.clone();
                    let Some(signature) = resolve_signature(
                        BuiltinFunction::Function(*function_name),
                        &mut temporary_interner,
                    ) else {
                        errors.push(VerifyError::UnknownBuiltinFunction {
                            instruction_pointer,
                        });
                        continue;
                    };
                    self.verify_generic_count(
                        metadata.function_identifier,
                        instruction_pointer,
                        signature.generics.len(),
                        generic_arguments.len(),
                        errors,
                    );
                    if function_name.is_tuple_function() {
                        self.verify_tuple_contract(
                            *function_name,
                            instruction_pointer,
                            inputs,
                            generic_arguments,
                            errors,
                        );
                    }
                    self.verify_inputs(
                        metadata,
                        &initialized,
                        instruction_pointer,
                        inputs,
                        &signature.inputs,
                        &signature.generics,
                        generic_arguments,
                        function_name.has_tuple_index_input(),
                        &temporary_interner,
                        errors,
                    );
                    self.verify_outputs(
                        metadata,
                        &mut initialized,
                        instruction_pointer,
                        outputs,
                        &signature.outputs,
                        &signature.generics,
                        generic_arguments,
                        &temporary_interner,
                        errors,
                    );
                }
                Instruction::SpecialCall {
                    function_name,
                    generic_arguments,
                    inputs,
                    outputs,
                } => {
                    let mut temporary_interner = self.generic_interner.clone();
                    let Some(signature) = resolve_signature(
                        BuiltinFunction::Special(*function_name),
                        &mut temporary_interner,
                    ) else {
                        errors.push(VerifyError::UnknownBuiltinFunction {
                            instruction_pointer,
                        });
                        continue;
                    };
                    self.verify_generic_count(
                        metadata.function_identifier,
                        instruction_pointer,
                        signature.generics.len(),
                        generic_arguments.len(),
                        errors,
                    );
                    self.verify_inputs(
                        metadata,
                        &initialized,
                        instruction_pointer,
                        inputs,
                        &signature.inputs,
                        &signature.generics,
                        generic_arguments,
                        false,
                        &temporary_interner,
                        errors,
                    );
                    self.verify_outputs(
                        metadata,
                        &mut initialized,
                        instruction_pointer,
                        outputs,
                        &signature.outputs,
                        &signature.generics,
                        generic_arguments,
                        &temporary_interner,
                        errors,
                    );
                }
                Instruction::DefinedCall {
                    function_identifier,
                    generic_arguments,
                    inputs,
                    outputs,
                } => match self.find_function(*function_identifier) {
                    None => errors.push(VerifyError::CanNotFoundDefinedFunction {
                        instruction_pointer,
                        function_identifier: *function_identifier,
                    }),
                    Some((callee, _)) => {
                        self.verify_generic_count(
                            metadata.function_identifier,
                            instruction_pointer,
                            callee.generic_parameters.len(),
                            generic_arguments.len(),
                            errors,
                        );
                        if inputs.len() != callee.input_types.len() {
                            errors.push(VerifyError::DefinedFunctionArgumentCountMismatch {
                                instruction_pointer,
                                expected: callee.input_types.len(),
                                found: inputs.len(),
                            });
                        } else {
                            for (slot, expected) in inputs.iter().zip(&callee.input_types) {
                                self.read_slot(
                                    metadata,
                                    &initialized,
                                    instruction_pointer,
                                    *slot,
                                    expected,
                                    errors,
                                );
                            }
                        }
                        if outputs.len() != callee.output_types.len() {
                            errors.push(VerifyError::DefinedFunctionReturnCountMismatch {
                                instruction_pointer,
                                expected: callee.output_types.len(),
                                found: outputs.len(),
                            });
                        } else {
                            for (slot, expected) in outputs.iter().zip(&callee.output_types) {
                                self.write_slot(
                                    metadata,
                                    &mut initialized,
                                    instruction_pointer,
                                    *slot,
                                    expected,
                                    errors,
                                );
                            }
                        }
                    }
                },
                Instruction::Jump { target_position } => {
                    if *target_position >= instructions.len() {
                        errors.push(VerifyError::JumpOutOfBounds {
                            instruction_pointer,
                            target: *target_position,
                        });
                    }
                }
                Instruction::ConditionalJump {
                    condition,
                    true_target_position,
                    false_target_position,
                } => {
                    self.read_slot(
                        metadata,
                        &initialized,
                        instruction_pointer,
                        *condition,
                        &ConcreteType::Primitive(PrimitiveType::Boolean),
                        errors,
                    );
                    for target in [true_target_position, false_target_position] {
                        if *target >= instructions.len() {
                            errors.push(VerifyError::JumpOutOfBounds {
                                instruction_pointer,
                                target: *target,
                            });
                        }
                    }
                }
                Instruction::ReturnDefinedCall {
                    function_identifier,
                    outputs,
                } => {
                    if *function_identifier != metadata.function_identifier {
                        errors.push(VerifyError::ReturnFunctionMismatch {
                            instruction_pointer,
                            expected: metadata.function_identifier,
                            found: *function_identifier,
                        });
                    }
                    match self.find_function(*function_identifier) {
                        None => errors.push(VerifyError::CanNotFoundDefinedFunction {
                            instruction_pointer,
                            function_identifier: *function_identifier,
                        }),
                        Some((callee, _)) => {
                            if outputs.len() != callee.output_types.len() {
                                errors.push(VerifyError::DefinedFunctionReturnCountMismatch {
                                    instruction_pointer,
                                    expected: callee.output_types.len(),
                                    found: outputs.len(),
                                });
                            } else {
                                for (slot, expected) in outputs.iter().zip(&callee.output_types) {
                                    self.read_slot(
                                        metadata,
                                        &initialized,
                                        instruction_pointer,
                                        *slot,
                                        expected,
                                        errors,
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn find_function(
        &self,
        function_identifier: FunctionIdentifier,
    ) -> Option<(&ConcreteFunctionMetadata, &[LoweredInstruction])> {
        self.functions
            .iter()
            .find(|(metadata, _)| metadata.function_identifier == function_identifier)
            .map(|(metadata, body)| (metadata, body.as_ref()))
    }

    fn verify_generic_count(
        &self,
        function_identifier: FunctionIdentifier,
        instruction_pointer: usize,
        expected: usize,
        found: usize,
        errors: &mut Vec<VerifyError>,
    ) {
        if expected != found {
            errors.push(VerifyError::GenericArgumentCountMismatch {
                function_identifier,
                instruction_pointer,
                expected,
                found,
            });
        }
    }

    fn verify_tuple_contract(
        &self,
        function_name: Functions,
        instruction_pointer: usize,
        inputs: &[Slot],
        generic_arguments: &[ConcreteType],
        errors: &mut Vec<VerifyError>,
    ) {
        let Some(first_generic) = generic_arguments.first() else {
            return;
        };
        let ConcreteType::Tuple(elements) = first_generic else {
            errors.push(VerifyError::ExpectedTupleType {
                instruction_pointer,
                found: first_generic.clone(),
            });
            return;
        };
        if !function_name.has_tuple_index_input() {
            return;
        }
        let Some(&index_slot) = inputs.get(1) else {
            return;
        };
        let index = index_slot as usize;
        let Some(expected_identifier) = elements.get(index) else {
            errors.push(VerifyError::TupleIndexOutOfBounds {
                instruction_pointer,
                index,
                length: elements.len(),
            });
            return;
        };
        if function_name.uses_tuple_element_generic()
            && let Some(expected_element) = self.concrete_interner.get(*expected_identifier)
            && let Some(found_element) = generic_arguments.get(1)
            && expected_element != found_element
        {
            errors.push(VerifyError::TupleElementTypeMismatch {
                instruction_pointer,
                index,
                expected: expected_element.clone(),
                found: found_element.clone(),
            });
        }
    }

    fn verify_inputs(
        &self,
        metadata: &ConcreteFunctionMetadata,
        initialized: &[bool],
        instruction_pointer: usize,
        inputs: &[Slot],
        expected: &[TypeExpression],
        generics: &[crate::virtual_machine::types::GenericParameter],
        arguments: &[ConcreteType],
        has_tuple_index_input: bool,
        generic_interner: &GenericTypeInterner,
        errors: &mut Vec<VerifyError>,
    ) {
        if inputs.len() != expected.len() {
            errors.push(VerifyError::ArgumentCountMismatch {
                instruction_pointer,
                expected: expected.len(),
                found: inputs.len(),
            });
            return;
        }
        for (position, (slot, expected_type)) in inputs.iter().zip(expected).enumerate() {
            if has_tuple_index_input && position == 1 {
                continue;
            }
            let Some(found) = metadata.slot_types.get(*slot as usize) else {
                self.bad_slot(metadata, instruction_pointer, *slot, errors);
                continue;
            };
            if !initialized.get(*slot as usize).copied().unwrap_or(false) {
                errors.push(VerifyError::UnboundSlot {
                    instruction_pointer,
                    slot: *slot,
                });
            } else if !self.type_compatible(
                found,
                expected_type,
                generics,
                arguments,
                generic_interner,
            ) {
                errors.push(VerifyError::SignatureTypeMismatch {
                    instruction_pointer,
                    slot: *slot,
                    expected: expected_type.clone(),
                    found: found.clone(),
                });
            }
        }
    }

    fn verify_outputs(
        &self,
        metadata: &ConcreteFunctionMetadata,
        initialized: &mut [bool],
        instruction_pointer: usize,
        outputs: &[Slot],
        expected: &[TypeExpression],
        generics: &[crate::virtual_machine::types::GenericParameter],
        arguments: &[ConcreteType],
        generic_interner: &GenericTypeInterner,
        errors: &mut Vec<VerifyError>,
    ) {
        if outputs.len() != expected.len() {
            errors.push(VerifyError::OutputCountMismatch {
                instruction_pointer,
                expected: expected.len(),
                found: outputs.len(),
            });
        }
        for (index, slot) in outputs.iter().enumerate() {
            let Some(found) = metadata.slot_types.get(*slot as usize) else {
                self.bad_slot(metadata, instruction_pointer, *slot, errors);
                continue;
            };
            if let Some(expected_type) = expected.get(index)
                && !self.type_compatible(
                    found,
                    expected_type,
                    generics,
                    arguments,
                    generic_interner,
                )
            {
                errors.push(VerifyError::SignatureTypeMismatch {
                    instruction_pointer,
                    slot: *slot,
                    expected: expected_type.clone(),
                    found: found.clone(),
                });
            }
            self.write_slot(
                metadata,
                initialized,
                instruction_pointer,
                *slot,
                found,
                errors,
            );
        }
    }

    fn read_slot(
        &self,
        metadata: &ConcreteFunctionMetadata,
        initialized: &[bool],
        instruction_pointer: usize,
        slot: Slot,
        expected: &ConcreteType,
        errors: &mut Vec<VerifyError>,
    ) {
        let Some(found) = metadata.slot_types.get(slot as usize) else {
            self.bad_slot(metadata, instruction_pointer, slot, errors);
            return;
        };
        if !initialized.get(slot as usize).copied().unwrap_or(false) {
            errors.push(VerifyError::UnboundSlot {
                instruction_pointer,
                slot,
            });
        } else if found != expected {
            errors.push(VerifyError::TypeMismatch {
                instruction_pointer,
                slot,
                expected: expected.clone(),
                found: found.clone(),
            });
        }
    }

    fn write_slot(
        &self,
        metadata: &ConcreteFunctionMetadata,
        initialized: &mut [bool],
        instruction_pointer: usize,
        slot: Slot,
        attempted: &ConcreteType,
        errors: &mut Vec<VerifyError>,
    ) {
        let Some(expected) = metadata.slot_types.get(slot as usize) else {
            self.bad_slot(metadata, instruction_pointer, slot, errors);
            return;
        };
        if expected != attempted {
            errors.push(VerifyError::TypeMismatch {
                instruction_pointer,
                slot,
                expected: expected.clone(),
                found: attempted.clone(),
            });
        }
        if let Some(bound) = initialized.get_mut(slot as usize) {
            *bound = true;
        }
    }

    fn bad_slot(
        &self,
        metadata: &ConcreteFunctionMetadata,
        instruction_pointer: usize,
        slot: Slot,
        errors: &mut Vec<VerifyError>,
    ) {
        errors.push(VerifyError::SlotOutOfBounds {
            instruction_pointer,
            slot,
            slot_count: metadata.slot_types.len(),
        });
    }

    /// Check if a `ConcreteType` matches a `TypeExpression` given generic bindings.
    ///
    /// `generics` — the formal generic parameters of the signature.
    /// `arguments` — the concrete types supplied for each generic, positionally.
    fn type_compatible(
        &self,
        found: &ConcreteType,
        expected: &TypeExpression,
        generics: &[crate::virtual_machine::types::GenericParameter],
        arguments: &[ConcreteType],
        generic_interner: &GenericTypeInterner,
    ) -> bool {
        match expected {
            TypeExpression::Generic(generic_identifier) => generics
                .iter()
                .position(|generic_parameter| &generic_parameter.identifier == generic_identifier)
                .and_then(|position| arguments.get(position))
                .is_some_and(|argument| found == argument),
            TypeExpression::Primitive(p) => {
                matches!(found, ConcreteType::Primitive(f) if f == p)
            }
            TypeExpression::Vector(inner_generic_type_identifier) => {
                let ConcreteType::Vector(inner_non_generic_type_identifier) = found else {
                    return false;
                };
                let Some(inner_concrete_type) = self
                    .concrete_interner
                    .get(*inner_non_generic_type_identifier)
                else {
                    return false;
                };
                let Some(inner_type_expression) =
                    generic_interner.get(*inner_generic_type_identifier)
                else {
                    return false;
                };
                self.type_compatible(
                    inner_concrete_type,
                    inner_type_expression,
                    generics,
                    arguments,
                    generic_interner,
                )
            }
            TypeExpression::Option(inner_generic_type_identifier) => {
                let ConcreteType::Option(inner_non_generic_type_identifier) = found else {
                    return false;
                };
                let Some(inner_concrete_type) = self
                    .concrete_interner
                    .get(*inner_non_generic_type_identifier)
                else {
                    return false;
                };
                let Some(inner_type_expression) =
                    generic_interner.get(*inner_generic_type_identifier)
                else {
                    return false;
                };
                self.type_compatible(
                    inner_concrete_type,
                    inner_type_expression,
                    generics,
                    arguments,
                    generic_interner,
                )
            }
            TypeExpression::Result {
                ok: ok_generic_type_identifier,
                error: error_generic_type_identifier,
            } => {
                let ConcreteType::Result {
                    ok: ok_non_generic_type_identifier,
                    error: error_non_generic_type_identifier,
                } = found
                else {
                    return false;
                };
                let Some(ok_concrete_type) =
                    self.concrete_interner.get(*ok_non_generic_type_identifier)
                else {
                    return false;
                };
                let Some(error_concrete_type) = self
                    .concrete_interner
                    .get(*error_non_generic_type_identifier)
                else {
                    return false;
                };
                let Some(ok_type_expression) = generic_interner.get(*ok_generic_type_identifier)
                else {
                    return false;
                };
                let Some(error_type_expression) =
                    generic_interner.get(*error_generic_type_identifier)
                else {
                    return false;
                };
                self.type_compatible(
                    ok_concrete_type,
                    ok_type_expression,
                    generics,
                    arguments,
                    generic_interner,
                ) && self.type_compatible(
                    error_concrete_type,
                    error_type_expression,
                    generics,
                    arguments,
                    generic_interner,
                )
            }
            TypeExpression::Map {
                key: key_generic_type_identifier,
                value: value_generic_type_identifier,
            } => {
                let ConcreteType::Map {
                    key: key_non_generic_type_identifier,
                    value: value_non_generic_type_identifier,
                } = found
                else {
                    return false;
                };
                let Some(key_concrete_type) =
                    self.concrete_interner.get(*key_non_generic_type_identifier)
                else {
                    return false;
                };
                let Some(value_concrete_type) = self
                    .concrete_interner
                    .get(*value_non_generic_type_identifier)
                else {
                    return false;
                };
                let Some(key_type_expression) = generic_interner.get(*key_generic_type_identifier)
                else {
                    return false;
                };
                let Some(value_type_expression) =
                    generic_interner.get(*value_generic_type_identifier)
                else {
                    return false;
                };
                self.type_compatible(
                    key_concrete_type,
                    key_type_expression,
                    generics,
                    arguments,
                    generic_interner,
                ) && self.type_compatible(
                    value_concrete_type,
                    value_type_expression,
                    generics,
                    arguments,
                    generic_interner,
                )
            }
            TypeExpression::Tuple(generic_elements) => {
                let ConcreteType::Tuple(concrete_elements) = found else {
                    return false;
                };
                if generic_elements.len() != concrete_elements.len() {
                    return false;
                }
                for (generic_identifier, non_generic_identifier) in
                    generic_elements.iter().zip(concrete_elements.iter())
                {
                    let Some(element_concrete_type) =
                        self.concrete_interner.get(*non_generic_identifier)
                    else {
                        return false;
                    };
                    let Some(element_type_expression) = generic_interner.get(*generic_identifier)
                    else {
                        return false;
                    };
                    if !self.type_compatible(
                        element_concrete_type,
                        element_type_expression,
                        generics,
                        arguments,
                        generic_interner,
                    ) {
                        return false;
                    }
                }
                true
            }
        }
    }
}

/// Computes definitely initialized slots at each reachable instruction. Join
/// points use intersection, so a slot is initialized only when every incoming
/// path initialized it.
fn definite_initialization_states(
    metadata: &ConcreteFunctionMetadata,
    instructions: &[LoweredInstruction],
) -> Vec<Option<Vec<bool>>> {
    let mut states = vec![None; instructions.len()];
    if instructions.is_empty() {
        return states;
    }
    let mut entry = vec![false; metadata.slot_types.len()];
    for bound in entry.iter_mut().take(metadata.input_types.len()) {
        *bound = true;
    }
    states[0] = Some(entry);
    let mut pending = std::collections::VecDeque::from([0usize]);
    while let Some(ip) = pending.pop_front() {
        let Some(mut outgoing) = states[ip].clone() else {
            continue;
        };
        let instruction = instructions[ip].as_instruction();
        match instruction {
            Instruction::Bind { slot, .. } => mark_initialized(&mut outgoing, *slot),
            Instruction::Call { outputs, .. } | Instruction::SpecialCall { outputs, .. } => {
                for slot in outputs {
                    mark_initialized(&mut outgoing, *slot);
                }
            }
            Instruction::DefinedCall { outputs, .. } => {
                for slot in outputs {
                    mark_initialized(&mut outgoing, *slot);
                }
            }
            _ => {}
        }
        let successors: Vec<usize> = match instruction {
            Instruction::ReturnDefinedCall { .. } => vec![],
            Instruction::Jump { target_position } => vec![*target_position],
            Instruction::ConditionalJump {
                true_target_position,
                false_target_position,
                ..
            } => vec![*true_target_position, *false_target_position],
            _ => vec![ip + 1],
        };
        for next in successors
            .into_iter()
            .filter(|next| *next < instructions.len())
        {
            let changed = match &mut states[next] {
                None => {
                    states[next] = Some(outgoing.clone());
                    true
                }
                Some(existing) => {
                    let mut changed = false;
                    for (current, incoming) in existing.iter_mut().zip(&outgoing) {
                        let joined = *current && *incoming;
                        if joined != *current {
                            *current = joined;
                            changed = true;
                        }
                    }
                    changed
                }
            };
            if changed {
                pending.push_back(next);
            }
        }
    }
    states
}

fn mark_initialized(state: &mut [bool], slot: Slot) {
    if let Some(initialized) = state.get_mut(slot as usize) {
        *initialized = true;
    }
}

fn concrete_can_reach_end(instructions: &[LoweredInstruction]) -> bool {
    let mut pending = vec![0usize];
    let mut seen = std::collections::HashSet::new();
    while let Some(ip) = pending.pop() {
        if ip >= instructions.len() {
            return true;
        }
        if !seen.insert(ip) {
            continue;
        }
        match instructions[ip].as_instruction() {
            Instruction::ReturnDefinedCall { .. } => {}
            Instruction::Jump { target_position } => pending.push(*target_position),
            Instruction::ConditionalJump {
                true_target_position,
                false_target_position,
                ..
            } => {
                pending.push(*true_target_position);
                pending.push(*false_target_position);
            }
            _ => pending.push(ip + 1),
        }
    }
    false
}

fn literal_matches_type(literal: &Literal, primitive_type: &PrimitiveType) -> bool {
    matches!(
        (literal, primitive_type),
        (Literal::Unit, PrimitiveType::Unit)
            | (Literal::Integer(_), PrimitiveType::Integer)
            | (Literal::Float(_), PrimitiveType::Float)
            | (Literal::Boolean(_), PrimitiveType::Boolean)
            | (Literal::Character(_), PrimitiveType::Character)
            | (Literal::String(_), PrimitiveType::String)
    )
}
