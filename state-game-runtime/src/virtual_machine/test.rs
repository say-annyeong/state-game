use std::sync::Arc;

use dashmap::DashMap;

use state_game_core::Namespace;

use super::{
    event::{RuntimeTaskYield, TrapReason},
    instruction::{ExpressionInstruction, Functions, Instruction, Literal, SpecialFunctions},
    scheduler::{Scheduler, SchedulerOption},
    types::{GenericTypeInterner, MapKey, PrimitiveType, RuntimeValue, TypeExpression},
    verifier::{
        type_analysis::analyze, virtual_machine_instruction_metadata::ExpressionFunctionMetadata,
    },
};

// -------------------------------------------------------------------------
// Helpers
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
    let ok_identifier = interner.intern(ok);
    let error_identifier = interner.intern(error);
    TypeExpression::Result {
        ok: ok_identifier,
        error: error_identifier,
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

/// Verifies and lowers a single function with `analyze`, then runs it in the scheduler.
/// Returns the slot array if execution completes without trapping.
///
/// `slot_types` needs to list only slots that require inference hints; the rest can be omitted.
/// Pass `vec![]` when the instructions provide enough information to infer all types.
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    let task_identifier = scheduler.spawn(1, inputs).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert!(traps.is_empty(), "unexpected traps: {traps:?}");
    scheduler.read_slots(task_identifier).unwrap().to_vec()
}

// =========================================================================
// Built-in function tests
// =========================================================================

// -------------------------------------------------------------------------
// Integer arithmetic: AddInteger, SubInteger, MulInteger, DivInteger,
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
                outputs: vec![2],
            },
            Instruction::Call {
                function_name: Functions::SubInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::MulInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![4],
            },
            Instruction::Call {
                function_name: Functions::DivInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::RemInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::RemEuclidInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![7],
            },
            Instruction::Call {
                function_name: Functions::PowInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![8],
            },
        ],
        vec![],
        GenericTypeInterner::new(),
        vec![],
    );
    assert_eq!(*slots[2].integer().unwrap(), 13);
    assert_eq!(*slots[3].integer().unwrap(), 7);
    assert_eq!(*slots[4].integer().unwrap(), 30);
    assert_eq!(*slots[5].integer().unwrap(), 3);
    assert_eq!(*slots[6].integer().unwrap(), 1);
    assert_eq!(*slots[7].integer().unwrap(), 1);
    assert_eq!(*slots[8].integer().unwrap(), 1000);
}

/// RemEuclid always returns a non-negative remainder, even for a negative dividend.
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
                outputs: vec![2],
            },
            Instruction::Call {
                function_name: Functions::RemEuclidInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![3],
            },
        ],
        vec![],
        GenericTypeInterner::new(),
        vec![],
    );
    assert_eq!(*slots[2].integer().unwrap(), -1);
    assert_eq!(*slots[3].integer().unwrap(), 2);
}

// -------------------------------------------------------------------------
// Floating-point arithmetic: AddFloat, SubFloat, MulFloat, DivFloat, PowFloat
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
                outputs: vec![2],
            },
            Instruction::Call {
                function_name: Functions::SubFloat,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::MulFloat,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![4],
            },
            Instruction::Call {
                function_name: Functions::DivFloat,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::PowFloat,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![6],
            },
        ],
        vec![],
        GenericTypeInterner::new(),
        vec![],
    );
    assert_eq!(*slots[2].float().unwrap(), 8.0);
    assert_eq!(*slots[3].float().unwrap(), 4.0);
    assert_eq!(*slots[4].float().unwrap(), 12.0);
    assert_eq!(*slots[5].float().unwrap(), 3.0);
    assert_eq!(*slots[6].float().unwrap(), 36.0);
}

// -------------------------------------------------------------------------
// Integer comparisons: EqualInteger, NotEqualInteger, GreaterThanInteger, LessThanInteger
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
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::EqualInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2],
                outputs: vec![4],
            },
            Instruction::Call {
                function_name: Functions::NotEqualInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2],
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::GreaterThanInteger,
                generic_arguments: Box::new([]),
                inputs: vec![2, 0],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::GreaterThanInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2],
                outputs: vec![7],
            },
            Instruction::Call {
                function_name: Functions::LessThanInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2],
                outputs: vec![8],
            },
            Instruction::Call {
                function_name: Functions::LessThanInteger,
                generic_arguments: Box::new([]),
                inputs: vec![2, 0],
                outputs: vec![9],
            },
        ],
        vec![],
        GenericTypeInterner::new(),
        vec![],
    );
    assert!(*slots[3].boolean().unwrap());
    assert!(!*slots[4].boolean().unwrap());
    assert!(*slots[5].boolean().unwrap());
    assert!(*slots[6].boolean().unwrap());
    assert!(!*slots[7].boolean().unwrap());
    assert!(*slots[8].boolean().unwrap());
    assert!(!*slots[9].boolean().unwrap());
}

