//! Runtime task execution events, trap reasons, and scheduler yield states.
//!
//! # Intent
//! Separates VM execution diagnostics (`RuntimeTaskEvent`) and failure
//! classifications (`TrapReason`) from task control flow (`RuntimeTaskYield`).

use std::{collections::HashMap, sync::Arc};

use super::{
    instruction::{FunctionIdentifier, RuntimeTaskIdentifier, Slot},
    types::{ConcreteType, PrimitiveType, RuntimeValue},
};

/// Event envelope emitted by a [`RuntimeTask`](crate::virtual_machine::runtime_task::RuntimeTask)
/// over its logger channel.
///
/// # Contract
/// - Tagged with the emitting task's `virtual_machine_identifier`.
/// - Delivery is best-effort via non-blocking `try_send`; full or closed bounded
/// channels may drop events without halting VM execution.
/// [`Logger::channel`](crate::virtual_machine::runtime_task::Logger::channel)
/// provides an unbounded channel for lossless delivery while its receiver remains alive.
pub struct RuntimeTaskEvent {
    pub virtual_machine_identifier: RuntimeTaskIdentifier,
    pub virtual_machine_event_kind: RuntimeTaskEventKind,
}

/// Payload variants carried by [`RuntimeTaskEvent`].
pub enum RuntimeTaskEventKind {
    Log(RuntimeTaskLog),
    Trap(RuntimeTaskTrap),
    StateChange(StateChange),
    ExecutionFinished,
}

/// Structured log message emitted during task execution.
pub struct RuntimeTaskLog {
    pub level: RuntimeTaskLogLevel,
    pub message: String,
}

/// Severity or diagnostic category of a [`RuntimeTaskLog`].
#[derive(Debug)]
pub enum RuntimeTaskLogLevel {
    Trace,
    Debug,
    Info,
    Warn,
    Error,
    State,
    Dev,
}

/// Fatal runtime failure produced by a VM task at `trapped_position`.
///
/// # Contract
/// - `trapped_position` records the instruction pointer where the trap occurred
///   (or the caller's waiting `DefinedCall` instruction for propagated child traps).
#[derive(Clone, Debug)]
pub struct RuntimeTaskTrap {
    pub trapped_position: usize,
    pub reason: TrapReason,
}

/// Runtime failure reasons that static verification either cannot rule out or
/// intentionally leaves to runtime checks.
///
/// # Intent
/// Dynamic conditions (such as division by zero, collection bounds, or missing
/// tuple elements) use domain traps. Violations of statically verified slot
/// initialization and bounds are `VerifierBug` conditions.
#[derive(Clone, Debug)]
pub enum TrapReason {
    /// `UnwrapSome` on a `None` value.
    UnwrapNone,
    /// `UnwrapOk` on an `Err` value.
    UnwrapErrOnOk,
    /// `UnwrapErr` on an `Ok` value.
    UnwrapOkOnErr,
    /// Integer division or modulo by zero.
    DivisionByZero,
    /// Vector or input-slot index out of bounds.
    IndexOutOfBounds { index: i64, length: usize },
    /// `StringGetCharacter` index out of bounds.
    StringIndexOutOfBounds { index: i64, length: usize },
    /// Attempted to read a `Tuple` element at `index` that has not been populated yet.
    UninitializedTupleElement { index: usize },
    /// A dynamic input-slot lookup selected an input with no supplied value.
    UninitializedInputSlot { slot: Slot },
    /// Top-level or call input count disagrees with the verified function signature.
    InputArgumentCountMismatch { expected: usize, found: usize },
    /// A runtime input value does not match its statically verified parameter type.
    InputTypeMismatch {
        index: usize,
        expected: ConcreteType,
        found: &'static str,
    },
    /// A dynamic `RuntimeValue` accessor received a value of the wrong variant.
    RuntimeValueTypeMismatch {
        expected: &'static str,
        found: &'static str,
    },
    /// Task exceeded its per-run instruction step budget.
    InstructionBudgetExceeded { executed: u64, limit: u64 },
    /// Execution exceeded the configured tick wall-clock budget.
    TimeBudgetExceeded,
    /// Execution exceeded the configured memory budget.
    MemoryBudgetExceeded {
        estimated_bytes: u64,
        limit_bytes: u64,
    },
    /// A child task trapped while this task was waiting for its return.
    ChildTaskTrapped {
        callee_identifier: RuntimeTaskIdentifier,
        cause: Box<RuntimeTaskTrap>,
    },
    /// Indicates an invariant violated that the verifier or scheduler was assumed
    /// to prevent before execution.
    VerifierBug(VerifierBug),
}

