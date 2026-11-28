use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

use crossbeam_channel::bounded;
use dashmap::DashMap;
use state_game_core::{Identifier, Namespace};

use crate::runtime_task::{
    event::{
        RuntimeTaskEvent, RuntimeTaskTrap, RuntimeTaskYield, TrapReason,
    },
    instruction::{ConcreteInstruction, FunctionIdentifier, RuntimeTaskIdentifier, Slot},
    runtime_task::RuntimeTask,
    types::RuntimeValue,
    verifier::virtual_machine_instruction_metadata::ConcreteFunctionMetadata,
};

#[non_exhaustive]
pub struct SchedulerOption {
    /// CPU 사용률 상한 (0–100).
    /// 향후 OS 수준 CPU 측정을 붙일 자리를 예약한다.
    pub max_cpu_using: u8,
    /// 메모리 상한(MB).
    pub max_ram_using: u64,
    /// 하나의 tick이 소비할 수 있는 최대 실행 시간.
    /// `Duration::MAX`로 설정하면 사실상 제한 없음.
    pub max_tick_duration: Duration,
    /// 태스크 1회 실행(`run_until_yield_with_budget`)당 최대 명령 실행 수.
    /// `None`이면 무제한.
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

// ---------------------------------------------------------------------------
// 태스크 상태
// ---------------------------------------------------------------------------

/// 각 RuntimeTask가 현재 어떤 상태인지를 나타낸다.
enum TaskState {
    /// 실행 준비 완료.
    Ready,

    /// DefinedCall을 yield했으며, 피호출 함수가 완료되기를 기다리는 중.
    ///
    /// - `callee_id`: 실행 중인 자식 태스크 식별자
    /// - `destination_slots`: 자식 반환값을 기록할 슬롯 목록
    WaitingForReturn {
        callee_id: RuntimeTaskIdentifier,
        destination_slots: Vec<Slot>,
    },

    /// 정상 완료.
    Finished,

    /// Trap 발생으로 종료.
    Trapped(RuntimeTaskTrap),
}

// ---------------------------------------------------------------------------
// Scheduler
// ---------------------------------------------------------------------------

pub struct Scheduler {
    /// 검증을 통과한 함수 목록.
    functions: Vec<(ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)>,

    /// 현재 활성 태스크 목록.
    tasks: HashMap<RuntimeTaskIdentifier, RuntimeTask>,

    /// 각 태스크의 실행 상태.
    states: HashMap<RuntimeTaskIdentifier, TaskState>,

    /// 다음 태스크 식별자 발급용 카운터.
    next_task_id: RuntimeTaskIdentifier,

    /// 모든 태스크가 공유하는 전역 메모리.
    global_memory: Arc<DashMap<(Namespace, Identifier), RuntimeValue>>,

    /// 수정 가능한 네임스페이스 목록.
    modification_namespace_list: Arc<[Namespace]>,

    /// 이벤트 로그 수신자
    _log_receiver: crossbeam_channel::Receiver<RuntimeTaskEvent>,
    log_sender: crossbeam_channel::Sender<RuntimeTaskEvent>,
}

impl Scheduler {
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

    // -----------------------------------------------------------------------
    // 공개 API
    // -----------------------------------------------------------------------

    /// 특정 함수 식별자로 최상위 태스크를 생성해 스케줄러에 등록한다.
    ///
    /// 반환값은 새로 생성된 태스크 식별자다.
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

    /// 기존 태스크의 `output_slots` 값을 그대로 새 태스크의 `input_slots`로 전달해 등록한다.
    pub fn spawn_from_output(
        &mut self,
        function_identifier: FunctionIdentifier,
        source_task_id: RuntimeTaskIdentifier,
    ) -> Option<RuntimeTaskIdentifier> {
        let outputs = self.tasks.get(&source_task_id)?.output_slots.clone();
        self.spawn(function_identifier, outputs)
    }

    /// 한 tick을 실행한다.
    ///
    /// # 동작
    ///
    /// 1. Ready 상태인 태스크를 순차적으로 `run_until_yield_with_budget`로 실행한다.
    /// 2. 결과에 따라 상태를 전이한다.
    ///    - `Finished`         → 태스크의 `output_slots`를 부모에게 전달하고 Ready로 복귀시킨다.
    ///    - `Call { .. }`      → 피호출 함수를 찾아 입력 순서를 유지한 채 자식 태스크를 생성하고
    ///                           현재 태스크를 WaitingForReturn으로 표시한다.
    ///    - `Return { .. }`    → 부모 태스크에 반환값을 주입하고 Ready로 복귀시킨다.
    ///    - Trap               → 해당 태스크와 대기 중인 부모 태스크 체인을 모두 Trapped로 전이한다.
    /// 3. 시간 또는 메모리 예산을 초과하면 남은 활성 태스크를 종료(Trapped) 처리한다.
    pub fn tick(&mut self, option: SchedulerOption) -> Vec<(RuntimeTaskIdentifier, RuntimeTaskTrap)> {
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

            // ── 시간 제한 확인 ────────────────────────────────────────────────
            if deadline.is_some_and(|dl| Instant::now() >= dl) {
                self.abort_remaining_tasks(TrapReason::TimeBudgetExceeded, &mut traps);
                break;
            }

            // ── 메모리 제한 확인 ──────────────────────────────────────────────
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

            // ── 태스크 실행 ───────────────────────────────────────────────────
            let Some(task) = self.tasks.get_mut(&task_id) else {
                continue;
            };

            let yield_result =
                task.run_until_yield_with_budget(option.max_instructions_per_run, deadline);

            match yield_result {
                // ── 정상 완료 ─────────────────────────────────────────────────
                Ok(RuntimeTaskYield::Finished) => {
                    let outputs = self
                        .tasks
                        .get(&task_id)
                        .map(|t| t.output_slots.clone())
                        .unwrap_or_default();
                    self.states.insert(task_id, TaskState::Finished);
                    self.resume_parent_if_waiting(task_id, outputs, &mut ready_queue, &mut traps);
                }

                // ── 사용자 함수 호출 yield ────────────────────────────────────
                Ok(RuntimeTaskYield::Call {
                    function_identifier,
                    inputs,
                    destination_slots,
                }) => {
                    match self.find_function(function_identifier) {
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
                            self.states.insert(task_id, TaskState::Trapped(trap.clone()));
                            self.fail_parent_if_waiting(task_id, trap, &mut traps);
                        }
                    }
                }

                // ── ReturnDefinedCall yield ───────────────────────────────────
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

                // ── Trap ──────────────────────────────────────────────────────
                Err(trap) => {
                    traps.push((task_id, trap.clone()));
                    self.states.insert(task_id, TaskState::Trapped(trap.clone()));
                    self.fail_parent_if_waiting(task_id, trap, &mut traps);
                }
            }
        }

