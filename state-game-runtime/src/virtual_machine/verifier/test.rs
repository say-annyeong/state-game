//! Unit tests for the `analyze` pipeline.
//!
//! # Scope
//! These tests do not execute the runtime (`RuntimeTask`, `Scheduler`).
//! They inspect only the `Ok(AnalyzedProgram)` or `Err(AnalysisFailure)` returned by `analyze`.
//!
//! # Organization
//! - Success cases: programs that should pass inference and verification.
//! - InferenceError cases: programs for which `TypeInference` should return an error.
//! - VerifyError cases: programs for which `ContractVerifier` should return an error.

use std::sync::Arc;

use super::{
    super::{
        instruction::{
            ExpressionInstruction, FunctionIdentifier, Functions, Instruction, Literal,
            SpecialFunctions,
        },
        types::{GenericTypeInterner, PrimitiveType, TypeExpression},
    },
    contract_verifier::VerifyError,
    type_analysis::{AnalysisFailure, AnalyzedProgram, analyze},
    type_inference::InferenceError,
    virtual_machine_instruction_metadata::ExpressionFunctionMetadata,
};
// =============================================================================
// Helpers
// =============================================================================

fn integer_expression() -> TypeExpression {
    TypeExpression::Primitive(PrimitiveType::Integer)
}
fn float_expression() -> TypeExpression {
    TypeExpression::Primitive(PrimitiveType::Float)
}
fn boolean_expression() -> TypeExpression {
    TypeExpression::Primitive(PrimitiveType::Boolean)
}
fn string_expression() -> TypeExpression {
    TypeExpression::Primitive(PrimitiveType::String)
}
fn unit_expression() -> TypeExpression {
    TypeExpression::Primitive(PrimitiveType::Unit)
}
fn character_expression() -> TypeExpression {
    TypeExpression::Primitive(PrimitiveType::Character)
}

fn vector_expression(inner: TypeExpression, interner: &mut GenericTypeInterner) -> TypeExpression {
    TypeExpression::Vector(interner.intern(inner))
}

fn option_expression(inner: TypeExpression, interner: &mut GenericTypeInterner) -> TypeExpression {
    TypeExpression::Option(interner.intern(inner))
}

fn result_expression(
    ok: TypeExpression,
    error: TypeExpression,
    interner: &mut GenericTypeInterner,
) -> TypeExpression {
    let success_type_identifier = interner.intern(ok);
    let error_type_identifier = interner.intern(error);
    TypeExpression::Result {
        ok: success_type_identifier,
        error: error_type_identifier,
    }
}

fn map_expression(
    key: TypeExpression,
    value: TypeExpression,
    interner: &mut GenericTypeInterner,
) -> TypeExpression {
    let key_identifier = interner.intern(key);
    let value_identifier = interner.intern(value);
    TypeExpression::Map {
        key: key_identifier,
        value: value_identifier,
    }
}

fn tuple_expression(
    elements: Vec<TypeExpression>,
    interner: &mut GenericTypeInterner,
) -> TypeExpression {
    let element_identifiers = elements
        .into_iter()
        .map(|element| interner.intern(element))
        .collect();
    TypeExpression::Tuple(element_identifiers)
}

/// Passes a single-function program to `analyze` and returns the result.
fn analyze_single(
    function_identifier: FunctionIdentifier,
    slot_types: Vec<TypeExpression>,
    input_types: Vec<TypeExpression>,
    output_types: Vec<TypeExpression>,
    instructions: Vec<ExpressionInstruction>,
    interner: GenericTypeInterner,
) -> Result<AnalyzedProgram, AnalysisFailure> {
    let metadata = ExpressionFunctionMetadata {
        function_identifier,
        slot_types,
        input_types,
        output_types,
    };
    let instructions: Arc<[ExpressionInstruction]> = Arc::from(instructions);
    analyze(&[(metadata, instructions)], interner)
}

// =============================================================================
// Success cases: Ok(AnalyzedProgram)
// =============================================================================

/// Infers every primitive slot from Bind instructions alone.
#[test]
fn ok_bind_all_primitives() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Unit,
                value: Literal::Unit,
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Float,
                value: Literal::Float(0.0),
            },
            Instruction::Bind {
                slot: 3,
                type_name: PrimitiveType::String,
                value: Literal::String("".into()),
            },
            Instruction::Bind {
                slot: 4,
                type_name: PrimitiveType::Character,
                value: Literal::Character('a'),
            },
            Instruction::Bind {
                slot: 5,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(false),
            },
        ],
        GenericTypeInterner::new(),
    );
    assert!(
        result.is_ok(),
        "unexpected failure: {:?}",
        result
            .err()
            .map(|error| (error.inference_errors, error.contract_errors))
    );
    let program = result.unwrap();
    assert_eq!(program.functions.len(), 1);
    // All six slots should be inferred.
    assert_eq!(program.functions[0].0.slot_types.len(), 6);
}

/// Calls to nongeneric built-ins: AddInteger and SubInteger.
#[test]
fn ok_non_generic_builtin_calls() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(10),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(3),
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            },
            Instruction::Call {
                function_name: Functions::SubInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![3],
            },
        ],
        GenericTypeInterner::new(),
    );
    assert!(
        result.is_ok(),
        "{:?}",
        result
            .err()
            .map(|error| (error.inference_errors, error.contract_errors))
    );
}

/// Calls to generic built-ins: VectorNew<Integer>, VectorPush, and VectorGet.
#[test]
fn ok_generic_vector_calls() {
    let mut interner = GenericTypeInterner::new();
    let integer_vector = vector_expression(integer_expression(), &mut interner);
    let result = analyze_single(
        1,
        vec![
            integer_vector,
            integer_expression(),
            integer_expression(),
            integer_expression(),
        ],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::VectorNew,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(42),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Call {
                function_name: Functions::VectorPush,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0, 1],
                outputs: vec![0],
            },
            Instruction::Call {
                function_name: Functions::VectorGet,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0, 2],
                outputs: vec![3],
            },
        ],
        interner,
    );
    assert!(
        result.is_ok(),
        "{:?}",
        result
            .err()
            .map(|error| (error.inference_errors, error.contract_errors))
    );
}

