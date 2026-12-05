//! Legacy linear instruction verifier checking concrete slot types, built-in
//! signatures, jump bounds, and return contracts.
//!
//! # Intent
//! Retained for compatibility alongside the replacement [`contract_verifier`](super::contract_verifier).
//! Accumulates all diagnostics across a function body rather than failing fast.
//!
//! # Exclusions
//! - Intentionally does not construct a CFG or merge initialization state across
//!   branches; runtime slot reads guard against uninitialized paths via
//!   `TrapReason::UninitializedSlotTrap`.
//! - Intentionally does not require `ReturnDefinedCall` at the end of every
//!   execution path (falling off the end of instructions is a normal halt).
//! - Intentionally ignores `DefinedCall.generic_arguments` at verification time
//!   because user-defined functions cannot inspect generic types directly.

use std::sync::Arc;

use crate::runtime_task::{
    instruction::{
        ConcreteInstruction, FunctionIdentifier, FunctionSignature, Instruction, Literal, Slot,
    },
    types::{
        ConcreteType, ConcreteTypeInterner, GenericTypeInterner, PrimitiveType, TypeExpression,
    },
    verifier::{
        signature::{BuiltinFunction, resolve_signature},
        virtual_machine_instruction_metadata::ConcreteFunctionMetadata,
    },
};

/// Structured contract and type-checking diagnostics produced by [`InstructionVerifier::verify`].
#[derive(Debug, PartialEq, Eq, Clone)]
pub enum VerifyError {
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
    GenericArgumentCountMismatch {
        instruction_pointer: usize,
        expected: usize,
        found: usize,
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
}

/// Verifies lowered [`ConcreteInstruction`] streams against [`ConcreteFunctionMetadata`].
///
/// # Contract
/// - Callers must reject execution whenever [`InstructionVerifier::verify`]
///   returns a non-empty error list.
/// - Even when a write triggers `TypeMismatch`, the destination slot is marked
///   initialized so subsequent instructions continue checking and report additional
///   diagnostics in one pass.
pub struct InstructionVerifier {
    functions: Arc<[(ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)]>,
    /// Shared interner used to resolve pre-existing nested [`TypeExpression`] IDs.
    generic_interner: GenericTypeInterner,
    /// Shared interner used to resolve nested [`ConcreteType`] IDs.
    concrete_interner: ConcreteTypeInterner,
}

impl InstructionVerifier {
    /// Creates an [`InstructionVerifier`] over concrete `functions` and their
    /// corresponding type interners.
    pub fn new(
        functions: Arc<[(ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)]>,
        generic_interner: GenericTypeInterner,
        concrete_interner: ConcreteTypeInterner,
    ) -> Self {
        Self {
            functions,
            generic_interner,
            concrete_interner,
        }
    }

    /// Checks every function body against its concrete metadata and returns all
    /// accumulated [`VerifyError`] diagnostics.
    pub fn verify(&self) -> Vec<VerifyError> {
        let mut errors = Vec::new();
        for (metadata, instructions) in self.functions.iter() {
            self.verify_function(metadata, instructions, &mut errors);
        }
        errors
    }