// -------------------------------------------------------------------------
// Floating-point comparisons: GreaterThanFloat, LessThanFloat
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
                outputs: vec![2],
            },
            Instruction::Call {
                function_name: Functions::LessThanFloat,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::LessThanFloat,
                generic_arguments: Box::new([]),
                inputs: vec![1, 0],
                outputs: vec![4],
            },
        ],
        vec![],
        GenericTypeInterner::new(),
        vec![],
    );
    assert!(*slots[2].boolean().unwrap());
    assert!(!*slots[3].boolean().unwrap());
    assert!(*slots[4].boolean().unwrap());
}

// -------------------------------------------------------------------------
// Boolean operations: Not, And, Or, Xor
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
                outputs: vec![2],
            },
            Instruction::Call {
                function_name: Functions::Not,
                generic_arguments: Box::new([]),
                inputs: vec![1],
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::And,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![4],
            },
            Instruction::Call {
                function_name: Functions::And,
                generic_arguments: Box::new([]),
                inputs: vec![0, 0],
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::Or,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::Or,
                generic_arguments: Box::new([]),
                inputs: vec![1, 1],
                outputs: vec![7],
            },
            Instruction::Call {
                function_name: Functions::Xor,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![8],
            },
            Instruction::Call {
                function_name: Functions::Xor,
                generic_arguments: Box::new([]),
                inputs: vec![0, 0],
                outputs: vec![9],
            },
        ],
        vec![],
        GenericTypeInterner::new(),
        vec![],
    );
    assert!(!*slots[2].boolean().unwrap());
    assert!(*slots[3].boolean().unwrap());
    assert!(!*slots[4].boolean().unwrap());
    assert!(*slots[5].boolean().unwrap());
    assert!(*slots[6].boolean().unwrap());
    assert!(!*slots[7].boolean().unwrap());
    assert!(*slots[8].boolean().unwrap());
    assert!(!*slots[9].boolean().unwrap());
}

// -------------------------------------------------------------------------
// String operations: EqualString, StringLength, StringGetCharacter, StringCombine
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
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::EqualString,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2],
                outputs: vec![4],
            },
            Instruction::Call {
                function_name: Functions::StringLength,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![5],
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
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::StringCombine,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2],
                outputs: vec![7],
            },
        ],
        vec![],
        GenericTypeInterner::new(),
        vec![],
    );
    assert!(*slots[3].boolean().unwrap());
    assert!(!*slots[4].boolean().unwrap());
    assert_eq!(*slots[5].integer().unwrap(), 5);
    assert_eq!(*slots[6].character().unwrap(), 'e');
    assert_eq!(slots[7].string().unwrap().as_ref(), "helloworld");
}

// -------------------------------------------------------------------------
// String parsing: StringToInteger, StringToFloat, StringToBoolean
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
                outputs: vec![4],
            },
            Instruction::Call {
                function_name: Functions::StringToInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1],
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::StringToFloat,
                generic_arguments: Box::new([]),
                inputs: vec![2],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::StringToBoolean,
                generic_arguments: Box::new([]),
                inputs: vec![3],
                outputs: vec![7],
            },
        ],
        vec![],
        interner,
        vec![],
    );
    assert!(matches!(&*slots[4], RuntimeValue::Option(Some(v)) if *v.integer().unwrap() == 42));
    assert!(matches!(&*slots[5], RuntimeValue::Option(None)));
    assert!(matches!(&*slots[6], RuntimeValue::Option(Some(v)) if *v.float().unwrap() == 1.5));
    assert!(matches!(&*slots[7], RuntimeValue::Option(Some(v)) if *v.boolean().unwrap()));
}

// -------------------------------------------------------------------------
// Vectors: VectorNew, VectorPush, VectorGet, VectorPop
// -------------------------------------------------------------------------
#[test]
fn test_functions_vector_operations() {
    // VectorNew<Integer> → push 10 → push 20 → push 30
    // VectorGet index 1 → 20
    // VectorPop -> a vector with length 2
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
                outputs: vec![0],
            },
            Instruction::Call {
                function_name: Functions::VectorPush,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0, 2],
                outputs: vec![0],
            },
            Instruction::Call {
                function_name: Functions::VectorPush,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0, 3],
                outputs: vec![0],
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
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::VectorPop,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0],
                outputs: vec![6, 8],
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
                outputs: vec![7],
            },
        ],
        vec![],
        interner,
        vec![],
    );
    assert_eq!(*slots[5].integer().unwrap(), 20);
    assert_eq!(slots[6].vector().unwrap().len(), 2);
    assert_eq!(*slots[7].integer().unwrap(), 10);
    assert_eq!(*slots[8].integer().unwrap(), 30);
}