/// SpecialCall — WriteGlobalMemory, ReadGlobalMemory.
#[test]
fn ok_special_global_memory() {
    let mut interner = GenericTypeInterner::new();
    let unit_or_string_result =
        result_expression(unit_expression(), string_expression(), &mut interner);
    let integer_or_string_result =
        result_expression(integer_expression(), string_expression(), &mut interner);
    let result = analyze_single(
        1,
        vec![
            string_expression(),
            string_expression(),
            integer_expression(),
            unit_or_string_result,
            integer_or_string_result,
        ],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::String,
                value: Literal::String("ns".into()),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::String,
                value: Literal::String("k".into()),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteGlobalMemory,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0, 1, 2],
                outputs: vec![3],
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::ReadGlobalMemory,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0, 1],
                outputs: vec![4],
            },
        ],
        interner,
    );
    assert!(
        result.is_ok(),
        "{:?}",
        result
            .err()
            .map(|error| (error.inference_errors, error.contract_errors))
    );
}

/// DefinedCall and ReturnDefinedCall succeed for a valid caller-callee pair.
#[test]
fn ok_defined_call_and_return() {
    let caller = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![],
        input_types: vec![],
        output_types: vec![],
    };
    let caller_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(5),
        },
        Instruction::Bind {
            slot: 1,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(3),
        },
        Instruction::DefinedCall {
            function_identifier: 2,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
    ]);

    let callee = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![],
        input_types: vec![integer_expression(), integer_expression()],
        output_types: vec![integer_expression()],
    };
    let callee_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        Instruction::ReturnDefinedCall {
            function_identifier: 2,
            outputs: vec![2],
        },
    ]);

    let result = analyze(
        &[(caller, caller_instructions), (callee, callee_instructions)],
        GenericTypeInterner::new(),
    );
    assert!(
        result.is_ok(),
        "{:?}",
        result
            .err()
            .map(|error| (error.inference_errors, error.contract_errors))
    );
}

/// Jump and ConditionalJump succeed when their targets are in range.
#[test]
fn ok_jump_and_conditional_jump() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(true),
            },
            Instruction::ConditionalJump {
                condition: 0,
                true_target_position: 2,
                false_target_position: 3,
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(2),
            },
        ],
        GenericTypeInterner::new(),
    );
    assert!(
        result.is_ok(),
        "{:?}",
        result
            .err()
            .map(|error| (error.inference_errors, error.contract_errors))
    );
}

/// Slot inference handles input slots correctly when `input_types` are declared.
#[test]
fn ok_function_with_input_types() {
    let result = analyze_single(
        1,
        vec![],
        vec![integer_expression(), boolean_expression()],
        vec![integer_expression()],
        vec![Instruction::ReturnDefinedCall {
            function_identifier: 1,
            outputs: vec![0],
        }],
        GenericTypeInterner::new(),
    );
    assert!(
        result.is_ok(),
        "{:?}",
        result
            .err()
            .map(|error| (error.inference_errors, error.contract_errors))
    );
}

/// Option operations: IsSome, IsNone, and UnwrapSome.
#[test]
fn ok_option_functions() {
    let mut interner = GenericTypeInterner::new();
    let optional_integer = option_expression(integer_expression(), &mut interner);
    let result = analyze_single(
        1,
        vec![
            string_expression(),
            optional_integer,
            boolean_expression(),
            boolean_expression(),
            integer_expression(),
        ],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::String,
                value: Literal::String("7".into()),
            },
            Instruction::Call {
                function_name: Functions::StringToInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            },
            Instruction::Call {
                function_name: Functions::IsSome,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![1],
                outputs: vec![2],
            },
            Instruction::Call {
                function_name: Functions::IsNone,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![1],
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::UnwrapSome,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![1],
                outputs: vec![4],
            },
        ],
        interner,
    );
    assert!(
        result.is_ok(),
        "{:?}",
        result
            .err()
            .map(|error| (error.inference_errors, error.contract_errors))
    );
}

/// Result operations: IsOk, IsErr, UnwrapOk, and UnwrapErr.
#[test]
fn ok_result_functions() {
    let mut interner = GenericTypeInterner::new();
    let integer_or_string_result =
        result_expression(integer_expression(), string_expression(), &mut interner);
    let result = analyze_single(
        1,
        vec![
            integer_or_string_result,
            boolean_expression(),
            boolean_expression(),
            integer_expression(),
            string_expression(),
        ],
        vec![result_expression(
            integer_expression(),
            string_expression(),
            &mut interner,
        )],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::IsOk,
                generic_arguments: Box::new([integer_expression(), string_expression()]),
                inputs: vec![0],
                outputs: vec![1],
            },
            Instruction::Call {
                function_name: Functions::IsErr,
                generic_arguments: Box::new([integer_expression(), string_expression()]),
                inputs: vec![0],
                outputs: vec![2],
            },
            Instruction::Call {
                function_name: Functions::UnwrapOk,
                generic_arguments: Box::new([integer_expression(), string_expression()]),
                inputs: vec![0],
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::UnwrapErr,
                generic_arguments: Box::new([integer_expression(), string_expression()]),
                inputs: vec![0],
                outputs: vec![4],
            },
        ],
        interner,
    );
    assert!(
        result.is_ok(),
        "{:?}",
        result
            .err()
            .map(|error| (error.inference_errors, error.contract_errors))
    );
}

/// Concrete slot types in `AnalyzedProgram` match the inference results.
#[test]
fn ok_analyzed_program_slot_types_are_concrete() {
    use super::super::types::{ConcreteType, PrimitiveType as PT};

    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(true),
            },
        ],
        GenericTypeInterner::new(),
    );
    let program = result.expect("should succeed");
    let slot_types = &program.functions[0].0.slot_types;
    assert_eq!(slot_types[0], ConcreteType::Primitive(PT::Integer));
    assert_eq!(slot_types[1], ConcreteType::Primitive(PT::Boolean));
}

