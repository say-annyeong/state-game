//! Virtual machine execution context (`RuntimeTask`) and diagnostic event logger (`Logger`).
//!
//! # Intent
//! Executes verified [`ConcreteInstruction`] streams against a pre-sized slot array,
//! yielding to the [`Scheduler`](crate::virtual_machine::scheduler::Scheduler) on
//! user-defined calls or returns and trapping cleanly on runtime failures.

use std::{sync::Arc, time::Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use dashmap::DashMap;

use state_game_core::{Identifier, Namespace};
use crate::virtual_machine::types::RuntimeValueTypeMismatch;
use super::{
    event::{
        RuntimeTaskEvent, RuntimeTaskEventKind, RuntimeTaskLog, RuntimeTaskLogLevel,
        RuntimeTaskTrap, RuntimeTaskYield, StateChange, TrapReason, VerifierBug,
    },
    instruction::{
        ConcreteInstruction, FUNCTION_REGISTRY, FunctionIdentifier, Functions, Instruction,
        Literal, RuntimeTaskIdentifier, SPECIAL_FUNCTIONS_REGISTRY, Slot, SpecialFunctions,
    },
    types::{ConcreteType, ConcreteTypeInterner, PrimitiveType, RuntimeValue},
};

/// Single-step outcome produced internally by [`RuntimeTask::execute`].
enum ExecutionResult {
    /// Advance the instruction pointer by `1`.
    Advance,
    /// Jump to an absolute instruction index (assumed verified in-bounds).
    Goto(usize),

    /// Yield control to the scheduler to invoke `function_identifier` with
    /// positional `inputs`, writing results into `destination_slots` upon resume.
    YieldCall {
        function_identifier: FunctionIdentifier,
        inputs: Vec<Arc<RuntimeValue>>,
        destination_slots: Vec<Slot>,
    },

    /// Yield control to the scheduler to complete this function and deliver
    /// `outputs` to the waiting parent task.
    ReturnDefinedCall {
        function_identifier: FunctionIdentifier,
        outputs: Vec<Arc<RuntimeValue>>,
    },
}

fn runtime_value_kind(value: &RuntimeValue) -> &'static str {
    match value {
        RuntimeValue::Uninitialized => "Uninitialized",
        RuntimeValue::Unit => "Unit",
        RuntimeValue::Integer(_) => "Integer",
        RuntimeValue::Float(_) => "Float",
        RuntimeValue::Boolean(_) => "Boolean",
        RuntimeValue::Character(_) => "Character",
        RuntimeValue::String(_) => "String",
        RuntimeValue::Vector(_) => "Vector",
        RuntimeValue::Option(_) => "Option",
        RuntimeValue::Result(_) => "Result",
        RuntimeValue::Map(_) => "Map",
        RuntimeValue::Tuple(_) => "Tuple",
    }
}