// -------------------------------------------------------------------------
// Option operations: IsSome, IsNone, UnwrapSome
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
                outputs: vec![2],
            },
            Instruction::Call {
                function_name: Functions::StringToInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1],
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::IsSome,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![2],
                outputs: vec![4],
            },
            Instruction::Call {
                function_name: Functions::IsSome,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![3],
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::IsNone,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![2],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::IsNone,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![3],
                outputs: vec![7],
            },
            Instruction::Call {
                function_name: Functions::UnwrapSome,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![2],
                outputs: vec![8],
            },
        ],
        vec![],
        interner,
        vec![],
    );
    assert!(*slots[4].boolean().unwrap());
    assert!(!*slots[5].boolean().unwrap());
    assert!(!*slots[6].boolean().unwrap());
    assert!(*slots[7].boolean().unwrap());
    assert_eq!(*slots[8].integer().unwrap(), 123);
}

// -------------------------------------------------------------------------
// Result operations: IsOk, IsErr, UnwrapOk, UnwrapErr
//
// WriteGlobalMemory is used only to create Result values.
// This test focuses on IsOk, IsErr, UnwrapOk, and UnwrapErr.
// -------------------------------------------------------------------------
#[test]
fn test_functions_result_operations() {
    let mut interner = GenericTypeInterner::new();
    let unit_or_string_result =
        result_expression(unit_expression(), string_expression(), &mut interner);

    // slot 0: namespace "allowed", slot 1: namespace "forbidden", slot 2: key, slot 3: value
    // slot 4: ok_result  (WriteGlobalMemory allowed)
    // slot 5: error_result (WriteGlobalMemory forbidden → permission denied)
    // slots 6..9: IsOk/IsErr results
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
                outputs: vec![4],
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteGlobalMemory,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![1, 2, 3],
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::IsOk,
                generic_arguments: Box::new([unit_expression(), string_expression()]),
                inputs: vec![4],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::IsErr,
                generic_arguments: Box::new([unit_expression(), string_expression()]),
                inputs: vec![4],
                outputs: vec![7],
            },
            Instruction::Call {
                function_name: Functions::IsOk,
                generic_arguments: Box::new([unit_expression(), string_expression()]),
                inputs: vec![5],
                outputs: vec![8],
            },
            Instruction::Call {
                function_name: Functions::IsErr,
                generic_arguments: Box::new([unit_expression(), string_expression()]),
                inputs: vec![5],
                outputs: vec![9],
            },
            Instruction::Call {
                function_name: Functions::UnwrapOk,
                generic_arguments: Box::new([unit_expression(), string_expression()]),
                inputs: vec![4],
                outputs: vec![10],
            },
            Instruction::Call {
                function_name: Functions::UnwrapErr,
                generic_arguments: Box::new([unit_expression(), string_expression()]),
                inputs: vec![5],
                outputs: vec![11],
            },
        ],
        vec![],
        interner,
        vec!["allowed"],
    );
    assert!(*slots[6].boolean().unwrap(), "IsOk(ok) should be true");
    assert!(!*slots[7].boolean().unwrap(), "IsErr(ok) should be false");
    assert!(!*slots[8].boolean().unwrap(), "IsOk(error) should be false");
    assert!(*slots[9].boolean().unwrap(), "IsErr(error) should be true");
    assert!(matches!(&*slots[10], RuntimeValue::Unit));
    assert_eq!(slots[11].string().unwrap().as_ref(), "permission denied");
}

// -------------------------------------------------------------------------
// Control flow: Jump, ConditionalJump
// -------------------------------------------------------------------------
#[test]
fn test_functions_control_flow() {
    // Program (instruction indices 0..8):
    //   0: Jump(2)             -> skips instruction 1
    //   1: Bind slot1=999      <- not executed
    //   2: Bind slot1=1
    //   3: Bind slot0=false
    //   4: ConditionalJump(slot0, true=5, false=7)
    //   5: Bind slot2=10       <- skipped because the condition is false
    //   6: Jump(8)             <- skipped
    //   7: Bind slot2=20       <- executed
    //   8: Bind slot1=1        <- Jump(8) target (placeholder)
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
    assert_eq!(
        *slots[1].integer().unwrap(),
        1,
        "Jump should skip the 999 bind"
    );
    assert_eq!(
        *slots[2].integer().unwrap(),
        20,
        "ConditionalJump false branch should execute"
    );
}

// -------------------------------------------------------------------------
// DefinedCall / ReturnDefinedCall
// -------------------------------------------------------------------------
#[test]
fn test_functions_defined_call_and_return() {
    // Parent: slot0=10, slot1=3 -> DefinedCall(callee) -> slot2 = 13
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
            outputs: vec![2],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    let parent_identifier = scheduler.spawn(1, vec![]).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert!(traps.is_empty(), "unexpected traps: {traps:?}");

    let slots = scheduler.read_slots(parent_identifier).unwrap();
    assert_eq!(*slots[2].integer().unwrap(), 13);
}