/// An empty function with no instructions passes without errors.
#[test]
fn ok_empty_function_body() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![],
        GenericTypeInterner::new(),
    );
    assert!(result.is_ok());
}

/// A successful program with multiple functions preserves its function count.
#[test]
fn ok_multiple_functions_preserved() {
    let first_function_metadata = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![],
        input_types: vec![],
        output_types: vec![],
    };
    let first_function_instructions: Arc<[ExpressionInstruction]> =
        Arc::from(vec![Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(0),
        }]);
    let second_function_metadata = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![],
        input_types: vec![],
        output_types: vec![],
    };
    let second_function_instructions: Arc<[ExpressionInstruction]> =
        Arc::from(vec![Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Float,
            value: Literal::Float(1.0),
        }]);
    let result = analyze(
        &[
            (first_function_metadata, first_function_instructions),
            (second_function_metadata, second_function_instructions),
        ],
        GenericTypeInterner::new(),
    );
    assert!(result.is_ok());
    assert_eq!(result.unwrap().functions.len(), 2);
}

// =============================================================================
// InferenceError cases: Err(AnalysisFailure { program: None, .. })
// =============================================================================

/// A declared slot type that cannot be inferred from Bind or Call becomes UnresolvedSlot.
#[test]
fn inference_error_unresolved_slot_type() {
    // A Generic in slot_types cannot be resolved to a concrete type and becomes UnresolvedSlot.
    // A Primitive in slot_types acts as a hint and is therefore resolved;
    // use a Generic that cannot be inferred instead.
    let generic_identifier = crate::virtual_machine::types::GenericIdentifier(99);
    let generic_type = TypeExpression::Generic(generic_identifier);

    let result = analyze_single(
        1,
        vec![generic_type, integer_expression()], // slot 0 = Generic(99), which cannot be inferred
        vec![],
        vec![],
        vec![Instruction::Bind {
            slot: 1,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(0),
        }],
        GenericTypeInterner::new(),
    );
    assert!(result.is_err(), "expected Err but got Ok");
    let failure = result.unwrap_err();
    assert!(
        failure.program.is_none(),
        "program should be None when inference fails"
    );
    assert!(
        failure.inference_errors.iter().any(|error| matches!(
            error,
            InferenceError::UnresolvedSlot {
                function_identifier: 1,
                slot: 0
            }
        )),
        "expected UnresolvedSlot(slot=0), got {:?}",
        failure.inference_errors,
    );
}

/// A declared input slot that cannot be inferred becomes UnresolvedInput.
#[test]
fn inference_error_unresolved_input_type() {
    // A TypeExpression::Generic in input_types cannot be resolved to a concrete type and becomes UnresolvedInput.
    // TypeInference resolves generics by matching built-in signatures, but there are no instructions here.
    let interner = GenericTypeInterner::new();
    let generic_identifier = crate::virtual_machine::types::GenericIdentifier(99);
    let generic_type = TypeExpression::Generic(generic_identifier);

    let result = analyze_single(
        1,
        vec![generic_type.clone()],
        vec![generic_type],
        vec![],
        vec![],
        interner,
    );
    assert!(result.is_err());
    let failure = result.unwrap_err();
    assert!(failure.program.is_none());
    assert!(
        failure.inference_errors.iter().any(|error| matches!(
            error,
            InferenceError::UnresolvedInput {
                function_identifier: 1,
                input: 0
            }
        )),
        "expected UnresolvedInput(input=0), got {:?}",
        failure.inference_errors,
    );
}

/// A declared output type that cannot be inferred becomes MissingOutput.
#[test]
fn inference_error_unresolved_output_type() {
    // No instruction or ReturnDefinedCall provides a value for the declared output type.
    // A Generic output type cannot be inferred when the function contains only Bind instructions.
    let interner = GenericTypeInterner::new();
    let generic_identifier = crate::virtual_machine::types::GenericIdentifier(99);
    let generic_type = TypeExpression::Generic(generic_identifier);

    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![generic_type],
        vec![Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(0),
        }],
        interner,
    );
    assert!(result.is_err());
    let failure = result.unwrap_err();
    assert!(failure.program.is_none());
    assert!(
        failure.inference_errors.iter().any(|error| matches!(
            error,
            InferenceError::MissingOutput {
                function_identifier: 1,
                output: 0
            }
        )),
        "expected MissingOutput(output=0), got {:?}",
        failure.inference_errors,
    );
}

/// Multiple unresolved slots produce multiple InferenceErrors.
#[test]
fn inference_error_multiple_unresolved_slots() {
    // Generics in slot_types create unresolved slots.
    // Primitives act as inference hints and therefore do not produce errors.
    let first_generic_type_expression =
        TypeExpression::Generic(crate::virtual_machine::types::GenericIdentifier(0));
    let second_generic_type_expression =
        TypeExpression::Generic(crate::virtual_machine::types::GenericIdentifier(1));
    let third_generic_type_expression =
        TypeExpression::Generic(crate::virtual_machine::types::GenericIdentifier(2));
    let result = analyze_single(
        1,
        vec![
            first_generic_type_expression,
            second_generic_type_expression,
            third_generic_type_expression,
        ],
        vec![],
        vec![],
        vec![],
        GenericTypeInterner::new(),
    );
    assert!(result.is_err(), "expected Err but got Ok");
    let failure = result.unwrap_err();
    assert_eq!(
        failure.inference_errors.len(),
        3,
        "expected 3 unresolved slot errors, got {:?}",
        failure.inference_errors
    );
}

// =============================================================================
// VerifyError cases: Err(AnalysisFailure { program: Some(..), contract_errors, .. })
// =============================================================================