fn runtime_value_matches_type(
    value: &RuntimeValue,
    expected: &ConcreteType,
    interner: &ConcreteTypeInterner,
) -> bool {
    match (value, expected) {
        (RuntimeValue::Unit, ConcreteType::Primitive(PrimitiveType::Unit))
        | (RuntimeValue::Integer(_), ConcreteType::Primitive(PrimitiveType::Integer))
        | (RuntimeValue::Float(_), ConcreteType::Primitive(PrimitiveType::Float))
        | (RuntimeValue::Boolean(_), ConcreteType::Primitive(PrimitiveType::Boolean))
        | (RuntimeValue::Character(_), ConcreteType::Primitive(PrimitiveType::Character))
        | (RuntimeValue::String(_), ConcreteType::Primitive(PrimitiveType::String)) => true,
        (RuntimeValue::Vector(values), ConcreteType::Vector(inner)) => {
            interner.get(*inner).is_some_and(|inner| {
                values
                    .iter()
                    .all(|value| runtime_value_matches_type(value.as_ref(), inner, interner))
            })
        }
        (RuntimeValue::Option(value), ConcreteType::Option(inner)) => match value {
            None => interner.get(*inner).is_some(),
            Some(value) => interner
                .get(*inner)
                .is_some_and(|inner| runtime_value_matches_type(value, inner, interner)),
        },
        (RuntimeValue::Result(value), ConcreteType::Result { ok, error }) => match value {
            Ok(value) => interner
                .get(*ok)
                .is_some_and(|inner| runtime_value_matches_type(value, inner, interner)),
            Err(value) => interner
                .get(*error)
                .is_some_and(|inner| runtime_value_matches_type(value, inner, interner)),
        },
        (RuntimeValue::Map(values), ConcreteType::Map { key, value }) => {
            let (Some(key_type), Some(value_type)) = (interner.get(*key), interner.get(*value))
            else {
                return false;
            };
            values.iter().all(|(map_key, map_value)| {
                runtime_value_matches_type(&map_key.0, key_type, interner)
                    && runtime_value_matches_type(map_value, value_type, interner)
            })
        }
        (RuntimeValue::Tuple(values), ConcreteType::Tuple(elements)) => {
            values.len() == elements.len()
                && values.iter().zip(elements).all(|(value, identifier)| {
                    value.as_ref().map_or(true, |value| {
                        interner.get(*identifier).is_some_and(|element| {
                            runtime_value_matches_type(value, element, interner)
                        })
                    })
                })
        }
        _ => false,
    }
}

/// A `RuntimeTask` represents a single execution context.
///
/// Every instance shares the same execution engine, but owns its own
/// instruction stream, slot array, input/output slots, and instruction pointer.
///
/// # Contract
/// - Reading a local slot checks bounds and treats `RuntimeValue::Uninitialized`
///   as a `VerifierBug`, because CFG verification guarantees definite initialization.
/// - Writing a slot overwrites in-place (preserving slot indices) and emits a
///   [`StateChange`] event.
/// - `WriteGlobalMemory` only permits writes to namespaces listed in
///   `modification_namespace_list`.
/// - `run_until_yield_with_budget` enforces per-run instruction step and
///   wall-clock deadline budgets before executing each instruction.
///
/// # Assumptions
/// - Every instruction stream has already been lowered and type-checked by the
///   verifier; `RuntimeTask` does not re-validate instruction type signatures
///   at runtime and relies on [`RuntimeValue`] typed accessors.
/// - All `Slot` indices are contiguous within `0..slots.len()`.
/// - Dependency ordering across concurrent tasks is managed externally by the
///   scheduler or host.
///
/// # Exclusions
/// - Does not persist `global_memory` across ticks (tick reset is owned by the
///   outer runtime orchestrator).
/// - Does not inspect or enforce CFG initialization paths statically.
pub struct RuntimeTask {
    pub logger_sender: Sender<RuntimeTaskEvent>,
    pub virtual_machine_identifier: RuntimeTaskIdentifier,
    pub instruction_pointer: usize,
    pub instructions: Arc<[ConcreteInstruction]>,
    pub input_slots: Vec<Arc<RuntimeValue>>,
    pub output_slots: Vec<Arc<RuntimeValue>>,
    pub slots: Vec<Arc<RuntimeValue>>,
    pub global_memory: Arc<DashMap<(Namespace, Identifier), RuntimeValue>>,
    pub modification_namespace_list: Arc<[Namespace]>,
    expected_input_types: Vec<ConcreteType>,
    concrete_interner: ConcreteTypeInterner,
    has_input_contract: bool,
}

impl RuntimeTask {
    /// Creates a new [`RuntimeTask`] starting at instruction pointer `0` with
    /// `slots_size` slots initialized to [`RuntimeValue::Uninitialized`].
    pub fn new(
        logger_sender: Sender<RuntimeTaskEvent>,
        self_identifier: RuntimeTaskIdentifier,
        instructions: Arc<[ConcreteInstruction]>,
        global_memory: Arc<DashMap<(Namespace, Identifier), RuntimeValue>>,
        modification_namespace_list: Arc<[Namespace]>,
        slots_size: usize,
    ) -> Self {
        Self::with_instruction_pointer(
            logger_sender,
            self_identifier,
            instructions,
            0,
            global_memory,
            modification_namespace_list,
            slots_size,
        )
    }