// -------------------------------------------------------------------------
// Bind: literals for every PrimitiveType
// -------------------------------------------------------------------------
#[test]
fn test_functions_bind_all_primitive_literals() {
    // Bind each of Unit, Integer, Float, String, Character, and Boolean, then check the values.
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
    assert_eq!(*slots[1].integer().unwrap(), -99);
    assert_eq!(*slots[2].float().unwrap(), std::f64::consts::E);
    assert_eq!(slots[3].string().unwrap().as_ref(), "hi");
    assert_eq!(*slots[4].character().unwrap(), 'Z');
    assert!(*slots[5].boolean().unwrap());
}

// =========================================================================
// SpecialFunctions tests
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
                outputs: vec![3],
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::ReadGlobalMemory,
                generic_arguments: Box::new([integer_expression()]),
                inputs: vec![0, 1],
                outputs: vec![4],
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
                outputs: vec![6],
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
                outputs: vec![9],
            },
        ],
        vec![],
        interner,
        vec!["ns"],
    );
    assert!(
        matches!(&*slots[3], RuntimeValue::Result(Ok(v))  if matches!(&**v, RuntimeValue::Unit))
    );
    assert!(matches!(&*slots[4], RuntimeValue::Result(Ok(v))  if *v.integer().unwrap() == 42));
    assert!(
        matches!(&*slots[6], RuntimeValue::Result(Err(v)) if v.string().unwrap().as_ref() == "absent")
    );
    assert!(
        matches!(&*slots[9], RuntimeValue::Result(Err(v)) if v.string().unwrap().as_ref() == "permission denied")
    );
}

// -------------------------------------------------------------------------
// GetInstructionPosition
// -------------------------------------------------------------------------
#[test]
fn test_special_get_instruction_position() {
    // Instruction 0: Bind slot0=0 (instruction pointer=0)
    // Instruction 1: GetInstructionPosition -> slot1 (instruction pointer=1)
    // Instruction 2: GetInstructionPosition -> slot2 (instruction pointer=2)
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
                outputs: vec![1],
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::GetInstructionPosition,
                generic_arguments: Box::new([]),
                inputs: vec![],
                outputs: vec![2],
            },
        ],
        vec![],
        GenericTypeInterner::new(),
        vec![],
    );
    assert_eq!(*slots[1].integer().unwrap(), 1);
    assert_eq!(*slots[2].integer().unwrap(), 2);
}

// -------------------------------------------------------------------------
// GetModificationNamespaceList
// -------------------------------------------------------------------------
#[test]
fn test_special_get_modification_namespace_list() {
    // Two allowed namespaces -> GetModificationNamespaceList -> Vector<String>
    let mut interner = GenericTypeInterner::new();
    let string_vector = vector_expression(string_expression(), &mut interner);

    let metadata = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![string_vector],
        input_types: vec![],
        output_types: vec![],
    };
    let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![Instruction::SpecialCall {
        function_name: SpecialFunctions::GetModificationNamespaceList,
        generic_arguments: Box::new([]),
        inputs: vec![],
        outputs: vec![0],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    let task_identifier = scheduler.spawn(1, vec![]).unwrap();
    assert!(scheduler.tick(SchedulerOption::default()).is_empty());

    let slots = scheduler.read_slots(task_identifier).unwrap();
    let namespace_vector = slots[0].vector().unwrap();
    assert_eq!(namespace_vector.len(), 2);
    let names: Vec<_> = namespace_vector
        .iter()
        .map(|value| value.string().unwrap().to_string())
        .collect();
    assert!(names.contains(&"alpha".to_string()));
    assert!(names.contains(&"beta".to_string()));
}

// -------------------------------------------------------------------------
// GetInputSlot / WriteOutputSlot
// -------------------------------------------------------------------------
#[test]
fn test_special_input_output_slots() {
    // The function receives integer(7) and string("hi") as inputs.
    // input_types = [integer_expression(), string_expression()] → slot0=7, slot1="hi"
    // slot2: index 0, slot3: index 1
    // slot4: GetInputSlot(2→index0)=7, slot5: GetInputSlot(3→index1)="hi"
    // slots 6 and 7: WriteOutputSlot results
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
            outputs: vec![4],
        },
        Instruction::SpecialCall {
            function_name: SpecialFunctions::GetInputSlot,
            generic_arguments: Box::new([string_expression()]),
            inputs: vec![3],
            outputs: vec![5],
        },
        Instruction::SpecialCall {
            function_name: SpecialFunctions::WriteOutputSlot,
            generic_arguments: Box::new([integer_expression()]),
            inputs: vec![2, 4],
            outputs: vec![6],
        },
        Instruction::SpecialCall {
            function_name: SpecialFunctions::WriteOutputSlot,
            generic_arguments: Box::new([string_expression()]),
            inputs: vec![3, 5],
            outputs: vec![7],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    let task_identifier = scheduler.spawn(1, inputs).unwrap();
    assert!(scheduler.tick(SchedulerOption::default()).is_empty());

    let slots = scheduler.read_slots(task_identifier).unwrap();
    assert_eq!(*slots[4].integer().unwrap(), 7);
    assert_eq!(slots[5].string().unwrap().as_ref(), "hi");

    let output_slots = scheduler.read_output_slots(task_identifier).unwrap();
    assert_eq!(output_slots.len(), 2);
    assert_eq!(*output_slots[0].integer().unwrap(), 7);
    assert_eq!(output_slots[1].string().unwrap().as_ref(), "hi");
}

// =========================================================================
// Runtime errors and traps
// =========================================================================

/// Dividing by zero with DivInteger raises a DivisionByZero trap.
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
            outputs: vec![2],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    scheduler.spawn(1, vec![]).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert_eq!(traps.len(), 1);
    assert!(matches!(traps[0].1.reason, TrapReason::DivisionByZero));
}