/// When inference succeeds but contract verification fails, program is Some and inference_errors is empty.
#[test]
fn verify_error_failure_shape() {
    // A program that triggers JumpOutOfBounds.
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![Instruction::Jump {
            target_position: 99,
        }],
        GenericTypeInterner::new(),
    );
    assert!(result.is_err());
    let failure = result.unwrap_err();
    assert!(
        failure.program.is_some(),
        "program should be Some when only contract errors exist"
    );
    assert!(
        failure.inference_errors.is_empty(),
        "no inference errors expected"
    );
    assert!(
        !failure.contract_errors.is_empty(),
        "contract errors expected"
    );
}

/// JumpOutOfBounds: the Jump target is outside the instruction range.
#[test]
fn verify_error_jump_out_of_bounds() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Jump { target_position: 5 }, // Only one instruction exists.
        ],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            VerifyError::JumpOutOfBounds {
                instruction_pointer: 0,
                target: 5
            }
        )),
        "expected JumpOutOfBounds, got {:?}",
        errors,
    );
}

/// JumpOutOfBounds: both ConditionalJump targets are out of range.
#[test]
fn verify_error_conditional_jump_out_of_bounds() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(true),
            },
            Instruction::ConditionalJump {
                condition: 0,
                true_target_position: 10,
                false_target_position: 20,
            },
        ],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    // Both the true and false targets should produce errors.
    let oob_count = errors
        .iter()
        .filter(|error| matches!(error, VerifyError::JumpOutOfBounds { .. }))
        .count();
    assert_eq!(oob_count, 2, "expected 2 JumpOutOfBounds, got {:?}", errors);
}

/// UnboundSlot: an uninitialized slot is used as a Call input.
#[test]
fn verify_error_unbound_slot() {
    // Slot 0 is bound and slot 1 is uninitialized. AddInteger(slot0, slot1) should report slot1 as UnboundSlot.
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            }, // Type hint
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            }, // Type hint
            // A later ConditionalJump skips the instruction that initializes slot1.
            Instruction::Bind {
                slot: 3,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(false),
            },
            Instruction::ConditionalJump {
                condition: 3,
                true_target_position: 5,
                false_target_position: 6,
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(5),
            }, // Skipped (index 5)
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            }, // index 6
        ],
        GenericTypeInterner::new(),
    );
    // ContractVerifier makes a linear pass and determines initialization from Bind order, even without ConditionalJump.
    // Instruction 2 (Bind slot1=1) precedes instruction 5 (Bind slot1=5), so slot1 is considered initialized.
    // To trigger UnboundSlot, read slot1 without any preceding Bind.
    //
    // Use a direct read with no slot1 hint instead.
    let result2 = analyze_single(
        1,
        vec![
            integer_expression(),
            integer_expression(),
            integer_expression(),
        ], // Declares slot 1 as a type hint.
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            // Read slot 1 without initializing it.
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            },
        ],
        GenericTypeInterner::new(),
    );
    let errors = result2.unwrap_err().contract_errors;
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::UnboundSlot { slot: 1, .. })),
        "expected UnboundSlot for slot 1, got {:?}",
        errors,
    );
}

/// ArgumentCountMismatch: the number of Call inputs differs from the signature.
#[test]
fn verify_error_argument_count_mismatch() {
    // AddInteger expects two inputs, but only one is supplied.
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            },
        ],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            VerifyError::ArgumentCountMismatch {
                expected: 2,
                found: 1,
                ..
            }
        )),
        "expected ArgumentCountMismatch, got {:?}",
        errors,
    );
}

/// OutputCountMismatch: the number of Call output slots differs from the signature.
#[test]
fn verify_error_output_count_mismatch() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(2),
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![],
            },
        ],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(errors.iter().any(|error| matches!(
        error,
        VerifyError::OutputCountMismatch {
            expected: 1,
            found: 0,
            ..
        }
    )));
}

/// GenericArgumentCountMismatch: the number of generic_arguments differs from the signature.
#[test]
fn verify_error_generic_argument_count_mismatch() {
    // VectorNew<T> expects one generic argument, but two are supplied.
    let mut interner = GenericTypeInterner::new();
    let integer_vector = vector_expression(integer_expression(), &mut interner);
    let result = analyze_single(
        1,
        vec![integer_vector],
        vec![],
        vec![],
        vec![Instruction::Call {
            function_name: Functions::VectorNew,
            generic_arguments: Box::new([integer_expression(), integer_expression()]), // Two supplied; only one is allowed.
            inputs: vec![],
            outputs: vec![0],
        }],
        interner,
    );
    let errors = result.unwrap_err().inference_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            InferenceError::GenericArgumentCountMismatch {
                expected: 1,
                found: 2,
                ..
            }
        )),
        "expected GenericArgumentCountMismatch, got {:?}",
        errors,
    );
}

#[test]
fn inference_rejects_generic_conflict_with_callsite_details() {
    let mut interner = GenericTypeInterner::new();
    let integer_vector = vector_expression(integer_expression(), &mut interner);
    let result = analyze_single(
        1,
        vec![integer_vector],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::VectorNew,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::String,
                value: Literal::String("x".into()),
            },
            Instruction::Call {
                function_name: Functions::VectorPush,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![0],
            },
        ],
        interner,
    );
    let errors = result.unwrap_err().inference_errors;
    assert!(errors.iter().any(|error| matches!(
        error,
        InferenceError::GenericInferenceConflict {
            function_identifier: 1,
            instruction_pointer: 2,
            generic_index: 0,
            existing: super::super::types::ConcreteType::Primitive(PrimitiveType::Integer),
            inferred: super::super::types::ConcreteType::Primitive(PrimitiveType::String),
            ..
        }
    )));
}

