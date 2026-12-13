//! `analyze` 파이프라인 단위 테스트.
//!
//! # 범위
//! 런타임 실행(`RuntimeTask`, `Scheduler`)과 연결하지 않는다.
//! `analyze`가 반환하는 `Ok(AnalyzedProgram)` 및 `Err(AnalysisFailure)`의
//! 내용만 검사한다.
//!
//! # 구성
//! - 정상 케이스: 추론·검증이 성공해야 하는 프로그램
//! - InferenceError 케이스: TypeInference 단계가 오류를 반환해야 하는 프로그램
//! - VerifyError 케이스: ContractVerifier 단계가 오류를 반환해야 하는 프로그램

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
// 헬퍼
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

/// 단일 함수 프로그램을 `analyze`에 넘겨 결과를 반환한다.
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
// 정상 케이스 — Ok(AnalyzedProgram)
// =============================================================================

/// Bind 단독으로 모든 Primitive 슬롯을 추론한다.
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
    // 6개 슬롯이 모두 추론되어야 한다.
    assert_eq!(program.functions[0].0.slot_types.len(), 6);
}

/// 비제네릭 내장 함수 Call — AddInteger, SubInteger.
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

/// 제네릭 내장 함수 Call — VectorNew<Integer>, VectorPush, VectorGet.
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

/// DefinedCall + ReturnDefinedCall — 호출자/피호출자 쌍이 올바를 때 성공한다.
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

/// Jump + ConditionalJump — 범위 내 타겟을 가진 경우 성공한다.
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

/// input_types가 선언된 함수는 슬롯 추론 시 입력 슬롯도 올바르게 처리한다.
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

/// Option 관련 함수 — IsSome, IsNone, UnwrapSome.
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

/// Result 관련 함수 — IsOk, IsErr, UnwrapOk, UnwrapErr.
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

/// AnalyzedProgram에 담긴 concrete 슬롯 타입이 추론 결과와 일치한다.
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

/// 빈 함수(명령어 없음)는 오류 없이 통과한다.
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

/// 여러 함수가 있는 프로그램에서 모두 성공하면 함수 수가 보존된다.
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
// InferenceError 케이스 — Err(AnalysisFailure { program: None, .. })
// =============================================================================