/// An out-of-range VectorGet raises an IndexOutOfBounds trap.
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
            outputs: vec![0],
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
            outputs: vec![2],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    scheduler.spawn(1, vec![]).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert_eq!(traps.len(), 1);
    assert!(matches!(
        traps[0].1.reason,
        TrapReason::IndexOutOfBounds { .. }
    ));
}

/// An out-of-range StringGetCharacter raises a StringIndexOutOfBounds trap.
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
            outputs: vec![2],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    scheduler.spawn(1, vec![]).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert_eq!(traps.len(), 1);
    assert!(matches!(
        traps[0].1.reason,
        TrapReason::StringIndexOutOfBounds { .. }
    ));
}

/// UnwrapSome(None) raises an UnwrapNone trap.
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
            outputs: vec![1],
        },
        Instruction::Call {
            function_name: Functions::UnwrapSome,
            generic_arguments: Box::new([integer_expression()]),
            inputs: vec![1],
            outputs: vec![2],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    scheduler.spawn(1, vec![]).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert_eq!(traps.len(), 1);
    assert!(matches!(traps[0].1.reason, TrapReason::UnwrapNone));
}

/// UnwrapOk(Err) raises an UnwrapErrOnOk trap.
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
            outputs: vec![3],
        },
        Instruction::Call {
            function_name: Functions::UnwrapOk,
            generic_arguments: Box::new([unit_expression(), string_expression()]),
            inputs: vec![3],
            outputs: vec![4],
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
    let namespaces: Arc<[Namespace]> = Arc::from(vec![]); // "bad" is not allowed
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    scheduler.spawn(1, vec![]).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert_eq!(traps.len(), 1);
    assert!(matches!(traps[0].1.reason, TrapReason::UnwrapErrOnOk));
}

/// UnwrapErr(Ok) raises an UnwrapOkOnErr trap.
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
            outputs: vec![3],
        },
        Instruction::Call {
            function_name: Functions::UnwrapErr,
            generic_arguments: Box::new([unit_expression(), string_expression()]),
            inputs: vec![3],
            outputs: vec![4],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    scheduler.spawn(1, vec![]).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert_eq!(traps.len(), 1);
    assert!(matches!(traps[0].1.reason, TrapReason::UnwrapOkOnErr));
}

/// VectorPop on an empty vector raises an IndexOutOfBounds trap.
#[test]
fn test_trap_vector_pop_empty() {
    let mut interner = GenericTypeInterner::new();
    let integer_vector = vector_expression(integer_expression(), &mut interner);

    let metadata = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![integer_vector, integer_expression()],
        input_types: vec![],
        output_types: vec![],
    };
    let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Call {
            function_name: Functions::VectorNew,
            generic_arguments: Box::new([integer_expression()]),
            inputs: vec![],
            outputs: vec![0],
        },
        Instruction::Call {
            function_name: Functions::VectorPop,
            generic_arguments: Box::new([integer_expression()]),
            inputs: vec![0],
            outputs: vec![0, 1],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    scheduler.spawn(1, vec![]).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert_eq!(traps.len(), 1);
    assert!(matches!(
        traps[0].1.reason,
        TrapReason::IndexOutOfBounds { .. }
    ));
}