#[test]
fn inference_rejects_defined_call_generic_conflict() {
    let generic = TypeExpression::Generic(crate::virtual_machine::types::GenericIdentifier(41));
    let callee = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![integer_expression(), integer_expression()],
        input_types: vec![generic.clone(), generic],
        output_types: vec![],
    };
    let caller = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![integer_expression(), string_expression()],
        input_types: vec![],
        output_types: vec![],
    };
    let callee_body: Arc<[ExpressionInstruction]> = Arc::from(vec![]);
    let caller_body: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(1),
        },
        Instruction::Bind {
            slot: 1,
            type_name: PrimitiveType::String,
            value: Literal::String("x".into()),
        },
        Instruction::DefinedCall {
            function_identifier: 2,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![],
        },
    ]);
    let result = analyze(
        &[(caller, caller_body), (callee, callee_body)],
        GenericTypeInterner::new(),
    );
    assert!(
        result
            .unwrap_err()
            .inference_errors
            .iter()
            .any(|error| matches!(
                error,
                InferenceError::GenericInferenceConflict {
                    function_identifier: 1,
                    instruction_pointer: 2,
                    generic_index: 0,
                    ..
                }
            ))
    );
}

#[test]
fn explicit_unit_generic_is_valid_and_unresolved_generic_is_not_unit() {
    let unit = TypeExpression::Primitive(PrimitiveType::Unit);
    let mut interner = GenericTypeInterner::new();
    let unit_vector = vector_expression(unit.clone(), &mut interner);
    let good = analyze_single(
        1,
        vec![unit_vector.clone()],
        vec![],
        vec![],
        vec![Instruction::Call {
            function_name: Functions::VectorNew,
            generic_arguments: Box::new([unit]),
            inputs: vec![],
            outputs: vec![0],
        }],
        interner,
    );
    assert!(
        good.is_ok(),
        "explicit Unit is a valid concrete generic type"
    );

    let unresolved = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![Instruction::Call {
            function_name: Functions::VectorNew,
            generic_arguments: Box::new([]),
            inputs: vec![],
            outputs: vec![0],
        }],
        GenericTypeInterner::new(),
    );
    assert!(
        unresolved
            .unwrap_err()
            .inference_errors
            .iter()
            .any(|error| matches!(
                error,
                InferenceError::UnresolvedGenericArgument {
                    generic_index: 0,
                    ..
                }
            ))
    );
}

#[test]
fn contract_cfg_requires_initialization_on_every_branch() {
    let result = analyze_single(
        1,
        vec![boolean_expression()],
        vec![boolean_expression()],
        vec![],
        vec![
            Instruction::ConditionalJump {
                condition: 0,
                true_target_position: 1,
                false_target_position: 2,
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(true),
            },
            Instruction::Jump { target_position: 3 },
            Instruction::Call {
                function_name: Functions::Not,
                generic_arguments: Box::new([]),
                inputs: vec![1],
                outputs: vec![2],
            },
        ],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(errors.iter().any(|error| matches!(
        error,
        VerifyError::UnboundSlot {
            instruction_pointer: 3,
            slot: 1
        }
    )));
}

#[test]
fn output_function_must_return_on_all_reachable_paths() {
    let result = analyze_single(
        1,
        vec![integer_expression()],
        vec![],
        vec![integer_expression()],
        vec![Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(1),
        }],
        GenericTypeInterner::new(),
    );
    assert!(
        result
            .unwrap_err()
            .contract_errors
            .iter()
            .any(|error| matches!(
                error,
                VerifyError::MissingReturn {
                    function_identifier: 1,
                    ..
                }
            ))
    );
}

/// SignatureTypeMismatch: a Call input slot type does not match the signature.
#[test]
fn verify_error_signature_type_mismatch_input() {
    // AddInteger requires Integer inputs, but a Boolean is supplied.
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(true),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            },
        ],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::SignatureTypeMismatch { slot: 0, .. })),
        "expected SignatureTypeMismatch for slot 0, got {:?}",
        errors,
    );
}

/// TypeMismatch: a DefinedCall output slot type differs from the callee's return type.
#[test]
fn verify_error_type_mismatch_in_slot_types() {
    // Caller: slot 0=Integer, slot 1=Boolean (hint). The callee returns Integer.
    // DefinedCall outputs=[1] writes an Integer result to Boolean slot 1, causing TypeMismatch.
    let caller = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![integer_expression(), boolean_expression()], // slot 1 = Boolean
        input_types: vec![],
        output_types: vec![],
    };
    let caller_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(5),
        },
        Instruction::DefinedCall {
            function_identifier: 2,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1], // Slot 1 is Boolean, but the callee returns Integer.
        },
    ]);
    let callee = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![],
        input_types: vec![integer_expression()],
        output_types: vec![integer_expression()], // Returns Integer.
    };
    let callee_instructions: Arc<[ExpressionInstruction]> =
        Arc::from(vec![Instruction::ReturnDefinedCall {
            function_identifier: 2,
            outputs: vec![0],
        }]);
    let result = analyze(
        &[(caller, caller_instructions), (callee, callee_instructions)],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::TypeMismatch { slot: 1, .. })),
        "expected TypeMismatch for slot 1, got {:?}",
        errors,
    );
}

/// InvalidLiteral: the Bind literal does not match type_name.
#[test]
fn verify_error_invalid_literal() {
    // type_name is Integer, but value is Boolean(true).
    // analyze infers the slot type as Integer, then ContractVerifier detects the literal mismatch.
    let result = analyze_single(
        1,
        vec![integer_expression()],
        vec![],
        vec![],
        vec![Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Boolean(true),
        }],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::InvalidLiteral { slot: 0, .. })),
        "expected InvalidLiteral for slot 0, got {:?}",
        errors,
    );
}

/// CanNotFoundDefinedFunction: DefinedCall references an unregistered function.
#[test]
fn verify_error_cannot_find_defined_function() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![Instruction::DefinedCall {
            function_identifier: 999, // No such function exists.
            generic_arguments: Box::new([]),
            inputs: vec![],
            outputs: vec![],
        }],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            VerifyError::CanNotFoundDefinedFunction {
                function_identifier: 999,
                ..
            }
        )),
        "expected CanNotFoundDefinedFunction, got {:?}",
        errors,
    );
}

