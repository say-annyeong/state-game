use std::sync::Arc;

use crossbeam_channel::{Sender, bounded};
use dashmap::DashMap;

use state_game_core::{Identifier, Namespace};
use state_game_runtime::virtual_machine::{
    event::{RuntimeTaskEvent, RuntimeTaskYield},
    instruction::{ConcreteInstruction, Functions, Instruction, Literal, Slot},
    runtime_task::RuntimeTask,
    types::{PrimitiveType, RuntimeValue, persistent_vector::PersistentVector},
};

pub const BATCH_LEN: usize = 64;

pub fn make_disconnected_sender() -> Sender<RuntimeTaskEvent> {
    let (sender, _receiver) = bounded(1);
    sender
}

pub fn make_namespaces(names: &[&str]) -> Arc<[Namespace]> {
    names
        .iter()
        .map(|name| Namespace(Arc::from(*name)))
        .collect()
}

pub fn make_global_memory(
    entries: &[(&str, &str, RuntimeValue)],
) -> Arc<DashMap<(Namespace, Identifier), RuntimeValue>> {
    let map = DashMap::new();
    for (namespace, identifier, value) in entries {
        map.insert(
            (
                Namespace(Arc::from(*namespace)),
                Identifier(Arc::from(*identifier)),
            ),
            value.clone(),
        );
    }
    Arc::new(map)
}

pub fn make_task(instructions: Vec<ConcreteInstruction>, slots_size: usize) -> RuntimeTask {
    make_task_with_env(
        instructions,
        slots_size,
        Arc::new(DashMap::new()),
        Arc::from([]),
        make_disconnected_sender(),
    )
}

pub fn make_task_with_env(
    instructions: Vec<ConcreteInstruction>,
    slots_size: usize,
    global_memory: Arc<DashMap<(Namespace, Identifier), RuntimeValue>>,
    modification_namespace_list: Arc<[Namespace]>,
    logger_sender: Sender<RuntimeTaskEvent>,
) -> RuntimeTask {
    RuntimeTask::new(
        logger_sender,
        1,
        Arc::from(instructions),
        global_memory,
        modification_namespace_list,
        slots_size,
    )
}

pub fn repeat_instruction(
    instruction: ConcreteInstruction,
    count: usize,
) -> Vec<ConcreteInstruction> {
    std::iter::repeat_n(instruction, count).collect()
}

pub fn set_slot(task: &mut RuntimeTask, slot: Slot, value: RuntimeValue) {
    task.slots[slot as usize] = Arc::new(value);
}

pub fn make_int_persistent_vector(len: usize) -> PersistentVector<RuntimeValue> {
    let mut vec = PersistentVector::new();
    for i in 0..len {
        vec = vec.push(Arc::new(RuntimeValue::Integer(i as i64)));
    }
    vec
}

pub fn assert_runs_finished(task: &mut RuntimeTask) {
    task.instruction_pointer = 0;
    let outcome = task
        .run_until_yield()
        .expect("benchmark task trapped during sanity verification");
    assert!(
        matches!(outcome, RuntimeTaskYield::Finished),
        "expected RuntimeTaskYield::Finished, got {outcome:?}"
    );
    task.instruction_pointer = 0;
}

/// Counter loop inside VM:
/// - slot 0: counter (`0..iterations`)
/// - slot 1: step (`1`)
/// - slot 2: limit (`iterations`)
/// - slot 3: condition boolean
pub fn build_counter_loop_instructions(iterations: i64) -> Vec<ConcreteInstruction> {
    vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(0),
        },
        Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            output: 0,
        },
        Instruction::Call {
            function_name: Functions::LessThanInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 2],
            output: 3,
        },
        Instruction::ConditionalJump {
            condition: 3,
            true_target_position: 1,
            false_target_position: 4,
        },
        Instruction::Bind {
            slot: 4,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(iterations),
        },
    ]
}
