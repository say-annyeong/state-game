//! Runtime task execution events, trap reasons, and scheduler yield states.
//!
//! # Intent
//! Separates VM execution diagnostics (`RuntimeTaskEvent`) and failure
//! classifications (`TrapReason`) from task control flow (`RuntimeTaskYield`).

use std::{collections::HashMap, sync::Arc};

use super::{
    instruction::{FunctionIdentifier, RuntimeTaskIdentifier, Slot},
    types::RuntimeValue,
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
/// Distinguishes normal domain/runtime traps (such as `DivisionByZero` or
/// `UninitializedSlotTrap`) from internal `VerifierBug` conditions that indicate
/// unverified or corrupted bytecode reached the VM.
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
    /// Attempted to read a slot that still holds `RuntimeValue::Uninitialized`.
    ///
    /// # Intent
    /// Because the verifier intentionally omits CFG path-merging for uninitialized
    /// branches, runtime reads guard against `Uninitialized` with this trap instead
    /// of panicking.
    UninitializedSlotTrap { slot: Slot },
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
    VerifierBug(String),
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