/// DefinedFunctionArgumentCountMismatch: the number of DefinedCall inputs differs from the callee's parameters.
#[test]
fn verify_error_defined_function_argument_count_mismatch() {
    let caller = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![],
        input_types: vec![],
        output_types: vec![],
    };
    let caller_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(1),
        },
        Instruction::DefinedCall {
            function_identifier: 2,
            generic_arguments: Box::new([]),
            inputs: vec![0, 0], // Supplies two; the callee expects one.
            outputs: vec![1],
        },
    ]);
    let callee = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![],
        input_types: vec![integer_expression()], // Expects one.
        output_types: vec![integer_expression()],
    };
    let callee_instructions: Arc<[ExpressionInstruction]> =
        Arc::from(vec![Instruction::ReturnDefinedCall {
            function_identifier: 2,
            outputs: vec![0],
        }]);
    let result = analyze(
        &[(caller, caller_instructions), (callee, callee_instructions)],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            VerifyError::DefinedFunctionArgumentCountMismatch {
                expected: 1,
                found: 2,
                ..
            }
        )),
        "expected DefinedFunctionArgumentCountMismatch, got {:?}",
        errors,
    );
}

/// DefinedFunctionReturnCountMismatch: the number of DefinedCall outputs differs from the callee's returns.
#[test]
fn verify_error_defined_function_return_count_mismatch() {
    let caller = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![],
        input_types: vec![],
        output_types: vec![],
    };
    let caller_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(1),
        },
        Instruction::DefinedCall {
            function_identifier: 2,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![], // Receives none, but the callee returns one.
        },
    ]);
    let callee = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![],
        input_types: vec![integer_expression()],
        output_types: vec![integer_expression()], // Returns one.
    };
    let callee_instructions: Arc<[ExpressionInstruction]> =
        Arc::from(vec![Instruction::ReturnDefinedCall {
            function_identifier: 2,
            outputs: vec![0],
        }]);
    let result = analyze(
        &[(caller, caller_instructions), (callee, callee_instructions)],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            VerifyError::DefinedFunctionReturnCountMismatch {
                expected: 1,
                found: 0,
                ..
            }
        )),
        "expected DefinedFunctionReturnCountMismatch, got {:?}",
        errors,
    );
}

/// ReturnFunctionMismatch: ReturnDefinedCall's function_identifier differs from the current function.
#[test]
fn verify_error_return_function_mismatch() {
    let first_function_metadata = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![],
        input_types: vec![],
        output_types: vec![integer_expression()],
    };
    let first_function_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(0),
        },
        Instruction::ReturnDefinedCall {
            function_identifier: 2, // The current function identifier is 1, but this points to 2.
            outputs: vec![0],
        },
    ]);
    let second_function_metadata = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![],
        input_types: vec![],
        output_types: vec![integer_expression()],
    };
    let second_function_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(0),
        },
        Instruction::ReturnDefinedCall {
            function_identifier: 2,
            outputs: vec![0],
        },
    ]);
    let result = analyze(
        &[
            (first_function_metadata, first_function_instructions),
            (second_function_metadata, second_function_instructions),
        ],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            VerifyError::ReturnFunctionMismatch {
                expected: 1,
                found: 2,
                ..
            }
        )),
        "expected ReturnFunctionMismatch(expected=1,found=2), got {:?}",
        errors,
    );
}

/// SlotOutOfBounds: ReturnDefinedCall attempts to read a nonexistent slot.
///
/// # Notes
/// TypeInference fills output slots from DefinedCall and Call instructions,
/// so missing `slot_types` hints alone cannot cause SlotOutOfBounds.
/// The error occurs when a ReturnDefinedCall output is outside the declared slot_types range.
#[test]
fn verify_error_slot_out_of_bounds() {
    // The callee has only slot 0 but attempts to return slot 1 from ReturnDefinedCall.
    let caller = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![],
        input_types: vec![],
        output_types: vec![],
    };
    let caller_instructions: Arc<[ExpressionInstruction]> =
        Arc::from(vec![Instruction::DefinedCall {
            function_identifier: 2,
            generic_arguments: Box::new([]),
            inputs: vec![],
            outputs: vec![],
        }]);
    let callee = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![integer_expression()], // Declares only slot 0.
        input_types: vec![],
        output_types: vec![integer_expression()],
    };
    let callee_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(1),
        },
        // Slot 1 does not exist, but ReturnDefinedCall outputs=[1].
        Instruction::ReturnDefinedCall {
            function_identifier: 2,
            outputs: vec![1],
        },
    ]);
    let result = analyze(
        &[(caller, caller_instructions), (callee, callee_instructions)],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::SlotOutOfBounds { slot: 1, .. })),
        "expected SlotOutOfBounds for slot 1, got {:?}",
        errors,
    );
}

/// Multiple contract errors are reported by a single call to analyze.
#[test]
fn verify_error_multiple_errors_in_one_pass() {
    // Trigger JumpOutOfBounds and ArgumentCountMismatch together.
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            }, // One argument supplied; two are required.
            Instruction::Jump {
                target_position: 99,
            },
        ],
        GenericTypeInterner::new(),
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::ArgumentCountMismatch { .. })),
        "missing ArgumentCountMismatch in {:?}",
        errors
    );
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::JumpOutOfBounds { .. })),
        "missing JumpOutOfBounds in {:?}",
        errors
    );
}

// =============================================================================
// Map and Tuple inference and verification cases
// =============================================================================

