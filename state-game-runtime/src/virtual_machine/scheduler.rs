//! Cooperative VM task scheduler managing task lifecycles, synchronous call
//! handoffs, trap propagation, and tick-level execution budgets.
//!
//! # Intent
//! Coordinates `RuntimeTask` instances within a single tick without exposing
//! task channels, slot tables, or yield plumbing outside `state-game-runtime`.
//!
//! # Exclusions
//! - Does not clear `global_memory` between ticks (owned by the outer engine).
//! - Does not enforce `SchedulerOption::maximum_central_processing_unit_usage` yet (reserved field).

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use crossbeam_channel::bounded;
use dashmap::DashMap;

use state_game_core::{Identifier, Namespace};

use super::{
    event::{RuntimeTaskEvent, RuntimeTaskTrap, RuntimeTaskYield, TrapReason, VerifierBug},
    instruction::{ConcreteInstruction, FunctionIdentifier, RuntimeTaskIdentifier, Slot},
    runtime_task::RuntimeTask,
    types::{ConcreteTypeInterner, RuntimeValue},
    verifier::virtual_machine_instruction_metadata::ConcreteFunctionMetadata,
};

/// Resource limits and scheduling options applied to a single [`Scheduler::tick`] call.
///
/// # Constraints
/// - `maximum_central_processing_unit_usage` is reserved for future processor throttling and is not
///   currently enforced.
/// - `maximum_tick_duration` uses checked timestamp arithmetic so `Duration::MAX`
///   disables the deadline without overflowing `Instant`.
pub(super) struct SchedulerOption {
    /// Upper processor usage percentage target (`0..=100`).
    /// Reserved for future OS-level processor measurement; currently unenforced.
    pub(super) maximum_central_processing_unit_usage: u8,
    /// Approximate memory ceiling in megabytes across active tasks and global memory.
    pub(super) maximum_memory_usage: u64,
    /// Maximum wall-clock duration allowed for a single tick (`Duration::MAX` = no limit).
    pub(super) maximum_tick_duration: Duration,
    /// Maximum instruction steps executed per `run_until_yield_with_budget` slice (`None` = unlimited).
    pub(super) maximum_instructions_per_run: Option<u64>,
}

impl Default for SchedulerOption {
    fn default() -> Self {
        Self {
            maximum_central_processing_unit_usage: 20,
            maximum_memory_usage: 8192,
            maximum_tick_duration: Duration::MAX,
            maximum_instructions_per_run: Some(1_000_000),
        }
    }
}

/// Lifecycle state tracked by [`Scheduler`] for each spawned [`RuntimeTask`].
enum TaskState {
    /// Ready to be executed or resumed.
    Ready,

    /// Yielded on `DefinedCall` and suspended until `callee_identifier` terminates.
    WaitingForReturn {
        callee_identifier: RuntimeTaskIdentifier,
        destination_slots: Vec<Slot>,
    },

    /// Completed normally via `Finished` or `ReturnDefinedCall`.
    Finished,

    /// Terminated abnormally due to a local trap, budget exhaustion, or child trap.
    Trapped(RuntimeTaskTrap),
}

/// Cooperative single-threaded VM task scheduler.
///
/// # Contract
/// - Preserves positional argument ordering and duplicate slot values on `spawn`
///   and `DefinedCall`, populating both `input_slots` and `slots[0..N]`.
/// - Propagates `output_slots` to waiting parents on both `Finished` and `Return`.
/// - Propagates child traps up the entire waiting ancestor chain (`ChildTaskTrapped`).
/// - Aborts remaining active tasks with a budget trap when time or RAM limits
///   are exceeded during a tick.
///
/// # Assumptions
/// - `functions` has already passed lowering and verification (`verify()` returned no errors).
/// - User-defined functions are looked up by `function_identifier` (first matching
///   variant), consistent with non-specialized `DefinedCall` semantics.
///
/// # Exclusions
/// - Completed (`Finished`/`Trapped`) tasks remain inspectable until
///   [`Scheduler::clear_completed`] is called.
/// - Diagnostic events are buffered in a bounded (`4096`) channel and dropped
///   on overflow rather than blocking execution.
pub(super) struct Scheduler {
    /// Verified function metadata and concrete instruction streams.
    functions: Vec<(ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)>,