/// CFG verification rejects a slot that is initialized on only one branch.
#[test]
fn test_trap_uninitialized_slot() {
    // ConditionalJump(false) skips slot1 initialization; AddInteger(slot1, slot2) then traps.
    //
    //   0: Bind slot0=false
    //   1: Bind slot2=0        (initializes slot2, which is also used in the false branch)
    //   2: Bind slot3=0        (type inference hint: slot1 is Integer)
    //   3: ConditionalJump(slot0, true=4, false=5)
    //   4: Bind slot1=5        <- executed only in the true branch (skipped)
    //   5: AddInteger(slot1, slot2) -> slot3; slot1 is uninitialized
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
        }, // 2 (type hint; skipped in the false branch)
        Instruction::ConditionalJump {
            condition: 0,
            true_target_position: 3,
            false_target_position: 4,
        }, // 3
        Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![1, 2],
            outputs: vec![3],
        }, // 4
    ]);
    // Explanation of the instruction order:
    //   0: Bind slot0=false
    //   1: Bind slot2=0
    //   2: Bind slot1=0  (a hint that lets TypeInference infer Integer for slot1; it runs in the false branch)
    // -> This structure always initializes slot1. Move the hint Bind into the true branch to leave it uninitialized.
    //
    // Correct structure:
    //   0: Bind slot0=false
    //   1: Bind slot2=0
    //   2: ConditionalJump(slot0, true=3, false=5)
    //   3: Bind slot1=99   <- true branch only (skipped)
    //   4: Jump(5)
    //   5: AddInteger(slot1, slot2) -> slot3; slot1 is uninitialized
    //
    // TypeInference sees Bind slot1=99 and infers Integer for slot1, so analysis succeeds.
    // At runtime, the false branch skips instruction 3, leaving slot1 uninitialized.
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
        }, // 3 (skipped)
        Instruction::Jump { target_position: 5 }, // 4 (skipped)
        Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![1, 2],
            outputs: vec![3],
        }, // 5
    ]);
    let program = vec![(meta2, instrs2)];
    let failure = analyze(&program, GenericTypeInterner::new()).unwrap_err();
    assert!(failure.contract_errors.iter().any(|error| matches!(
        error,
        super::verifier::contract_verifier::VerifyError::UnboundSlot { slot: 1, .. }
    )));
}

#[test]
fn runtime_rejects_wrong_external_input_count_and_type() {
    let metadata = ExpressionFunctionMetadata {
        function_identifier: 99,
        slot_types: vec![integer_expression()],
        input_types: vec![integer_expression()],
        output_types: vec![],
    };
    let analyzed = analyze(&[(metadata, Arc::from([]))], GenericTypeInterner::new()).unwrap();
    let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        Arc::from([]),
        analyzed.concrete_interner.clone(),
    );
    scheduler
        .spawn(99, vec![Arc::new(RuntimeValue::String(Arc::from("wrong")))])
        .unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert!(matches!(
        traps[0].1.reason,
        TrapReason::InputTypeMismatch { index: 0, .. }
    ));

    let analyzed = analyze(
        &[(
            ExpressionFunctionMetadata {
                function_identifier: 99,
                slot_types: vec![integer_expression()],
                input_types: vec![integer_expression()],
                output_types: vec![],
            },
            Arc::from([]),
        )],
        GenericTypeInterner::new(),
    )
    .unwrap();
    let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        Arc::from([]),
        analyzed.concrete_interner.clone(),
    );
    scheduler.spawn(99, vec![]).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());
    assert!(matches!(
        traps[0].1.reason,
        TrapReason::InputArgumentCountMismatch {
            expected: 1,
            found: 0
        }
    ));
}

/// A child task trap is propagated to the parent as ChildTaskTrapped.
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
            outputs: vec![2],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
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

/// InstructionBudgetExceeded stops an infinite Jump loop at the instruction limit.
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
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
// spawn_from_output: task wiring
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
            outputs: vec![2],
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
            outputs: vec![1],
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
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        namespaces,
        analyzed.concrete_interner.clone(),
    );
    let parent_task_identifier = scheduler.spawn(1, vec![]).unwrap();
    assert!(scheduler.tick(SchedulerOption::default()).is_empty());

    let child_task_identifier = scheduler
        .spawn_from_output(2, parent_task_identifier)
        .unwrap();
    assert!(scheduler.tick(SchedulerOption::default()).is_empty());

    let slots = scheduler.read_slots(child_task_identifier).unwrap();
    assert_eq!(*slots[1].integer().unwrap(), 77);

    let _ = RuntimeTaskYield::Finished;
}

