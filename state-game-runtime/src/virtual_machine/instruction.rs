//! VM instruction set, literal payloads, and built-in function signature registries.
//!
//! # Intent
//! Parameterizes [`Instruction`] over [`InstructionTypeMaker`] so pre-lowering
//! [`ExpressionInstruction`] and post-lowering [`ConcreteInstruction`] share one
//! opcode representation without mixing generic and concrete type identifiers.
//!
//! # Constraints
//! - Built-in signatures in `FUNCTION_REGISTRY` and `SPECIAL_FUNCTIONS_REGISTRY`
//!   must stay synchronized by variant order (via `#[repr(usize)]`) and type
//!   contract with `RuntimeTask::dispatch` and `RuntimeTask::special_dispatch`.

use super::{
    super::define_function_registry,
    types::{
        ConcreteType, GenericIdentifier, GenericKind, GenericParameter, GenericTypeInterner,
        PrimitiveType, TypeExpression,
    },
};

/// Zero-based index into a task's contiguous local slot table.
pub(super) type Slot = u64;
/// Logical identifier of a user-defined function within a program.
pub(super) type FunctionIdentifier = u64;
/// Scheduler-assigned runtime execution context identifier.
pub(super) type RuntimeTaskIdentifier = u64;

/// Instruction stream parameterized by fully concrete [`ConcreteType`] arguments.
pub(super) type ConcreteInstruction = Instruction<ConcreteType>;
/// Pre-lowering instruction stream parameterized by [`TypeExpression`] arguments.
pub(super) type ExpressionInstruction = Instruction<TypeExpression>;

/// Sealed marker trait restricting [`Instruction`] type arguments to
/// [`TypeExpression`] or [`ConcreteType`].
pub(super) trait InstructionTypeMaker {}

/// Low-level VM instruction executed by `RuntimeTask` and checked by the verifier.
///
/// # Contract
/// - `Jump` and `ConditionalJump` targets are zero-based instruction indices.
/// - `DefinedCall` evaluates `inputs` positionally (preserving order and duplicate
///   slot references) and writes returned values into `outputs` upon resumption.
/// - `ReturnDefinedCall` returns `outputs` (or existing `output_slots` when
///   `outputs` is empty) to the caller.
///
/// # Assumptions
/// - All slot indices lie within the enclosing function's `slot_types` bounds
///   once verified.
#[allow(private_bounds)]
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Instruction<Type: InstructionTypeMaker> {
    /// Writes a primitive literal value into `slot`.
    Bind {
        slot: Slot,
        type_name: PrimitiveType,
        value: Literal,
    },

    /// Invokes a pure/core built-in function from `FUNCTION_REGISTRY`.
    Call {
        function_name: Functions,
        generic_arguments: Box<[Type]>,
        inputs: Vec<Slot>,
        output: Slot,
    },

    /// Invokes a runtime-environment operation from `SPECIAL_FUNCTIONS_REGISTRY`.
    SpecialCall {
        function_name: SpecialFunctions,
        generic_arguments: Box<[Type]>,
        inputs: Vec<Slot>,
        output: Slot,
    },

    /// Invokes a user-defined function within the verified program.
    ///
    /// # Intent
    /// `generic_arguments` is used during static inference/lowering and
    /// intentionally ignored at runtime execution.
    DefinedCall {
        function_identifier: FunctionIdentifier,
        generic_arguments: Box<[Type]>,
        inputs: Vec<Slot>,
        outputs: Vec<Slot>,
    },

    /// Unconditionally sets the instruction pointer to `target_position`.
    Jump { target_position: usize },

    /// Reads boolean `condition` and branches to `true_target_position` or
    /// `false_target_position`.
    ConditionalJump {
        condition: Slot,
        true_target_position: usize,
        false_target_position: usize,
    },

    /// Explicitly terminates the current user-defined function and returns
    /// `outputs` to the waiting parent task.
    ReturnDefinedCall {
        function_identifier: FunctionIdentifier,
        outputs: Vec<Slot>,
    },
}

