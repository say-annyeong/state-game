//! Cooperative VM task scheduler managing task lifecycles, synchronous call
//! handoffs, trap propagation, and tick-level execution budgets.
//!
//! # Intent
//! Coordinates `RuntimeTask` instances within a single tick without exposing
//! task channels, slot tables, or yield plumbing outside `state-game-runtime`.
//!
//! # Exclusions
//! - Does not clear `global_memory` between ticks (owned by the outer engine).
//! - Does not enforce `SchedulerOption::max_cpu_using` yet (reserved field).

use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use crossbeam_channel::bounded;
use dashmap::DashMap;
use state_game_core::{Identifier, Namespace};

use crate::runtime_task::{
    event::{RuntimeTaskEvent, RuntimeTaskTrap, RuntimeTaskYield, TrapReason},
    instruction::{ConcreteInstruction, FunctionIdentifier, RuntimeTaskIdentifier, Slot},
    runtime_task::RuntimeTask,
    types::RuntimeValue,
    verifier::virtual_machine_instruction_metadata::ConcreteFunctionMetadata,
};

/// Resource limits and scheduling options applied to a single [`Scheduler::tick`] call.
///
/// # Constraints
/// - `max_cpu_using` is reserved for future OS-level CPU throttling and is not
///   currently enforced.
/// - `max_tick_duration` uses checked timestamp arithmetic so `Duration::MAX`
///   disables the deadline without overflowing `Instant`.
#[non_exhaustive]
pub struct SchedulerOption {
    /// Upper CPU usage percentage target (`0..=100`).
    /// Reserved for future OS-level CPU measurement; currently unenforced.
    pub max_cpu_using: u8,
    /// Approximate memory ceiling in megabytes across active tasks and global memory.
    pub max_ram_using: u64,
    /// Maximum wall-clock duration allowed for a single tick (`Duration::MAX` = no limit).
    pub max_tick_duration: Duration,
    /// Maximum instruction steps executed per `run_until_yield_with_budget` slice (`None` = unlimited).
    pub max_instructions_per_run: Option<u64>,
}

impl Default for SchedulerOption {
    fn default() -> Self {
        Self {
            max_cpu_using: 20,
            max_ram_using: 8192,
            max_tick_duration: Duration::MAX,
            max_instructions_per_run: Some(1_000_000),
        }
    }
}

/// Lifecycle state tracked by [`Scheduler`] for each spawned [`RuntimeTask`].
enum TaskState {
    /// Ready to be executed or resumed.
    Ready,