    /// Registered task execution contexts keyed by task identifier.
    tasks: HashMap<RuntimeTaskIdentifier, RuntimeTask>,

    /// Lifecycle state for each task identifier.
    states: HashMap<RuntimeTaskIdentifier, TaskState>,

    /// Monotonic counter used to allocate fresh [`RuntimeTaskIdentifier`] values.
    next_task_identifier: RuntimeTaskIdentifier,

    /// Shared global memory map accessible within a tick via special calls.
    global_memory: Arc<DashMap<(Namespace, Identifier), RuntimeValue>>,

    /// Namespaces this scheduler permits tasks to mutate in `global_memory`.
    /// Externally, it serves the role of a game's mod list.
    /// Internally, it follows the contract described above.
    modification_namespace_list: Arc<[Namespace]>,
    concrete_interner: ConcreteTypeInterner,

    /// Bounded diagnostic log channel receiver drained via [`Scheduler::drain_logs`].
    _log_receiver: crossbeam_channel::Receiver<RuntimeTaskEvent>,
    log_sender: crossbeam_channel::Sender<RuntimeTaskEvent>,
}

impl Scheduler {
    /// Creates a new [`Scheduler`] backed by verified `functions`, shared
    /// `global_memory`, and permitted `modification_namespace_list`.
    pub(super) fn new(
        functions: Vec<(ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)>,
        global_memory: Arc<DashMap<(Namespace, Identifier), RuntimeValue>>,
        modification_namespace_list: Arc<[Namespace]>,
        concrete_interner: ConcreteTypeInterner,
    ) -> Self {
        let (log_sender, log_receiver) = bounded(4096);
        Self {
            functions,
            tasks: HashMap::new(),
            states: HashMap::new(),
            next_task_identifier: 0,
            global_memory,
            modification_namespace_list,
            concrete_interner,
            _log_receiver: log_receiver,
            log_sender,
        }
    }

    /// Spawns a top-level task for `function_identifier` with positional `input_slots`.
    ///
    /// # Contract
    /// - Populates both `task.input_slots` (for `GetInputSlot`) and `task.slots[0..N]`
    ///   (for direct slot-0..N argument access).
    /// - Returns `None` if `function_identifier` is not registered in `functions`.
    pub(super) fn spawn(
        &mut self,
        function_identifier: FunctionIdentifier,
        input_slots: Vec<Arc<RuntimeValue>>,
    ) -> Option<RuntimeTaskIdentifier> {
        let (input_types, instructions, slot_count) = {
            let (metadata, instructions) = self.find_function(function_identifier)?;
            (
                metadata.input_types.clone(),
                instructions,
                metadata.slot_types.len(),
            )
        };

        let identifier = self.allocate_task_identifier();

        let mut task = RuntimeTask::new(
            self.log_sender.clone(),
            identifier,
            instructions,
            self.global_memory.clone(),
            self.modification_namespace_list.clone(),
            slot_count,
        );
        task.set_input_contract(input_types, self.concrete_interner.clone());

        task.input_slots = input_slots.clone();
        for (i, v) in input_slots.into_iter().enumerate() {
            if i < task.slots.len() {
                task.slots[i] = v;
            }
        }

        self.tasks.insert(identifier, task);
        self.states.insert(identifier, TaskState::Ready);
        Some(identifier)
    }

    /// Spawns a new task for `function_identifier`, forwarding `source_task_identifier`'s
    /// `output_slots` directly as the new task's `input_slots`.
    ///
    /// Returns `None` if either `source_task_identifier` or `function_identifier` does not exist.
    pub(super) fn spawn_from_output(
        &mut self,
        function_identifier: FunctionIdentifier,
        source_task_identifier: RuntimeTaskIdentifier,
    ) -> Option<RuntimeTaskIdentifier> {
        let outputs = self
            .tasks
            .get(&source_task_identifier)?
            .output_slots
            .clone();
        self.spawn(function_identifier, outputs)
    }