/// Compile-time constant value embedded in [`Instruction::Bind`].
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Literal {
    Unit,
    Integer(i64),
    Float(f64),
    String(String),
    Character(char),
    Boolean(bool),
}

/// Formal generic and value type signature for a built-in function, constructed
/// on demand against a caller-supplied [`GenericTypeInterner`].
pub(super) struct FunctionSignature {
    pub(super) generics: Vec<GenericParameter>,
    pub(super) inputs: Vec<TypeExpression>,
    pub(super) output: TypeExpression,
}

/// Fixed-size compile-time table of signature builder functions indexed by enum
/// discriminant (`as usize`).
///
/// # Intent
/// Uses lazy builder closures instead of static literals so nested compound
/// [`TypeExpression`] nodes can register into the active [`GenericTypeInterner`].
pub(super) struct FunctionRegistry<const N: usize> {
    /// Builder callbacks keyed by `#[repr(usize)]` discriminant.
    pub(super) builders: [fn(&mut GenericTypeInterner) -> FunctionSignature; N],
}

impl<const N: usize> FunctionRegistry<N> {
    /// Constructs the [`FunctionSignature`] at `index` using `interner`,
    /// returning `None` if `index >= N`.
    pub(super) fn build(
        &self,
        index: usize,
        interner: &mut GenericTypeInterner,
    ) -> Option<FunctionSignature> {
        self.builders.get(index).map(|builder| builder(interner))
    }
}

fn primitive(primitive_type: PrimitiveType) -> TypeExpression {
    TypeExpression::Primitive(primitive_type)
}

fn vector_of(inner: TypeExpression, interner: &mut GenericTypeInterner) -> TypeExpression {
    let identifier = interner.intern(inner);
    TypeExpression::Vector(identifier)
}

fn option_of(inner: TypeExpression, interner: &mut GenericTypeInterner) -> TypeExpression {
    let identifier = interner.intern(inner);
    TypeExpression::Option(identifier)
}

