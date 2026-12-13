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

use std::{ops::Deref, sync::Arc};

use dashmap::{Entry, try_result::TryResult};

use state_game_core::{Identifier, Namespace};

use super::{
    super::define_function_registry,
    event::{RuntimeTaskLogLevel, RuntimeTaskTrap, TrapReason},
    runtime_task::RuntimeTask,
    types::{
        ConcreteType, GenericIdentifier, GenericKind, GenericParameter, GenericTypeInterner,
        PrimitiveType, RuntimeValue, TypeExpression, persistent_vector::PersistentVector,
    },
};

/// Zero-based index into a task's contiguous local slot table.
pub type Slot = u64;
/// Logical identifier of a user-defined function within a program.
pub type FunctionIdentifier = u64;
/// Scheduler-assigned runtime execution context identifier.
pub type RuntimeTaskIdentifier = u64;

/// Instruction stream accepted by the runtime after contract verification.
pub type ConcreteInstruction = VerifiedInstruction<ConcreteType>;
/// Lowered instruction stream awaiting contract verification.
pub(super) type LoweredInstruction = NotVerifiedInstruction<ConcreteType>;
/// Pre-lowering instruction stream parameterized by [`TypeExpression`] arguments.
pub type ExpressionInstruction = Instruction<TypeExpression>;

pub(super) type FunctionSignatureBuilder = fn(&mut GenericTypeInterner) -> FunctionSignature;

pub(super) type BuiltinFunction =
    fn(&mut RuntimeTask, &[Arc<RuntimeValue>]) -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap>;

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

    /// Invokes a runtime-environment operation from `SPECIAL_FUNCTIONS_REGISTRY`.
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

fn get_argument<'a>(
    runtime_task: &RuntimeTask,
    arguments: &'a [Arc<RuntimeValue>],
    index: usize,
) -> Result<&'a Arc<RuntimeValue>, RuntimeTaskTrap> {
    arguments.get(index).ok_or_else(|| {
        runtime_task.trap(TrapReason::VerifierBug(
            "Argument count Mismatch".to_string(),
        ))
    })
}

