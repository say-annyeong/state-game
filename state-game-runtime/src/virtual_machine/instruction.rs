//! VM instruction set, literal payloads, and built-in function signature registries.
//!
//! # Intent
//! Parameterizes [`Instruction`] over [`InstructionTypeMaker`] so pre-lowering
//! [`ExpressionInstruction`] and post-lowering [`ConcreteInstruction`] share one
//! opcode representation without mixing generic and concrete type identifiers.
//!
//! # Constraints
//! - Built-in signatures and runtime handlers are paired by variant order in
//!   `FUNCTION_REGISTRY` and `SPECIAL_FUNCTIONS_REGISTRY`.
//! - Runtime handler behavior must remain consistent with its declared signature.

use std::{collections::BTreeMap, ops::Deref, sync::Arc};

use dashmap::{Entry, try_result::TryResult};

use state_game_core::{Identifier, Namespace};

use super::{
    super::define_function_registry,
    event::{RuntimeTaskLogLevel, RuntimeTaskTrap, TrapReason, VerifierBug},
    runtime_task::RuntimeTask,
    types::{
        ConcreteType, GenericIdentifier, GenericKind, GenericParameter, GenericTypeInterner,
        MapKey, PrimitiveType, RuntimeValue, TypeExpression, persistent_vector::PersistentVector,
    },
};

/// Zero-based index into a task's contiguous local slot table.
pub type Slot = u64;
/// Logical identifier of a user-defined function within a program.
pub type FunctionIdentifier = u64;
/// Scheduler-assigned runtime execution context identifier.
pub type RuntimeTaskIdentifier = u64;

pub(super) type FunctionSignatureBuilder = fn(&mut GenericTypeInterner) -> FunctionSignature;

pub(super) type BuiltinFunction =
    fn(&mut RuntimeTask, &[Slot]) -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap>;

/// Instruction stream accepted by the runtime after contract verification.
pub type ConcreteInstruction = VerifiedInstruction<ConcreteType>;
/// Lowered instruction stream awaiting contract verification.
pub(super) type LoweredInstruction = NotVerifiedInstruction<ConcreteType>;
/// Pre-lowering instruction stream parameterized by [`TypeExpression`] arguments.
pub type ExpressionInstruction = Instruction<TypeExpression>;

/// Sealed marker trait restricting [`Instruction`] type arguments to
/// [`TypeExpression`] or [`ConcreteType`].
pub trait InstructionTypeMaker {}

#[derive(Clone, Debug, PartialEq)]
pub struct NotVerifiedInstruction<T: InstructionTypeMaker>(pub(super) Instruction<T>);

impl<T: InstructionTypeMaker> NotVerifiedInstruction<T> {
    pub(super) fn new(instruction: Instruction<T>) -> Self {
        Self(instruction)
    }

    pub(super) fn as_instruction(&self) -> &Instruction<T> {
        &self.0
    }