    /// Executes ready tasks until all tasks finish/trap or a tick budget is exceeded.
    ///
    /// # Contract
    /// 1. Polls `Ready` tasks in FIFO queue order via `run_until_yield_with_budget`.
    /// 2. Handles task yield outcomes:
    ///    - `Finished`: delivers `task.output_slots` to any waiting parent and marks `Finished`.
    ///    - `Call`: spawns a child task preserving positional `inputs` in both `input_slots`
    ///      and `slots[0..N]`, suspends the parent in `WaitingForReturn`, and enqueues the child.
    ///    - `Return`: delivers explicit `outputs` (falling back to `output_slots` when empty)
    ///      to any waiting parent and marks `Finished`.
    ///    - `Err(trap)`: marks the task `Trapped` and propagates `ChildTaskTrapped` up all
    ///      waiting ancestor tasks.
    /// 3. Aborts all remaining `Ready` or `WaitingForReturn` tasks when `maximum_tick_duration`
    ///    or `maximum_memory_usage` is exceeded.
    ///
    /// Returns every `(task_identifier, trap)` recorded during this tick.
    pub(super) fn tick(
        &mut self,
        option: SchedulerOption,
    ) -> Vec<(RuntimeTaskIdentifier, RuntimeTaskTrap)> {
        let deadline = Instant::now().checked_add(option.maximum_tick_duration);
        let memory_limit_bytes: u64 = option.maximum_memory_usage.saturating_mul(1024 * 1024);

        let mut traps: Vec<(RuntimeTaskIdentifier, RuntimeTaskTrap)> = Vec::new();

        let mut ready_queue: VecDeque<RuntimeTaskIdentifier> = self
            .states
            .iter()
            .filter_map(|(identifier, state)| {
                matches!(state, TaskState::Ready).then_some(*identifier)
            })
            .collect();

        while let Some(task_identifier) = ready_queue.pop_front() {
            if !matches!(self.states.get(&task_identifier), Some(TaskState::Ready)) {
                continue;
            }

            if deadline.is_some_and(|deadline_instant| Instant::now() >= deadline_instant) {
                self.abort_remaining_tasks(TrapReason::TimeBudgetExceeded, &mut traps);
                break;
            }

            if memory_limit_bytes < u64::MAX {
                let estimated = self.estimate_memory_usage();
                if estimated > memory_limit_bytes {
                    self.abort_remaining_tasks(
                        TrapReason::MemoryBudgetExceeded {
                            estimated_bytes: estimated,
                            limit_bytes: memory_limit_bytes,
                        },
                        &mut traps,
                    );
                    break;
                }
            }

            let Some(task) = self.tasks.get_mut(&task_identifier) else {
                continue;
            };

            let yield_result =
                task.run_until_yield_with_budget(option.maximum_instructions_per_run, deadline);

            match yield_result {
                Ok(RuntimeTaskYield::Finished) => {
                    let outputs = self
                        .tasks
                        .get(&task_identifier)
                        .map(|task| task.output_slots.clone())
                        .unwrap_or_default();
                    self.states.insert(task_identifier, TaskState::Finished);
                    self.resume_parent_if_waiting(
                        task_identifier,
                        outputs,
                        &mut ready_queue,
                        &mut traps,
                    );
                }

                Ok(RuntimeTaskYield::Call {
                    function_identifier,
                    inputs,
                    destination_slots,
                }) => match self.find_function(function_identifier) {
                    Some((metadata, instructions)) => {
                        let input_types = metadata.input_types.clone();
                        let slot_count = metadata.slot_types.len();
                        let instructions = instructions.clone();
                        let child_identifier = self.allocate_task_identifier();

                        let mut child = RuntimeTask::new(
                            self.log_sender.clone(),
                            child_identifier,
                            instructions,
                            self.global_memory.clone(),
                            self.modification_namespace_list.clone(),
                            slot_count,
                        );
                        child.set_input_contract(input_types, self.concrete_interner.clone());

                        child.input_slots = inputs.clone();
                        for (i, v) in inputs.into_iter().enumerate() {
                            if i < child.slots.len() {
                                child.slots[i] = v;
                            }
                        }

                        self.tasks.insert(child_identifier, child);
                        self.states.insert(child_identifier, TaskState::Ready);
                        self.states.insert(
                            task_identifier,
                            TaskState::WaitingForReturn {
                                callee_identifier: child_identifier,
                                destination_slots,
                            },
                        );
                        ready_queue.push_back(child_identifier);
                    }
                    None => {
                        let trap = RuntimeTaskTrap {
                            trapped_position: self
                                .tasks
                                .get(&task_identifier)
                                .map(|task| task.instruction_pointer)
                                .unwrap_or(0),
                            reason: TrapReason::VerifierBug(VerifierBug::DefinedFunctionNotFound {
                                function_identifier,
                            }),
                        };
                        traps.push((task_identifier, trap.clone()));
                        self.states
                            .insert(task_identifier, TaskState::Trapped(trap.clone()));
                        self.fail_parent_if_waiting(task_identifier, trap, &mut traps);
                    }
                },

                Ok(RuntimeTaskYield::Return {
                    function_identifier: _,
                    outputs,
                }) => {
                    let final_outputs = if outputs.is_empty() {
                        self.tasks
                            .get(&task_identifier)
                            .map(|task| task.output_slots.clone())
                            .unwrap_or_default()
                    } else {
                        outputs
                    };
                    self.states.insert(task_identifier, TaskState::Finished);
                    self.resume_parent_if_waiting(
                        task_identifier,
                        final_outputs,
                        &mut ready_queue,
                        &mut traps,
                    );
                }

                Err(trap) => {
                    traps.push((task_identifier, trap.clone()));
                    self.states
                        .insert(task_identifier, TaskState::Trapped(trap.clone()));
                    self.fail_parent_if_waiting(task_identifier, trap, &mut traps);
                }
            }
        }

        traps
    }