    /// Creates a [`RuntimeTask`] initialized at an explicit `instruction_pointer`.
    pub fn with_instruction_pointer(
        logger_sender: Sender<RuntimeTaskEvent>,
        virtual_machine_identifier: RuntimeTaskIdentifier,
        instructions: Arc<[ConcreteInstruction]>,
        instruction_pointer: usize,
        global_memory: Arc<DashMap<(Namespace, Identifier), RuntimeValue>>,
        modification_namespace_list: Arc<[Namespace]>,
        slots_size: usize,
    ) -> Self {
        Self {
            logger_sender,
            virtual_machine_identifier,
            instruction_pointer,
            instructions,
            slots: std::iter::repeat_with(|| Arc::new(RuntimeValue::Uninitialized))
                .take(slots_size)
                .collect(),
            global_memory,
            modification_namespace_list,
            input_slots: Vec::new(),
            output_slots: Vec::new(),
            expected_input_types: Vec::new(),
            concrete_interner: ConcreteTypeInterner::new(),
            has_input_contract: false,
        }
    }

    pub(crate) fn set_input_contract(
        &mut self,
        input_types: Vec<ConcreteType>,
        concrete_interner: ConcreteTypeInterner,
    ) {
        self.expected_input_types = input_types;
        self.concrete_interner = concrete_interner;
        self.has_input_contract = true;
    }

    pub(crate) fn value_type_mismatch(
        &self,
        mismatch: RuntimeValueTypeMismatch,
    ) -> RuntimeTaskTrap {
        self.trap(TrapReason::RuntimeValueTypeMismatch {
            expected: mismatch.expected,
            found: mismatch.found,
        })
    }

    /// Clones shared runtime environment handles (`logger_sender`, `global_memory`,
    /// `modification_namespace_list`) to construct a child [`RuntimeTask`].
    ///
    /// # Constraints
    /// - Populates both `input_slots` and `slots[0..N]` positionally.
    /// - Unused by [`Scheduler`](crate::virtual_machine::scheduler::Scheduler),
    ///   which constructs child tasks directly via [`RuntimeTask::new`]; kept for
    ///   direct callers.
    pub fn call_function(
        &self,
        virtual_machine_identifier: RuntimeTaskIdentifier,
        instruction_pointer: usize,
        instructions: Arc<[ConcreteInstruction]>,
        input_slots: Vec<Arc<RuntimeValue>>,
        slots_size: usize,
    ) -> Self {
        let mut slots = std::iter::repeat_with(|| Arc::new(RuntimeValue::Uninitialized))
            .take(slots_size)
            .collect::<Vec<_>>();
        for (i, value) in input_slots.iter().enumerate() {
            if i < slots.len() {
                slots[i] = value.clone();
            }
        }
        Self {
            logger_sender: self.logger_sender.clone(),
            virtual_machine_identifier,
            instruction_pointer,
            instructions,
            slots,
            global_memory: self.global_memory.clone(),
            modification_namespace_list: self.modification_namespace_list.clone(),
            input_slots,
            output_slots: Vec::new(),
            expected_input_types: Vec::new(),
            concrete_interner: ConcreteTypeInterner::new(),
            has_input_contract: false,
        }
    }

    fn emit(&self, event: RuntimeTaskEvent) {
        _ = self.logger_sender.try_send(event);
    }

    fn event_emit(&self, virtual_machine_event_kind: RuntimeTaskEventKind) {
        self.emit(RuntimeTaskEvent {
            virtual_machine_identifier: self.virtual_machine_identifier,
            virtual_machine_event_kind,
        })
    }

    pub(super) fn log(&self, level: RuntimeTaskLogLevel, message: impl Into<String>) {
        self.emit(RuntimeTaskEvent {
            virtual_machine_identifier: self.virtual_machine_identifier,
            virtual_machine_event_kind: RuntimeTaskEventKind::Log(RuntimeTaskLog {
                level,
                message: message.into(),
            }),
        });
    }