    pub(super) fn into_instruction(self) -> Instruction<T> {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VerifiedInstruction<T: InstructionTypeMaker>(pub(super) Instruction<T>);

impl<T: InstructionTypeMaker> VerifiedInstruction<T> {
    pub(super) fn from_verified(instruction: Instruction<T>) -> Self {
        Self(instruction)
    }

    /// Marks an instruction verified when the caller has validated its contracts.
    ///
    /// Prefer the verifier pipeline; this is intended for low-level integrations
    /// that already enforce the same checks.
    pub fn assume_verified(instruction: Instruction<T>) -> Self {
        Self(instruction)
    }

    pub(super) fn as_instruction(&self) -> &Instruction<T> {
        &self.0
    }
}

/// Low-level VM instruction wrapped in a verification-state type.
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
#[derive(Clone, Debug, PartialEq)]
pub enum Instruction<Type: InstructionTypeMaker> {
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
        outputs: Vec<Slot>,
    },

    /// Invokes a runtime-environment built-in operation from `SPECIAL_FUNCTIONS_REGISTRY`.
    SpecialCall {
        function_name: SpecialFunctions,
        generic_arguments: Box<[Type]>,
        inputs: Vec<Slot>,
        outputs: Vec<Slot>,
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
pub enum Literal {
    Unit,
    Integer(i64),
    Float(f64),
    String(String),
    Character(char),
    Boolean(bool),
}

/// A built-in's signature builder and runtime implementation.
pub(super) struct FunctionEntry {
    pub(super) signature: FunctionSignatureBuilder,
    pub(super) function: BuiltinFunction,
}

/// Formal generic and value type signature for a built-in function, constructed
/// on demand against a caller-supplied [`GenericTypeInterner`].
pub(super) struct FunctionSignature {
    pub(super) generics: Vec<GenericParameter>,
    pub(super) inputs: Vec<TypeExpression>,
    pub(super) outputs: Vec<TypeExpression>,
}

/// Fixed-size compile-time table of function entries indexed by enum
/// discriminant (`as usize`).
///
/// # Intent
/// Uses lazy builder closures instead of static literals so nested compound
/// [`TypeExpression`] nodes can register into the active [`GenericTypeInterner`].
pub(super) struct FunctionRegistry<const N: usize> {
    pub(super) entries: [FunctionEntry; N],
}

impl<const N: usize> FunctionRegistry<N> {
    /// Constructs the [`FunctionSignature`] at `index` using `interner`,
    /// returning `None` if `index >= N`.
    pub(super) fn build(
        &self,
        index: usize,
        interner: &mut GenericTypeInterner,
    ) -> Option<FunctionSignature> {
        self.entries
            .get(index)
            .map(|entry| (entry.signature)(interner))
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

fn map_of(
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

fn parse_tuple_index(
    runtime_task: &RuntimeTask,
    raw_index: Slot,
    length: usize,
) -> Result<usize, RuntimeTaskTrap> {
    usize::try_from(raw_index)
        .ok()
        .filter(|&tuple_index| tuple_index < length)
        .ok_or_else(|| {
            runtime_task.trap(TrapReason::IndexOutOfBounds {
                index: i64::try_from(raw_index).unwrap_or(i64::MAX),
                length,
            })
        })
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

define_function_registry! {
    /// Standard built-in VM operations covering arithmetic, comparisons, boolean logic,
    /// string operations, persistent vector, map, tuple operations, and `Option`/`Result` inspection.
    ///
    /// # Contract
    /// - Paired 1-to-1 with `FUNCTION_REGISTRY` in variant declaration order.
    /// - `VectorGet`, `VectorPop`, `StringGetCharacter`, `TupleGet`, `DivInteger`, `RemInteger`,
    ///   `RemEuclidInteger`, and `Unwrap*` trap at runtime on domain/bounds/uninitialized failures.
    pub enum Functions;
    /// Compile-time lookup table pairing each [`Functions`] variant with its signature and handler.
    pub(super) const FUNCTION_REGISTRY;

    AddInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    runtime_task.read(arguments[0])?
                        .integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        .wrapping_add(*runtime_task.read(arguments[1])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?),
                )))
            })()
            .map(|value| vec![value])
        },
    },
    SubInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    runtime_task.read(arguments[0])?
                        .integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        .wrapping_sub(*runtime_task.read(arguments[1])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?),
                )))
            })()
            .map(|value| vec![value])
        },
    },
    MulInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    runtime_task.read(arguments[0])?
                        .integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        .wrapping_mul(*runtime_task.read(arguments[1])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?),
                )))
            })()
            .map(|value| vec![value])
        },
    },
    DivInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                let right_hand_side_value = runtime_task.read(arguments[1])?;
                let right_hand_side = right_hand_side_value.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                if *right_hand_side == 0 {
                    return Err(runtime_task.trap(TrapReason::DivisionByZero));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    runtime_task.read(arguments[0])?
                        .integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        .wrapping_div(*right_hand_side),
                )))
            })()
            .map(|value| vec![value])
        },
    },
    RemInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                let right_hand_side_value = runtime_task.read(arguments[1])?;
                let right_hand_side = right_hand_side_value.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                if *right_hand_side == 0 {
                    return Err(runtime_task.trap(TrapReason::DivisionByZero));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    runtime_task.read(arguments[0])?
                        .integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        .wrapping_rem(*right_hand_side),
                )))
            })()
            .map(|value| vec![value])
        },
    },
    RemEuclidInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                let right_hand_side_value = runtime_task.read(arguments[1])?;
                let right_hand_side = right_hand_side_value.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                if *right_hand_side == 0 {
                    return Err(runtime_task.trap(TrapReason::DivisionByZero));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    runtime_task.read(arguments[0])?
                        .integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        .wrapping_rem_euclid(*right_hand_side),
                )))
            })()
            .map(|value| vec![value])
        },
    },
    PowInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                let base_value = runtime_task.read(arguments[0])?;
                let base = base_value.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let exponent_value = runtime_task.read(arguments[1])?;
                let exponent = exponent_value.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let exponent_unsigned = u32::try_from(*exponent).unwrap_or(0);
                Ok(Arc::new(RuntimeValue::Integer(
                    base.wrapping_pow(exponent_unsigned),
                )))
            })()
            .map(|value| vec![value])
        },
    },
    AddFloat => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Float),
                primitive(PrimitiveType::Float),
            ],
            outputs: vec![primitive(PrimitiveType::Float)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    runtime_task.read(arguments[0])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        + runtime_task.read(arguments[1])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    SubFloat => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Float),
                primitive(PrimitiveType::Float),
            ],
            outputs: vec![primitive(PrimitiveType::Float)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    runtime_task.read(arguments[0])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        - runtime_task.read(arguments[1])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    MulFloat => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Float),
                primitive(PrimitiveType::Float),
            ],
            outputs: vec![primitive(PrimitiveType::Float)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    runtime_task.read(arguments[0])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        * runtime_task.read(arguments[1])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    DivFloat => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Float),
                primitive(PrimitiveType::Float),
            ],
            outputs: vec![primitive(PrimitiveType::Float)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    runtime_task.read(arguments[0])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        / runtime_task.read(arguments[1])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    PowFloat => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Float),
                primitive(PrimitiveType::Float),
            ],
            outputs: vec![primitive(PrimitiveType::Float)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    runtime_task.read(arguments[0])?
                        .float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        .powf(*runtime_task.read(arguments[1])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?),
                )))
            })()
            .map(|value| vec![value])
        },
    },
    EqualInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    runtime_task.read(arguments[0])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        == runtime_task.read(arguments[1])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    NotEqualInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    runtime_task.read(arguments[0])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        != runtime_task.read(arguments[1])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    GreaterThanInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    runtime_task.read(arguments[0])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        > runtime_task.read(arguments[1])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    LessThanInteger => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Integer),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    runtime_task.read(arguments[0])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        < runtime_task.read(arguments[1])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    GreaterThanFloat => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Float),
                primitive(PrimitiveType::Float),
            ],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    runtime_task.read(arguments[0])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        > runtime_task.read(arguments[1])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    LessThanFloat => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Float),
                primitive(PrimitiveType::Float),
            ],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    runtime_task.read(arguments[0])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        < runtime_task.read(arguments[1])?.float().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    Not => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::Boolean)],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    !*runtime_task.read(arguments[0])?.boolean().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    And => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Boolean),
                primitive(PrimitiveType::Boolean),
            ],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    *runtime_task.read(arguments[0])?.boolean().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        && *runtime_task.read(arguments[1])?.boolean().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    Or => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Boolean),
                primitive(PrimitiveType::Boolean),
            ],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    *runtime_task.read(arguments[0])?.boolean().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        || *runtime_task.read(arguments[1])?.boolean().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    Xor => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::Boolean),
                primitive(PrimitiveType::Boolean),
            ],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    *runtime_task.read(arguments[0])?.boolean().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        ^ *runtime_task.read(arguments[1])?.boolean().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    EqualString => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::String),
                primitive(PrimitiveType::String),
            ],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    runtime_task.read(arguments[0])?.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        == runtime_task.read(arguments[1])?.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    StringLength => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String)],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    runtime_task.read(arguments[0])?
                        .string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?
                        .chars()
                        .count() as i64,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    StringGetCharacter => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::String),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![primitive(PrimitiveType::Character)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                let string_value_value = runtime_task.read(arguments[0])?;
                let string_value = string_value_value.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let index_value = runtime_task.read(arguments[1])?;
                let index = index_value.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let characters: Vec<char> = string_value.chars().collect();
                let length = characters.len();
                let character_index = usize::try_from(*index)
                    .ok()
                    .filter(|&character_index| character_index < length)
                    .ok_or_else(|| {
                        runtime_task.trap(TrapReason::StringIndexOutOfBounds {
                            index: *index,
                            length,
                        })
                    })?;
                Ok(Arc::new(RuntimeValue::Character(
                    characters[character_index],
                )))
            })()
            .map(|value| vec![value])
        },
    },
    StringCombine => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![
                primitive(PrimitiveType::String),
                primitive(PrimitiveType::String),
            ],
            outputs: vec![primitive(PrimitiveType::String)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                let string1_value = runtime_task.read(arguments[0])?;
                let string1 = string1_value.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let string2_value = runtime_task.read(arguments[1])?;
                let string2 = string2_value.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let mut result = String::with_capacity(string1.len() + string2.len());
                result.push_str(string1);
                result.push_str(string2);
                Ok(Arc::new(RuntimeValue::String(Arc::from(result))))
            })()
            .map(|value| vec![value])
        },
    },
    StringToInteger => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String)],
            outputs: vec![option_of(primitive(PrimitiveType::Integer), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                let string_value = runtime_task.read(arguments[0])?;
                let string = string_value.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let parsed = string
                    .parse::<i64>()
                    .ok()
                    .map(|value| Arc::new(RuntimeValue::Integer(value)));
                Ok(Arc::new(RuntimeValue::Option(parsed)))
            })()
            .map(|value| vec![value])
        },
    },
    StringToFloat => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String)],
            outputs: vec![option_of(primitive(PrimitiveType::Float), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                let string_value = runtime_task.read(arguments[0])?;
                let string = string_value.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let parsed = string
                    .parse::<f64>()
                    .ok()
                    .map(|value| Arc::new(RuntimeValue::Float(value)));
                Ok(Arc::new(RuntimeValue::Option(parsed)))
            })()
            .map(|value| vec![value])
        },
    },
    StringToBoolean => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![primitive(PrimitiveType::String)],
            outputs: vec![option_of(primitive(PrimitiveType::Boolean), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                let string_value = runtime_task.read(arguments[0])?;
                let string = string_value.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let parsed = string
                    .parse::<bool>()
                    .ok()
                    .map(|value| Arc::new(RuntimeValue::Boolean(value)));
                Ok(Arc::new(RuntimeValue::Option(parsed)))
            })()
            .map(|value| vec![value])
        },
    },
    VectorGet => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![
                vector_of(generic(0), interner),
                primitive(PrimitiveType::Integer),
            ],
            outputs: vec![generic(0)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                let vector_value_value = runtime_task.read(arguments[0])?;
                let vector_value = vector_value_value.vector().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let index_value = runtime_task.read(arguments[1])?;
                let index = index_value.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let length = vector_value.len();
                let vector_index = usize::try_from(*index)
                    .ok()
                    .filter(|&vector_index| vector_index < length)
                    .ok_or_else(|| {
                        runtime_task.trap(TrapReason::IndexOutOfBounds {
                            index: *index,
                            length,
                        })
                    })?;
                vector_value.get(vector_index).ok_or_else(|| {
                    runtime_task.trap(TrapReason::IndexOutOfBounds {
                        index: *index,
                        length,
                    })
                })
            })()
            .map(|value| vec![value])
        },
    },
    VectorNew => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![],
            outputs: vec![vector_of(generic(0), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if !arguments.is_empty() {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 0,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Vector(PersistentVector::new())))
            })()
            .map(|value| vec![value])
        },
    },
    VectorPush => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![vector_of(generic(0), interner), generic(0)],
            outputs: vec![vector_of(generic(0), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                let vector_value_value = runtime_task.read(arguments[0])?;
                let vector_value = vector_value_value.vector().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let vector_value =
                    vector_value.push((runtime_task.read(arguments[1])?).clone());
                Ok(Arc::new(RuntimeValue::Vector(vector_value)))
            })()
            .map(|value| vec![value])
        },
    },
    VectorPop => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![vector_of(generic(0), interner)],
            outputs: vec![vector_of(generic(0), interner), generic(0)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 1 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 1,
                        found: arguments.len(),
                    },
                )));
            }
            let vector_value_value = runtime_task.read(arguments[0])?;
            let vector_value = vector_value_value.vector().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
            if vector_value.is_empty() {
                return Err(runtime_task.trap(TrapReason::IndexOutOfBounds {
                    index: -1,
                    length: 0,
                }));
            }
            let (result_vector, value) = vector_value.pop();
            let value = value.ok_or_else(|| {
                runtime_task.trap(TrapReason::VerifierBug(VerifierBug::EmptyVectorPop))
            })?;
            Ok(vec![Arc::new(RuntimeValue::Vector(result_vector)), value])
        },
    },
    VectorGetLenght => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![vector_of(generic(0), interner)],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]| {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    runtime_task.read(arguments[0])?.vector().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?.len() as i64,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    IsSome => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![option_of(generic(0), interner)],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(matches!(
                    runtime_task.read(arguments[0])?.as_ref(),
                    RuntimeValue::Option(Some(_))
                ))))
            })()
            .map(|value| vec![value])
        },
    },
    IsNone => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![option_of(generic(0), interner)],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(matches!(
                    runtime_task.read(arguments[0])?.as_ref(),
                    RuntimeValue::Option(None)
                ))))
            })()
            .map(|value| vec![value])
        },
    },
    IsOk => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![result_of(generic(0), generic(1), interner)],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(matches!(
                    runtime_task.read(arguments[0])?.as_ref(),
                    RuntimeValue::Result(Ok(_))
                ))))
            })()
            .map(|value| vec![value])
        },
    },
    IsErr => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![result_of(generic(0), generic(1), interner)],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(matches!(
                    runtime_task.read(arguments[0])?.as_ref(),
                    RuntimeValue::Result(Err(_))
                ))))
            })()
            .map(|value| vec![value])
        },
    },
    UnwrapSome => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![option_of(generic(0), interner)],
            outputs: vec![generic(0)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                match runtime_task.read(arguments[0])?.as_ref() {
                    RuntimeValue::Option(Some(value)) => Ok(value.clone()),
                    RuntimeValue::Option(None) => {
                        Err(runtime_task.trap(TrapReason::UnwrapNone))
                    }
                    _ => unreachable!("the verifier guarantees an Option argument"),
                }
            })()
            .map(|value| vec![value])
        },
    },
    UnwrapOk => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![result_of(generic(0), generic(1), interner)],
            outputs: vec![generic(0)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                match runtime_task.read(arguments[0])?.as_ref() {
                    RuntimeValue::Result(Ok(value)) => Ok(value.clone()),
                    RuntimeValue::Result(Err(_)) => {
                        Err(runtime_task.trap(TrapReason::UnwrapErrOnOk))
                    }
                    _ => unreachable!("the verifier guarantees a Result argument"),
                }
            })()
            .map(|value| vec![value])
        },
    },
    UnwrapErr => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![result_of(generic(0), generic(1), interner)],
            outputs: vec![generic(1)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                match runtime_task.read(arguments[0])?.as_ref() {
                    RuntimeValue::Result(Err(value)) => Ok(value.clone()),
                    RuntimeValue::Result(Ok(_)) => {
                        Err(runtime_task.trap(TrapReason::UnwrapOkOnErr))
                    }
                    _ => unreachable!("the verifier guarantees a Result argument"),
                }
            })()
            .map(|value| vec![value])
        },
    },

    /// Creates an empty [`Map`](RuntimeValue::Map).
    MapNew => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![],
            outputs: vec![map_of(generic(0), generic(1), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if !arguments.is_empty() {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 0,
                        found: arguments.len(),
                    },
                )));
            }
            Ok(vec![Arc::new(RuntimeValue::Map(Arc::new(BTreeMap::new())))])
        },
    },

    /// Inserts a `(key, value)` entry into the `Map`, replacing any existing value, and returns a new `Map`.
    MapInsert => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![
                map_of(generic(0), generic(1), interner),
                generic(0),
                generic(1),
            ],
            outputs: vec![map_of(generic(0), generic(1), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 3 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 3,
                        found: arguments.len(),
                    },
                )));
            }
            let mut map = Arc::clone(runtime_task.read(arguments[0])?.map().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?);
            let key = runtime_task.read(arguments[1])?.clone();
            let value = runtime_task.read(arguments[2])?.clone();
            Arc::make_mut(&mut map).insert(MapKey(key), value);
            Ok(vec![Arc::new(RuntimeValue::Map(map))])
        },
    },

    /// Updates the value only if `key` exists and returns `(new Map, previous value Option<V>)`.
    /// If the key does not exist, the map is unchanged and the second output is `None`.
    MapUpdate => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![
                map_of(generic(0), generic(1), interner),
                generic(0),
                generic(1),
            ],
            outputs: vec![
                map_of(generic(0), generic(1), interner),
                option_of(generic(1), interner),
            ],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 3 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 3,
                        found: arguments.len(),
                    },
                )));
            }
            let mut map = Arc::clone(runtime_task.read(arguments[0])?.map().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?);
            let key = MapKey(runtime_task.read(arguments[1])?.clone());
            let new_value = runtime_task.read(arguments[2])?.clone();
            let previous = if let Some(entry) = Arc::make_mut(&mut map).get_mut(&key) {
                let old = entry.clone();
                *entry = new_value;
                Some(old)
            } else {
                None
            };
            Ok(vec![
                Arc::new(RuntimeValue::Map(map)),
                Arc::new(RuntimeValue::Option(previous)),
            ])
        },
    },

    /// Looks up the value for `key` in the `Map`, returning it as `Option<V>`.
    MapGet => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![map_of(generic(0), generic(1), interner), generic(0)],
            outputs: vec![option_of(generic(1), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 2 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 2,
                        found: arguments.len(),
                    },
                )));
            }
            let map_value = runtime_task.read(arguments[0])?;
            let map = map_value.map().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
            let key = MapKey(runtime_task.read(arguments[1])?.clone());
            let found = map.get(&key).cloned();
            Ok(vec![Arc::new(RuntimeValue::Option(found))])
        },
    },

    /// Removes `key` from the `Map` and returns `(new Map, removed value Option<V>)`.
    MapRemove => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![map_of(generic(0), generic(1), interner), generic(0)],
            outputs: vec![
                map_of(generic(0), generic(1), interner),
                option_of(generic(1), interner),
            ],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 2 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 2,
                        found: arguments.len(),
                    },
                )));
            }
            let mut map = Arc::clone(runtime_task.read(arguments[0])?.map().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?);
            let key = MapKey(runtime_task.read(arguments[1])?.clone());
            let removed = Arc::make_mut(&mut map).remove(&key);
            Ok(vec![
                Arc::new(RuntimeValue::Map(map)),
                Arc::new(RuntimeValue::Option(removed)),
            ])
        },
    },

    /// Returns the number of entries in the `Map` as an `Integer`.
    MapLength => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![map_of(generic(0), generic(1), interner)],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 1 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 1,
                        found: arguments.len(),
                    },
                )));
            }
            let map_value = runtime_task.read(arguments[0])?;
            let map = map_value.map().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
            Ok(vec![Arc::new(RuntimeValue::Integer(map.len() as i64))])
        },
    },

    /// Returns all keys in the `Map` as a deterministically ordered `Vector<K>`.
    MapKeys => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![map_of(generic(0), generic(1), interner)],
            outputs: vec![vector_of(generic(0), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 1 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 1,
                        found: arguments.len(),
                    },
                )));
            }
            let map_value = runtime_task.read(arguments[0])?;
            let map = map_value.map().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
            let keys: PersistentVector<RuntimeValue> =
                map.keys().map(|key| (*key.0).clone()).collect();
            Ok(vec![Arc::new(RuntimeValue::Vector(keys))])
        },
    },

    /// Returns whether `key` exists in the `Map` as a `Boolean`.
    MapContainsKey => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![map_of(generic(0), generic(1), interner), generic(0)],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 2 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 2,
                        found: arguments.len(),
                    },
                )));
            }
            let map_value = runtime_task.read(arguments[0])?;
            let map = map_value.map().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
            let key = MapKey(runtime_task.read(arguments[1])?.clone());
            Ok(vec![Arc::new(RuntimeValue::Boolean(
                map.contains_key(&key),
            ))])
        },
    },

    /// Returns a new `Tuple` whose length matches `generic_arguments[0]`, with every element initially empty.
    TupleNew => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![],
            outputs: vec![generic(0)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if !arguments.is_empty() {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 0,
                        found: arguments.len(),
                    },
                )));
            }
            let length = runtime_task
                .instructions
                .get(runtime_task.instruction_pointer)
                .and_then(|instruction| match instruction.as_instruction() {
                    Instruction::Call {
                        generic_arguments, ..
                    } => generic_arguments.first(),
                    _ => None,
                })
                .and_then(|generic| match generic {
                    ConcreteType::Tuple(elements) => Some(elements.len()),
                    _ => None,
                })
                .ok_or_else(|| {
                    runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::InvalidTupleNewGenericArgument,
                    ))
                })?;
            Ok(vec![Arc::new(RuntimeValue::Tuple(
                vec![None; length].into(),
            ))])
        },
    },

    /// Returns the fixed number of elements the `Tuple` can hold as an `Integer`.
    TupleLength => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![generic(0)],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 1 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 1,
                        found: arguments.len(),
                    },
                )));
            }
            let tuple_value = runtime_task.read(arguments[0])?;
            let tuple = tuple_value.tuple().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
            Ok(vec![Arc::new(RuntimeValue::Integer(tuple.len() as i64))])
        },
    },

    /// Reads a value from a specific position in the `Tuple`.
    ///
    /// # Contract
    /// - The `Slot` number supplied as the second input is the zero-based `Tuple` index. Its slot value is not read.
    /// - The output slot type must match the declared type (`G1`) at that index. Reading an empty element traps.
    TupleGet => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![generic(0), primitive(PrimitiveType::Integer)],
            outputs: vec![generic(1)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 2 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 2,
                        found: arguments.len(),
                    },
                )));
            }
            let tuple_value = runtime_task.read(arguments[0])?;
            let tuple = tuple_value.tuple().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
            let tuple_index = parse_tuple_index(runtime_task, arguments[1], tuple.len())?;
            let value = tuple[tuple_index].clone().ok_or_else(|| {
                runtime_task.trap(TrapReason::UninitializedTupleElement { index: tuple_index })
            })?;
            Ok(vec![value])
        },
    },

    /// Inserts or replaces the value at a specific position in the `Tuple`.
    ///
    /// # Contract
    /// - The `Slot` number supplied as the second input is the zero-based `Tuple` index. Its slot value is not read.
    /// - The value in the third input (`inputs[2]`) must match the declared type (`G1`) at that index.
    TupleSet => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![generic(0), primitive(PrimitiveType::Integer), generic(1)],
            outputs: vec![generic(0)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 3 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 3,
                        found: arguments.len(),
                    },
                )));
            }
            let tuple_value = runtime_task.read(arguments[0])?;
            let tuple = tuple_value.tuple().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
            let tuple_index = parse_tuple_index(runtime_task, arguments[1], tuple.len())?;
            let value = runtime_task.read(arguments[2])?.clone();
            let mut next_tuple = tuple.to_vec();
            next_tuple[tuple_index] = Some(value);
            Ok(vec![Arc::new(RuntimeValue::Tuple(next_tuple.into()))])
        },
    },

    /// Clears the value at a specific position in the `Tuple` and returns `(new Tuple, removed value Option<E>)`.
    ///
    /// # Contract
    /// - The `Slot` number supplied as the second input is the zero-based `Tuple` index. Its slot value is not read.
    TupleRemove => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0), generic_parameter(1)],
            inputs: vec![generic(0), primitive(PrimitiveType::Integer)],
            outputs: vec![generic(0), option_of(generic(1), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 2 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 2,
                        found: arguments.len(),
                    },
                )));
            }
            let tuple_value = runtime_task.read(arguments[0])?;
            let tuple = tuple_value.tuple().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
            let tuple_index = parse_tuple_index(runtime_task, arguments[1], tuple.len())?;
            let mut next_tuple = tuple.to_vec();
            let removed = next_tuple[tuple_index].take();
            Ok(vec![
                Arc::new(RuntimeValue::Tuple(next_tuple.into())),
                Arc::new(RuntimeValue::Option(removed)),
            ])
        },
    },

    /// Returns whether a specific position in the `Tuple` is populated as a `Boolean`.
    ///
    /// # Contract
    /// - The `Slot` number supplied as the second input is the zero-based `Tuple` index. Its slot value is not read.
    TupleIsFilled => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![generic(0), primitive(PrimitiveType::Integer)],
            outputs: vec![primitive(PrimitiveType::Boolean)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            if arguments.len() != 2 {
                return Err(runtime_task.trap(TrapReason::VerifierBug(
                    VerifierBug::ArgumentCountMismatch {
                        expected: 2,
                        found: arguments.len(),
                    },
                )));
            }
            let tuple_value = runtime_task.read(arguments[0])?;
            let tuple = tuple_value.tuple().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
            let tuple_index = parse_tuple_index(runtime_task, arguments[1], tuple.len())?;
            Ok(vec![Arc::new(RuntimeValue::Boolean(
                tuple[tuple_index].is_some(),
            ))])
        },
    },
}