        traps
    }

    // -----------------------------------------------------------------------
    // 질의 및 정리
    // -----------------------------------------------------------------------

    /// 모든 태스크가 종료(Finished 또는 Trapped) 상태인지 확인한다.
    pub fn is_idle(&self) -> bool {
        self.states
            .values()
            .all(|s| matches!(s, TaskState::Finished | TaskState::Trapped(_)))
    }

    /// 특정 태스크의 슬롯 값을 읽는다.
    pub fn read_slots(&self, task_id: RuntimeTaskIdentifier) -> Option<&[Arc<RuntimeValue>]> {
        self.tasks.get(&task_id).map(|t| t.slots.as_slice())
    }

    /// 특정 태스크의 `output_slots` 값을 읽는다.
    pub fn read_output_slots(&self, task_id: RuntimeTaskIdentifier) -> Option<&[Arc<RuntimeValue>]> {
        self.tasks.get(&task_id).map(|t| t.output_slots.as_slice())
    }

    /// 누적된 로그 이벤트를 모두 꺼낸다.
    pub fn drain_logs(&self) -> Vec<RuntimeTaskEvent> {
        self._log_receiver.try_iter().collect()
    }

    /// 완료(Finished/Trapped)된 태스크와 상태 기록을 메모리에서 회수한다.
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

    // -----------------------------------------------------------------------
    // 내부 헬퍼
    // -----------------------------------------------------------------------

    /// function_identifier에 해당하는 함수를 찾아 (메타데이터, 명령 슬라이스) 를 반환한다.
    fn find_function(
        &self,
        id: FunctionIdentifier,
    ) -> Option<(&ConcreteFunctionMetadata, Arc<[ConcreteInstruction]>)> {
        self.functions
            .iter()
            .find(|(metadata, _)| metadata.function_identifier == id)
            .map(|(metadata, instrs)| (metadata, instrs.clone()))
    }

    /// 새 태스크 식별자를 발급한다.
    fn alloc_task_id(&mut self) -> RuntimeTaskIdentifier {
        let id = self.next_task_id;
        self.next_task_id += 1;
        id
    }

    fn find_waiting_parent(&self, child_id: RuntimeTaskIdentifier) -> Option<RuntimeTaskIdentifier> {
        self.states.iter().find_map(|(id, state)| {
            if let TaskState::WaitingForReturn { callee_id, .. } = state {
                if *callee_id == child_id {
                    return Some(*id);
                }
            }
            None
        })
    }

    /// 완료된 `child_id` 태스크를 기다리는 부모 태스크를 찾아 반환값을 주입하고
    /// Ready 상태로 전이한다.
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

        let destination_slots =
            if let Some(TaskState::WaitingForReturn { destination_slots, .. }) =
                self.states.get(&parent_id)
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
                self.states.insert(parent_id, TaskState::Trapped(trap.clone()));
                self.fail_parent_if_waiting(parent_id, trap, traps);
                return;
            }
        }

        self.states.insert(parent_id, TaskState::Ready);
        ready_queue.push_back(parent_id);
    }

    /// 자식 태스크가 Trap으로 종료되었을 때, 이를 기다리는 모든 조상 태스크를 연쇄적으로 Trapped 전이한다.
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
            self.states.insert(parent_id, TaskState::Trapped(parent_trap.clone()));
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
                matches!(state, TaskState::Ready | TaskState::WaitingForReturn { .. }).then_some(*id)
            })
            .collect();

        for id in active_ids {
            let ip = self.tasks.get(&id).map(|t| t.instruction_pointer).unwrap_or(0);
            let trap = RuntimeTaskTrap {
                trapped_position: ip,
                reason: reason.clone(),
            };
            traps.push((id, trap.clone()));
            self.states.insert(id, TaskState::Trapped(trap));
        }
    }

    /// 활성 태스크 슬롯 및 힙 값(`String`, `PersistentVector`, `global_memory`)의 바이트 단위 RAM 사용 근사치를 반환한다.
    fn estimate_ram_usage(&self) -> u64 {
        const BYTES_PER_SLOT: u64 = 64;
        let task_bytes: u64 = self
            .tasks
            .values()
            .map(|t| {
                let slot_overhead = (t.slots.len() + t.input_slots.len() + t.output_slots.len()) as u64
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