    pub(super) fn trap(&self, reason: TrapReason) -> RuntimeTaskTrap {
        RuntimeTaskTrap {
            trapped_position: self.instruction_pointer,
            reason,
        }
    }

    fn slot_name(slot: Slot) -> String {
        format!("slot_{slot}")
    }

    /// Reads `slot`, treating out-of-bounds and uninitialized local slots as verifier bugs.
    pub(crate) fn read(&self, slot: Slot) -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
        let value = self.slots.get(slot as usize).cloned().ok_or_else(|| {
            self.trap(TrapReason::VerifierBug(VerifierBug::SlotOutOfBounds {
                slot,
                slot_count: self.slots.len(),
            }))
        })?;

        if matches!(&*value, RuntimeValue::Uninitialized) {
            return Err(
                self.trap(TrapReason::VerifierBug(VerifierBug::UninitializedSlot {
                    slot,
                })),
            );
        }

        Ok(value)
    }

    /// Overwrites `slot` in place and emits a [`StateChange`] diagnostic event.
    fn write(&mut self, slot: Slot, value: Arc<RuntimeValue>) -> Result<(), RuntimeTaskTrap> {
        let index = slot as usize;

        let slot_count = self.slots.len();
        let Some(old) = self.slots.get_mut(index) else {
            return Err(
                self.trap(TrapReason::VerifierBug(VerifierBug::SlotOutOfBounds {
                    slot,
                    slot_count,
                })),
            );
        };

        let old_value = Some(old.clone());
        *old = value.clone();

        self.event_emit(RuntimeTaskEventKind::StateChange(StateChange {
            identifier: Self::slot_name(slot),
            old: old_value,
            new: Some(value),
        }));

        Ok(())
    }

    /// Runs instructions from the current `instruction_pointer` with no step or
    /// wall-clock budget until yielding or halting.
    pub fn run_until_yield(&mut self) -> Result<RuntimeTaskYield, RuntimeTaskTrap> {
        self.run_until_yield_with_budget(None, None)
    }

    /// Runs instructions until yielding (`Call` or `Return`), reaching the end
    /// of the instruction stream (`Finished`), trapping, or exceeding `maximum_steps`
    /// or `deadline`.
    ///
    /// # Contract
    /// - Reaching `instruction_pointer >= instructions.len()` is a normal halt
    ///   (`RuntimeTaskYield::Finished`); ending with `ReturnDefinedCall` is not
    ///   required unless explicit early return or return values are needed.
    /// - Traps and budget overruns emit `Trap` and `ExecutionFinished` events
    ///   before returning `Err(trap)`.
    pub fn run_until_yield_with_budget(
        &mut self,
        maximum_steps: Option<u64>,
        deadline: Option<Instant>,
    ) -> Result<RuntimeTaskYield, RuntimeTaskTrap> {
        self.log(RuntimeTaskLogLevel::Info, "Virtual Machine Resume");

        if self.has_input_contract {
            if self.input_slots.len() != self.expected_input_types.len() {
                let trap = self.trap(TrapReason::InputArgumentCountMismatch {
                    expected: self.expected_input_types.len(),
                    found: self.input_slots.len(),
                });
                self.event_emit(RuntimeTaskEventKind::Trap(trap.clone()));
                self.event_emit(RuntimeTaskEventKind::ExecutionFinished);
                return Err(trap);
            }
            for (index, (value, expected)) in self
                .input_slots
                .iter()
                .zip(&self.expected_input_types)
                .enumerate()
            {
                if !runtime_value_matches_type(value, expected, &self.concrete_interner) {
                    let trap = self.trap(TrapReason::InputTypeMismatch {
                        index,
                        expected: expected.clone(),
                        found: runtime_value_kind(value),
                    });
                    self.event_emit(RuntimeTaskEventKind::Trap(trap.clone()));
                    self.event_emit(RuntimeTaskEventKind::ExecutionFinished);
                    return Err(trap);
                }
            }
        }

        let mut executed_steps: u64 = 0;

        while self.instruction_pointer < self.instructions.len() {
            self.log(
                RuntimeTaskLogLevel::State,
                format!(
                    "[{}] input_slots={:?} output_slots={:?} instruction_pointer={:?} instructions={:?}, slots={:?}",
                    self.virtual_machine_identifier,
                    self.input_slots, self.output_slots,
                    self.instruction_pointer, self.instructions,
                    self.slots
                )
            );
            if let Some(limit) = maximum_steps
                && executed_steps >= limit
            {
                let trap = self.trap(TrapReason::InstructionBudgetExceeded {
                    executed: executed_steps,
                    limit,
                });
                self.event_emit(RuntimeTaskEventKind::Trap(trap.clone()));
                self.event_emit(RuntimeTaskEventKind::ExecutionFinished);
                return Err(trap);
            }

            if let Some(dl) = deadline
                && Instant::now() >= dl
            {
                let trap = self.trap(TrapReason::TimeBudgetExceeded);
                self.event_emit(RuntimeTaskEventKind::Trap(trap.clone()));
                self.event_emit(RuntimeTaskEventKind::ExecutionFinished);
                return Err(trap);
            }

            executed_steps += 1;
            let instruction = self.instructions[self.instruction_pointer].clone();

            match self.execute(&instruction) {
                Ok(ExecutionResult::Advance) => {
                    self.instruction_pointer += 1;
                }

                Ok(ExecutionResult::Goto(target)) => {
                    self.instruction_pointer = target;
                }

                Ok(ExecutionResult::YieldCall {
                    function_identifier,
                    inputs,
                    destination_slots,
                }) => {
                    return Ok(RuntimeTaskYield::Call {
                        function_identifier,
                        inputs,
                        destination_slots,
                    });
                }

                Ok(ExecutionResult::ReturnDefinedCall {
                    function_identifier,
                    outputs,
                }) => {
                    return Ok(RuntimeTaskYield::Return {
                        function_identifier,
                        outputs,
                    });
                }

                Err(trap) => {
                    self.event_emit(RuntimeTaskEventKind::Trap(trap.clone()));

                    self.event_emit(RuntimeTaskEventKind::ExecutionFinished);

                    return Err(trap);
                }
            }
        }

        self.log(RuntimeTaskLogLevel::Info, "Virtual Machine Halt");

        self.event_emit(RuntimeTaskEventKind::ExecutionFinished);

        Ok(RuntimeTaskYield::Finished)
    }

    /// Writes returned call results into the caller's destination slots in place
    /// and advances `instruction_pointer` past the suspended `DefinedCall`.
    ///
    /// # Assumptions
    /// - Caller's `instruction_pointer` currently points at the yielded
    ///   `DefinedCall` instruction.
    pub fn resume_call(
        &mut self,
        values: impl IntoIterator<Item = (Slot, Arc<RuntimeValue>)>,
    ) -> Result<(), RuntimeTaskTrap> {
        for (slot, value) in values {
            self.write(slot, value)?;
        }

        self.instruction_pointer += 1;

        Ok(())
    }

    fn execute(
        &mut self,
        instruction: &ConcreteInstruction,
    ) -> Result<ExecutionResult, RuntimeTaskTrap> {
        self.log(
            RuntimeTaskLogLevel::Trace,
            format!(
                "[{}] Execute instruction at {}: {:?}",
                self.virtual_machine_identifier, self.instruction_pointer, instruction
            ),
        );

        match instruction.as_instruction() {
            Instruction::Bind {
                slot,
                type_name,
                value,
            } => {
                self.log(
                    RuntimeTaskLogLevel::Debug,
                    format!(
                        "[{}] Bind Variable (slot={}, type={:?})",
                        self.virtual_machine_identifier, slot, type_name
                    ),
                );
                self.log(
                    RuntimeTaskLogLevel::Trace,
                    format!(
                        "[{}] Bind Variable (slot={}, type={:?}, value={:?})",
                        self.virtual_machine_identifier, slot, type_name, value
                    ),
                );
                let parsed_value = parse_literal(type_name, value).ok_or_else(|| {
                    self.trap(TrapReason::VerifierBug(VerifierBug::InvalidLiteral {
                        expected: *type_name,
                    }))
                })?;
                self.write(*slot, Arc::new(parsed_value))?;
                Ok(ExecutionResult::Advance)
            }

            Instruction::Call {
                function_name,
                generic_arguments,
                inputs,
                outputs,
            } => {
                self.log(
                    RuntimeTaskLogLevel::Info,
                    format!(
                        "[{}] Call Function (name={:?})",
                        self.virtual_machine_identifier, function_name
                    ),
                );
                let results = self.dispatch(*function_name, inputs)?;
                self.write_outputs(outputs, results)?;
                Ok(ExecutionResult::Advance)
            }

            Instruction::SpecialCall {
                function_name,
                inputs,
                outputs,
                ..
            } => {
                let results = self.special_dispatch(*function_name, inputs)?;
                self.write_outputs(outputs, results)?;
                Ok(ExecutionResult::Advance)
            }

            Instruction::DefinedCall {
                function_identifier,
                inputs,
                outputs,
                ..
            } => {
                let resolved_inputs = inputs
                    .iter()
                    .map(|slot| self.read(*slot))
                    .collect::<Result<Vec<_>, _>>()?;

                Ok(ExecutionResult::YieldCall {
                    function_identifier: *function_identifier,
                    inputs: resolved_inputs,
                    destination_slots: outputs.clone(),
                })
            }

            Instruction::ReturnDefinedCall {
                function_identifier,
                outputs,
            } => {
                // Preserve values written earlier via `WriteOutputSlot` when
                // `ReturnDefinedCall` uses an empty `outputs` list for early return.
                let outputs = if outputs.is_empty() && !self.output_slots.is_empty() {
                    self.output_slots.clone()
                } else {
                    let resolved = outputs
                        .iter()
                        .map(|slot| self.read(*slot))
                        .collect::<Result<Vec<_>, _>>()?;
                    self.output_slots = resolved.clone();
                    resolved
                };
                Ok(ExecutionResult::ReturnDefinedCall {
                    function_identifier: *function_identifier,
                    outputs,
                })
            }

            Instruction::Jump { target_position } => {
                self.log(
                    RuntimeTaskLogLevel::Debug,
                    format!(
                        "[{}] Jump to {}",
                        self.virtual_machine_identifier, target_position
                    ),
                );
                Ok(ExecutionResult::Goto(*target_position))
            }

            Instruction::ConditionalJump {
                condition,
                true_target_position,
                false_target_position,
            } => {
                let condition_value = self.read(*condition)?;
                let boolean_value = match &*condition_value {
                    RuntimeValue::Boolean(b) => *b,
                    _ => {
                        return Err(
                            self.trap(TrapReason::VerifierBug(VerifierBug::NonBooleanCondition))
                        );
                    }
                };
                self.log(
                    RuntimeTaskLogLevel::Debug,
                    format!(
                        "[{}] Jump positions. true: {}, false: {}",
                        self.virtual_machine_identifier,
                        true_target_position,
                        false_target_position
                    ),
                );
                Ok(ExecutionResult::Goto(if boolean_value {
                    self.log(
                        RuntimeTaskLogLevel::Debug,
                        format!(
                            "[{}] Jump to {}",
                            self.virtual_machine_identifier, true_target_position
                        ),
                    );
                    *true_target_position
                } else {
                    self.log(
                        RuntimeTaskLogLevel::Debug,
                        format!(
                            "[{}] Jump to {}",
                            self.virtual_machine_identifier, false_target_position
                        ),
                    );
                    *false_target_position
                }))
            }
        }
    }

    fn write_outputs(
        &mut self,
        output_slots: &[Slot],
        values: Vec<Arc<RuntimeValue>>,
    ) -> Result<(), RuntimeTaskTrap> {
        if output_slots.len() != values.len() {
            return Err(
                self.trap(TrapReason::VerifierBug(VerifierBug::OutputCountMismatch {
                    expected: output_slots.len(),
                    found: values.len(),
                })),
            );
        }
        for (slot, value) in output_slots.iter().zip(values) {
            self.write(*slot, value)?;
        }
        Ok(())
    }

    /// Dispatches a pure built-in [`Functions`] operation against pre-read slot arguments.
    fn dispatch(
        &mut self,
        function: Functions,
        arguments: &[Slot],
    ) -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
        let Some(entry) = FUNCTION_REGISTRY.entries.get(function as usize) else {
            return Err(self.trap(TrapReason::VerifierBug(
                VerifierBug::FunctionRegistryIndexOutOfBounds {
                    index: function as usize,
                    length: FUNCTION_REGISTRY.entries.len(),
                },
            )));
        };
        (entry.function)(self, arguments)
    }

    /// Dispatches a privileged [`SpecialFunctions`] operation with access to
    /// global memory, instruction position, permitted namespaces, and `input_slots`/`output_slots`.
    ///
    /// # Constraints
    /// - `WriteGlobalMemory` rejects namespaces absent from `modification_namespace_list`.
    /// - `WriteOutputSlot` requires contiguous appends (`index <= self.output_slots.len()`)
    ///   so `output_slots` never contains `Uninitialized` gaps.
    fn special_dispatch(
        &mut self,
        special_functions: SpecialFunctions,
        arguments: &[Slot],
    ) -> Result<Vec<Arc<RuntimeValue>>, RuntimeTaskTrap> {
        let Some(entry) = SPECIAL_FUNCTIONS_REGISTRY
            .entries
            .get(special_functions as usize)
        else {
            return Err(self.trap(TrapReason::VerifierBug(
                VerifierBug::FunctionRegistryIndexOutOfBounds {
                    index: special_functions as usize,
                    length: SPECIAL_FUNCTIONS_REGISTRY.entries.len(),
                },
            )));
        };
        (entry.function)(self, arguments)
    }
}