/// Standard built-in VM operations covering arithmetic, comparisons, boolean logic,
/// string operations, persistent vector operations, and `Option`/`Result` inspection.
///
/// # Contract
/// - Paired 1-to-1 with `FUNCTION_REGISTRY` in variant declaration order.
/// - `VectorGet`, `VectorPop`, `StringGetCharacter`, `DivInteger`, `RemInteger`,
///   `RemEuclidInteger`, and `Unwrap*` trap at runtime on domain/bounds failures.
define_function_registry! {
    pub enum Functions;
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    get_argument(runtime_task, arguments, 0)?
                    .integer()
                    .wrapping_add(*get_argument(runtime_task, arguments, 1)?.integer()),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    get_argument(runtime_task, arguments, 0)?
                    .integer()
                    .wrapping_sub(*get_argument(runtime_task, arguments, 1)?.integer()),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    get_argument(runtime_task, arguments, 0)?
                    .integer()
                    .wrapping_mul(*get_argument(runtime_task, arguments, 1)?.integer()),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let right_hand_side = get_argument(runtime_task, arguments, 1)?.integer();
                if *right_hand_side == 0 {
                    return Err(runtime_task.trap(TrapReason::DivisionByZero));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    get_argument(runtime_task, arguments, 0)?
                    .integer()
                    .wrapping_div(*right_hand_side),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let right_hand_side = get_argument(runtime_task, arguments, 1)?.integer();
                if *right_hand_side == 0 {
                    return Err(runtime_task.trap(TrapReason::DivisionByZero));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    get_argument(runtime_task, arguments, 0)?
                    .integer()
                    .wrapping_rem(*right_hand_side),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let right_hand_side = get_argument(runtime_task, arguments, 1)?.integer();
                if *right_hand_side == 0 {
                    return Err(runtime_task.trap(TrapReason::DivisionByZero));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    get_argument(runtime_task, arguments, 0)?
                    .integer()
                    .wrapping_rem_euclid(*right_hand_side),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let base = get_argument(runtime_task, arguments, 0)?.integer();
                let exponent = get_argument(runtime_task, arguments, 1)?.integer();
                let exponent_unsigned = u32::try_from(*exponent).unwrap_or(0);
                Ok(Arc::new(RuntimeValue::Integer(
                    base.wrapping_pow(exponent_unsigned),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    get_argument(runtime_task, arguments, 0)?.float()
                    + get_argument(runtime_task, arguments, 1)?.float(),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    get_argument(runtime_task, arguments, 0)?.float()
                    - get_argument(runtime_task, arguments, 1)?.float(),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    get_argument(runtime_task, arguments, 0)?.float()
                    * get_argument(runtime_task, arguments, 1)?.float(),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    get_argument(runtime_task, arguments, 0)?.float()
                    / get_argument(runtime_task, arguments, 1)?.float(),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    get_argument(runtime_task, arguments, 0)?
                    .float()
                    .powf(*get_argument(runtime_task, arguments, 1)?.float()),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    get_argument(runtime_task, arguments, 0)?.integer()
                    == get_argument(runtime_task, arguments, 1)?.integer(),
                )))
            })()
            .map(|value| vec![value])
        }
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
        function: |runtime_task: &mut RuntimeTask,
        arguments: &[Arc<RuntimeValue>]|
        -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
            (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                if arguments.len() != 2 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    get_argument(runtime_task, arguments, 0)?.integer()
                    != get_argument(runtime_task, arguments, 1)?.integer(),
                )))
            })()
            .map(|value| vec![value])
        }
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(
                        get_argument(runtime_task, arguments, 0)?.integer()
                            > get_argument(runtime_task, arguments, 1)?.integer(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(
                        get_argument(runtime_task, arguments, 0)?.integer()
                            < get_argument(runtime_task, arguments, 1)?.integer(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(
                        get_argument(runtime_task, arguments, 0)?.float()
                            > get_argument(runtime_task, arguments, 1)?.float(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(
                        get_argument(runtime_task, arguments, 0)?.float()
                            < get_argument(runtime_task, arguments, 1)?.float(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 1 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(
                        !get_argument(runtime_task, arguments, 0)?.boolean(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(
                        *get_argument(runtime_task, arguments, 0)?.boolean()
                            && *get_argument(runtime_task, arguments, 1)?.boolean(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(
                        *get_argument(runtime_task, arguments, 0)?.boolean()
                            || *get_argument(runtime_task, arguments, 1)?.boolean(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(
                        *get_argument(runtime_task, arguments, 0)?.boolean()
                            ^ *get_argument(runtime_task, arguments, 1)?.boolean(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(
                        get_argument(runtime_task, arguments, 0)?.string()
                            == get_argument(runtime_task, arguments, 1)?.string(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 1 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Integer(
                        get_argument(runtime_task, arguments, 0)?
                            .string()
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let string_value = get_argument(runtime_task, arguments, 0)?.string();
                    let index = get_argument(runtime_task, arguments, 1)?.integer();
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let string1 = get_argument(runtime_task, arguments, 0)?.string();
                    let string2 = get_argument(runtime_task, arguments, 1)?.string();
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 1 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let string = get_argument(runtime_task, arguments, 0)?.string();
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 1 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let string = get_argument(runtime_task, arguments, 0)?.string();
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 1 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let string = get_argument(runtime_task, arguments, 0)?.string();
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let vector_value = get_argument(runtime_task, arguments, 0)?.vector();
                    let index = get_argument(runtime_task, arguments, 1)?.integer();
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if !arguments.is_empty() {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let vector_value = get_argument(runtime_task, arguments, 0)?.vector();
                    let vector_value =
                        vector_value.push((get_argument(runtime_task, arguments, 1)?).clone());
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                if arguments.len() != 1 {
                    return Err(runtime_task.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let vector_value = get_argument(runtime_task, arguments, 0)?.vector();
                if vector_value.is_empty() {
                    return Err(runtime_task.trap(TrapReason::IndexOutOfBounds {
                        index: -1,
                        length: 0,
                    }));
                }
                let (result_vector, value) = vector_value.pop();
                let value = value.ok_or_else(|| {
                    runtime_task.trap(TrapReason::VerifierBug(
                        "VectorPop did not return an element".to_string(),
                    ))
                })?;
                Ok(vec![Arc::new(RuntimeValue::Vector(result_vector)), value])
            },

    },

    IsSome => {

            signature: |interner: &mut GenericTypeInterner| FunctionSignature {
                generics: vec![generic_parameter(0)],
                inputs: vec![option_of(generic(0), interner)],
                outputs: vec![primitive(PrimitiveType::Boolean)],
            },
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 1 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(matches!(
                        &**get_argument(runtime_task, arguments, 0)?,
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 1 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(matches!(
                        &**get_argument(runtime_task, arguments, 0)?,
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 1 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(matches!(
                        &**get_argument(runtime_task, arguments, 0)?,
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 1 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    Ok(Arc::new(RuntimeValue::Boolean(matches!(
                        &**get_argument(runtime_task, arguments, 0)?,
                        RuntimeValue::Result(Err(_))
                    ))))
                })()
                .map(|value| vec![value])
            },

    },
    UnwrapSome => {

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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let namespace = get_argument(runtime_task, arguments, 0)?.string();
                    let identifier = get_argument(runtime_task, arguments, 1)?.string();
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
    UnwrapOk => {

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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let namespace = get_argument(runtime_task, arguments, 0)?.string();
                    let identifier = get_argument(runtime_task, arguments, 1)?.string();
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
    UnwrapErr => {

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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let namespace = get_argument(runtime_task, arguments, 0)?.string();
                    let identifier = get_argument(runtime_task, arguments, 1)?.string();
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
}

/// Privileged/context-aware VM operations interacting with shared tick-scoped
/// global memory, instruction introspection, and task `input_slots`/`output_slots`.
///
/// # Contract
/// - Paired 1-to-1 with `SPECIAL_FUNCTIONS_REGISTRY` in variant declaration order.
/// - `WriteGlobalMemory` enforces `modification_namespace_list` write permissions.
/// - `GetInputSlot` traps on out-of-bounds or `Uninitialized` entries.
define_function_registry! {
    pub enum SpecialFunctions;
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let namespace = get_argument(runtime_task, arguments, 0)?.string();
                    let identifier = get_argument(runtime_task, arguments, 1)?.string();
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 3 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let namespace = get_argument(runtime_task, arguments, 0)?.string();
                    if !runtime_task
                        .modification_namespace_list
                        .iter()
                        .any(|allowed| allowed.0.as_ref() == namespace.as_ref())
                    {
                        return Ok(Arc::new(RuntimeValue::Result(Err(Arc::new(
                            RuntimeValue::String(Arc::from("permission denied")),
                        )))));
                    }
                    let identifier = get_argument(runtime_task, arguments, 1)?.string();
                    let input = get_argument(runtime_task, arguments, 2)?.clone();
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if !arguments.is_empty() {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if !arguments.is_empty() {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 1 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let slot_index = *get_argument(runtime_task, arguments, 0)?.integer();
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
                        return Err(runtime_task.trap(TrapReason::UninitializedSlotTrap {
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
            function: |runtime_task: &mut RuntimeTask,
                       arguments: &[Arc<RuntimeValue>]|
            -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
                (|| -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
                    if arguments.len() != 2 {
                        return Err(runtime_task.trap(TrapReason::VerifierBug(
                            "Argument count Mismatch".to_string(),
                        )));
                    }
                    let output_slot_index = *get_argument(runtime_task, arguments, 0)?.integer();
                    let value = get_argument(runtime_task, arguments, 1)?.clone();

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