    /// Yielded on `DefinedCall` and suspended until `callee_id` terminates.
    WaitingForReturn {
        callee_id: RuntimeTaskIdentifier,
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
pub struct Scheduler {
    /// Verified function metadata and concrete instruction streams.
    functions: Vec<(ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)>,

    /// Registered task execution contexts keyed by task identifier.
    tasks: HashMap<RuntimeTaskIdentifier, RuntimeTask>,

    /// Lifecycle state for each task identifier.
    states: HashMap<RuntimeTaskIdentifier, TaskState>,

    /// Monotonic counter used to allocate fresh [`RuntimeTaskIdentifier`] values.
    next_task_id: RuntimeTaskIdentifier,

    /// Shared global memory map accessible within a tick via special calls.
    global_memory: Arc<DashMap<(Namespace, Identifier), RuntimeValue>>,

    /// Namespaces this scheduler permits tasks to mutate in `global_memory`.
    modification_namespace_list: Arc<[Namespace]>,

    /// Bounded diagnostic log channel receiver drained via [`Scheduler::drain_logs`].
    _log_receiver: crossbeam_channel::Receiver<RuntimeTaskEvent>,
    log_sender: crossbeam_channel::Sender<RuntimeTaskEvent>,
}

impl Scheduler {
    /// Creates a new [`Scheduler`] backed by verified `functions`, shared
    /// `global_memory`, and permitted `modification_namespace_list`.
    pub fn new(
        functions: Vec<(ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)>,
        global_memory: Arc<DashMap<(Namespace, Identifier), RuntimeValue>>,
        modification_namespace_list: Arc<[Namespace]>,
    ) -> Self {
        let (log_tx, log_rx) = bounded(4096);
        Self {
            functions,
            tasks: HashMap::new(),
            states: HashMap::new(),
            next_task_id: 0,
            global_memory,
            modification_namespace_list,
            _log_receiver: log_rx,
            log_sender: log_tx,
        }
    }

    /// Spawns a top-level task for `function_identifier` with positional `input_slots`.
    ///
    /// # Contract
    /// - Populates both `task.input_slots` (for `GetInputSlot`) and `task.slots[0..N]`
    ///   (for direct slot-0..N argument access).
    /// - Returns `None` if `function_identifier` is not registered in `functions`.
    pub fn spawn(
        &mut self,
        function_identifier: FunctionIdentifier,
        input_slots: Vec<Arc<RuntimeValue>>,
    ) -> Option<RuntimeTaskIdentifier> {
        let (metadata, instructions) = self.find_function(function_identifier)?;
        let slot_count = metadata.slot_types.len();

        let id = self.alloc_task_id();

        let mut task = RuntimeTask::new(
            self.log_sender.clone(),
            id,
            instructions,
            self.global_memory.clone(),
            self.modification_namespace_list.clone(),
            slot_count,
        );

        task.input_slots = input_slots.clone();
        for (i, v) in input_slots.into_iter().enumerate() {
            if i < task.slots.len() {
                task.slots[i] = v;
            }
        }

        self.tasks.insert(id, task);
        self.states.insert(id, TaskState::Ready);
        Some(id)
    }

    /// Spawns a new task for `function_identifier`, forwarding `source_task_id`'s
    /// `output_slots` directly as the new task's `input_slots`.
    ///
    /// Returns `None` if either `source_task_id` or `function_identifier` does not exist.
    pub fn spawn_from_output(
        &mut self,
        function_identifier: FunctionIdentifier,
        source_task_id: RuntimeTaskIdentifier,
    ) -> Option<RuntimeTaskIdentifier> {
        let outputs = self.tasks.get(&source_task_id)?.output_slots.clone();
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
    /// 3. Aborts all remaining `Ready` or `WaitingForReturn` tasks when `max_tick_duration`
    ///    or `max_ram_using` is exceeded.
    ///
    /// Returns every `(task_id, trap)` recorded during this tick.
    pub fn tick(
        &mut self,
        option: SchedulerOption,
    ) -> Vec<(RuntimeTaskIdentifier, RuntimeTaskTrap)> {
        let deadline = Instant::now().checked_add(option.max_tick_duration);
        let ram_limit_bytes: u64 = option.max_ram_using.saturating_mul(1024 * 1024);

        let mut traps: Vec<(RuntimeTaskIdentifier, RuntimeTaskTrap)> = Vec::new();

        let mut ready_queue: VecDeque<RuntimeTaskIdentifier> = self
            .states
            .iter()
            .filter_map(|(id, state)| matches!(state, TaskState::Ready).then_some(*id))
            .collect();

        while let Some(task_id) = ready_queue.pop_front() {
            if !matches!(self.states.get(&task_id), Some(TaskState::Ready)) {
                continue;
            }

            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                self.abort_remaining_tasks(TrapReason::TimeBudgetExceeded, &mut traps);
                break;
            }

            if ram_limit_bytes < u64::MAX {
                let estimated = self.estimate_ram_usage();
                if estimated > ram_limit_bytes {
                    self.abort_remaining_tasks(
                        TrapReason::MemoryBudgetExceeded {
                            estimated_bytes: estimated,
                            limit_bytes: ram_limit_bytes,
                        },
                        &mut traps,
                    );
                    break;
                }
            }

            let Some(task) = self.tasks.get_mut(&task_id) else {
                continue;
            };

            let yield_result =
                task.run_until_yield_with_budget(option.max_instructions_per_run, deadline);

            match yield_result {
                Ok(RuntimeTaskYield::Finished) => {
                    let outputs = self
                        .tasks
                        .get(&task_id)
                        .map(|t| t.output_slots.clone())
                        .unwrap_or_default();
                    self.states.insert(task_id, TaskState::Finished);
                    self.resume_parent_if_waiting(task_id, outputs, &mut ready_queue, &mut traps);
                }

                Ok(RuntimeTaskYield::Call {
                    function_identifier,
                    inputs,
                    destination_slots,
                }) => match self.find_function(function_identifier) {
                    Some((metadata, instructions)) => {
                        let slot_count = metadata.slot_types.len();
                        let child_id = self.alloc_task_id();

                        let mut child = RuntimeTask::new(
                            self.log_sender.clone(),
                            child_id,
                            instructions,
                            self.global_memory.clone(),
                            self.modification_namespace_list.clone(),
                            slot_count,
                        );

                        child.input_slots = inputs.clone();
                        for (i, v) in inputs.into_iter().enumerate() {
                            if i < child.slots.len() {
                                child.slots[i] = v;
                            }
                        }

                        self.tasks.insert(child_id, child);
                        self.states.insert(child_id, TaskState::Ready);
                        self.states.insert(
                            task_id,
                            TaskState::WaitingForReturn {
                                callee_id: child_id,
                                destination_slots,
                            },
                        );
                        ready_queue.push_back(child_id);
                    }
                    None => {
                        let trap = RuntimeTaskTrap {
                            trapped_position: self
                                .tasks
                                .get(&task_id)
                                .map(|t| t.instruction_pointer)
                                .unwrap_or(0),
                            reason: TrapReason::VerifierBug(format!(
                                "DefinedCall: function {function_identifier} not found"
                            )),
                        };
                        traps.push((task_id, trap.clone()));
                        self.states
                            .insert(task_id, TaskState::Trapped(trap.clone()));
                        self.fail_parent_if_waiting(task_id, trap, &mut traps);
                    }
                },

                Ok(RuntimeTaskYield::Return {
                    function_identifier: _,
                    outputs,
                }) => {
                    let final_outputs = if outputs.is_empty() {
                        self.tasks
                            .get(&task_id)
                            .map(|t| t.output_slots.clone())
                            .unwrap_or_default()
                    } else {
                        outputs
                    };
                    self.states.insert(task_id, TaskState::Finished);
                    self.resume_parent_if_waiting(
                        task_id,
                        final_outputs,
                        &mut ready_queue,
                        &mut traps,
                    );
                }

                Err(trap) => {
                    traps.push((task_id, trap.clone()));
                    self.states
                        .insert(task_id, TaskState::Trapped(trap.clone()));
                    self.fail_parent_if_waiting(task_id, trap, &mut traps);
                }
            }
        }

        traps
    }

    /// Returns `true` when every registered task is either `Finished` or `Trapped`.
    pub fn is_idle(&self) -> bool {
        self.states
            .values()
            .all(|s| matches!(s, TaskState::Finished | TaskState::Trapped(_)))
    }

    /// Returns an immutable slice of `task_id`'s local slots, if the task exists.
    pub fn read_slots(&self, task_id: RuntimeTaskIdentifier) -> Option<&[Arc<RuntimeValue>]> {
        self.tasks.get(&task_id).map(|t| t.slots.as_slice())
    }

    /// Returns an immutable slice of `task_id`'s `output_slots`, if the task exists.
    pub fn read_output_slots(
        &self,
        task_id: RuntimeTaskIdentifier,
    ) -> Option<&[Arc<RuntimeValue>]> {
        self.tasks.get(&task_id).map(|t| t.output_slots.as_slice())
    }

    /// Drains all currently buffered [`RuntimeTaskEvent`] records from the bounded log channel.
    pub fn drain_logs(&self) -> Vec<RuntimeTaskEvent> {
        self._log_receiver.try_iter().collect()
    }

    /// Removes all `Finished` and `Trapped` tasks and their state entries from the scheduler.
    ///
    /// Callers must read any needed `read_slots` or `read_output_slots` before invoking this.
    pub fn clear_completed(&mut self) {
        let completed_ids: Vec<RuntimeTaskIdentifier> = self
            .states
            .iter()
            .filter_map(|(id, state)| {
                matches!(state, TaskState::Finished | TaskState::Trapped(_)).then_some(*id)
            })
            .collect();

        for id in completed_ids {
            self.states.remove(&id);
            self.tasks.remove(&id);
        }
    }

    /// Looks up the first function entry matching `id` (`sub_function_identifier` is ignored).
    fn find_function(
        &self,
        id: FunctionIdentifier,
    ) -> Option<(&ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)> {
        self.functions
            .iter()
            .find(|(metadata, _)| metadata.function_identifier == id)
            .map(|(metadata, instrs)| (metadata, instrs.clone()))
    }

    fn alloc_task_id(&mut self) -> RuntimeTaskIdentifier {
        let id = self.next_task_id;
        self.next_task_id += 1;
        id
    }

    fn find_waiting_parent(
        &self,
        child_id: RuntimeTaskIdentifier,
    ) -> Option<RuntimeTaskIdentifier> {
        self.states.iter().find_map(|(id, state)| {
            if let TaskState::WaitingForReturn { callee_id, .. } = state {
                if *callee_id == child_id {
                    return Some(*id);
                }
            }
            None
        })
    }

    /// Delivers `outputs` into the waiting parent's `destination_slots` and marks it `Ready`,
    /// or traps and propagates failure upward if `resume_call` fails.
    fn resume_parent_if_waiting(
        &mut self,
        child_id: RuntimeTaskIdentifier,
        outputs: Vec<Arc<RuntimeValue>>,
        ready_queue: &mut VecDeque<RuntimeTaskIdentifier>,
        traps: &mut Vec<(RuntimeTaskIdentifier, RuntimeTaskTrap)>,
    ) {
        let Some(parent_id) = self.find_waiting_parent(child_id) else {
            return;
        };

        let destination_slots = if let Some(TaskState::WaitingForReturn {
            destination_slots, ..
        }) = self.states.get(&parent_id)
        {
            destination_slots.clone()
        } else {
            return;
        };

        let pairs: Vec<(Slot, Arc<RuntimeValue>)> =
            destination_slots.into_iter().zip(outputs).collect();

        if let Some(parent_task) = self.tasks.get_mut(&parent_id) {
            if let Err(trap) = parent_task.resume_call(pairs) {
                traps.push((parent_id, trap.clone()));
                self.states
                    .insert(parent_id, TaskState::Trapped(trap.clone()));
                self.fail_parent_if_waiting(parent_id, trap, traps);
                return;
            }
        }

        self.states.insert(parent_id, TaskState::Ready);
        ready_queue.push_back(parent_id);
    }

    /// Transitions all waiting ancestor tasks of a trapped `child_id` into `Trapped`
    /// with `TrapReason::ChildTaskTrapped`.
    fn fail_parent_if_waiting(
        &mut self,
        mut child_id: RuntimeTaskIdentifier,
        mut cause: RuntimeTaskTrap,
        traps: &mut Vec<(RuntimeTaskIdentifier, RuntimeTaskTrap)>,
    ) {
        while let Some(parent_id) = self.find_waiting_parent(child_id) {
            let parent_ip = self
                .tasks
                .get(&parent_id)
                .map(|t| t.instruction_pointer)
                .unwrap_or(0);
            let parent_trap = RuntimeTaskTrap {
                trapped_position: parent_ip,
                reason: TrapReason::ChildTaskTrapped {
                    callee_id: child_id,
                    cause: Box::new(cause),
                },
            };
            traps.push((parent_id, parent_trap.clone()));
            self.states
                .insert(parent_id, TaskState::Trapped(parent_trap.clone()));
            child_id = parent_id;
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
            .filter_map(|(id, state)| {
                matches!(state, TaskState::Ready | TaskState::WaitingForReturn { .. })
                    .then_some(*id)
            })
            .collect();

        for id in active_ids {
            let ip = self
                .tasks
                .get(&id)
                .map(|t| t.instruction_pointer)
                .unwrap_or(0);
            let trap = RuntimeTaskTrap {
                trapped_position: ip,
                reason: reason.clone(),
            };
            traps.push((id, trap.clone()));
            self.states.insert(id, TaskState::Trapped(trap));
        }
    }

    /// Estimates total heap/slot memory usage in bytes across active tasks and
    /// `global_memory` (`String`, `PersistentVector`, and wrapper overheads).
    ///
    /// # Constraints
    /// - Heuristic estimate rather than exact allocator RSS; shared `Arc` values
    ///   referenced by multiple slots are counted per slot reference.
    fn estimate_ram_usage(&self) -> u64 {
        const BYTES_PER_SLOT: u64 = 64;
        let task_bytes: u64 = self
            .tasks
            .values()
            .map(|t| {
                let slot_overhead = (t.slots.len() + t.input_slots.len() + t.output_slots.len())
                    as u64
                    * BYTES_PER_SLOT;
                let value_bytes: u64 = t
                    .slots
                    .iter()
                    .chain(t.input_slots.iter())
                    .chain(t.output_slots.iter())
                    .map(|v| estimate_value_bytes(v))
                    .sum();
                slot_overhead.saturating_add(value_bytes)
            })
            .sum();

        let global_bytes: u64 = self
            .global_memory
            .iter()
            .map(|entry| {
                let (ns, id) = entry.key();
                BYTES_PER_SLOT
                    .saturating_add(ns.0.len() as u64)
                    .saturating_add(id.0.len() as u64)
                    .saturating_add(estimate_value_bytes(entry.value()))
            })
            .sum();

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
        | RuntimeValue::Char(_) => 0,
        RuntimeValue::String(s) => s.len() as u64,
        RuntimeValue::Option(Some(inner)) => 16u64.saturating_add(estimate_value_bytes(inner)),
        RuntimeValue::Option(None) => 0,
        RuntimeValue::Result(Ok(inner)) | RuntimeValue::Result(Err(inner)) => {
            16u64.saturating_add(estimate_value_bytes(inner))
        }
        RuntimeValue::Vector(vec) => vec
            .iter()
            .map(|item| 32u64.saturating_add(estimate_value_bytes(&item)))
            .sum(),
    }
}