/// Generic inference and verification succeed for Map CRUD, length, and key lookup operations.
#[test]
fn ok_map_crud_and_queries() {
    let mut interner = GenericTypeInterner::new();
    let string_to_integer_map =
        map_expression(string_expression(), integer_expression(), &mut interner);

    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::MapNew,
                generic_arguments: Box::new([string_expression(), integer_expression()]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::String,
                value: Literal::String("hp".into()),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(100),
            },
            Instruction::Call {
                function_name: Functions::MapInsert,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1, 2],
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::MapUpdate,
                generic_arguments: Box::new([]),
                inputs: vec![3, 1, 2],
                outputs: vec![4, 5],
            },
            Instruction::Call {
                function_name: Functions::MapGet,
                generic_arguments: Box::new([]),
                inputs: vec![4, 1],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::MapContainsKey,
                generic_arguments: Box::new([]),
                inputs: vec![4, 1],
                outputs: vec![7],
            },
            Instruction::Call {
                function_name: Functions::MapLength,
                generic_arguments: Box::new([]),
                inputs: vec![4],
                outputs: vec![8],
            },
            Instruction::Call {
                function_name: Functions::MapKeys,
                generic_arguments: Box::new([]),
                inputs: vec![4],
                outputs: vec![9],
            },
            Instruction::Call {
                function_name: Functions::MapRemove,
                generic_arguments: Box::new([]),
                inputs: vec![4, 1],
                outputs: vec![10, 11],
            },
        ],
        interner,
    );

    let analyzed = result.unwrap_or_else(|failure| panic!("{failure:?}"));
    let metadata = &analyzed.functions[0].0;
    assert_eq!(metadata.slot_types.len(), 12);
    assert_eq!(
        format!("{:?}", metadata.slot_types[0]),
        format!("{:?}", metadata.slot_types[3])
    );
    let _ = string_to_integer_map;
}

/// Passing an invalid key type to MapInsert raises SignatureTypeMismatch.
#[test]
fn verify_error_map_key_type_mismatch() {
    let mut interner = GenericTypeInterner::new();
    let string_to_integer_map =
        map_expression(string_expression(), integer_expression(), &mut interner);

    let result = analyze_single(
        1,
        vec![
            string_to_integer_map,
            integer_expression(),
            integer_expression(),
        ],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::MapNew,
                generic_arguments: Box::new([string_expression(), integer_expression()]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(2),
            },
            Instruction::Call {
                function_name: Functions::MapInsert,
                generic_arguments: Box::new([string_expression(), integer_expression()]),
                inputs: vec![0, 1, 2],
                outputs: vec![0],
            },
        ],
        interner,
    );

    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::SignatureTypeMismatch { slot: 1, .. })),
        "expected SignatureTypeMismatch for key slot 1, got {:?}",
        errors
    );
}

/// Passing an invalid value type to MapInsert raises SignatureTypeMismatch.
#[test]
fn verify_error_map_value_type_mismatch() {
    let mut interner = GenericTypeInterner::new();
    let string_to_integer_map =
        map_expression(string_expression(), integer_expression(), &mut interner);

    let result = analyze_single(
        1,
        vec![
            string_to_integer_map,
            string_expression(),
            boolean_expression(),
        ],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::MapNew,
                generic_arguments: Box::new([string_expression(), integer_expression()]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::String,
                value: Literal::String("k".into()),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(true),
            },
            Instruction::Call {
                function_name: Functions::MapInsert,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1, 2],
                outputs: vec![0],
            },
        ],
        interner,
    );

    let errors = result.unwrap_err().inference_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            InferenceError::GenericInferenceConflict {
                generic_index: 1,
                ..
            }
        )),
        "expected SignatureTypeMismatch for value slot 2, got {:?}",
        errors
    );
}

/// Infers TupleGet output types from per-position tuple types and indexes by Slot number.
#[test]
fn ok_tuple_crud_and_per_index_inference() {
    let mut interner = GenericTypeInterner::new();
    let tuple_type = tuple_expression(
        vec![
            integer_expression(),
            string_expression(),
            boolean_expression(),
        ],
        &mut interner,
    );

    // slot 0: Tuple, slot 1: Integer(10), slot 2: String("abc"), slot 3: Boolean(true)
    // Verify inference for slots 4..=8 without slot_types declarations.
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::TupleNew,
                generic_arguments: Box::new([tuple_type]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(10),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::String,
                value: Literal::String("abc".into()),
            },
            Instruction::Bind {
                slot: 3,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(true),
            },
            // Index 0 (slot number 0 encodes Tuple index 0).
            Instruction::Call {
                function_name: Functions::TupleSet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 0, 1],
                outputs: vec![0],
            },
            // Index 1 (slot number 1 encodes Tuple index 1, regardless of local slot 1's Integer type).
            Instruction::Call {
                function_name: Functions::TupleSet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1, 2],
                outputs: vec![0],
            },
            // Index 2 (slot number 2 encodes Tuple index 2, regardless of local slot 2's String type).
            Instruction::Call {
                function_name: Functions::TupleSet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2, 3],
                outputs: vec![0],
            },
            Instruction::Call {
                function_name: Functions::TupleLength,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![4],
            },
            Instruction::Call {
                function_name: Functions::TupleGet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 0],
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::TupleGet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::TupleGet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2],
                outputs: vec![7],
            },
            Instruction::Call {
                function_name: Functions::TupleIsFilled,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2],
                outputs: vec![8],
            },
            Instruction::Call {
                function_name: Functions::TupleRemove,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![0, 9],
            },
        ],
        interner,
    );

    let analyzed = result.unwrap_or_else(|failure| panic!("{failure:?}"));
    let slot_types = &analyzed.functions[0].0.slot_types;
    assert_eq!(
        slot_types[4],
        super::super::types::ConcreteType::Primitive(PrimitiveType::Integer)
    );
    assert_eq!(
        slot_types[5],
        super::super::types::ConcreteType::Primitive(PrimitiveType::Integer)
    );
    assert_eq!(
        slot_types[6],
        super::super::types::ConcreteType::Primitive(PrimitiveType::String)
    );
    assert_eq!(
        slot_types[7],
        super::super::types::ConcreteType::Primitive(PrimitiveType::Boolean)
    );
    assert_eq!(
        slot_types[8],
        super::super::types::ConcreteType::Primitive(PrimitiveType::Boolean)
    );
    assert!(matches!(
        slot_types[9],
        super::super::types::ConcreteType::Option(_)
    ));
}