/// Converts a primitive [`Literal`] into a [`RuntimeValue`] when it matches `primitive_type`.
///
/// Returns `None` on mismatch, indicating an unverified or malformed instruction stream.
fn parse_literal(primitive_type: &PrimitiveType, lit: &Literal) -> Option<RuntimeValue> {
    match (primitive_type, lit) {
        (PrimitiveType::Unit, Literal::Unit) => Some(RuntimeValue::Unit),
        (PrimitiveType::Integer, Literal::Integer(n)) => Some(RuntimeValue::Integer(*n)),
        (PrimitiveType::Float, Literal::Float(f)) => Some(RuntimeValue::Float(*f)),
        (PrimitiveType::String, Literal::String(s)) => {
            Some(RuntimeValue::String(Arc::from(s.clone())))
        }
        (PrimitiveType::Character, Literal::Character(character)) => {
            Some(RuntimeValue::Character(*character))
        }
        (PrimitiveType::Boolean, Literal::Boolean(b)) => Some(RuntimeValue::Boolean(*b)),
        _ => None,
    }
}

/// Blocking consumer that prints [`RuntimeTaskEvent`] records received from one
/// or more [`RuntimeTask`] instances until all event senders are dropped.
///
/// # Exclusions
/// - Does not exit on individual `ExecutionFinished` events so multiple tasks
///   sharing a logger sender can complete within the same session.
/// - An unbounded channel can consume substantial memory if the receiver is not
///   drained while tasks are producing detailed state and instruction logs.
pub struct Logger {
    channel_receiver: Receiver<RuntimeTaskEvent>,
    verbose: bool,
}