    /// Returns `true` when every registered task is either `Finished` or `Trapped`.
    pub(super) fn is_idle(&self) -> bool {
        self.states
            .values()
            .all(|state| matches!(state, TaskState::Finished | TaskState::Trapped(_)))
    }

    /// Returns an immutable slice of `task_identifier`'s local slots, if the task exists.
    pub(super) fn read_slots(
        &self,
        task_identifier: RuntimeTaskIdentifier,
    ) -> Option<&[Arc<RuntimeValue>]> {
        self.tasks
            .get(&task_identifier)
            .map(|task| task.slots.as_slice())
    }

    /// Returns an immutable slice of `task_identifier`'s `output_slots`, if the task exists.
    pub(super) fn read_output_slots(
        &self,
        task_identifier: RuntimeTaskIdentifier,
    ) -> Option<&[Arc<RuntimeValue>]> {
        self.tasks
            .get(&task_identifier)
            .map(|task| task.output_slots.as_slice())
    }

    /// Drains all currently buffered [`RuntimeTaskEvent`] records from the bounded log channel.
    pub(super) fn drain_logs(&self) -> Vec<RuntimeTaskEvent> {
        self._log_receiver.try_iter().collect()
    }

    /// Removes all `Finished` and `Trapped` tasks and their state entries from the scheduler.
    ///
    /// Callers must read any needed `read_slots` or `read_output_slots` before invoking this.
    pub(super) fn clear_completed(&mut self) {
        let completed_ids: Vec<RuntimeTaskIdentifier> = self
            .states
            .iter()
            .filter_map(|(identifier, state)| {
                matches!(state, TaskState::Finished | TaskState::Trapped(_)).then_some(*identifier)
            })
            .collect();

        for identifier in completed_ids {
            self.states.remove(&identifier);
            self.tasks.remove(&identifier);
        }
    }

    /// Looks up the first function entry matching `identifier` (`sub_function_identifier` is ignored).
    fn find_function(
        &self,
        identifier: FunctionIdentifier,
    ) -> Option<(&ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)> {
        self.functions
            .iter()
            .find(|(metadata, _)| metadata.function_identifier == identifier)
            .map(|(metadata, instructions)| (metadata, instructions.clone()))
    }

    fn allocate_task_identifier(&mut self) -> RuntimeTaskIdentifier {
        let identifier = self.next_task_identifier;
        self.next_task_identifier += 1;
        identifier
    }