// -------------------------------------------------------------------------
// Map: MapNew, MapInsert, MapUpdate, MapGet, MapRemove,
//      MapLength, MapKeys, MapContainsKey
// -------------------------------------------------------------------------
#[test]
fn test_functions_map_operations() {
    let slots = run_single(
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
                value: Literal::String("beta".into()),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(20),
            },
            Instruction::Bind {
                slot: 3,
                type_name: PrimitiveType::String,
                value: Literal::String("alpha".into()),
            },
            Instruction::Bind {
                slot: 4,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(10),
            },
            Instruction::Call {
                function_name: Functions::MapInsert,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1, 2],
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::MapInsert,
                generic_arguments: Box::new([]),
                inputs: vec![5, 3, 4],
                outputs: vec![6],
            },
            // Check lengths: slot 0 (initial map) = 0; slot 6 (after two inserts) = 2.
            Instruction::Call {
                function_name: Functions::MapLength,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![7],
            },
            Instruction::Call {
                function_name: Functions::MapLength,
                generic_arguments: Box::new([]),
                inputs: vec![6],
                outputs: vec![8],
            },
            // Look up keys: ["alpha", "beta"] (deterministic sort order).
            Instruction::Call {
                function_name: Functions::MapKeys,
                generic_arguments: Box::new([]),
                inputs: vec![6],
                outputs: vec![9],
            },
            // Update an existing key ("alpha" -> 99).
            Instruction::Bind {
                slot: 10,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(99),
            },
            Instruction::Call {
                function_name: Functions::MapUpdate,
                generic_arguments: Box::new([]),
                inputs: vec![6, 3, 10],
                outputs: vec![11, 12],
            },
            // Update a missing key ("gamma" -> 99): the map is unchanged and old = None.
            Instruction::Bind {
                slot: 13,
                type_name: PrimitiveType::String,
                value: Literal::String("gamma".into()),
            },
            Instruction::Call {
                function_name: Functions::MapUpdate,
                generic_arguments: Box::new([]),
                inputs: vec![11, 13, 10],
                outputs: vec![14, 15],
            },
            // Get, ContainsKey
            Instruction::Call {
                function_name: Functions::MapGet,
                generic_arguments: Box::new([]),
                inputs: vec![14, 3],
                outputs: vec![16],
            },
            Instruction::Call {
                function_name: Functions::MapContainsKey,
                generic_arguments: Box::new([]),
                inputs: vec![14, 3],
                outputs: vec![17],
            },
            Instruction::Call {
                function_name: Functions::MapContainsKey,
                generic_arguments: Box::new([]),
                inputs: vec![14, 13],
                outputs: vec![18],
            },
            // Remove ("alpha")
            Instruction::Call {
                function_name: Functions::MapRemove,
                generic_arguments: Box::new([]),
                inputs: vec![14, 3],
                outputs: vec![19, 20],
            },
            Instruction::Call {
                function_name: Functions::MapLength,
                generic_arguments: Box::new([]),
                inputs: vec![19],
                outputs: vec![21],
            },
        ],
        vec![],
        GenericTypeInterner::new(),
        vec![],
    );

    assert_eq!(*slots[7].integer().unwrap(), 0);
    assert_eq!(*slots[8].integer().unwrap(), 2);

    // Check BTreeMap order: "alpha" < "beta".
    let key_strings: Vec<String> = slots[9]
        .vector()
        .unwrap()
        .iter()
        .map(|item| item.string().unwrap().to_string())
        .collect();
    assert_eq!(key_strings, vec!["alpha".to_string(), "beta".to_string()]);

    assert_eq!(
        *slots[12]
            .option()
            .unwrap()
            .as_ref()
            .unwrap()
            .integer()
            .unwrap(),
        10
    );
    assert!(slots[15].option().unwrap().is_none());
    assert_eq!(
        *slots[16]
            .option()
            .unwrap()
            .as_ref()
            .unwrap()
            .integer()
            .unwrap(),
        99
    );
    assert!(*slots[17].boolean().unwrap());
    assert!(!*slots[18].boolean().unwrap());

    assert_eq!(
        *slots[20]
            .option()
            .unwrap()
            .as_ref()
            .unwrap()
            .integer()
            .unwrap(),
        99
    );
    assert_eq!(*slots[21].integer().unwrap(), 1);
    assert_eq!(
        *slots[19]
            .map()
            .unwrap()
            .get(&MapKey(Arc::new(RuntimeValue::String(Arc::from("beta")))))
            .unwrap()
            .integer()
            .unwrap(),
        20
    );
    // Check persistence: slot 6 still contains "alpha": 10.
    assert_eq!(
        *slots[6]
            .map()
            .unwrap()
            .get(&MapKey(Arc::new(RuntimeValue::String(Arc::from("alpha")))))
            .unwrap()
            .integer()
            .unwrap(),
        10
    );
}