fn result_of(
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

fn generic(identifier: u64) -> TypeExpression {
    TypeExpression::Generic(GenericIdentifier(identifier))
}

fn generic_parameter(identifier: u64) -> GenericParameter {
    GenericParameter {
        identifier: GenericIdentifier(identifier),
        kind: GenericKind::Type,
        constraints: &[],
    }
}

/// Standard built-in VM operations covering arithmetic, comparisons, boolean logic,
/// string operations, persistent vector operations, and `Option`/`Result` inspection.
///
/// # Contract
/// - Paired 1-to-1 with `FUNCTION_REGISTRY` in variant declaration order.
/// - `VectorGet`, `VectorPop`, `StringGetCharacter`, `DivInteger`, `RemInteger`,
///   `RemEuclidInteger`, and `Unwrap*` trap at runtime on domain/bounds failures.
define_function_registry!(
    pub(super) enum Functions;
    pub(super) const FUNCTION_REGISTRY;

    AddInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Integer),
        }
    },
    SubInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Integer),
        }
    },
    MulInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Integer),
        }
    },
    DivInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Integer),
        }
    },
    RemInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Integer),
        }
    },
    RemEuclidInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Integer),
        }
    },
    PowInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Integer),
        }
    },

    AddFloat => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Float), primitive(PrimitiveType::Float)],
            output: primitive(PrimitiveType::Float),
        }
    },
    SubFloat => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Float), primitive(PrimitiveType::Float)],
            output: primitive(PrimitiveType::Float),
        }
    },
    MulFloat => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Float), primitive(PrimitiveType::Float)],
            output: primitive(PrimitiveType::Float),
        }
    },
    DivFloat => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Float), primitive(PrimitiveType::Float)],
            output: primitive(PrimitiveType::Float),
        }
    },
    PowFloat => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Float), primitive(PrimitiveType::Float)],
            output: primitive(PrimitiveType::Float),
        }
    },

    EqualInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    NotEqualInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    GreaterThanInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    LessThanInteger => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Integer), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    GreaterThanFloat => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Float), primitive(PrimitiveType::Float)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    LessThanFloat => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Float), primitive(PrimitiveType::Float)],
            output: primitive(PrimitiveType::Boolean),
        }
    },

    Not => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Boolean)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    And => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Boolean), primitive(PrimitiveType::Boolean)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    Or => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Boolean), primitive(PrimitiveType::Boolean)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    Xor => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Boolean), primitive(PrimitiveType::Boolean)],
            output: primitive(PrimitiveType::Boolean),
        }
    },

    EqualString => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String), primitive(PrimitiveType::String)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    StringLength => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String)],
            output: primitive(PrimitiveType::Integer),
        }
    },
    StringGetCharacter => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String), primitive(PrimitiveType::Integer)],
            output: primitive(PrimitiveType::Character),
        }
    },
    StringCombine => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String), primitive(PrimitiveType::String)],
            output: primitive(PrimitiveType::String),
        }
    },
    StringToInteger => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String)],
            output: option_of(primitive(PrimitiveType::Integer), interner),
        }
    },
    StringToFloat => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String)],
            output: option_of(primitive(PrimitiveType::Float), interner),
        }
    },
    StringToBoolean => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String)],
            output: option_of(primitive(PrimitiveType::Boolean), interner),
        }
    },

    VectorGet => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![vector_of(generic(0), interner), primitive(PrimitiveType::Integer)],
            output: generic(0),
        }
    },
    VectorNew => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![],
            output: vector_of(generic(0), interner),
        }
    },
    VectorPush => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![vector_of(generic(0), interner), generic(0)],
            output: vector_of(generic(0), interner),
        }
    },
    VectorPop => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![vector_of(generic(0), interner)],
            output: vector_of(generic(0), interner),
        }
    },

    IsSome => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![option_of(generic(0), interner)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    IsNone => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![option_of(generic(0), interner)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    IsOk => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![result_of(generic(0), generic(1), interner)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    IsErr => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![result_of(generic(0), generic(1), interner)],
            output: primitive(PrimitiveType::Boolean),
        }
    },
    UnwrapSome => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![option_of(generic(0), interner)],
            output: generic(0),
        }
    },
    UnwrapOk => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![result_of(generic(0), generic(1), interner)],
            output: generic(0),
        }
    },
    UnwrapErr => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![result_of(generic(0), generic(1), interner)],
            output: generic(1),
        }
    },
);

/// Privileged/context-aware VM operations interacting with shared tick-scoped
/// global memory, instruction introspection, and task `input_slots`/`output_slots`.
///
/// # Contract
/// - Paired 1-to-1 with `SPECIAL_FUNCTIONS_REGISTRY` in variant declaration order.
/// - `WriteGlobalMemory` enforces `modification_namespace_list` write permissions.
/// - `GetInputSlot` traps on out-of-bounds or `Uninitialized` entries.
define_function_registry!(
    pub(super) enum SpecialFunctions;
    pub(super) const SPECIAL_FUNCTIONS_REGISTRY;

    ReadGlobalMemory => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![primitive(PrimitiveType::String), primitive(PrimitiveType::String)],
            output: result_of(generic(0), primitive(PrimitiveType::String), interner),
        }
    },
    WriteGlobalMemory => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![primitive(PrimitiveType::String), primitive(PrimitiveType::String), generic(0)],
            output: result_of(primitive(PrimitiveType::Unit), primitive(PrimitiveType::String), interner),
        }
    },
    GetInstructionPosition => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![],
            output: primitive(PrimitiveType::Integer),
        }
    },
    GetModificationNamespaceList => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![],
            output: vector_of(primitive(PrimitiveType::String), interner),
        }
    },
    GetInputSlot => {
        |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![primitive(PrimitiveType::Integer)],
            output: generic(0),
        }
    },
    WriteOutputSlot => {
        |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![primitive(PrimitiveType::Integer), generic(0)],
            output: result_of(primitive(PrimitiveType::Unit), primitive(PrimitiveType::String), interner),
        }
    },
);
