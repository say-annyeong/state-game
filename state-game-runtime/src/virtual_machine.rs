//! Internal VM subsystem combining instruction definitions, type representation,
//! lowering/verification passes, task execution, and cooperative scheduling.

mod event;
pub mod instruction;
mod macros;
mod runtime_task;
mod scheduler;
pub mod types;
mod verifier;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dashmap::DashMap;
    use state_game_core::Namespace;

    use super::{
        event::{RuntimeTaskYield, TrapReason},
        instruction::{ExpressionInstruction, Functions, Instruction, Literal, SpecialFunctions},
        scheduler::{Scheduler, SchedulerOption},
        types::{GenericTypeInterner, PrimitiveType, RuntimeValue, TypeExpression},
        verifier::{
            type_analysis::analyze,
            virtual_machine_instruction_metadata::ExpressionFunctionMetadata,
        },
    };

    // -------------------------------------------------------------------------
    // 헬퍼
    // -------------------------------------------------------------------------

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

    fn vector_expression(
        inner: TypeExpression,
        interner: &mut GenericTypeInterner,
    ) -> TypeExpression {
        TypeExpression::Vector(interner.intern(inner))
    }

    fn option_expression(
        inner: TypeExpression,
        interner: &mut GenericTypeInterner,
    ) -> TypeExpression {
        TypeExpression::Option(interner.intern(inner))
    }

    fn result_expression(
        ok: TypeExpression,
        error: TypeExpression,
        interner: &mut GenericTypeInterner,
    ) -> TypeExpression {
        let ok_identifier = interner.intern(ok);
        let error_identifier = interner.intern(error);
        TypeExpression::Result {
            ok: ok_identifier,
            error: error_identifier,
        }
    }

    /// 단일 함수를 `analyze`로 검증·lowering 후 스케줄러에서 실행한다.
    /// trap 없이 완료되면 슬롯 배열을 반환한다.
    ///
    /// `slot_types`는 추론 힌트가 필요한 슬롯만 기재하고 나머지는 비워도 된다.
    /// 명령어에서 타입을 충분히 추론할 수 있으면 `vec![]`로 넘겨도 된다.
    fn run_single(
        slot_types: Vec<TypeExpression>,
        input_types: Vec<TypeExpression>,
        output_types: Vec<TypeExpression>,
        instructions: Vec<ExpressionInstruction>,
        inputs: Vec<Arc<RuntimeValue>>,
        interner: GenericTypeInterner,
        allowed_namespaces: Vec<&str>,
    ) -> Vec<Arc<RuntimeValue>> {
        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types,
            input_types,
            output_types,
        };
        let instructions: Arc<[ExpressionInstruction]> = Arc::from(instructions);
        let program = vec![(metadata, instructions)];

        let analyzed = analyze(&program, interner).unwrap_or_else(|error| {
            panic!(
                "analyze failed — inference: {:?}, contract: {:?}",
                error.inference_errors, error.contract_errors
            )
        });

        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = allowed_namespaces
            .into_iter()
            .map(|namespace_name| Namespace(Arc::from(namespace_name)))
            .collect();
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        let task_identifier = scheduler.spawn(1, inputs).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert!(traps.is_empty(), "unexpected traps: {traps:?}");
        scheduler.read_slots(task_identifier).unwrap().to_vec()
    }

    // =========================================================================
    // Functions 테스트
    // =========================================================================

    // -------------------------------------------------------------------------
    // 정수 산술: AddInteger, SubInteger, MulInteger, DivInteger,
    //            RemInteger, RemEuclidInteger, PowInteger
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_integer_arithmetic() {
        // slot 0: 10, slot 1: 3
        // slot 2: Add(10,3)=13   slot 3: Sub(10,3)=7
        // slot 4: Mul(10,3)=30   slot 5: Div(10,3)=3
        // slot 6: Rem(10,3)=1    slot 7: RemEuclid(10,3)=1
        // slot 8: Pow(10,3)=1000
        let slots = run_single(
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
                    output: 2,
                },
                Instruction::Call {
                    function_name: Functions::SubInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 3,
                },
                Instruction::Call {
                    function_name: Functions::MulInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 4,
                },
                Instruction::Call {
                    function_name: Functions::DivInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 5,
                },
                Instruction::Call {
                    function_name: Functions::RemInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 6,
                },
                Instruction::Call {
                    function_name: Functions::RemEuclidInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 7,
                },
                Instruction::Call {
                    function_name: Functions::PowInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 8,
                },
            ],
            vec![],
            GenericTypeInterner::new(),
            vec![],
        );
        assert_eq!(*slots[2].integer(), 13);
        assert_eq!(*slots[3].integer(), 7);
        assert_eq!(*slots[4].integer(), 30);
        assert_eq!(*slots[5].integer(), 3);
        assert_eq!(*slots[6].integer(), 1);
        assert_eq!(*slots[7].integer(), 1);
        assert_eq!(*slots[8].integer(), 1000);
    }

    /// RemEuclid는 음수 피제수에서도 항상 비음수 나머지를 반환한다.
    #[test]
    fn test_functions_rem_euclid_negative() {
        // slot 0: -7, slot 1: 3
        // slot 2: Rem(-7,3)      = -1
        // slot 3: RemEuclid(-7,3) = 2
        let slots = run_single(
            vec![],
            vec![],
            vec![],
            vec![
                Instruction::Bind {
                    slot: 0,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(-7),
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(3),
                },
                Instruction::Call {
                    function_name: Functions::RemInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 2,
                },
                Instruction::Call {
                    function_name: Functions::RemEuclidInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 3,
                },
            ],
            vec![],
            GenericTypeInterner::new(),
            vec![],
        );
        assert_eq!(*slots[2].integer(), -1);
        assert_eq!(*slots[3].integer(), 2);
    }

    // -------------------------------------------------------------------------
    // 실수 산술: AddFloat, SubFloat, MulFloat, DivFloat, PowFloat
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_float_arithmetic() {
        // slot 0: 6.0, slot 1: 2.0
        // slot 2: Add=8.0  slot 3: Sub=4.0  slot 4: Mul=12.0
        // slot 5: Div=3.0  slot 6: Pow(6,2)=36.0
        let slots = run_single(
            vec![],
            vec![],
            vec![],
            vec![
                Instruction::Bind {
                    slot: 0,
                    type_name: PrimitiveType::Float,
                    value: Literal::Float(6.0),
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::Float,
                    value: Literal::Float(2.0),
                },
                Instruction::Call {
                    function_name: Functions::AddFloat,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 2,
                },
                Instruction::Call {
                    function_name: Functions::SubFloat,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 3,
                },
                Instruction::Call {
                    function_name: Functions::MulFloat,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 4,
                },
                Instruction::Call {
                    function_name: Functions::DivFloat,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 5,
                },
                Instruction::Call {
                    function_name: Functions::PowFloat,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 6,
                },
            ],
            vec![],
            GenericTypeInterner::new(),
            vec![],
        );
        assert_eq!(*slots[2].float(), 8.0);
        assert_eq!(*slots[3].float(), 4.0);
        assert_eq!(*slots[4].float(), 12.0);
        assert_eq!(*slots[5].float(), 3.0);
        assert_eq!(*slots[6].float(), 36.0);
    }

    // -------------------------------------------------------------------------
    // 정수 비교: EqualInteger, NotEqualInteger, GreaterThanInteger, LessThanInteger
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_integer_comparison() {
        // slot 0: 5, slot 1: 5, slot 2: 7
        // slot 3: Equal(5,5)=true    slot 4: Equal(5,7)=false
        // slot 5: NotEqual(5,7)=true
        // slot 6: GreaterThan(7,5)=true  slot 7: GreaterThan(5,7)=false
        // slot 8: LessThan(5,7)=true     slot 9: LessThan(7,5)=false
        let slots = run_single(
            vec![],
            vec![],
            vec![],
            vec![
                Instruction::Bind {
                    slot: 0,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(5),
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(5),
                },
                Instruction::Bind {
                    slot: 2,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(7),
                },
                Instruction::Call {
                    function_name: Functions::EqualInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 3,
                },
                Instruction::Call {
                    function_name: Functions::EqualInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 2],
                    output: 4,
                },
                Instruction::Call {
                    function_name: Functions::NotEqualInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 2],
                    output: 5,
                },
                Instruction::Call {
                    function_name: Functions::GreaterThanInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![2, 0],
                    output: 6,
                },
                Instruction::Call {
                    function_name: Functions::GreaterThanInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 2],
                    output: 7,
                },
                Instruction::Call {
                    function_name: Functions::LessThanInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 2],
                    output: 8,
                },
                Instruction::Call {
                    function_name: Functions::LessThanInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![2, 0],
                    output: 9,
                },
            ],
            vec![],
            GenericTypeInterner::new(),
            vec![],
        );
        assert!(*slots[3].boolean());
        assert!(!*slots[4].boolean());
        assert!(*slots[5].boolean());
        assert!(*slots[6].boolean());
        assert!(!*slots[7].boolean());
        assert!(*slots[8].boolean());
        assert!(!*slots[9].boolean());
    }

    // -------------------------------------------------------------------------
    // 실수 비교: GreaterThanFloat, LessThanFloat
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_float_comparison() {
        // slot 0: 3.14, slot 1: 2.71
        // slot 2: GreaterThan(3.14, 2.71)=true  slot 3: LessThan(3.14, 2.71)=false
        // slot 4: LessThan(2.71, 3.14)=true
        let slots = run_single(
            vec![],
            vec![],
            vec![],
            vec![
                Instruction::Bind {
                    slot: 0,
                    type_name: PrimitiveType::Float,
                    value: Literal::Float(std::f64::consts::PI),
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::Float,
                    value: Literal::Float(2.71),
                },
                Instruction::Call {
                    function_name: Functions::GreaterThanFloat,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 2,
                },
                Instruction::Call {
                    function_name: Functions::LessThanFloat,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 3,
                },
                Instruction::Call {
                    function_name: Functions::LessThanFloat,
                    generic_arguments: Box::new([]),
                    inputs: vec![1, 0],
                    output: 4,
                },
            ],
            vec![],
            GenericTypeInterner::new(),
            vec![],
        );
        assert!(*slots[2].boolean());
        assert!(!*slots[3].boolean());
        assert!(*slots[4].boolean());
    }

    // -------------------------------------------------------------------------
    // 논리 연산: Not, And, Or, Xor
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_boolean_logic() {
        // slot 0: true, slot 1: false
        // slot 2: Not(true)=false   slot 3: Not(false)=true
        // slot 4: And(true,false)=false  slot 5: And(true,true)=true
        // slot 6: Or(true,false)=true    slot 7: Or(false,false)=false
        // slot 8: Xor(true,false)=true   slot 9: Xor(true,true)=false
        let slots = run_single(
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
                    type_name: PrimitiveType::Boolean,
                    value: Literal::Boolean(false),
                },
                Instruction::Call {
                    function_name: Functions::Not,
                    generic_arguments: Box::new([]),
                    inputs: vec![0],
                    output: 2,
                },
                Instruction::Call {
                    function_name: Functions::Not,
                    generic_arguments: Box::new([]),
                    inputs: vec![1],
                    output: 3,
                },
                Instruction::Call {
                    function_name: Functions::And,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 4,
                },
                Instruction::Call {
                    function_name: Functions::And,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 0],
                    output: 5,
                },
                Instruction::Call {
                    function_name: Functions::Or,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 6,
                },
                Instruction::Call {
                    function_name: Functions::Or,
                    generic_arguments: Box::new([]),
                    inputs: vec![1, 1],
                    output: 7,
                },
                Instruction::Call {
                    function_name: Functions::Xor,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 8,
                },
                Instruction::Call {
                    function_name: Functions::Xor,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 0],
                    output: 9,
                },
            ],
            vec![],
            GenericTypeInterner::new(),
            vec![],
        );
        assert!(!*slots[2].boolean());
        assert!(*slots[3].boolean());
        assert!(!*slots[4].boolean());
        assert!(*slots[5].boolean());
        assert!(*slots[6].boolean());
        assert!(!*slots[7].boolean());
        assert!(*slots[8].boolean());
        assert!(!*slots[9].boolean());
    }

    // -------------------------------------------------------------------------
    // 문자열: EqualString, StringLength, StringGetCharacter, StringCombine
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_string_operations() {
        // slot 0: "hello", slot 1: "hello", slot 2: "world"
        // slot 3: Equal("hello","hello")=true  slot 4: Equal("hello","world")=false
        // slot 5: Length("hello")=5
        // slot 6: GetChar("hello", slot8)='e'  (slot8=index 1)
        // slot 7: Combine("hello","world")="helloworld"
        // slot 8: index=1
        let slots = run_single(
            vec![],
            vec![],
            vec![],
            vec![
                Instruction::Bind {
                    slot: 0,
                    type_name: PrimitiveType::String,
                    value: Literal::String("hello".into()),
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::String,
                    value: Literal::String("hello".into()),
                },
                Instruction::Bind {
                    slot: 2,
                    type_name: PrimitiveType::String,
                    value: Literal::String("world".into()),
                },
                Instruction::Call {
                    function_name: Functions::EqualString,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    output: 3,
                },
                Instruction::Call {
                    function_name: Functions::EqualString,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 2],
                    output: 4,
                },
                Instruction::Call {
                    function_name: Functions::StringLength,
                    generic_arguments: Box::new([]),
                    inputs: vec![0],
                    output: 5,
                },
                Instruction::Bind {
                    slot: 8,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(1),
                },
                Instruction::Call {
                    function_name: Functions::StringGetCharacter,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 8],
                    output: 6,
                },
                Instruction::Call {
                    function_name: Functions::StringCombine,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 2],
                    output: 7,
                },
            ],
            vec![],
            GenericTypeInterner::new(),
            vec![],
        );
        assert!(*slots[3].boolean());
        assert!(!*slots[4].boolean());
        assert_eq!(*slots[5].integer(), 5);
        assert_eq!(*slots[6].character(), 'e');
        assert_eq!(slots[7].string().as_ref(), "helloworld");
    }

    // -------------------------------------------------------------------------
    // 문자열 파싱: StringToInteger, StringToFloat, StringToBoolean
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_string_parsing() {
        // slot 0: "42"   → StringToInteger → Some(42)
        // slot 1: "abc"  → StringToInteger → None
        // slot 2: "1.5"  → StringToFloat   → Some(1.5)
        // slot 3: "true" → StringToBoolean → Some(true)
        let mut interner = GenericTypeInterner::new();
        let optional_integer = option_expression(integer_expression(), &mut interner);
        let optional_float = option_expression(float_expression(), &mut interner);
        let optional_boolean = option_expression(boolean_expression(), &mut interner);
        let slots = run_single(
            vec![
                string_expression(),
                string_expression(),
                string_expression(),
                string_expression(),
                optional_integer.clone(),
                optional_integer.clone(),
                optional_float,
                optional_boolean,
            ],
            vec![],
            vec![],
            vec![
                Instruction::Bind {
                    slot: 0,
                    type_name: PrimitiveType::String,
                    value: Literal::String("42".into()),
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::String,
                    value: Literal::String("abc".into()),
                },
                Instruction::Bind {
                    slot: 2,
                    type_name: PrimitiveType::String,
                    value: Literal::String("1.5".into()),
                },
                Instruction::Bind {
                    slot: 3,
                    type_name: PrimitiveType::String,
                    value: Literal::String("true".into()),
                },
                Instruction::Call {
                    function_name: Functions::StringToInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0],
                    output: 4,
                },
                Instruction::Call {
                    function_name: Functions::StringToInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![1],
                    output: 5,
                },
                Instruction::Call {
                    function_name: Functions::StringToFloat,
                    generic_arguments: Box::new([]),
                    inputs: vec![2],
                    output: 6,
                },
                Instruction::Call {
                    function_name: Functions::StringToBoolean,
                    generic_arguments: Box::new([]),
                    inputs: vec![3],
                    output: 7,
                },
            ],
            vec![],
            interner,
            vec![],
        );
        assert!(matches!(&*slots[4], RuntimeValue::Option(Some(v)) if *v.integer() == 42));
        assert!(matches!(&*slots[5], RuntimeValue::Option(None)));
        assert!(matches!(&*slots[6], RuntimeValue::Option(Some(v)) if *v.float() == 1.5));
        assert!(matches!(&*slots[7], RuntimeValue::Option(Some(v)) if *v.boolean()));
    }

    // -------------------------------------------------------------------------
    // 벡터: VectorNew, VectorPush, VectorGet, VectorPop
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_vector_operations() {
        // VectorNew<Integer> → push 10 → push 20 → push 30
        // VectorGet index 1 → 20
        // VectorPop → 길이 2인 벡터
        // VectorGet index 0 on popped vec → 10
        let mut interner = GenericTypeInterner::new();
        let integer_vector = vector_expression(integer_expression(), &mut interner);
        let slots = run_single(
            vec![
                integer_vector.clone(),
                integer_expression(),
                integer_expression(),
                integer_expression(),
                integer_expression(),
                integer_expression(),
                integer_vector,
                integer_expression(),
            ],
            vec![],
            vec![],
            vec![
                Instruction::Call {
                    function_name: Functions::VectorNew,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![],
                    output: 0,
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(10),
                },
                Instruction::Bind {
                    slot: 2,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(20),
                },
                Instruction::Bind {
                    slot: 3,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(30),
                },
                Instruction::Call {
                    function_name: Functions::VectorPush,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![0, 1],
                    output: 0,
                },
                Instruction::Call {
                    function_name: Functions::VectorPush,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![0, 2],
                    output: 0,
                },
                Instruction::Call {
                    function_name: Functions::VectorPush,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![0, 3],
                    output: 0,
                },
                Instruction::Bind {
                    slot: 4,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(1),
                },
                Instruction::Call {
                    function_name: Functions::VectorGet,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![0, 4],
                    output: 5,
                },
                Instruction::Call {
                    function_name: Functions::VectorPop,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![0],
                    output: 6,
                },
                Instruction::Bind {
                    slot: 4,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(0),
                },
                Instruction::Call {
                    function_name: Functions::VectorGet,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![6, 4],
                    output: 7,
                },
            ],
            vec![],
            interner,
            vec![],
        );
        assert_eq!(*slots[5].integer(), 20);
        assert_eq!(slots[6].vector().len(), 2);
        assert_eq!(*slots[7].integer(), 10);
    }

    // -------------------------------------------------------------------------
    // Option 조작: IsSome, IsNone, UnwrapSome
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_option_operations() {
        // "123" → StringToInteger → Some(123)
        // "xyz" → StringToInteger → None
        // IsSome(Some)=true,  IsSome(None)=false
        // IsNone(Some)=false, IsNone(None)=true
        // UnwrapSome(Some)=123
        let mut interner = GenericTypeInterner::new();
        let optional_integer = option_expression(integer_expression(), &mut interner);
        let slots = run_single(
            vec![
                string_expression(),
                string_expression(),
                optional_integer.clone(),
                optional_integer,
                boolean_expression(),
                boolean_expression(),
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
                    value: Literal::String("123".into()),
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::String,
                    value: Literal::String("xyz".into()),
                },
                Instruction::Call {
                    function_name: Functions::StringToInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0],
                    output: 2,
                },
                Instruction::Call {
                    function_name: Functions::StringToInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![1],
                    output: 3,
                },
                Instruction::Call {
                    function_name: Functions::IsSome,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![2],
                    output: 4,
                },
                Instruction::Call {
                    function_name: Functions::IsSome,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![3],
                    output: 5,
                },
                Instruction::Call {
                    function_name: Functions::IsNone,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![2],
                    output: 6,
                },
                Instruction::Call {
                    function_name: Functions::IsNone,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![3],
                    output: 7,
                },
                Instruction::Call {
                    function_name: Functions::UnwrapSome,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![2],
                    output: 8,
                },
            ],
            vec![],
            interner,
            vec![],
        );
        assert!(*slots[4].boolean());
        assert!(!*slots[5].boolean());
        assert!(!*slots[6].boolean());
        assert!(*slots[7].boolean());
        assert_eq!(*slots[8].integer(), 123);
    }

    // -------------------------------------------------------------------------
    // Result 조작: IsOk, IsErr, UnwrapOk, UnwrapErr
    //
    // WriteGlobalMemory는 Result 값 생성 수단으로만 사용한다.
    // 이 테스트의 주제는 IsOk/IsErr/UnwrapOk/UnwrapErr이다.
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_result_operations() {
        let mut interner = GenericTypeInterner::new();
        let unit_or_string_result =
            result_expression(unit_expression(), string_expression(), &mut interner);

        // slot 0: namespace "allowed", slot 1: namespace "forbidden", slot 2: key, slot 3: value
        // slot 4: ok_result  (WriteGlobalMemory allowed)
        // slot 5: error_result (WriteGlobalMemory forbidden → permission denied)
        // slot 6..9: IsOk/IsErr 결과
        // slot 10: UnwrapOk(ok)=Unit, slot 11: UnwrapErr(error)="permission denied"
        let slots = run_single(
            vec![
                string_expression(),
                string_expression(),
                string_expression(),
                integer_expression(),
                unit_or_string_result.clone(),
                unit_or_string_result,
                boolean_expression(),
                boolean_expression(),
                boolean_expression(),
                boolean_expression(),
                unit_expression(),
                string_expression(),
            ],
            vec![],
            vec![],
            vec![
                Instruction::Bind {
                    slot: 0,
                    type_name: PrimitiveType::String,
                    value: Literal::String("allowed".into()),
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::String,
                    value: Literal::String("forbidden".into()),
                },
                Instruction::Bind {
                    slot: 2,
                    type_name: PrimitiveType::String,
                    value: Literal::String("k".into()),
                },
                Instruction::Bind {
                    slot: 3,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(42),
                },
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::WriteGlobalMemory,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![0, 2, 3],
                    output: 4,
                },
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::WriteGlobalMemory,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![1, 2, 3],
                    output: 5,
                },
                Instruction::Call {
                    function_name: Functions::IsOk,
                    generic_arguments: Box::new([unit_expression(), string_expression()]),
                    inputs: vec![4],
                    output: 6,
                },
                Instruction::Call {
                    function_name: Functions::IsErr,
                    generic_arguments: Box::new([unit_expression(), string_expression()]),
                    inputs: vec![4],
                    output: 7,
                },
                Instruction::Call {
                    function_name: Functions::IsOk,
                    generic_arguments: Box::new([unit_expression(), string_expression()]),
                    inputs: vec![5],
                    output: 8,
                },
                Instruction::Call {
                    function_name: Functions::IsErr,
                    generic_arguments: Box::new([unit_expression(), string_expression()]),
                    inputs: vec![5],
                    output: 9,
                },
                Instruction::Call {
                    function_name: Functions::UnwrapOk,
                    generic_arguments: Box::new([unit_expression(), string_expression()]),
                    inputs: vec![4],
                    output: 10,
                },
                Instruction::Call {
                    function_name: Functions::UnwrapErr,
                    generic_arguments: Box::new([unit_expression(), string_expression()]),
                    inputs: vec![5],
                    output: 11,
                },
            ],
            vec![],
            interner,
            vec!["allowed"],
        );
        assert!(*slots[6].boolean(), "IsOk(ok) should be true");
        assert!(!*slots[7].boolean(), "IsErr(ok) should be false");
        assert!(!*slots[8].boolean(), "IsOk(error) should be false");
        assert!(*slots[9].boolean(), "IsErr(error) should be true");
        assert!(matches!(&*slots[10], RuntimeValue::Unit));
        assert_eq!(slots[11].string().as_ref(), "permission denied");
    }

    // -------------------------------------------------------------------------
    // 제어 흐름: Jump, ConditionalJump
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_control_flow() {
        // 프로그램 (인덱스 0~8):
        //   0: Jump(2)             → 명령 1 건너뜀
        //   1: Bind slot1=999      ← 실행 안 됨
        //   2: Bind slot1=1
        //   3: Bind slot0=false
        //   4: ConditionalJump(slot0, true=5, false=7)
        //   5: Bind slot2=10       ← false이므로 건너뜀
        //   6: Jump(8)             ← 건너뜀
        //   7: Bind slot2=20       ← 실행됨
        //   8: Bind slot1=1        ← Jump(8) 착지점 (더미)
        let slots = run_single(
            vec![],
            vec![],
            vec![],
            vec![
                Instruction::Jump { target_position: 2 },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(999),
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(1),
                },
                Instruction::Bind {
                    slot: 0,
                    type_name: PrimitiveType::Boolean,
                    value: Literal::Boolean(false),
                },
                Instruction::ConditionalJump {
                    condition: 0,
                    true_target_position: 5,
                    false_target_position: 7,
                },
                Instruction::Bind {
                    slot: 2,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(10),
                },
                Instruction::Jump { target_position: 8 },
                Instruction::Bind {
                    slot: 2,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(20),
                },
                Instruction::Bind {
                    slot: 1,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(1),
                },
            ],
            vec![],
            GenericTypeInterner::new(),
            vec![],
        );
        assert_eq!(*slots[1].integer(), 1, "Jump should skip the 999 bind");
        assert_eq!(
            *slots[2].integer(),
            20,
            "ConditionalJump false branch should execute"
        );
    }

    // -------------------------------------------------------------------------
    // DefinedCall / ReturnDefinedCall
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_defined_call_and_return() {
        // 부모: slot0=10, slot1=3 → DefinedCall(callee) → slot2 = 13
        // callee: input[0]+input[1] → ReturnDefinedCall
        let parent_metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![],
            input_types: vec![],
            output_types: vec![],
        };
        let parent_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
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
            Instruction::DefinedCall {
                function_identifier: 2,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            },
        ]);

        let callee_metadata = ExpressionFunctionMetadata {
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
                output: 2,
            },
            Instruction::ReturnDefinedCall {
                function_identifier: 2,
                outputs: vec![2],
            },
        ]);

        let program = vec![
            (parent_metadata, parent_instructions),
            (callee_metadata, callee_instructions),
        ];
        let analyzed = analyze(&program, GenericTypeInterner::new()).unwrap_or_else(|error| {
            panic!(
                "analyze failed — inference: {:?}, contract: {:?}",
                error.inference_errors, error.contract_errors
            )
        });

        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        let parent_identifier = scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert!(traps.is_empty(), "unexpected traps: {traps:?}");

        let slots = scheduler.read_slots(parent_identifier).unwrap();
        assert_eq!(*slots[2].integer(), 13);
    }

    // -------------------------------------------------------------------------
    // Bind — 모든 PrimitiveType 리터럴
    // -------------------------------------------------------------------------
    #[test]
    fn test_functions_bind_all_primitive_literals() {
        // Unit, Integer, Float, String, Character, Boolean 각각 Bind 후 값 확인
        let slots = run_single(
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
                    value: Literal::Integer(-99),
                },
                Instruction::Bind {
                    slot: 2,
                    type_name: PrimitiveType::Float,
                    value: Literal::Float(std::f64::consts::E),
                },
                Instruction::Bind {
                    slot: 3,
                    type_name: PrimitiveType::String,
                    value: Literal::String("hi".into()),
                },
                Instruction::Bind {
                    slot: 4,
                    type_name: PrimitiveType::Character,
                    value: Literal::Character('Z'),
                },
                Instruction::Bind {
                    slot: 5,
                    type_name: PrimitiveType::Boolean,
                    value: Literal::Boolean(true),
                },
            ],
            vec![],
            GenericTypeInterner::new(),
            vec![],
        );
        assert!(matches!(&*slots[0], RuntimeValue::Unit));
        assert_eq!(*slots[1].integer(), -99);
        assert_eq!(*slots[2].float(), std::f64::consts::E);
        assert_eq!(slots[3].string().as_ref(), "hi");
        assert_eq!(*slots[4].character(), 'Z');
        assert!(*slots[5].boolean());
    }

    // =========================================================================
    // SpecialFunctions 테스트
    // =========================================================================

    // -------------------------------------------------------------------------
    // ReadGlobalMemory / WriteGlobalMemory
    // -------------------------------------------------------------------------
    #[test]
    fn test_special_global_memory_read_write() {
        // 1) WriteGlobalMemory("ns","k",42)       → Ok(Unit)
        // 2) ReadGlobalMemory("ns","k")            → Ok(42)
        // 3) ReadGlobalMemory("ns","missing")      → Err("absent")
        // 4) WriteGlobalMemory("bad","k",1)        → Err("permission denied")
        let mut interner = GenericTypeInterner::new();
        let unit_or_string_result =
            result_expression(unit_expression(), string_expression(), &mut interner);
        let integer_or_string_result =
            result_expression(integer_expression(), string_expression(), &mut interner);

        let slots = run_single(
            vec![
                string_expression(),
                string_expression(),
                integer_expression(),
                unit_or_string_result.clone(),
                integer_or_string_result.clone(),
                string_expression(),
                integer_or_string_result,
                string_expression(),
                integer_expression(),
                unit_or_string_result,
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
                    value: Literal::Integer(42),
                },
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::WriteGlobalMemory,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![0, 1, 2],
                    output: 3,
                },
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::ReadGlobalMemory,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![0, 1],
                    output: 4,
                },
                Instruction::Bind {
                    slot: 5,
                    type_name: PrimitiveType::String,
                    value: Literal::String("missing".into()),
                },
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::ReadGlobalMemory,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![0, 5],
                    output: 6,
                },
                Instruction::Bind {
                    slot: 7,
                    type_name: PrimitiveType::String,
                    value: Literal::String("bad".into()),
                },
                Instruction::Bind {
                    slot: 8,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(1),
                },
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::WriteGlobalMemory,
                    generic_arguments: Box::new([integer_expression()]),
                    inputs: vec![7, 1, 8],
                    output: 9,
                },
            ],
            vec![],
            interner,
            vec!["ns"],
        );
        assert!(
            matches!(&*slots[3], RuntimeValue::Result(Ok(v))  if matches!(&**v, RuntimeValue::Unit))
        );
        assert!(matches!(&*slots[4], RuntimeValue::Result(Ok(v))  if *v.integer() == 42));
        assert!(
            matches!(&*slots[6], RuntimeValue::Result(Err(v)) if v.string().as_ref() == "absent")
        );
        assert!(
            matches!(&*slots[9], RuntimeValue::Result(Err(v)) if v.string().as_ref() == "permission denied")
        );
    }

    // -------------------------------------------------------------------------
    // GetInstructionPosition
    // -------------------------------------------------------------------------
    #[test]
    fn test_special_get_instruction_position() {
        // 명령 0: Bind slot0=0 (instruction pointer=0)
        // 명령 1: GetInstructionPosition → slot1 (instruction pointer=1)
        // 명령 2: GetInstructionPosition → slot2 (instruction pointer=2)
        let slots = run_single(
            vec![],
            vec![],
            vec![],
            vec![
                Instruction::Bind {
                    slot: 0,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(0),
                },
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::GetInstructionPosition,
                    generic_arguments: Box::new([]),
                    inputs: vec![],
                    output: 1,
                },
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::GetInstructionPosition,
                    generic_arguments: Box::new([]),
                    inputs: vec![],
                    output: 2,
                },
            ],
            vec![],
            GenericTypeInterner::new(),
            vec![],
        );
        assert_eq!(*slots[1].integer(), 1);
        assert_eq!(*slots[2].integer(), 2);
    }

    // -------------------------------------------------------------------------
    // GetModificationNamespaceList
    // -------------------------------------------------------------------------
    #[test]
    fn test_special_get_modification_namespace_list() {
        // 허용 namespace 2개 → GetModificationNamespaceList → Vector<String>
        let mut interner = GenericTypeInterner::new();
        let string_vector = vector_expression(string_expression(), &mut interner);

        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![string_vector],
            input_types: vec![],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> =
            Arc::from(vec![Instruction::SpecialCall {
                function_name: SpecialFunctions::GetModificationNamespaceList,
                generic_arguments: Box::new([]),
                inputs: vec![],
                output: 0,
            }]);
        let program = vec![(metadata, instructions)];
        let analyzed = analyze(&program, interner).unwrap_or_else(|error| {
            panic!(
                "analyze failed — inference: {:?}, contract: {:?}",
                error.inference_errors, error.contract_errors
            )
        });

        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![
            Namespace(Arc::from("alpha")),
            Namespace(Arc::from("beta")),
        ]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        let task_identifier = scheduler.spawn(1, vec![]).unwrap();
        assert!(scheduler.tick(SchedulerOption::default()).is_empty());

        let slots = scheduler.read_slots(task_identifier).unwrap();
        let namespace_vector = slots[0].vector();
        assert_eq!(namespace_vector.len(), 2);
        let names: Vec<_> = namespace_vector
            .iter()
            .map(|value| value.string().to_string())
            .collect();
        assert!(names.contains(&"alpha".to_string()));
        assert!(names.contains(&"beta".to_string()));
    }

    // -------------------------------------------------------------------------
    // GetInputSlot / WriteOutputSlot
    // -------------------------------------------------------------------------
    #[test]
    fn test_special_input_output_slots() {
        // 함수가 input으로 integer(7), string("hi")를 받는다.
        // input_types = [integer_expression(), string_expression()] → slot0=7, slot1="hi"
        // slot2: index 0, slot3: index 1
        // slot4: GetInputSlot(2→index0)=7, slot5: GetInputSlot(3→index1)="hi"
        // slot6, slot7: WriteOutputSlot 결과
        let mut interner = GenericTypeInterner::new();
        let unit_or_string_result =
            result_expression(unit_expression(), string_expression(), &mut interner);

        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![
                integer_expression(),          // 0: input[0]
                string_expression(),           // 1: input[1]
                integer_expression(),          // 2: index 0
                integer_expression(),          // 3: index 1
                integer_expression(),          // 4: GetInputSlot result
                string_expression(),           // 5: GetInputSlot result
                unit_or_string_result.clone(), // 6: WriteOutputSlot result
                unit_or_string_result,         // 7: WriteOutputSlot result
            ],
            input_types: vec![integer_expression(), string_expression()],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Bind {
                slot: 3,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::GetInputSlot,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![2],
                output: 4,
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::GetInputSlot,
                generic_arguments: Box::new([string_expression()]),
                inputs: vec![3],
                output: 5,
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteOutputSlot,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![2, 4],
                output: 6,
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteOutputSlot,
                generic_arguments: Box::new([string_expression()]),
                inputs: vec![3, 5],
                output: 7,
            },
        ]);
        let program = vec![(metadata, instructions)];
        let analyzed = analyze(&program, interner).unwrap_or_else(|error| {
            panic!(
                "analyze failed — inference: {:?}, contract: {:?}",
                error.inference_errors, error.contract_errors
            )
        });

        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let inputs = vec![
            Arc::new(RuntimeValue::Integer(7)),
            Arc::new(RuntimeValue::String(Arc::from("hi"))),
        ];
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        let task_identifier = scheduler.spawn(1, inputs).unwrap();
        assert!(scheduler.tick(SchedulerOption::default()).is_empty());

        let slots = scheduler.read_slots(task_identifier).unwrap();
        assert_eq!(*slots[4].integer(), 7);
        assert_eq!(slots[5].string().as_ref(), "hi");

        let output_slots = scheduler.read_output_slots(task_identifier).unwrap();
        assert_eq!(output_slots.len(), 2);
        assert_eq!(*output_slots[0].integer(), 7);
        assert_eq!(output_slots[1].string().as_ref(), "hi");
    }

    // =========================================================================
    // 런타임 오류 / 트랩 케이스
    // =========================================================================

    /// DivInteger 0으로 나누기 → DivisionByZero 트랩
    #[test]
    fn test_trap_division_by_zero() {
        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![],
            input_types: vec![],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(10),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Call {
                function_name: Functions::DivInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                output: 2,
            },
        ]);
        let program = vec![(metadata, instructions)];
        let analyzed = analyze(&program, GenericTypeInterner::new()).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });
        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert_eq!(traps.len(), 1);
        assert!(matches!(traps[0].1.reason, TrapReason::DivisionByZero));
    }

    /// VectorGet 범위 초과 → IndexOutOfBounds 트랩
    #[test]
    fn test_trap_vector_index_out_of_bounds() {
        let mut interner = GenericTypeInterner::new();
        let integer_vector = vector_expression(integer_expression(), &mut interner);

        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![integer_vector, integer_expression(), integer_expression()],
            input_types: vec![],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Call {
                function_name: Functions::VectorNew,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![],
                output: 0,
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Call {
                function_name: Functions::VectorGet,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0, 1],
                output: 2,
            },
        ]);
        let program = vec![(metadata, instructions)];
        let analyzed = analyze(&program, interner).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });
        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert_eq!(traps.len(), 1);
        assert!(matches!(
            traps[0].1.reason,
            TrapReason::IndexOutOfBounds { .. }
        ));
    }

    /// StringGetCharacter 범위 초과 → StringIndexOutOfBounds 트랩
    #[test]
    fn test_trap_string_index_out_of_bounds() {
        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![],
            input_types: vec![],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::String,
                value: Literal::String("hi".into()),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(99),
            },
            Instruction::Call {
                function_name: Functions::StringGetCharacter,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                output: 2,
            },
        ]);
        let program = vec![(metadata, instructions)];
        let analyzed = analyze(&program, GenericTypeInterner::new()).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });
        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert_eq!(traps.len(), 1);
        assert!(matches!(
            traps[0].1.reason,
            TrapReason::StringIndexOutOfBounds { .. }
        ));
    }

    /// UnwrapSome(None) → UnwrapNone 트랩
    #[test]
    fn test_trap_unwrap_none() {
        let mut interner = GenericTypeInterner::new();
        let optional_integer = option_expression(integer_expression(), &mut interner);

        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![string_expression(), optional_integer, integer_expression()],
            input_types: vec![],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::String,
                value: Literal::String("xyz".into()),
            },
            Instruction::Call {
                function_name: Functions::StringToInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                output: 1,
            },
            Instruction::Call {
                function_name: Functions::UnwrapSome,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![1],
                output: 2,
            },
        ]);
        let program = vec![(metadata, instructions)];
        let analyzed = analyze(&program, interner).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });
        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert_eq!(traps.len(), 1);
        assert!(matches!(traps[0].1.reason, TrapReason::UnwrapNone));
    }

    /// UnwrapOk(Err) → UnwrapErrOnOk 트랩
    #[test]
    fn test_trap_unwrap_ok_on_err() {
        let mut interner = GenericTypeInterner::new();
        let unit_or_string_result =
            result_expression(unit_expression(), string_expression(), &mut interner);

        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![
                string_expression(),
                string_expression(),
                integer_expression(),
                unit_or_string_result,
                unit_expression(),
            ],
            input_types: vec![],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::String,
                value: Literal::String("bad".into()),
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
                output: 3,
            },
            Instruction::Call {
                function_name: Functions::UnwrapOk,
                generic_arguments: Box::new([unit_expression(), string_expression()]),
                inputs: vec![3],
                output: 4,
            },
        ]);
        let program = vec![(metadata, instructions)];
        let analyzed = analyze(&program, interner).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });
        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]); // "bad" 허용 안 됨
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert_eq!(traps.len(), 1);
        assert!(matches!(traps[0].1.reason, TrapReason::UnwrapErrOnOk));
    }

    /// UnwrapErr(Ok) → UnwrapOkOnErr 트랩
    #[test]
    fn test_trap_unwrap_err_on_ok() {
        let mut interner = GenericTypeInterner::new();
        let unit_or_string_result =
            result_expression(unit_expression(), string_expression(), &mut interner);

        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![
                string_expression(),
                string_expression(),
                integer_expression(),
                unit_or_string_result,
                string_expression(),
            ],
            input_types: vec![],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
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
                output: 3,
            },
            Instruction::Call {
                function_name: Functions::UnwrapErr,
                generic_arguments: Box::new([unit_expression(), string_expression()]),
                inputs: vec![3],
                output: 4,
            },
        ]);
        let program = vec![(metadata, instructions)];
        let analyzed = analyze(&program, interner).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });
        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![Namespace(Arc::from("ns"))]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert_eq!(traps.len(), 1);
        assert!(matches!(traps[0].1.reason, TrapReason::UnwrapOkOnErr));
    }

    /// VectorPop on empty vector → IndexOutOfBounds 트랩
    #[test]
    fn test_trap_vector_pop_empty() {
        let mut interner = GenericTypeInterner::new();
        let integer_vector = vector_expression(integer_expression(), &mut interner);

        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![integer_vector],
            input_types: vec![],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Call {
                function_name: Functions::VectorNew,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![],
                output: 0,
            },
            Instruction::Call {
                function_name: Functions::VectorPop,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0],
                output: 0,
            },
        ]);
        let program = vec![(metadata, instructions)];
        let analyzed = analyze(&program, interner).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });
        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert_eq!(traps.len(), 1);
        assert!(matches!(
            traps[0].1.reason,
            TrapReason::IndexOutOfBounds { .. }
        ));
    }

    /// 미초기화 슬롯 읽기 → UninitializedSlotTrap
    #[test]
    fn test_trap_uninitialized_slot() {
        // ConditionalJump(false) → slot1 초기화 명령을 건너뜀 → AddInteger(slot1, slot2) → 트랩
        //
        //   0: Bind slot0=false
        //   1: Bind slot2=0        (slot2 초기화 — false 분기에서도 사용)
        //   2: Bind slot3=0        (타입 추론용 힌트: slot1은 Integer)
        //   3: ConditionalJump(slot0, true=4, false=5)
        //   4: Bind slot1=5        ← true 분기만 실행 (건너뜀)
        //   5: AddInteger(slot1, slot2) → slot3  ← slot1 미초기화
        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![],
            input_types: vec![],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(false),
            }, // 0
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            }, // 1
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            }, // 2 (타입 힌트 — false 분기에서 건너뜀)
            Instruction::ConditionalJump {
                condition: 0,
                true_target_position: 3,
                false_target_position: 4,
            }, // 3
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1, 2],
                output: 3,
            }, // 4
        ]);
        // 명령 순서 재설명:
        //   0: Bind slot0=false
        //   1: Bind slot2=0
        //   2: Bind slot1=0  (TypeInference가 slot1=Integer로 추론하는 힌트, false 분기에선 실행됨)
        // → 위 구조로는 slot1이 항상 초기화됨. 힌트 Bind를 true 분기 뒤에 두어야 함.
        //
        // 올바른 구조:
        //   0: Bind slot0=false
        //   1: Bind slot2=0
        //   2: ConditionalJump(slot0, true=3, false=5)
        //   3: Bind slot1=99   ← true 분기만 (건너뜀)
        //   4: Jump(5)
        //   5: AddInteger(slot1, slot2) → slot3  ← slot1 미초기화
        //
        // TypeInference는 Bind slot1=99를 보고 slot1=Integer로 추론하므로 analyze 성공.
        // 런타임에서는 false 분기로 명령3을 건너뛰어 slot1이 Uninitialized 상태.
        let meta2 = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![],
            input_types: vec![],
            output_types: vec![],
        };
        let instrs2: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(false),
            }, // 0
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            }, // 1
            Instruction::ConditionalJump {
                condition: 0,
                true_target_position: 3,
                false_target_position: 5,
            }, // 2
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(99),
            }, // 3 (건너뜀)
            Instruction::Jump { target_position: 5 }, // 4 (건너뜀)
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1, 2],
                output: 3,
            }, // 5
        ]);
        let program = vec![(meta2, instrs2)];
        let analyzed = analyze(&program, GenericTypeInterner::new()).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });
        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert_eq!(traps.len(), 1);
        assert!(matches!(
            traps[0].1.reason,
            TrapReason::UninitializedSlotTrap { slot: 1 }
        ));
    }

    /// 자식 태스크 트랩 → 부모로 ChildTaskTrapped 전파
    #[test]
    fn test_trap_child_propagates_to_parent() {
        let parent_metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![integer_expression()],
            input_types: vec![],
            output_types: vec![],
        };
        let parent_instructions: Arc<[ExpressionInstruction]> =
            Arc::from(vec![Instruction::DefinedCall {
                function_identifier: 2,
                generic_arguments: Box::new([]),
                inputs: vec![],
                outputs: vec![0],
            }]);
        let child_metadata = ExpressionFunctionMetadata {
            function_identifier: 2,
            slot_types: vec![],
            input_types: vec![],
            output_types: vec![integer_expression()],
        };
        let child_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(5),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Call {
                function_name: Functions::DivInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                output: 2,
            },
            Instruction::ReturnDefinedCall {
                function_identifier: 2,
                outputs: vec![2],
            },
        ]);
        let program = vec![
            (parent_metadata, parent_instructions),
            (child_metadata, child_instructions),
        ];
        let analyzed = analyze(&program, GenericTypeInterner::new()).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });
        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        let parent_identifier = scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert_eq!(traps.len(), 2);
        assert!(matches!(traps[0].1.reason, TrapReason::DivisionByZero));
        assert_eq!(traps[1].0, parent_identifier);
        assert!(matches!(
            traps[1].1.reason,
            TrapReason::ChildTaskTrapped { .. }
        ));
    }

    /// InstructionBudgetExceeded: 무한 Jump 루프를 스텝 제한으로 중단
    #[test]
    fn test_trap_instruction_budget_exceeded() {
        let metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![],
            input_types: vec![],
            output_types: vec![],
        };
        let instructions: Arc<[ExpressionInstruction]> =
            Arc::from(vec![Instruction::Jump { target_position: 0 }]);
        let program = vec![(metadata, instructions)];
        let analyzed = analyze(&program, GenericTypeInterner::new()).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });
        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        scheduler.spawn(1, vec![]).unwrap();
        let scheduler_option = SchedulerOption {
            maximum_instructions_per_run: Some(10),
            ..SchedulerOption::default()
        };
        let traps = scheduler.tick(scheduler_option);
        assert_eq!(traps.len(), 1);
        assert!(matches!(
            traps[0].1.reason,
            TrapReason::InstructionBudgetExceeded {
                executed: 10,
                limit: 10
            }
        ));
    }

    // =========================================================================
    // spawn_from_output — 태스크 연결
    // =========================================================================
    #[test]
    fn test_special_spawn_from_output_chains_tasks() {
        // producer: WriteOutputSlot(0, 77) → consumer: GetInputSlot(0) → slot1
        let mut interner = GenericTypeInterner::new();
        let unit_or_string_result =
            result_expression(unit_expression(), string_expression(), &mut interner);

        let producer_metadata = ExpressionFunctionMetadata {
            function_identifier: 1,
            slot_types: vec![
                integer_expression(),
                integer_expression(),
                unit_or_string_result,
            ],
            input_types: vec![],
            output_types: vec![],
        };
        let producer_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(77),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteOutputSlot,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0, 1],
                output: 2,
            },
        ]);

        let consumer_metadata = ExpressionFunctionMetadata {
            function_identifier: 2,
            slot_types: vec![integer_expression(), integer_expression()],
            input_types: vec![integer_expression()],
            output_types: vec![],
        };
        let consumer_instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::GetInputSlot,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0],
                output: 1,
            },
        ]);

        let program = vec![
            (producer_metadata, producer_instructions),
            (consumer_metadata, consumer_instructions),
        ];
        let analyzed = analyze(&program, interner).unwrap_or_else(|error| {
            panic!(
                "analyze failed: {:?} {:?}",
                error.inference_errors, error.contract_errors
            )
        });

        let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
        let namespaces: Arc<[Namespace]> = Arc::from(vec![]);
        let mut scheduler = Scheduler::new(functions, Arc::new(DashMap::new()), namespaces);
        let parent_task_identifier = scheduler.spawn(1, vec![]).unwrap();
        assert!(scheduler.tick(SchedulerOption::default()).is_empty());

        let child_task_identifier = scheduler
            .spawn_from_output(2, parent_task_identifier)
            .unwrap();
        assert!(scheduler.tick(SchedulerOption::default()).is_empty());

        let slots = scheduler.read_slots(child_task_identifier).unwrap();
        assert_eq!(*slots[1].integer(), 77);

        let _ = RuntimeTaskYield::Finished;
    }
}