// -------------------------------------------------------------------------
// Tuple: TupleNew, TupleLength, TupleSet, TupleGet, TupleRemove, TupleIsFilled
// -------------------------------------------------------------------------
#[test]
fn test_functions_tuple_operations() {
    let mut interner = GenericTypeInterner::new();
    let tuple_type = tuple_expression(
        vec![
            integer_expression(),
            string_expression(),
            boolean_expression(),
        ],
        &mut interner,
    );

    let slots = run_single(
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
            // The tuple has length 3; index 0 is initially empty.
            Instruction::Call {
                function_name: Functions::TupleLength,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            },
            Instruction::Call {
                function_name: Functions::TupleIsFilled,
                generic_arguments: Box::new([]),
                inputs: vec![0, 0],
                outputs: vec![2],
            },
            Instruction::Bind {
                slot: 3,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(42),
            },
            Instruction::Bind {
                slot: 4,
                type_name: PrimitiveType::String,
                value: Literal::String("hello".into()),
            },
            Instruction::Bind {
                slot: 5,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(true),
            },
            // Insert values at indices 0, 1, and 2 (slot numbers 0, 1, and 2 encode the tuple indices).
            Instruction::Call {
                function_name: Functions::TupleSet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 0, 3],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::TupleSet,
                generic_arguments: Box::new([]),
                inputs: vec![6, 1, 4],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::TupleSet,
                generic_arguments: Box::new([]),
                inputs: vec![6, 2, 5],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::TupleIsFilled,
                generic_arguments: Box::new([]),
                inputs: vec![6, 1],
                outputs: vec![7],
            },
            Instruction::Call {
                function_name: Functions::TupleGet,
                generic_arguments: Box::new([]),
                inputs: vec![6, 0],
                outputs: vec![8],
            },
            Instruction::Call {
                function_name: Functions::TupleGet,
                generic_arguments: Box::new([]),
                inputs: vec![6, 1],
                outputs: vec![9],
            },
            Instruction::Call {
                function_name: Functions::TupleGet,
                generic_arguments: Box::new([]),
                inputs: vec![6, 2],
                outputs: vec![10],
            },
            // Replace and then remove the value at index 1.
            Instruction::Bind {
                slot: 11,
                type_name: PrimitiveType::String,
                value: Literal::String("world".into()),
            },
            Instruction::Call {
                function_name: Functions::TupleSet,
                generic_arguments: Box::new([]),
                inputs: vec![6, 1, 11],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::TupleRemove,
                generic_arguments: Box::new([]),
                inputs: vec![6, 1],
                outputs: vec![12, 13],
            },
            Instruction::Call {
                function_name: Functions::TupleIsFilled,
                generic_arguments: Box::new([]),
                inputs: vec![12, 1],
                outputs: vec![14],
            },
        ],
        vec![],
        interner,
        vec![],
    );

    assert_eq!(*slots[1].integer().unwrap(), 3);
    assert!(!*slots[2].boolean().unwrap());
    assert!(*slots[7].boolean().unwrap());
    assert_eq!(*slots[8].integer().unwrap(), 42);
    assert_eq!(slots[9].string().unwrap().as_ref(), "hello");
    assert!(*slots[10].boolean().unwrap());
    assert_eq!(
        slots[13]
            .option()
            .unwrap()
            .as_ref()
            .unwrap()
            .string()
            .unwrap()
            .as_ref(),
        "world"
    );
    assert!(!*slots[14].boolean().unwrap());
    // Check persistence: slot 0 remains the original empty tuple.
    assert!(slots[0].tuple().unwrap().iter().all(Option::is_none));
}

/// Reading an empty Tuple element with TupleGet raises an UninitializedTupleElement trap.
#[test]
fn test_trap_tuple_get_uninitialized_element() {
    let mut interner = GenericTypeInterner::new();
    let tuple_type = tuple_expression(
        vec![integer_expression(), string_expression()],
        &mut interner,
    );

    let metadata = ExpressionFunctionMetadata {
        function_identifier: 1,
        slot_types: vec![tuple_type.clone(), string_expression()],
        input_types: vec![],
        output_types: vec![],
    };
    let instructions: Arc<[ExpressionInstruction]> = Arc::from(vec![
        Instruction::Call {
            function_name: Functions::TupleNew,
            generic_arguments: Box::new([tuple_type]),
            inputs: vec![],
            outputs: vec![0],
        },
        Instruction::Call {
            function_name: Functions::TupleGet,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![1],
        },
    ]);
    let analyzed = analyze(&[(metadata, instructions)], interner).unwrap_or_else(|error| {
        panic!(
            "analyze failed: {:?} {:?}",
            error.inference_errors, error.contract_errors
        )
    });

    let functions: Vec<_> = analyzed.functions.iter().cloned().collect();
    let mut scheduler = Scheduler::new(
        functions,
        Arc::new(DashMap::new()),
        Arc::from(vec![]),
        analyzed.concrete_interner.clone(),
    );
    scheduler.spawn(1, vec![]).unwrap();
    let traps = scheduler.tick(SchedulerOption::default());

    assert_eq!(traps.len(), 1);
    assert!(matches!(
        traps[0].1.reason,
        TrapReason::UninitializedTupleElement { index: 1 }
    ));
}