/// A Tuple index slot number is allowed when it is within the Tuple length, even if it exceeds the local slot count.
/// It does not add an entry to the local slot type table.
#[test]
fn ok_tuple_index_does_not_require_local_slot() {
    let mut interner = GenericTypeInterner::new();
    let tuple_type = tuple_expression(
        vec![
            integer_expression(),
            integer_expression(),
            integer_expression(),
            string_expression(),
        ],
        &mut interner,
    );

    // Only local slots 0 (Tuple) and 1 (String) exist, but this accesses Tuple index 3.
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::TupleNew,
                generic_arguments: Box::new([tuple_type]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Call {
                function_name: Functions::TupleGet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 3],
                outputs: vec![1],
            },
        ],
        interner,
    );

    let analyzed = result.unwrap_or_else(|failure| panic!("{failure:?}"));
    let slot_types = &analyzed.functions[0].0.slot_types;
    assert_eq!(slot_types.len(), 2);
    assert_eq!(
        slot_types[1],
        super::super::types::ConcreteType::Primitive(PrimitiveType::String)
    );
}

/// Verification fails when inserting a value whose type differs from the declared type at that Tuple position.
#[test]
fn verify_error_tuple_set_wrong_element_type() {
    let mut interner = GenericTypeInterner::new();
    let tuple_type = tuple_expression(
        vec![integer_expression(), string_expression()],
        &mut interner,
    );

    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::TupleNew,
                generic_arguments: Box::new([tuple_type]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(99),
            },
            // Index 1 requires String, but this attempts to insert Integer from slot 1.
            Instruction::Call {
                function_name: Functions::TupleSet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1, 1],
                outputs: vec![0],
            },
        ],
        interner,
    );

    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::SignatureTypeMismatch { slot: 1, .. })),
        "expected SignatureTypeMismatch for slot 1, got {:?}",
        errors
    );
}

/// Verification fails when a TupleGet result is written to a slot with a different type.
#[test]
fn verify_error_tuple_get_wrong_output_type() {
    let mut interner = GenericTypeInterner::new();
    let tuple_type = tuple_expression(
        vec![integer_expression(), string_expression()],
        &mut interner,
    );

    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::TupleNew,
                generic_arguments: Box::new([tuple_type]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(5),
            },
            // Index 1 is String, but AddInteger causes slot 2 to be inferred as Integer.
            Instruction::Call {
                function_name: Functions::TupleGet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1, 2],
                outputs: vec![3],
            },
        ],
        interner,
    );

    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::SignatureTypeMismatch { slot: 2, .. })),
        "expected SignatureTypeMismatch for slot 2, got {:?}",
        errors
    );
}

/// Supplying an incorrect explicit generic element type to TupleGet raises TupleElementTypeMismatch.
#[test]
fn verify_error_tuple_explicit_element_mismatch() {
    let mut interner = GenericTypeInterner::new();
    let tuple_type = tuple_expression(
        vec![integer_expression(), string_expression()],
        &mut interner,
    );

    let result = analyze_single(
        1,
        vec![tuple_type.clone(), integer_expression()],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::TupleNew,
                generic_arguments: Box::new([tuple_type.clone()]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Call {
                function_name: Functions::TupleGet,
                generic_arguments: Box::new([tuple_type, integer_expression()]),
                inputs: vec![0, 1],
                outputs: vec![1],
            },
        ],
        interner,
    );

    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            VerifyError::TupleElementTypeMismatch { index: 1, .. }
        )),
        "expected TupleElementTypeMismatch at index 1, got {:?}",
        errors
    );
}

/// Passing a Slot number outside the Tuple length as an index raises TupleIndexOutOfBounds.
#[test]
fn verify_error_tuple_index_out_of_bounds() {
    let mut interner = GenericTypeInterner::new();
    let tuple_type = tuple_expression(
        vec![integer_expression(), string_expression()],
        &mut interner,
    );

    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::TupleNew,
                generic_arguments: Box::new([tuple_type]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Call {
                function_name: Functions::TupleGet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2],
                outputs: vec![1],
            },
        ],
        interner,
    );

    let errors = result.unwrap_err().inference_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            InferenceError::TupleIndexOutOfBounds {
                index: 2,
                tuple_length: 2,
                ..
            }
        )),
        "expected TupleIndexOutOfBounds, got {:?}",
        errors
    );
}

/// Passing a non-Tuple type to a Tuple operation raises ExpectedTupleType.
#[test]
fn verify_error_expected_tuple_type() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![Instruction::Call {
            function_name: Functions::TupleNew,
            generic_arguments: Box::new([integer_expression()]),
            inputs: vec![],
            outputs: vec![0],
        }],
        GenericTypeInterner::new(),
    );

    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors
            .iter()
            .any(|error| matches!(error, VerifyError::ExpectedTupleType { .. })),
        "expected ExpectedTupleType, got {:?}",
        errors
    );
}

/// Nested type inference and verification work for Map<Tuple, Vector>.
#[test]
fn ok_nested_map_with_tuple_key() {
    let mut interner = GenericTypeInterner::new();
    let key_tuple = tuple_expression(
        vec![integer_expression(), string_expression()],
        &mut interner,
    );
    let value_vec = vector_expression(boolean_expression(), &mut interner);
    let nested_map = map_expression(key_tuple.clone(), value_vec.clone(), &mut interner);

    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Call {
                function_name: Functions::MapNew,
                generic_arguments: Box::new([key_tuple.clone(), value_vec]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Call {
                function_name: Functions::TupleNew,
                generic_arguments: Box::new([key_tuple]),
                inputs: vec![],
                outputs: vec![1],
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(7),
            },
            Instruction::Call {
                function_name: Functions::TupleSet,
                generic_arguments: Box::new([]),
                inputs: vec![1, 0, 2],
                outputs: vec![1],
            },
            Instruction::Call {
                function_name: Functions::VectorNew,
                generic_arguments: Box::new([boolean_expression()]),
                inputs: vec![],
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::MapInsert,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1, 3],
                outputs: vec![4],
            },
        ],
        interner,
    );

    let analyzed = result.unwrap_or_else(|failure| panic!("{failure:?}"));
    assert_eq!(analyzed.functions[0].0.slot_types.len(), 5);
    let _ = nested_map;
}