impl Logger {
    /// Creates a verbose [`Logger`] reading from `receiver`.
    pub fn new(receiver: Receiver<RuntimeTaskEvent>) -> Self {
        Self {
            channel_receiver: receiver,
            verbose: true,
        }
    }

    /// Creates a logger backed by an unbounded channel so emitted events are not
    /// dropped because a bounded queue filled up.
    ///
    /// Run the returned logger concurrently with VM execution to prevent its
    /// queue from growing without bound.
    pub fn channel() -> (Sender<RuntimeTaskEvent>, Self) {
        let (sender, receiver) = unbounded();
        (sender, Self::new(receiver))
    }

    /// Enables or disables printing slot `StateChange` events.
    pub fn with_verbose(mut self, verbose: bool) -> Self {
        self.verbose = verbose;
        self
    }

    /// Consumes and prints events until the channel closes.
    pub fn run(&self) {
        while let Ok(event) = self.channel_receiver.recv() {
            match event.virtual_machine_event_kind {
                RuntimeTaskEventKind::Log(l) => {
                    let line = format!("[{:?}] {}", l.level, l.message);
                    match l.level {
                        RuntimeTaskLogLevel::Warn | RuntimeTaskLogLevel::Error => {
                            eprintln!("{line}")
                        }
                        _ => println!("{line}"),
                    }
                }

                RuntimeTaskEventKind::Trap(t) => {
                    eprintln!("[TRAP @ {}] {:?}", t.trapped_position, t.reason);
                }
                RuntimeTaskEventKind::StateChange(s) if self.verbose => {
                    println!("[STATE] {}: {:?} -> {:?}", s.identifier, s.old, s.new);
                }
                RuntimeTaskEventKind::StateChange(_) => {}
                RuntimeTaskEventKind::ExecutionFinished => {
                    println!("[VM] task {} finished", event.virtual_machine_identifier);
                }
            }
        }
    }
}