/// Structured causes for [`TrapReason::VerifierBug`] representing invariants
/// that static verification or program assembly should have guaranteed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VerifierBug {
    /// Built-in or instruction call received an unexpected argument count.
    ArgumentCountMismatch { expected: usize, found: usize },
    /// Built-in call returned a different number of values than destination slots.
    OutputCountMismatch { expected: usize, found: usize },
    /// Attempted to read or write a slot index outside `RuntimeTask::slots`.
    SlotOutOfBounds { slot: Slot, slot_count: usize },
    /// Read a statically addressed slot that CFG verification proved initialized.
    UninitializedSlot { slot: Slot },
    /// `Instruction::Bind` literal payload did not match its declared [`PrimitiveType`].
    InvalidLiteral { expected: PrimitiveType },
    /// `Instruction::ConditionalJump` condition slot did not contain a `Boolean` value.
    NonBooleanCondition,
    /// `Functions::TupleNew` was called without a `ConcreteType::Tuple` generic argument.
    InvalidTupleNewGenericArgument,
    /// `Functions::TupleNew` received a negative or out-of-range length value.
    InvalidTupleNewLength { length: i64 },
    /// `Functions::VectorPop` observed an empty vector after passing the empty check.
    EmptyVectorPop,
    /// Built-in enum discriminant exceeded the corresponding function registry bounds.
    FunctionRegistryIndexOutOfBounds { index: usize, length: usize },
    /// `Instruction::DefinedCall` referenced a function absent from the scheduler program map.
    DefinedFunctionNotFound {
        function_identifier: FunctionIdentifier,
    },
}

/// Slot mutation record emitted whenever `RuntimeTask::write` updates a slot.
pub struct StateChange {
    pub identifier: String,
    pub old: Option<Arc<RuntimeValue>>,
    pub new: Option<Arc<RuntimeValue>>,
}

/// Reserved message type representing an asynchronous cross-task call request.
///
/// # Constraints
/// - Currently unused by [`Scheduler`](crate::virtual_machine::scheduler::Scheduler),
///   which coordinates calls synchronously via [`RuntimeTaskYield`].
pub(super) struct RuntimeTaskCallEvent {
    pub(super) self_identifier: FunctionIdentifier,
    pub(super) function_identifier: FunctionIdentifier,
    pub(super) input: HashMap<Slot, Arc<RuntimeValue>>,
    pub(super) output: HashMap<Slot, Arc<RuntimeValue>>,
}

impl RuntimeTaskCallEvent {
    /// Constructs a [`RuntimeTaskCallEvent`] record.
    pub(super) fn new(
        self_identifier: FunctionIdentifier,
        function_identifier: FunctionIdentifier,
        input: HashMap<Slot, Arc<RuntimeValue>>,
        output: HashMap<Slot, Arc<RuntimeValue>>,
    ) -> Self {
        Self {
            self_identifier,
            function_identifier,
            input,
            output,
        }
    }
}

/// Control-flow yield outcomes returned by `RuntimeTask::run_until_yield`.
///
/// # Contract
/// - `Call`: yields positional argument values and caller destination slots to
///   the scheduler so it can spawn and run the callee.
/// - `Finished`: indicates the instruction pointer reached the end of the
///   instruction stream without hitting `ReturnDefinedCall`.
/// - `Return`: explicitly returns values from `ReturnDefinedCall` (used for
///   early returns or returning explicit slot outputs).
#[derive(Debug)]
pub enum RuntimeTaskYield {
    Call {
        function_identifier: FunctionIdentifier,
        inputs: Vec<Arc<RuntimeValue>>,
        destination_slots: Vec<Slot>,
    },

    Finished,

    Return {
        function_identifier: FunctionIdentifier,
        outputs: Vec<Arc<RuntimeValue>>,
    },
}