    /// Performs a linear single-pass check over `instructions`.
    ///
    /// # Assumptions
    /// - Input parameters occupy contiguous slots `0..metadata.input_types.len()`.
    /// - Built-in signatures are resolved into a cloned `temporary_interner` per
    ///   call and passed into `verify_inputs`/`type_compatible` so newly interned
    ///   nested signature types stay valid while keeping `verify(&self)` immutable.
    fn verify_function(
        &self,
        metadata: &ConcreteFunctionMetadata,
        instructions: &[ConcreteInstruction],
        errors: &mut Vec<VerifyError>,
    ) {
        let mut initialized = vec![false; metadata.slot_types.len()];

        // Seed input slots as initialized.
        for i in 0..metadata.input_types.len() {
            match (metadata.slot_types.get(i), initialized.get_mut(i)) {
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

        for (instruction_pointer, instruction) in instructions.iter().enumerate() {
            match instruction {
                Instruction::Bind {
                    slot,
                    type_name,
                    value,
                } => {
                    if !literal_matches_type(value, type_name) {
                        errors.push(VerifyError::InvalidLiteral {
                            instruction_pointer: instruction_pointer,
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
                    output,
                } => {
                    let mut temporary_interner = self.generic_interner.clone();
                    let signature = resolve_signature(
                        BuiltinFunction::Function(*function_name),
                        &mut temporary_interner,
                    )
                    .unwrap_or_else(|| FunctionSignature {
                        generics: vec![],
                        inputs: vec![],
                        output: TypeExpression::Primitive(PrimitiveType::Unit),
                    });
                    self.verify_generic_count(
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
                        &temporary_interner,
                        errors,
                    );
                    if let Some(output_type) = metadata.slot_types.get(*output as usize) {
                        if !self.type_compatible(
                            output_type,
                            &signature.output,
                            &signature.generics,
                            generic_arguments,
                            &temporary_interner,
                        ) {
                            errors.push(VerifyError::SignatureTypeMismatch {
                                instruction_pointer: instruction_pointer,
                                slot: *output,
                                expected: signature.output.clone(),
                                found: output_type.clone(),
                            });
                        }
                        self.write_slot(
                            metadata,
                            &mut initialized,
                            instruction_pointer,
                            *output,
                            output_type,
                            errors,
                        );
                    } else {
                        self.bad_slot(metadata, instruction_pointer, *output, errors);
                    }
                }
                Instruction::SpecialCall {
                    function_name,
                    generic_arguments,
                    inputs,
                    output,
                } => {
                    let mut temporary_interner = self.generic_interner.clone();
                    let signature = resolve_signature(
                        BuiltinFunction::Special(*function_name),
                        &mut temporary_interner,
                    )
                    .unwrap_or_else(|| FunctionSignature {
                        generics: vec![],
                        inputs: vec![],
                        output: TypeExpression::Primitive(PrimitiveType::Unit),
                    });
                    self.verify_generic_count(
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
                        &temporary_interner,
                        errors,
                    );
                    if let Some(output_type) = metadata.slot_types.get(*output as usize) {
                        if !self.type_compatible(
                            output_type,
                            &signature.output,
                            &signature.generics,
                            generic_arguments,
                            &temporary_interner,
                        ) {
                            errors.push(VerifyError::SignatureTypeMismatch {
                                instruction_pointer: instruction_pointer,
                                slot: *output,
                                expected: signature.output.clone(),
                                found: output_type.clone(),
                            });
                        }
                        self.write_slot(
                            metadata,
                            &mut initialized,
                            instruction_pointer,
                            *output,
                            output_type,
                            errors,
                        );
                    } else {
                        self.bad_slot(metadata, instruction_pointer, *output, errors);
                    }
                }
                Instruction::DefinedCall {
                    function_identifier,
                    generic_arguments: _,
                    inputs,
                    outputs,
                } => match self.find_function(*function_identifier) {
                    None => errors.push(VerifyError::CanNotFoundDefinedFunction {
                        instruction_pointer: instruction_pointer,
                        function_identifier: *function_identifier,
                    }),
                    Some((callee, _)) => {
                        if inputs.len() != callee.input_types.len() {
                            errors.push(VerifyError::DefinedFunctionArgumentCountMismatch {
                                instruction_pointer: instruction_pointer,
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
                                instruction_pointer: instruction_pointer,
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
                            instruction_pointer: instruction_pointer,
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
                                instruction_pointer: instruction_pointer,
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
                            instruction_pointer: instruction_pointer,
                            function_identifier: *function_identifier,
                        }),
                        Some((callee, _)) => {
                            if outputs.len() != callee.output_types.len() {
                                errors.push(VerifyError::DefinedFunctionReturnCountMismatch {
                                    instruction_pointer: instruction_pointer,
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
    ) -> Option<(&ConcreteFunctionMetadata, &[ConcreteInstruction])> {
        self.functions
            .iter()
            .find(|(metadata, _)| metadata.function_identifier == function_identifier)
            .map(|(metadata, body)| (metadata, body.as_ref()))
    }

    fn verify_generic_count(
        &self,
        instruction_pointer: usize,
        expected: usize,
        found: usize,
        errors: &mut Vec<VerifyError>,
    ) {
        if expected != found {
            errors.push(VerifyError::GenericArgumentCountMismatch {
                instruction_pointer: instruction_pointer,
                expected,
                found,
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
        generics: &[crate::runtime_task::types::GenericParameter],
        arguments: &[ConcreteType],
        generic_interner: &GenericTypeInterner,
        errors: &mut Vec<VerifyError>,
    ) {
        if inputs.len() != expected.len() {
            errors.push(VerifyError::ArgumentCountMismatch {
                instruction_pointer: instruction_pointer,
                expected: expected.len(),
                found: inputs.len(),
            });
            return;
        }
        for (slot, expected_type) in inputs.iter().zip(expected) {
            let Some(found) = metadata.slot_types.get(*slot as usize) else {
                self.bad_slot(metadata, instruction_pointer, *slot, errors);
                continue;
            };
            if !initialized.get(*slot as usize).copied().unwrap_or(false) {
                errors.push(VerifyError::UnboundSlot {
                    instruction_pointer: instruction_pointer,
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
                    instruction_pointer: instruction_pointer,
                    slot: *slot,
                    expected: expected_type.clone(),
                    found: found.clone(),
                });
            }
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
                instruction_pointer: instruction_pointer,
                slot,
            });
        } else if found != expected {
            errors.push(VerifyError::TypeMismatch {
                instruction_pointer: instruction_pointer,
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
                instruction_pointer: instruction_pointer,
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
            instruction_pointer: instruction_pointer,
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
        generics: &[crate::runtime_task::types::GenericParameter],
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
        }
    }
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