#[cfg(test)]
mod logger_tests {
    use super::super::instruction::VerifiedInstruction;
    use super::*;

    #[test]
    fn logger_channel_accepts_bursts_larger_than_a_bounded_queue() {
        let (sender, logger) = Logger::channel();
        assert!(logger.verbose);

        for _ in 0..5_000 {
            assert!(
                sender
                    .send(RuntimeTaskEvent {
                        virtual_machine_identifier: 1,
                        virtual_machine_event_kind: RuntimeTaskEventKind::ExecutionFinished,
                    })
                    .is_ok()
            );
        }

        assert_eq!(logger.channel_receiver.len(), 5_000);
    }

    #[test]
    fn runtime_task_emits_instruction_trace_events() {
        let (sender, logger) = Logger::channel();
        let mut task = RuntimeTask::new(
            sender,
            1,
            Arc::from([VerifiedInstruction::from_verified(Instruction::Jump {
                target_position: 1,
            })]),
            Arc::new(DashMap::new()),
            Arc::from([]),
            0,
        );

        assert!(matches!(
            task.run_until_yield(),
            Ok(RuntimeTaskYield::Finished)
        ));
        assert!(logger.channel_receiver.try_iter().any(|event| matches!(
            event.virtual_machine_event_kind,
            RuntimeTaskEventKind::Log(RuntimeTaskLog {
                message,
                level: RuntimeTaskLogLevel::Trace,
            }) if message.contains("Execute instruction at 0")
        )));
    }

    #[test]
    fn runtime_value_accessor_mismatch_traps_instead_of_panicking() {
        let (sender, _logger) = Logger::channel();
        let instruction = VerifiedInstruction::from_verified(Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        });
        let mut task = RuntimeTask::new(
            sender,
            7,
            Arc::from([instruction]),
            Arc::new(DashMap::new()),
            Arc::from([]),
            3,
        );
        task.slots[0] = Arc::new(RuntimeValue::String(Arc::from("wrong")));
        task.slots[1] = Arc::new(RuntimeValue::Integer(1));

        let trap = task.run_until_yield().unwrap_err();
        assert!(matches!(
            trap.reason,
            TrapReason::RuntimeValueTypeMismatch {
                expected: "Integer",
                found: "String"
            }
        ));
    }
}