    fn find_waiting_parent(
        &self,
        child_identifier: RuntimeTaskIdentifier,
    ) -> Option<RuntimeTaskIdentifier> {
        self.states.iter().find_map(|(identifier, state)| {
            if let TaskState::WaitingForReturn {
                callee_identifier, ..
            } = state
                && *callee_identifier == child_identifier
            {
                return Some(*identifier);
            }
            None
        })
    }

    /// Delivers `outputs` into the waiting parent's `destination_slots` and marks it `Ready`,
    /// or traps and propagates failure upward if `resume_call` fails.
    fn resume_parent_if_waiting(
        &mut self,
        child_identifier: RuntimeTaskIdentifier,
        outputs: Vec<Arc<RuntimeValue>>,
        ready_queue: &mut VecDeque<RuntimeTaskIdentifier>,
        traps: &mut Vec<(RuntimeTaskIdentifier, RuntimeTaskTrap)>,
    ) {
        let Some(parent_identifier) = self.find_waiting_parent(child_identifier) else {
            return;
        };

        let destination_slots = if let Some(TaskState::WaitingForReturn {
            destination_slots, ..
        }) = self.states.get(&parent_identifier)
        {
            destination_slots.clone()
        } else {
            return;
        };

        let pairs: Vec<(Slot, Arc<RuntimeValue>)> =
            destination_slots.into_iter().zip(outputs).collect();

        if let Some(parent_task) = self.tasks.get_mut(&parent_identifier)
            && let Err(trap) = parent_task.resume_call(pairs)
        {
            traps.push((parent_identifier, trap.clone()));
            self.states
                .insert(parent_identifier, TaskState::Trapped(trap.clone()));
            self.fail_parent_if_waiting(parent_identifier, trap, traps);
            return;
        }

        self.states.insert(parent_identifier, TaskState::Ready);
        ready_queue.push_back(parent_identifier);
    }

    /// Transitions all waiting ancestor tasks of a trapped `child_identifier` into `Trapped`
    /// with `TrapReason::ChildTaskTrapped`.
    fn fail_parent_if_waiting(
        &mut self,
        mut child_identifier: RuntimeTaskIdentifier,
        mut cause: RuntimeTaskTrap,
        traps: &mut Vec<(RuntimeTaskIdentifier, RuntimeTaskTrap)>,
    ) {
        while let Some(parent_identifier) = self.find_waiting_parent(child_identifier) {
            let parent_instruction_pointer = self
                .tasks
                .get(&parent_identifier)
                .map(|task| task.instruction_pointer)
                .unwrap_or(0);
            let parent_trap = RuntimeTaskTrap {
                trapped_position: parent_instruction_pointer,
                reason: TrapReason::ChildTaskTrapped {
                    callee_identifier: child_identifier,
                    cause: Box::new(cause),
                },
            };
            traps.push((parent_identifier, parent_trap.clone()));
            self.states
                .insert(parent_identifier, TaskState::Trapped(parent_trap.clone()));
            child_identifier = parent_identifier;
            cause = parent_trap;
        }
    }

    fn abort_remaining_tasks(
        &mut self,
        reason: TrapReason,
        traps: &mut Vec<(RuntimeTaskIdentifier, RuntimeTaskTrap)>,
    ) {
        let active_ids: Vec<RuntimeTaskIdentifier> = self
            .states
            .iter()
            .filter_map(|(identifier, state)| {
                matches!(state, TaskState::Ready | TaskState::WaitingForReturn { .. })
                    .then_some(*identifier)
            })
            .collect();

        for identifier in active_ids {
            let instruction_pointer = self
                .tasks
                .get(&identifier)
                .map(|task| task.instruction_pointer)
                .unwrap_or(0);
            let trap = RuntimeTaskTrap {
                trapped_position: instruction_pointer,
                reason: reason.clone(),
            };
            traps.push((identifier, trap.clone()));
            self.states.insert(identifier, TaskState::Trapped(trap));
        }
    }