impl Functions {
    /// Returns `true` when this built-in operates on a `Tuple` as its `G0` generic parameter.
    pub(super) fn is_tuple_function(self) -> bool {
        matches!(
            self,
            Self::TupleNew
                | Self::TupleLength
                | Self::TupleGet
                | Self::TupleSet
                | Self::TupleRemove
                | Self::TupleIsFilled
        )
    }

    /// Returns `true` when `inputs[1]` encodes a static 0-based `Tuple` element index via its `Slot` number.
    pub(super) fn has_tuple_index_input(self) -> bool {
        matches!(
            self,
            Self::TupleGet | Self::TupleSet | Self::TupleRemove | Self::TupleIsFilled
        )
    }

    /// Returns `true` when `G1` represents the element type at `Tuple[inputs[1]]`.
    pub(super) fn uses_tuple_element_generic(self) -> bool {
        matches!(self, Self::TupleGet | Self::TupleSet | Self::TupleRemove)
    }
}

define_function_registry! {
    /// Privileged/context-aware VM operations interacting with shared tick-scoped
    /// global memory, instruction introspection, and task `input_slots`/`output_slots`.
    ///
    /// # Contract
    /// - Paired 1-to-1 with `SPECIAL_FUNCTIONS_REGISTRY` in variant declaration order.
    /// - `WriteGlobalMemory` enforces `modification_namespace_list` write permissions.
    /// - `GetInputSlot` traps on out-of-bounds or `Uninitialized` entries.
    pub enum SpecialFunctions;
    /// Compile-time lookup table pairing each [`SpecialFunctions`] variant with its signature and handler.
    pub(super) const SPECIAL_FUNCTIONS_REGISTRY;

    ReadGlobalMemory => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![
                primitive(PrimitiveType::String),
                primitive(PrimitiveType::String),
            ],
            outputs: vec![result_of(
                generic(0),
                primitive(PrimitiveType::String),
                interner,
            )],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                let namespace_value = runtime_task.read(arguments[0])?;
                let namespace = namespace_value.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let identifier_value = runtime_task.read(arguments[1])?;
                let identifier = identifier_value.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let key = (Namespace(namespace.clone()), Identifier(identifier.clone()));
                let value = match runtime_task.global_memory.try_get(&key) {
                    TryResult::Present(value) => {
                        RuntimeValue::Result(Ok(Arc::new(value.value().clone())))
                    }
                    TryResult::Absent => {
                        runtime_task.log(
                            RuntimeTaskLogLevel::Debug,
                            "read to global memory empty space".to_string(),
                        );
                        RuntimeValue::Result(Err(Arc::new(RuntimeValue::String(Arc::from(
                            "absent",
                        )))))
                    }
                    TryResult::Locked => {
                        runtime_task.log(
                            RuntimeTaskLogLevel::Warn,
                            "global memory is blocking is try read".to_string(),
                        );
                        RuntimeValue::Result(Err(Arc::new(RuntimeValue::String(Arc::from(
                            "global memory is blocking",
                        )))))
                    }
                };
                Ok(Arc::new(value))
            })()
            .map(|value| vec![value])
        },
    },
    WriteGlobalMemory => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![
                primitive(PrimitiveType::String),
                primitive(PrimitiveType::String),
                generic(0),
            ],
            outputs: vec![result_of(
                primitive(PrimitiveType::Unit),
                primitive(PrimitiveType::String),
                interner,
            )],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 3 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 3,
                            found: arguments.len(),
                        },
                    )));
                }
                let namespace_value = runtime_task.read(arguments[0])?;
                let namespace = namespace_value.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                if !runtime_task
                    .modification_namespace_list
                    .iter()
                    .any(|allowed| allowed.0.as_ref() == namespace.as_ref())
                {
                    return Ok(Arc::new(RuntimeValue::Result(Err(Arc::new(
                        RuntimeValue::String(Arc::from("permission denied")),
                    )))));
                }
                let identifier_value = runtime_task.read(arguments[1])?;
                let identifier = identifier_value.string().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let input = runtime_task.read(arguments[2])?.clone();
                let key = (Namespace(namespace.clone()), Identifier(identifier.clone()));
                let value = match runtime_task.global_memory.try_entry(key) {
                    Some(Entry::Occupied(mut entry)) => {
                        entry.insert(input.deref().clone());
                        RuntimeValue::Result(Ok(Arc::new(RuntimeValue::Unit)))
                    }
                    Some(Entry::Vacant(entry)) => {
                        entry.insert(input.deref().clone());
                        RuntimeValue::Result(Ok(Arc::new(RuntimeValue::Unit)))
                    }
                    None => {
                        runtime_task.log(
                            RuntimeTaskLogLevel::Warn,
                            "global memory is blocking is try write".to_string(),
                        );
                        RuntimeValue::Result(Err(Arc::new(RuntimeValue::String(Arc::from(
                            "global memory is blocking",
                        )))))
                    }
                };
                Ok(Arc::new(value))
            })()
            .map(|value| vec![value])
        },
    },
    GetInstructionPosition => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![],
            outputs: vec![primitive(PrimitiveType::Integer)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if !arguments.is_empty() {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 0,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    runtime_task.instruction_pointer as i64,
                )))
            })()
            .map(|value| vec![value])
        },
    },
    GetModificationNamespaceList => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![],
            inputs: vec![],
            outputs: vec![vector_of(primitive(PrimitiveType::String), interner)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if !arguments.is_empty() {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 0,
                            found: arguments.len(),
                        },
                    )));
                }
                Ok(Arc::new(RuntimeValue::Vector(
                    runtime_task
                        .modification_namespace_list
                        .iter()
                        .map(|namespace| RuntimeValue::String(namespace.0.clone()))
                        .collect(),
                )))
            })()
            .map(|value| vec![value])
        },
    },
    GetInputSlot => {
        signature: |_interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![primitive(PrimitiveType::Integer)],
            outputs: vec![generic(0)],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 1,
                            found: arguments.len(),
                        },
                    )));
                }
                let slot_index = *runtime_task.read(arguments[0])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let value = usize::try_from(slot_index)
                    .ok()
                    .and_then(|index| runtime_task.input_slots.get(index).cloned())
                    .ok_or_else(|| {
                        runtime_task.trap(TrapReason::IndexOutOfBounds {
                            index: slot_index,
                            length: runtime_task.input_slots.len(),
                        })
                    })?;
                if matches!(&*value, RuntimeValue::Uninitialized) {
                    return Err(runtime_task.trap(TrapReason::UninitializedInputSlot {
                        slot: slot_index as Slot,
                    }));
                }
                Ok(value)
            })()
            .map(|value| vec![value])
        },
    },
    WriteOutputSlot => {
        signature: |interner: &mut GenericTypeInterner| FunctionSignature {
            generics: vec![generic_parameter(0)],
            inputs: vec![primitive(PrimitiveType::Integer), generic(0)],
            outputs: vec![result_of(
                primitive(PrimitiveType::Unit),
                primitive(PrimitiveType::String),
                interner,
            )],
        },
        function: |runtime_task: &mut RuntimeTask, arguments: &[Slot]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        VerifierBug::ArgumentCountMismatch {
                            expected: 2,
                            found: arguments.len(),
                        },
                    )));
                }
                let output_slot_index = *runtime_task.read(arguments[0])?.integer().map_err(|mismatch| runtime_task.value_type_mismatch(mismatch))?;
                let value = runtime_task.read(arguments[1])?.clone();

                if output_slot_index < 0 {
                    return Ok(Arc::new(RuntimeValue::Result(Err(Arc::new(
                        RuntimeValue::String(Arc::from("out of index")),
                    )))));
                }

                let output_slot_index = output_slot_index as usize;

                if output_slot_index > runtime_task.output_slots.len() {
                    return Ok(Arc::new(RuntimeValue::Result(Err(Arc::new(
                        RuntimeValue::String(Arc::from("out of index")),
                    )))));
                }

                if output_slot_index == runtime_task.output_slots.len() {
                    runtime_task.output_slots.push(value);
                } else {
                    runtime_task.output_slots[output_slot_index] = value;
                }

                Ok(Arc::new(RuntimeValue::Result(Ok(Arc::new(
                    RuntimeValue::Unit,
                )))))
            })()
            .map(|value| vec![value])
        },
    },
}
