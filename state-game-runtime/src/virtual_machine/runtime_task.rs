//! Virtual machine execution context (`RuntimeTask`) and diagnostic event logger (`Logger`).
//!
//! # Intent
//! Executes verified [`ConcreteInstruction`] streams against a pre-sized slot array,
//! yielding to the [`Scheduler`](crate::virtual_machine::scheduler::Scheduler) on
//! user-defined calls or returns and trapping cleanly on runtime failures.

use std::{ops::Deref, sync::Arc, time::Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use dashmap::{DashMap, Entry, try_result::TryResult};

use state_game_core::{Identifier, Namespace};

use super::{
    event::{
        RuntimeTaskEvent, RuntimeTaskEventKind, RuntimeTaskLog, RuntimeTaskLogLevel,
        RuntimeTaskTrap, RuntimeTaskYield, StateChange, TrapReason,
    },
    instruction::{
        ConcreteInstruction, FunctionIdentifier, Functions, Instruction, Literal,
        RuntimeTaskIdentifier, Slot, SpecialFunctions,
    },
    types::{PrimitiveType, RuntimeValue, persistent_vector::PersistentVector},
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

/// A `RuntimeTask` represents a single execution context.
///
/// Every instance shares the same execution engine, but owns its own
/// instruction stream, slot array, input/output slots, and instruction pointer.
///
/// # Contract
/// - Reading a slot checks bounds (`TrapReason::VerifierBug`) and rejects
///   `RuntimeValue::Uninitialized` (`TrapReason::UninitializedSlotTrap`).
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
        }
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

    fn log(&self, level: RuntimeTaskLogLevel, message: impl Into<String>) {
        self.emit(RuntimeTaskEvent {
            virtual_machine_identifier: self.virtual_machine_identifier,
            virtual_machine_event_kind: RuntimeTaskEventKind::Log(RuntimeTaskLog {
                level,
                message: message.into(),
            }),
        });
    }

    fn trap(&self, reason: TrapReason) -> RuntimeTaskTrap {
        RuntimeTaskTrap {
            trapped_position: self.instruction_pointer,
            reason,
        }
    }

    fn slot_name(slot: Slot) -> String {
        format!("slot_{slot}")
    }

    /// Reads `slot`, returning `TrapReason::VerifierBug` if out of bounds or
    /// `TrapReason::UninitializedSlotTrap` if still [`RuntimeValue::Uninitialized`].
    fn read(&self, slot: Slot) -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
        let value = self
            .slots
            .get(slot as usize)
            .cloned()
            .ok_or_else(|| self.trap(TrapReason::VerifierBug("Unbound Slot".to_string())))?;

        if matches!(&*value, RuntimeValue::Uninitialized) {
            return Err(self.trap(TrapReason::UninitializedSlotTrap { slot }));
        }

        Ok(value)
    }

    /// Overwrites `slot` in place and emits a [`StateChange`] diagnostic event.
    fn write(&mut self, slot: Slot, value: Arc<RuntimeValue>) -> Result<(), RuntimeTaskTrap> {
        let index = slot as usize;

        let Some(old) = self.slots.get_mut(index) else {
            return Err(self.trap(TrapReason::VerifierBug("Slot Out of Bounds".to_string())));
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

        match instruction {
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
                    self.trap(TrapReason::VerifierBug("Type Mismatch".to_string()))
                })?;
                self.write(*slot, Arc::new(parsed_value))?;
                Ok(ExecutionResult::Advance)
            }

            Instruction::Call {
                function_name,
                inputs,
                output,
                ..
            } => {
                self.log(
                    RuntimeTaskLogLevel::Info,
                    format!(
                        "[{}] Call Function (name={:?})",
                        self.virtual_machine_identifier, function_name
                    ),
                );
                let arguments = inputs
                    .iter()
                    .map(|slot| self.read(*slot))
                    .collect::<Result<Vec<_>, _>>()?;
                let result = self.dispatch(*function_name, &arguments)?;
                self.write(*output, result)?;
                Ok(ExecutionResult::Advance)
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
                        return Err(self.trap(TrapReason::VerifierBug("Type Mismatch".to_string())));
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

            Instruction::SpecialCall {
                function_name,
                inputs,
                output,
                ..
            } => {
                let arguments = inputs
                    .iter()
                    .map(|slot| self.read(*slot))
                    .collect::<Result<Vec<_>, _>>()?;
                let result = self.special_dispatch(*function_name, &arguments)?;
                self.write(*output, result)?;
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
        }
    }

    /// Dispatches a pure built-in [`Functions`] operation against pre-read slot arguments.
    fn dispatch(
        &self,
        function: Functions,
        arguments: &[Arc<RuntimeValue>],
    ) -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
        match function {
            Functions::AddInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    arguments[0].integer().wrapping_add(*arguments[1].integer()),
                )))
            }
            Functions::SubInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    arguments[0].integer().wrapping_sub(*arguments[1].integer()),
                )))
            }
            Functions::MulInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    arguments[0].integer().wrapping_mul(*arguments[1].integer()),
                )))
            }
            Functions::DivInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let right_hand_side = arguments[1].integer();
                if *right_hand_side == 0 {
                    return Err(self.trap(TrapReason::DivisionByZero));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    arguments[0].integer().wrapping_div(*right_hand_side),
                )))
            }
            Functions::RemInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let right_hand_side = arguments[1].integer();
                if *right_hand_side == 0 {
                    return Err(self.trap(TrapReason::DivisionByZero));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    arguments[0].integer().wrapping_rem(*right_hand_side),
                )))
            }
            Functions::RemEuclidInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let right_hand_side = arguments[1].integer();
                if *right_hand_side == 0 {
                    return Err(self.trap(TrapReason::DivisionByZero));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    arguments[0].integer().wrapping_rem_euclid(*right_hand_side),
                )))
            }
            Functions::PowInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let base = arguments[0].integer();
                let exponent = arguments[1].integer();
                let exponent_unsigned = u32::try_from(*exponent).unwrap_or(0);
                Ok(Arc::new(RuntimeValue::Integer(
                    base.wrapping_pow(exponent_unsigned),
                )))
            }

            Functions::AddFloat => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    arguments[0].float() + arguments[1].float(),
                )))
            }
            Functions::SubFloat => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    arguments[0].float() - arguments[1].float(),
                )))
            }
            Functions::MulFloat => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    arguments[0].float() * arguments[1].float(),
                )))
            }
            Functions::DivFloat => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    arguments[0].float() / arguments[1].float(),
                )))
            }
            Functions::PowFloat => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Float(
                    arguments[0].float().powf(*arguments[1].float()),
                )))
            }

            Functions::EqualInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    arguments[0].integer() == arguments[1].integer(),
                )))
            }
            Functions::NotEqualInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    arguments[0].integer() != arguments[1].integer(),
                )))
            }
            Functions::GreaterThanInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    arguments[0].integer() > arguments[1].integer(),
                )))
            }
            Functions::LessThanInteger => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    arguments[0].integer() < arguments[1].integer(),
                )))
            }

            Functions::GreaterThanFloat => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    arguments[0].float() > arguments[1].float(),
                )))
            }
            Functions::LessThanFloat => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    arguments[0].float() < arguments[1].float(),
                )))
            }

            Functions::Not => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(!arguments[0].boolean())))
            }
            Functions::And => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    *arguments[0].boolean() && *arguments[1].boolean(),
                )))
            }
            Functions::Or => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    *arguments[0].boolean() || *arguments[1].boolean(),
                )))
            }
            Functions::Xor => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    *arguments[0].boolean() ^ *arguments[1].boolean(),
                )))
            }

            Functions::EqualString => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(
                    arguments[0].string() == arguments[1].string(),
                )))
            }
            Functions::StringLength => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    arguments[0].string().chars().count() as i64,
                )))
            }
            Functions::StringGetCharacter => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let string_value = arguments[0].string();
                let index = arguments[1].integer();
                let characters: Vec<char> = string_value.chars().collect();
                let length = characters.len();
                let character_index = usize::try_from(*index)
                    .ok()
                    .filter(|&character_index| character_index < length)
                    .ok_or_else(|| {
                        self.trap(TrapReason::StringIndexOutOfBounds {
                            index: *index,
                            length,
                        })
                    })?;
                Ok(Arc::new(RuntimeValue::Character(
                    characters[character_index],
                )))
            }

            Functions::VectorGet => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let vector_value = arguments[0].vector();
                let index = arguments[1].integer();
                let length = vector_value.len();
                let vector_index = usize::try_from(*index)
                    .ok()
                    .filter(|&vector_index| vector_index < length)
                    .ok_or_else(|| {
                        self.trap(TrapReason::IndexOutOfBounds {
                            index: *index,
                            length,
                        })
                    })?;
                vector_value.get(vector_index).ok_or_else(|| {
                    self.trap(TrapReason::IndexOutOfBounds {
                        index: *index,
                        length,
                    })
                })
            }

            Functions::VectorNew => {
                if !arguments.is_empty() {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Vector(PersistentVector::new())))
            }

            Functions::VectorPush => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let vector_value = arguments[0].vector();
                let vector_value = vector_value.push((arguments[1]).clone());
                Ok(Arc::new(RuntimeValue::Vector(vector_value)))
            }

            Functions::VectorPop => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let vector_value = arguments[0].vector();
                if vector_value.is_empty() {
                    return Err(self.trap(TrapReason::IndexOutOfBounds {
                        index: -1,
                        length: 0,
                    }));
                }
                let (result_vector, _value) = vector_value.pop();
                Ok(Arc::new(RuntimeValue::Vector(result_vector)))
            }

            Functions::IsSome => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(matches!(
                    &*arguments[0],
                    RuntimeValue::Option(Some(_))
                ))))
            }
            Functions::IsNone => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(matches!(
                    &*arguments[0],
                    RuntimeValue::Option(None)
                ))))
            }
            Functions::IsOk => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(matches!(
                    &*arguments[0],
                    RuntimeValue::Result(Ok(_))
                ))))
            }
            Functions::IsErr => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Boolean(matches!(
                    &*arguments[0],
                    RuntimeValue::Result(Err(_))
                ))))
            }

            Functions::UnwrapSome => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                match &*arguments[0] {
                    RuntimeValue::Option(Some(inner)) => Ok(inner.clone()),
                    RuntimeValue::Option(None) => Err(self.trap(TrapReason::UnwrapNone)),
                    _ => Err(self.trap(TrapReason::VerifierBug("Type Mismatch".to_string()))),
                }
            }

            Functions::UnwrapOk => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                match &*arguments[0] {
                    RuntimeValue::Result(Ok(inner)) => Ok(inner.clone()),
                    RuntimeValue::Result(Err(_)) => Err(self.trap(TrapReason::UnwrapErrOnOk)),
                    _ => Err(self.trap(TrapReason::VerifierBug("Type Mismatch".to_string()))),
                }
            }

            Functions::UnwrapErr => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                match &*arguments[0] {
                    RuntimeValue::Result(Err(inner)) => Ok(inner.clone()),
                    RuntimeValue::Result(Ok(_)) => Err(self.trap(TrapReason::UnwrapOkOnErr)),
                    _ => Err(self.trap(TrapReason::VerifierBug("Type Mismatch".to_string()))),
                }
            }
            Functions::StringCombine => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let string1 = arguments[0].string();
                let string2 = arguments[1].string();
                let mut result = String::with_capacity(string1.len() + string2.len());
                result.push_str(string1);
                result.push_str(string2);
                Ok(Arc::new(RuntimeValue::String(Arc::from(result))))
            }
            Functions::StringToInteger => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let string = arguments[0].string();
                let parsed = string
                    .parse::<i64>()
                    .ok()
                    .map(|value| Arc::new(RuntimeValue::Integer(value)));
                Ok(Arc::new(RuntimeValue::Option(parsed)))
            }
            Functions::StringToFloat => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let string = arguments[0].string();
                let parsed = string
                    .parse::<f64>()
                    .ok()
                    .map(|value| Arc::new(RuntimeValue::Float(value)));
                Ok(Arc::new(RuntimeValue::Option(parsed)))
            }
            Functions::StringToBoolean => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let string = arguments[0].string();
                let parsed = string
                    .parse::<bool>()
                    .ok()
                    .map(|value| Arc::new(RuntimeValue::Boolean(value)));
                Ok(Arc::new(RuntimeValue::Option(parsed)))
            }
        }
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
        arguments: &[Arc<RuntimeValue>],
    ) -> Result<Arc<RuntimeValue>, RuntimeTaskTrap> {
        match special_functions {
            SpecialFunctions::ReadGlobalMemory => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let namespace = arguments[0].string();
                let identifier = arguments[1].string();
                let key = (Namespace(namespace.clone()), Identifier(identifier.clone()));
                let value = match self.global_memory.try_get(&key) {
                    TryResult::Present(value) => {
                        RuntimeValue::Result(Ok(Arc::new(value.value().clone())))
                    }
                    TryResult::Absent => {
                        self.log(
                            RuntimeTaskLogLevel::Debug,
                            "read to global memory empty space".to_string(),
                        );
                        RuntimeValue::Result(Err(Arc::new(RuntimeValue::String(Arc::from(
                            "absent",
                        )))))
                    }
                    TryResult::Locked => {
                        self.log(
                            RuntimeTaskLogLevel::Warn,
                            "global memory is blocking is try read".to_string(),
                        );
                        RuntimeValue::Result(Err(Arc::new(RuntimeValue::String(Arc::from(
                            "global memory is blocking",
                        )))))
                    }
                };
                Ok(Arc::new(value))
            }

            SpecialFunctions::WriteGlobalMemory => {
                if arguments.len() != 3 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let namespace = arguments[0].string();
                if !self
                    .modification_namespace_list
                    .iter()
                    .any(|allowed| allowed.0.as_ref() == namespace.as_ref())
                {
                    return Ok(Arc::new(RuntimeValue::Result(Err(Arc::new(
                        RuntimeValue::String(Arc::from("permission denied")),
                    )))));
                }
                let identifier = arguments[1].string();
                let input = arguments[2].clone();
                let key = (Namespace(namespace.clone()), Identifier(identifier.clone()));
                let value = match self.global_memory.try_entry(key) {
                    Some(Entry::Occupied(mut entry)) => {
                        entry.insert(input.deref().clone());
                        RuntimeValue::Result(Ok(Arc::new(RuntimeValue::Unit)))
                    }
                    Some(Entry::Vacant(entry)) => {
                        entry.insert(input.deref().clone());
                        RuntimeValue::Result(Ok(Arc::new(RuntimeValue::Unit)))
                    }
                    None => {
                        self.log(
                            RuntimeTaskLogLevel::Warn,
                            "global memory is blocking is try write".to_string(),
                        );
                        RuntimeValue::Result(Err(Arc::new(RuntimeValue::String(Arc::from(
                            "global memory is blocking",
                        )))))
                    }
                };
                Ok(Arc::new(value))
            }

            SpecialFunctions::GetInstructionPosition => {
                if !arguments.is_empty() {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Integer(
                    self.instruction_pointer as i64,
                )))
            }

            SpecialFunctions::GetModificationNamespaceList => {
                if !arguments.is_empty() {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                Ok(Arc::new(RuntimeValue::Vector(
                    self.modification_namespace_list
                        .iter()
                        .map(|namespace| RuntimeValue::String(namespace.0.clone()))
                        .collect(),
                )))
            }
            SpecialFunctions::GetInputSlot => {
                if arguments.len() != 1 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let slot_index = *arguments[0].integer();
                let value = usize::try_from(slot_index)
                    .ok()
                    .and_then(|index| self.input_slots.get(index).cloned())
                    .ok_or_else(|| {
                        self.trap(TrapReason::IndexOutOfBounds {
                            index: slot_index,
                            length: self.input_slots.len(),
                        })
                    })?;
                if matches!(&*value, RuntimeValue::Uninitialized) {
                    return Err(self.trap(TrapReason::UninitializedSlotTrap {
                        slot: slot_index as Slot,
                    }));
                }
                Ok(value)
            }
            SpecialFunctions::WriteOutputSlot => {
                if arguments.len() != 2 {
                    return Err(self.trap(TrapReason::VerifierBug(
                        "Argument count Mismatch".to_string(),
                    )));
                }
                let output_slot_index = *arguments[0].integer();
                let value = arguments[1].clone();

                if output_slot_index < 0 {
                    return Ok(Arc::new(RuntimeValue::Result(Err(Arc::new(
                        RuntimeValue::String(Arc::from("out of index")),
                    )))));
                }

                let output_slot_index = output_slot_index as usize;

                if output_slot_index > self.output_slots.len() {
                    return Ok(Arc::new(RuntimeValue::Result(Err(Arc::new(
                        RuntimeValue::String(Arc::from("out of index")),
                    )))));
                }

                if output_slot_index == self.output_slots.len() {
                    self.output_slots.push(value);
                } else {
                    self.output_slots[output_slot_index] = value;
                }

                Ok(Arc::new(RuntimeValue::Result(Ok(Arc::new(
                    RuntimeValue::Unit,
                )))))
            }
        }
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
            Arc::from([Instruction::Jump { target_position: 1 }]),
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
}