    /// Estimates logical heap/slot usage across active tasks and `global_memory`.
    ///
    /// # Constraints
    /// - This is a conservative logical charge, not allocator RSS or exact
    ///   unique-allocation accounting. Shared values and persistent-vector
    ///   elements are charged per slot/reference, so sharing may be overcounted.
    fn estimate_memory_usage(&self) -> u64 {
        const BYTES_PER_SLOT: u64 = 64;
        let task_bytes: u64 = self
            .tasks
            .values()
            .map(|task| {
                let slot_overhead =
                    (task.slots.len() + task.input_slots.len() + task.output_slots.len()) as u64
                        * BYTES_PER_SLOT;
                let value_bytes: u64 = task
                    .slots
                    .iter()
                    .chain(task.input_slots.iter())
                    .chain(task.output_slots.iter())
                    .map(|v| estimate_value_bytes(v))
                    .fold(0, u64::saturating_add);
                slot_overhead.saturating_add(value_bytes)
            })
            .fold(0, u64::saturating_add);

        let global_bytes: u64 = self
            .global_memory
            .iter()
            .map(|entry| {
                let (namespace, identifier) = entry.key();
                BYTES_PER_SLOT
                    .saturating_add(namespace.0.len() as u64)
                    .saturating_add(identifier.0.len() as u64)
                    .saturating_add(estimate_value_bytes(entry.value()))
            })
            .fold(0, u64::saturating_add);

        task_bytes.saturating_add(global_bytes)
    }
}

fn estimate_value_bytes(value: &RuntimeValue) -> u64 {
    match value {
        RuntimeValue::Uninitialized
        | RuntimeValue::Unit
        | RuntimeValue::Integer(_)
        | RuntimeValue::Float(_)
        | RuntimeValue::Boolean(_)
        | RuntimeValue::Character(_) => 0,
        RuntimeValue::String(s) => 32u64.saturating_add(s.len() as u64),
        RuntimeValue::Option(Some(inner)) => 16u64.saturating_add(estimate_value_bytes(inner)),
        RuntimeValue::Option(None) => 0,
        RuntimeValue::Result(Ok(inner)) | RuntimeValue::Result(Err(inner)) => {
            16u64.saturating_add(estimate_value_bytes(inner))
        }
        RuntimeValue::Vector(vec) => vec
            .iter()
            .map(|item| 64u64.saturating_add(estimate_value_bytes(&item)))
            .fold(0, u64::saturating_add),
        RuntimeValue::Map(map) => map
            .iter()
            .map(|(key, value)| {
                64u64
                    .saturating_add(estimate_value_bytes(&key.0))
                    .saturating_add(estimate_value_bytes(value))
            })
            .fold(0, u64::saturating_add),
        RuntimeValue::Tuple(elements) => elements
            .iter()
            .map(|slot| {
                16u64.saturating_add(slot.as_ref().map_or(0, |value| estimate_value_bytes(value)))
            })
            .fold(0, u64::saturating_add),
    }
}

#[cfg(test)]
mod memory_estimate_tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::virtual_machine::types::{MapKey, persistent_vector::PersistentVector};

    #[test]
    fn persistent_vector_memory_charge_scales_with_logical_elements() {
        let empty = RuntimeValue::Vector(PersistentVector::new());
        let vector: PersistentVector<_> = (0..100).map(RuntimeValue::Integer).collect();
        let populated = RuntimeValue::Vector(vector.clone());
        let shared = RuntimeValue::Vector(vector);

        assert_eq!(estimate_value_bytes(&empty), 0);
        assert!(estimate_value_bytes(&populated) >= 6_400);
        assert_eq!(
            estimate_value_bytes(&populated),
            estimate_value_bytes(&shared)
        );
    }

    #[test]
    fn map_and_tuple_memory_charge_scales_with_elements() {
        let mut map = BTreeMap::new();
        map.insert(
            MapKey(Arc::new(RuntimeValue::String(Arc::from("key")))),
            Arc::new(RuntimeValue::Integer(1)),
        );
        let map_value = RuntimeValue::Map(Arc::new(map));
        assert!(estimate_value_bytes(&map_value) >= 64);

        let tuple_value = RuntimeValue::Tuple(
            vec![
                None,
                Some(Arc::new(RuntimeValue::String(Arc::from("hello")))),
            ]
            .into(),
        );
        assert!(estimate_value_bytes(&tuple_value) >= 32);
    }
}