/// 슬롯 타입을 선언했지만 Bind/Call로도 추론 불가능한 슬롯 → UnresolvedSlot.
#[test]
fn inference_error_unresolved_slot_type() {
    // slot_types에 Generic을 넣으면 TypeInference가 concrete로 변환 불가 → UnresolvedSlot.
    // slot_types에 Primitive를 넣으면 그 자체가 힌트가 되어 채워지므로,
    // 반드시 해석 불가한 Generic을 사용해야 한다.
    let generic_identifier = crate::virtual_machine::types::GenericIdentifier(99);
    let generic_type = TypeExpression::Generic(generic_identifier);

    let result = analyze_single(
        1,
        vec![generic_type, integer_expression()], // slot 0 = Generic(99) — 추론 불가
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

/// input_types를 선언했지만 해당 슬롯이 추론되지 않는 경우 → UnresolvedInput.
#[test]
fn inference_error_unresolved_input_type() {
    // input_types에 TypeExpression::Generic을 넣으면 concrete로 변환 불가 → UnresolvedInput.
    // Generic은 TypeInference가 BuiltIn 시그니처와 매칭해야 해석되는데,
    // 여기서는 아무 명령어도 없으므로 추론이 일어나지 않는다.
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

/// output_types를 선언했지만 추론할 수 없는 경우 → MissingOutput.
#[test]
fn inference_error_unresolved_output_type() {
    // output_types에 선언된 타입이 명령어나 ReturnDefinedCall에서 채워지지 않는다.
    // Generic을 output_types에 넣고 Bind만 있는 경우 추론 불가.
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

/// 여러 슬롯이 동시에 미해결인 경우 여러 개의 InferenceError가 반환된다.
#[test]
fn inference_error_multiple_unresolved_slots() {
    // slot_types에 Generic을 넣어야 미해결 슬롯이 된다.
    // Primitive를 넣으면 TypeInference가 힌트로 사용해 채우므로 오류가 발생하지 않는다.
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
// VerifyError 케이스 — Err(AnalysisFailure { program: Some(..), contract_errors, .. })
// =============================================================================

/// inference 성공 후 contract 오류가 있으면 program이 Some이고 inference_errors는 비어있다.
#[test]
fn verify_error_failure_shape() {
    // JumpOutOfBounds를 유발하는 프로그램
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

/// JumpOutOfBounds — Jump 타겟이 명령어 범위를 벗어난다.
#[test]
fn verify_error_jump_out_of_bounds() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![
            Instruction::Jump { target_position: 5 }, // 명령어가 1개뿐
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

/// JumpOutOfBounds — ConditionalJump의 true/false 타겟 모두 범위 초과.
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
    // true와 false 타겟 모두 오류여야 한다.
    let oob_count = errors
        .iter()
        .filter(|error| matches!(error, VerifyError::JumpOutOfBounds { .. }))
        .count();
    assert_eq!(oob_count, 2, "expected 2 JumpOutOfBounds, got {:?}", errors);
}

/// UnboundSlot — 초기화되지 않은 슬롯을 Call의 입력으로 사용한다.
#[test]
fn verify_error_unbound_slot() {
    // slot 0은 Bind, slot 1은 미초기화. AddInteger(slot0, slot1) → slot1 UnboundSlot.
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
            }, // 타입 힌트
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            }, // 타입 힌트
            // 이후 ConditionalJump로 slot1 초기화 명령을 건너뜀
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
            }, // 건너뜀 (index 5)
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            }, // index 6
        ],
        GenericTypeInterner::new(),
    );
    // ContractVerifier는 선형 패스이므로 ConditionalJump 없이도 Bind 순서로 판단.
    // 명령 2(Bind slot1=1)가 명령 5(Bind slot1=5)보다 먼저 오므로 초기화 순서 보장됨.
    // 따라서 UnboundSlot을 유발하려면 slot1 Bind가 없는 상태에서 읽어야 한다.
    //
    // 더 직접적인 케이스: slot1 힌트 없이 direct read.
    let result2 = analyze_single(
        1,
        vec![
            integer_expression(),
            integer_expression(),
            integer_expression(),
        ], // slot 1 선언 (힌트)
        vec![],
        vec![],
        vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            // slot 1을 초기화하지 않고 바로 읽는다.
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

/// ArgumentCountMismatch — Call에 넘기는 입력 수가 시그니처와 다르다.
#[test]
fn verify_error_argument_count_mismatch() {
    // AddInteger는 입력 2개인데 1개만 넘긴다.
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

/// OutputCountMismatch — Call에 넘기는 출력 슬롯 수가 시그니처와 다르다.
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

/// GenericArgumentCountMismatch — generic_arguments 수가 시그니처와 다르다.
#[test]
fn verify_error_generic_argument_count_mismatch() {
    // VectorNew<T>는 generic 1개인데 2개를 넘긴다.
    let mut interner = GenericTypeInterner::new();
    let integer_vector = vector_expression(integer_expression(), &mut interner);
    let result = analyze_single(
        1,
        vec![integer_vector],
        vec![],
        vec![],
        vec![Instruction::Call {
            function_name: Functions::VectorNew,
            generic_arguments: Box::new([integer_expression(), integer_expression()]), // 2개 (1개만 허용)
            inputs: vec![],
            outputs: vec![0],
        }],
        interner,
    );
    let errors = result.unwrap_err().contract_errors;
    assert!(
        errors.iter().any(|error| matches!(
            error,
            VerifyError::GenericArgumentCountMismatch {
                expected: 1,
                found: 2,
                ..
            }
        )),
        "expected GenericArgumentCountMismatch, got {:?}",
        errors,
    );
}

/// SignatureTypeMismatch — Call 입력 슬롯의 타입이 시그니처와 맞지 않는다.
#[test]
fn verify_error_signature_type_mismatch_input() {
    // AddInteger는 Integer 입력이 필요한데 Boolean을 넘긴다.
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

/// TypeMismatch — DefinedCall outputs 슬롯의 타입이 callee 반환 타입과 다르다.
#[test]
fn verify_error_type_mismatch_in_slot_types() {
    // caller: slot 0=Integer, slot 1=Boolean(힌트). callee는 Integer를 반환.
    // DefinedCall outputs=[1] → slot 1(Boolean)에 Integer 결과 쓰기 → TypeMismatch.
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
            outputs: vec![1], // slot 1은 Boolean인데 callee는 Integer 반환
        },
    ]);
    let callee = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![],
        input_types: vec![integer_expression()],
        output_types: vec![integer_expression()], // Integer 반환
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

/// InvalidLiteral — Bind의 literal 값과 type_name이 불일치한다.
#[test]
fn verify_error_invalid_literal() {
    // type_name=Integer인데 value=Boolean(true)
    // analyze는 TypeInference → slot 타입을 Integer로 추론한 후
    // ContractVerifier가 literal 불일치를 감지한다.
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

/// CanNotFoundDefinedFunction — DefinedCall이 등록되지 않은 함수를 참조한다.
#[test]
fn verify_error_cannot_find_defined_function() {
    let result = analyze_single(
        1,
        vec![],
        vec![],
        vec![],
        vec![Instruction::DefinedCall {
            function_identifier: 999, // 존재하지 않는 함수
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

/// DefinedFunctionArgumentCountMismatch — DefinedCall 입력 수가 callee와 다르다.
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
            inputs: vec![0, 0], // 2개 전달, callee는 1개 기대
            outputs: vec![1],
        },
    ]);
    let callee = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![],
        input_types: vec![integer_expression()], // 1개만 기대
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

/// DefinedFunctionReturnCountMismatch — DefinedCall outputs 수가 callee와 다르다.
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
            outputs: vec![], // 0개 받으려 하지만 callee는 1개 반환
        },
    ]);
    let callee = ExpressionFunctionMetadata {
        function_identifier: 2,
        slot_types: vec![],
        input_types: vec![integer_expression()],
        output_types: vec![integer_expression()], // 1개 반환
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

/// ReturnFunctionMismatch — ReturnDefinedCall의 function_identifier가 현재 함수와 다르다.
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
            function_identifier: 2, // 현재 함수 식별자는 1인데 2를 가리킴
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

/// SlotOutOfBounds — ReturnDefinedCall에서 존재하지 않는 슬롯을 읽으려 한다.
///
/// # 비고
/// TypeInference는 DefinedCall/Call 명령어를 보고 출력 슬롯을 자동으로 채우므로,
/// `slot_types` 힌트 부족만으로는 SlotOutOfBounds를 유발할 수 없다.
/// ReturnDefinedCall의 `outputs` 슬롯이 선언된 slot_types 범위를 벗어날 때 발생한다.
#[test]
fn verify_error_slot_out_of_bounds() {
    // callee: slot 0만 존재하는데 ReturnDefinedCall에서 slot 1을 반환하려 한다.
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
        slot_types: vec![integer_expression()], // slot 0만 선언
        input_types: vec![],
        output_types: vec![integer_expression()],
    };
    let callee_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(1),
        },
        // slot 1은 존재하지 않는데 ReturnDefinedCall outputs=[1]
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

/// 여러 종류의 contract 오류가 한 번의 analyze 호출에서 동시에 보고된다.
#[test]
fn verify_error_multiple_errors_in_one_pass() {
    // JumpOutOfBounds + ArgumentCountMismatch 동시 발생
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
            }, // 인수 1개 (2개 필요)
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
