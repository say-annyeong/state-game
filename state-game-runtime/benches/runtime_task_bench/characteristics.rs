use std::{
    hint::black_box,
    sync::{Arc, Barrier},
    thread,
    time::{Duration, Instant},
};

use criterion::{BatchSize, BenchmarkId, Criterion, Throughput};
use crossbeam_channel::{bounded, unbounded};
use dashmap::DashMap;

use state_game_core::{Identifier, Namespace};
use state_game_runtime::virtual_machine::{
    event::{RuntimeTaskYield, TrapReason},
    instruction::{ConcreteInstruction, Functions, Instruction, Literal, SpecialFunctions},
    runtime_task::RuntimeTask,
    types::{PrimitiveType, RuntimeValue},
};

use super::helpers::{
    BATCH_LEN, BenchInstruction, assert_runs_finished, build_counter_loop_instructions,
    make_disconnected_sender, make_global_memory, make_int_vector, make_namespaces, make_task,
    make_task_with_env, repeat_instruction, set_slot, verify_instructions,
};

fn bench_task_lifecycle(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("characteristics/task_lifecycle");

    let empty_instructions: Arc<[ConcreteInstruction]> = Arc::from([]);
    let global_memory = Arc::new(DashMap::new());
    let namespaces = make_namespaces(&[]);
    let sender = make_disconnected_sender();

    for slots_size in [4usize, 32, 256, 1024] {
        group.bench_with_input(
            BenchmarkId::new("new_slots", slots_size),
            &slots_size,
            |benchmark, &size| {
                benchmark.iter(|| {
                    let task = RuntimeTask::new(
                        sender.clone(),
                        1,
                        empty_instructions.clone(),
                        global_memory.clone(),
                        namespaces.clone(),
                        size,
                    );
                    black_box(task);
                });
            },
        );
    }

    group.bench_function("with_instruction_pointer", |benchmark| {
        benchmark.iter(|| {
            let task = RuntimeTask::with_instruction_pointer(
                sender.clone(),
                1,
                empty_instructions.clone(),
                16,
                global_memory.clone(),
                namespaces.clone(),
                32,
            );
            black_box(task);
        });
    });

    let parent = make_task(vec![], 4);
    for input_count in [0usize, 4, 16, 64] {
        let inputs: Vec<Arc<RuntimeValue>> = (0..input_count)
            .map(|i| Arc::new(RuntimeValue::Integer(i as i64)))
            .collect();
        let slots_size = input_count.max(1);
        group.bench_with_input(
            BenchmarkId::new("call_function_inputs", input_count),
            &input_count,
            |benchmark, _| {
                benchmark.iter(|| {
                    let child = parent.call_function(
                        2,
                        0,
                        empty_instructions.clone(),
                        inputs.clone(),
                        slots_size,
                    );
                    black_box(child);
                });
            },
        );
    }

    for output_count in [1usize, 4, 16] {
        let mut task = make_task(vec![], output_count);
        let values: Vec<(u64, Arc<RuntimeValue>)> = (0..output_count)
            .map(|i| (i as u64, Arc::new(RuntimeValue::Integer(i as i64))))
            .collect();
        group.bench_with_input(
            BenchmarkId::new("resume_call_outputs", output_count),
            &output_count,
            |benchmark, _| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let res = task.resume_call(values.iter().cloned());
                    let _ = black_box(res);
                });
            },
        );
    }

    {
        let mut empty_task = make_task(vec![], 1);
        assert_runs_finished(&mut empty_task);
        group.bench_function("empty_stream_run", |benchmark| {
            benchmark.iter(|| {
                empty_task.instruction_pointer = 0;
                let _ = black_box(empty_task.run_until_yield());
            });
        });
    }

    group.finish();
}

fn bench_slot_management(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("characteristics/slot_management");

    for slots_size in [8usize, 64, 512, 4096] {
        let mut task = make_task(
            repeat_instruction(
                Instruction::Call {
                    function_name: Functions::AddInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    outputs: vec![(slots_size - 1) as u64],
                },
                BATCH_LEN,
            ),
            slots_size,
        );
        set_slot(&mut task, 0, RuntimeValue::Integer(10));
        set_slot(&mut task, 1, RuntimeValue::Integer(20));
        assert_runs_finished(&mut task);

        group.bench_with_input(
            BenchmarkId::new("slot_table_size", slots_size),
            &slots_size,
            |benchmark, _| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            },
        );
    }

    // Shallow Arc / PersistentVector passing across DefinedCall
    let shallow_cases: [(&str, RuntimeValue); 3] = [
        ("integer", RuntimeValue::Integer(42)),
        (
            "string_4k",
            RuntimeValue::String(Arc::from("x".repeat(4096))),
        ),
        ("vector_10k", make_int_vector(10_000)),
    ];

    for (name, value) in shallow_cases {
        let mut task = make_task(
            vec![Instruction::DefinedCall {
                function_identifier: 2,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            }],
            2,
        );
        set_slot(&mut task, 0, value);
        group.bench_function(
            BenchmarkId::new("shallow_clone_defined_call", name),
            |benchmark| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            },
        );
    }

    // StateChange slot_name formatting ("slot_0" vs "slot_1024")
    for target_slot in [0u64, 1024] {
        let mut task = make_task(
            repeat_instruction(
                Instruction::Bind {
                    slot: target_slot,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(1),
                },
                BATCH_LEN,
            ),
            (target_slot as usize) + 1,
        );
        assert_runs_finished(&mut task);
        group.bench_with_input(
            BenchmarkId::new("write_slot_index", target_slot),
            &target_slot,
            |benchmark, _| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            },
        );
    }

    group.finish();
}

fn bench_execution_budget(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("characteristics/execution_budget");

    let loop_iters = 200; // 1 + 200*3 + 1 = 602 instructions per run
    let instructions = build_counter_loop_instructions(loop_iters);

    let mut task = make_task(instructions, 5);
    set_slot(&mut task, 1, RuntimeValue::Integer(1));
    set_slot(&mut task, 2, RuntimeValue::Integer(loop_iters));
    assert_runs_finished(&mut task);

    group.bench_function("no_budget", |benchmark| {
        benchmark.iter(|| {
            task.instruction_pointer = 0;
            let _ = black_box(task.run_until_yield_with_budget(None, None));
        });
    });

    group.bench_function("step_budget_only", |benchmark| {
        benchmark.iter(|| {
            task.instruction_pointer = 0;
            let _ = black_box(task.run_until_yield_with_budget(Some(10_000), None));
        });
    });

    group.bench_function("deadline_budget_only", |benchmark| {
        benchmark.iter(|| {
            task.instruction_pointer = 0;
            let deadline = Instant::now() + Duration::from_secs(60);
            let _ = black_box(task.run_until_yield_with_budget(None, Some(deadline)));
        });
    });

    group.bench_function("both_budgets", |benchmark| {
        benchmark.iter(|| {
            task.instruction_pointer = 0;
            let deadline = Instant::now() + Duration::from_secs(60);
            let _ = black_box(task.run_until_yield_with_budget(Some(10_000), Some(deadline)));
        });
    });

    for limit in [10u64, 100, 1000] {
        let mut inf_task = make_task(vec![Instruction::Jump { target_position: 0 }], 1);
        let check = inf_task.run_until_yield_with_budget(Some(limit), None);
        assert!(matches!(
            check,
            Err(t) if matches!(t.reason, TrapReason::InstructionBudgetExceeded { .. })
        ));

        group.bench_with_input(
            BenchmarkId::new("trap_instruction_budget_exceeded", limit),
            &limit,
            |benchmark, &step_limit| {
                benchmark.iter(|| {
                    inf_task.instruction_pointer = 0;
                    let _ = black_box(inf_task.run_until_yield_with_budget(Some(step_limit), None));
                });
            },
        );
    }

    {
        let mut inf_task = make_task(vec![Instruction::Jump { target_position: 0 }], 1);
        let expired = Instant::now() - Duration::from_secs(1);
        let check = inf_task.run_until_yield_with_budget(None, Some(expired));
        assert!(matches!(
            check,
            Err(t) if matches!(t.reason, TrapReason::TimeBudgetExceeded)
        ));

        group.bench_function("trap_time_budget_exceeded", |benchmark| {
            benchmark.iter(|| {
                inf_task.instruction_pointer = 0;
                let _ = black_box(inf_task.run_until_yield_with_budget(None, Some(expired)));
            });
        });
    }

    group.finish();
}

fn bench_control_flow_scaling(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("characteristics/control_flow_scaling");

    for iterations in [100i64, 1_000, 10_000] {
        let steps = (iterations as u64) * 3 + 2;
        group.throughput(Throughput::Elements(steps));
        let mut task = make_task(build_counter_loop_instructions(iterations), 5);
        set_slot(&mut task, 1, RuntimeValue::Integer(1));
        set_slot(&mut task, 2, RuntimeValue::Integer(iterations));
        assert_runs_finished(&mut task);

        group.bench_with_input(
            BenchmarkId::new("counter_loop_iterations", iterations),
            &iterations,
            |benchmark, _| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            },
        );
    }

    for count in [100usize, 1_000] {
        group.throughput(Throughput::Elements(count as u64));
        let mut task = make_task(
            repeat_instruction(
                Instruction::Call {
                    function_name: Functions::AddInteger,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    outputs: vec![0],
                },
                count,
            ),
            2,
        );
        set_slot(&mut task, 0, RuntimeValue::Integer(0));
        set_slot(&mut task, 1, RuntimeValue::Integer(1));
        assert_runs_finished(&mut task);

        group.bench_with_input(
            BenchmarkId::new("straight_line_add", count),
            &count,
            |benchmark, _| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    set_slot(&mut task, 0, RuntimeValue::Integer(0));
                    let _ = black_box(task.run_until_yield());
                });
            },
        );
    }

    // Alternating branch vs constant branch across 64 ConditionalJumps
    group.throughput(Throughput::Elements(BATCH_LEN as u64));
    {
        let mut instructions = Vec::with_capacity(BATCH_LEN * 2);
        for i in 0..BATCH_LEN {
            let base = i * 2;
            instructions.push(Instruction::Call {
                function_name: Functions::Not,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![0],
            });
            instructions.push(Instruction::ConditionalJump {
                condition: 0,
                true_target_position: base + 2,
                false_target_position: base + 2,
            });
        }
        let mut task = make_task(instructions, 1);
        set_slot(&mut task, 0, RuntimeValue::Boolean(false));
        assert_runs_finished(&mut task);

        group.bench_function("conditional_jump_alternating", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    group.finish();
}

fn bench_call_return_roundtrip(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("characteristics/call_return_roundtrip");

    for arity in [0usize, 1, 4, 16, 64] {
        let input_slots: Vec<u64> = (0..arity).map(|i| i as u64).collect();
        let output_slots: Vec<u64> = (arity..arity * 2).map(|i| i as u64).collect();

        let parent_instructions: Arc<[ConcreteInstruction]> =
            Arc::from(verify_instructions(vec![Instruction::DefinedCall {
                function_identifier: 2,
                generic_arguments: Box::new([]),
                inputs: input_slots.clone(),
                outputs: output_slots.clone(),
            }]));
        let child_instructions: Arc<[ConcreteInstruction]> =
            Arc::from(verify_instructions(vec![Instruction::ReturnDefinedCall {
                function_identifier: 2,
                outputs: input_slots.clone(),
            }]));

        let parent_slots_size = (arity * 2).max(1);
        let child_slots_size = arity.max(1);
        let global_memory = Arc::new(DashMap::new());
        let namespaces = make_namespaces(&[]);
        let sender = make_disconnected_sender();

        let mut parent_template = RuntimeTask::new(
            sender.clone(),
            1,
            parent_instructions.clone(),
            global_memory.clone(),
            namespaces.clone(),
            parent_slots_size,
        );
        for i in 0..arity {
            set_slot(
                &mut parent_template,
                i as u64,
                RuntimeValue::Integer(i as i64),
            );
        }

        group.bench_with_input(
            BenchmarkId::new("defined_call_roundtrip_arity", arity),
            &arity,
            |benchmark, _| {
                benchmark.iter(|| {
                    parent_template.instruction_pointer = 0;
                    let yield_call = parent_template.run_until_yield().unwrap();
                    let (inputs, dest) = match yield_call {
                        RuntimeTaskYield::Call {
                            inputs,
                            destination_slots,
                            ..
                        } => (inputs, destination_slots),
                        other => panic!("unexpected yield: {other:?}"),
                    };

                    let mut child = parent_template.call_function(
                        2,
                        0,
                        child_instructions.clone(),
                        inputs,
                        child_slots_size,
                    );
                    let yield_ret = child.run_until_yield().unwrap();
                    let outputs = match yield_ret {
                        RuntimeTaskYield::Return { outputs, .. } => outputs,
                        other => panic!("unexpected child yield: {other:?}"),
                    };

                    parent_template
                        .resume_call(dest.into_iter().zip(outputs))
                        .unwrap();
                    let final_outcome = parent_template.run_until_yield().unwrap();
                    black_box(final_outcome);
                });
            },
        );
    }

    // Nested call chain depth 1, 8, 32
    for depth in [1usize, 8, 32] {
        let caller_instructions: Arc<[ConcreteInstruction]> =
            Arc::from(verify_instructions(vec![Instruction::DefinedCall {
                function_identifier: 2,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            }]));
        let leaf_instructions: Arc<[ConcreteInstruction]> =
            Arc::from(verify_instructions(vec![Instruction::ReturnDefinedCall {
                function_identifier: 2,
                outputs: vec![0],
            }]));

        let mut root_task = make_task(
            vec![Instruction::DefinedCall {
                function_identifier: 2,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            }],
            2,
        );
        set_slot(&mut root_task, 0, RuntimeValue::Integer(99));

        group.bench_with_input(
            BenchmarkId::new("nested_call_depth", depth),
            &depth,
            |benchmark, &d| {
                benchmark.iter(|| {
                    root_task.instruction_pointer = 0;
                    let mut stack: Vec<(RuntimeTask, Vec<u64>)> = Vec::with_capacity(d);

                    // Wind up stack
                    match root_task.run_until_yield().unwrap() {
                        RuntimeTaskYield::Call {
                            inputs,
                            destination_slots,
                            ..
                        } => {
                            let child = root_task.call_function(
                                2,
                                0,
                                if d == 1 {
                                    leaf_instructions.clone()
                                } else {
                                    caller_instructions.clone()
                                },
                                inputs,
                                2,
                            );
                            stack.push((child, destination_slots));
                        }
                        _ => unreachable!(),
                    }

                    for level in 1..d {
                        let is_leaf = level + 1 == d;
                        let next_instrs = if is_leaf {
                            leaf_instructions.clone()
                        } else {
                            caller_instructions.clone()
                        };
                        let child = {
                            let (top, _) = stack.last_mut().unwrap();
                            match top.run_until_yield().unwrap() {
                                RuntimeTaskYield::Call {
                                    inputs,
                                    destination_slots,
                                    ..
                                } => {
                                    let child = top.call_function(2, 0, next_instrs, inputs, 2);
                                    (child, destination_slots)
                                }
                                _ => unreachable!(),
                            }
                        };
                        stack.push(child);
                    }

                    // Leaf return & unwind
                    let (mut leaf, mut dest_slots) = stack.pop().unwrap();
                    let mut ret_outputs = match leaf.run_until_yield().unwrap() {
                        RuntimeTaskYield::Return { outputs, .. } => outputs,
                        _ => unreachable!(),
                    };

                    while let Some((mut frame, parent_dest)) = stack.pop() {
                        frame
                            .resume_call(dest_slots.into_iter().zip(ret_outputs))
                            .unwrap();
                        let _ = frame.run_until_yield().unwrap();
                        ret_outputs = frame.slots[1..2].to_vec();
                        dest_slots = parent_dest;
                    }

                    root_task
                        .resume_call(dest_slots.into_iter().zip(ret_outputs))
                        .unwrap();
                    let finished = root_task.run_until_yield().unwrap();
                    black_box(finished);
                });
            },
        );
    }

    group.finish();
}

fn bench_global_memory_and_namespaces(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("characteristics/global_memory_and_namespaces");

    // Global memory DashMap size scaling
    for map_size in [10usize, 1_000, 10_000] {
        let map = Arc::new(DashMap::with_capacity(map_size));
        for i in 0..map_size {
            map.insert(
                (
                    Namespace(Arc::from("game")),
                    Identifier(Arc::from(format!("key_{i}"))),
                ),
                RuntimeValue::Integer(i as i64),
            );
        }

        let target_key = format!("key_{}", map_size / 2);

        // Read scaling
        {
            let mut task = make_task_with_env(
                repeat_instruction(
                    Instruction::SpecialCall {
                        function_name: SpecialFunctions::ReadGlobalMemory,
                        generic_arguments: Box::new([]),
                        inputs: vec![0, 1],
                        outputs: vec![2],
                    },
                    BATCH_LEN,
                ),
                3,
                map.clone(),
                make_namespaces(&["game"]),
                make_disconnected_sender(),
            );
            set_slot(&mut task, 0, RuntimeValue::String(Arc::from("game")));
            set_slot(
                &mut task,
                1,
                RuntimeValue::String(Arc::from(target_key.as_str())),
            );
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("read_map_size", map_size),
                &map_size,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }

        // Write scaling
        {
            let mut task = make_task_with_env(
                repeat_instruction(
                    Instruction::SpecialCall {
                        function_name: SpecialFunctions::WriteGlobalMemory,
                        generic_arguments: Box::new([]),
                        inputs: vec![0, 1, 2],
                        outputs: vec![3],
                    },
                    BATCH_LEN,
                ),
                4,
                map,
                make_namespaces(&["game"]),
                make_disconnected_sender(),
            );
            set_slot(&mut task, 0, RuntimeValue::String(Arc::from("game")));
            set_slot(
                &mut task,
                1,
                RuntimeValue::String(Arc::from(target_key.as_str())),
            );
            set_slot(&mut task, 2, RuntimeValue::Integer(42));
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("write_map_size", map_size),
                &map_size,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }
    }

    // modification_namespace_list linear scan scaling (hit at tail vs miss)
    for ns_count in [1usize, 16, 128] {
        let names: Vec<String> = (0..ns_count).map(|i| format!("ns_{i}")).collect();
        let namespaces: Arc<[Namespace]> = names
            .iter()
            .map(|n| Namespace(Arc::from(n.as_str())))
            .collect();
        let last_ns = names.last().unwrap().clone();

        // Hit at last element
        {
            let map = make_global_memory(&[(last_ns.as_str(), "k", RuntimeValue::Integer(1))]);
            let mut task = make_task_with_env(
                repeat_instruction(
                    Instruction::SpecialCall {
                        function_name: SpecialFunctions::WriteGlobalMemory,
                        generic_arguments: Box::new([]),
                        inputs: vec![0, 1, 2],
                        outputs: vec![3],
                    },
                    BATCH_LEN,
                ),
                4,
                map,
                namespaces.clone(),
                make_disconnected_sender(),
            );
            set_slot(
                &mut task,
                0,
                RuntimeValue::String(Arc::from(last_ns.as_str())),
            );
            set_slot(&mut task, 1, RuntimeValue::String(Arc::from("k")));
            set_slot(&mut task, 2, RuntimeValue::Integer(1));
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("namespace_scan_hit_last", ns_count),
                &ns_count,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }

        // Miss (permission denied)
        {
            let mut task = make_task_with_env(
                repeat_instruction(
                    Instruction::SpecialCall {
                        function_name: SpecialFunctions::WriteGlobalMemory,
                        generic_arguments: Box::new([]),
                        inputs: vec![0, 1, 2],
                        outputs: vec![3],
                    },
                    BATCH_LEN,
                ),
                4,
                Arc::new(DashMap::new()),
                namespaces.clone(),
                make_disconnected_sender(),
            );
            set_slot(&mut task, 0, RuntimeValue::String(Arc::from("denied")));
            set_slot(&mut task, 1, RuntimeValue::String(Arc::from("k")));
            set_slot(&mut task, 2, RuntimeValue::Integer(1));
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("namespace_scan_miss", ns_count),
                &ns_count,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }

        // GetModificationNamespaceList vector construction
        {
            let mut task = make_task_with_env(
                repeat_instruction(
                    Instruction::SpecialCall {
                        function_name: SpecialFunctions::GetModificationNamespaceList,
                        generic_arguments: Box::new([]),
                        inputs: vec![],
                        outputs: vec![0],
                    },
                    BATCH_LEN,
                ),
                1,
                Arc::new(DashMap::new()),
                namespaces,
                make_disconnected_sender(),
            );
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("get_namespace_list", ns_count),
                &ns_count,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }
    }

    // Concurrent multi-thread RuntimeTask access to shared global_memory
    for thread_count in [1usize, 2, 4] {
        // Disjoint keys
        group.bench_with_input(
            BenchmarkId::new("concurrent_disjoint_threads", thread_count),
            &thread_count,
            |benchmark, &threads| {
                let map = Arc::new(DashMap::new());
                let namespaces = make_namespaces(&["game"]);
                for tid in 0..threads {
                    map.insert(
                        (
                            Namespace(Arc::from("game")),
                            Identifier(Arc::from(format!("key_{tid}"))),
                        ),
                        RuntimeValue::Integer(0),
                    );
                }

                benchmark.iter(|| {
                    let barrier = Arc::new(Barrier::new(threads));
                    thread::scope(|scope| {
                        for tid in 0..threads {
                            let map = map.clone();
                            let namespaces = namespaces.clone();
                            let barrier = barrier.clone();
                            scope.spawn(move || {
                                let mut instructions = Vec::with_capacity(BATCH_LEN * 2);
                                for _ in 0..BATCH_LEN {
                                    instructions.push(Instruction::SpecialCall {
                                        function_name: SpecialFunctions::WriteGlobalMemory,
                                        generic_arguments: Box::new([]),
                                        inputs: vec![0, 1, 2],
                                        outputs: vec![3],
                                    });
                                    instructions.push(Instruction::SpecialCall {
                                        function_name: SpecialFunctions::ReadGlobalMemory,
                                        generic_arguments: Box::new([]),
                                        inputs: vec![0, 1],
                                        outputs: vec![4],
                                    });
                                }
                                let mut task = make_task_with_env(
                                    instructions,
                                    5,
                                    map,
                                    namespaces,
                                    make_disconnected_sender(),
                                );
                                set_slot(&mut task, 0, RuntimeValue::String(Arc::from("game")));
                                set_slot(
                                    &mut task,
                                    1,
                                    RuntimeValue::String(Arc::from(format!("key_{tid}"))),
                                );
                                set_slot(&mut task, 2, RuntimeValue::Integer(tid as i64));
                                barrier.wait();
                                let _ = black_box(task.run_until_yield());
                            });
                        }
                    });
                });
            },
        );

        // Contended single hot key (tests DashMap try_get / try_entry non-blocking locking)
        group.bench_with_input(
            BenchmarkId::new("concurrent_hot_key_threads", thread_count),
            &thread_count,
            |benchmark, &threads| {
                let map = make_global_memory(&[("game", "hot", RuntimeValue::Integer(0))]);
                let namespaces = make_namespaces(&["game"]);

                benchmark.iter(|| {
                    let barrier = Arc::new(Barrier::new(threads));
                    thread::scope(|scope| {
                        for tid in 0..threads {
                            let map = map.clone();
                            let namespaces = namespaces.clone();
                            let barrier = barrier.clone();
                            scope.spawn(move || {
                                let mut instructions = Vec::with_capacity(BATCH_LEN * 2);
                                for _ in 0..BATCH_LEN {
                                    instructions.push(Instruction::SpecialCall {
                                        function_name: SpecialFunctions::WriteGlobalMemory,
                                        generic_arguments: Box::new([]),
                                        inputs: vec![0, 1, 2],
                                        outputs: vec![3],
                                    });
                                    instructions.push(Instruction::SpecialCall {
                                        function_name: SpecialFunctions::ReadGlobalMemory,
                                        generic_arguments: Box::new([]),
                                        inputs: vec![0, 1],
                                        outputs: vec![4],
                                    });
                                }
                                let mut task = make_task_with_env(
                                    instructions,
                                    5,
                                    map,
                                    namespaces,
                                    make_disconnected_sender(),
                                );
                                set_slot(&mut task, 0, RuntimeValue::String(Arc::from("game")));
                                set_slot(&mut task, 1, RuntimeValue::String(Arc::from("hot")));
                                set_slot(&mut task, 2, RuntimeValue::Integer(tid as i64));
                                barrier.wait();
                                let _ = black_box(task.run_until_yield());
                            });
                        }
                    });
                });
            },
        );
    }

    group.finish();
}

fn bench_data_scaling(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("characteristics/data_scaling");

    for len in [16usize, 256, 4096] {
        let ascii_str = "a".repeat(len);
        let utf8_str = "가".repeat(len);

        // StringLength ASCII
        {
            let mut task = make_task(
                repeat_instruction(
                    Instruction::Call {
                        function_name: Functions::StringLength,
                        generic_arguments: Box::new([]),
                        inputs: vec![0],
                        outputs: vec![1],
                    },
                    BATCH_LEN,
                ),
                2,
            );
            set_slot(
                &mut task,
                0,
                RuntimeValue::String(Arc::from(ascii_str.as_str())),
            );
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("string_length_ascii", len),
                &len,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }

        // StringLength UTF-8
        {
            let mut task = make_task(
                repeat_instruction(
                    Instruction::Call {
                        function_name: Functions::StringLength,
                        generic_arguments: Box::new([]),
                        inputs: vec![0],
                        outputs: vec![1],
                    },
                    BATCH_LEN,
                ),
                2,
            );
            set_slot(
                &mut task,
                0,
                RuntimeValue::String(Arc::from(utf8_str.as_str())),
            );
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("string_length_utf8", len),
                &len,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }

        // StringGetCharacter at midpoint (allocates Vec<char>)
        {
            let mut task = make_task(
                repeat_instruction(
                    Instruction::Call {
                        function_name: Functions::StringGetCharacter,
                        generic_arguments: Box::new([]),
                        inputs: vec![0, 1],
                        outputs: vec![2],
                    },
                    BATCH_LEN,
                ),
                3,
            );
            set_slot(
                &mut task,
                0,
                RuntimeValue::String(Arc::from(ascii_str.as_str())),
            );
            set_slot(&mut task, 1, RuntimeValue::Integer((len / 2) as i64));
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("string_get_char", len),
                &len,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }

        // StringCombine
        {
            let mut task = make_task(
                repeat_instruction(
                    Instruction::Call {
                        function_name: Functions::StringCombine,
                        generic_arguments: Box::new([]),
                        inputs: vec![0, 1],
                        outputs: vec![2],
                    },
                    BATCH_LEN,
                ),
                3,
            );
            set_slot(
                &mut task,
                0,
                RuntimeValue::String(Arc::from(ascii_str.as_str())),
            );
            set_slot(
                &mut task,
                1,
                RuntimeValue::String(Arc::from(ascii_str.as_str())),
            );
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("string_combine", len),
                &len,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }
    }

    // PersistentVector scaling inside VM
    for size in [10usize, 100, 1_000, 10_000] {
        let vec_val = make_int_vector(size);

        // VectorGet at middle
        {
            let mut task = make_task(
                repeat_instruction(
                    Instruction::Call {
                        function_name: Functions::VectorGet,
                        generic_arguments: Box::new([]),
                        inputs: vec![0, 1],
                        outputs: vec![2],
                    },
                    BATCH_LEN,
                ),
                3,
            );
            set_slot(&mut task, 0, vec_val.clone());
            set_slot(&mut task, 1, RuntimeValue::Integer((size / 2) as i64));
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("vector_get_size", size),
                &size,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }

        // VectorPush
        {
            let mut task = make_task(
                repeat_instruction(
                    Instruction::Call {
                        function_name: Functions::VectorPush,
                        generic_arguments: Box::new([]),
                        inputs: vec![0, 1],
                        outputs: vec![2],
                    },
                    BATCH_LEN,
                ),
                3,
            );
            set_slot(&mut task, 0, vec_val.clone());
            set_slot(&mut task, 1, RuntimeValue::Integer(999));
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("vector_push_size", size),
                &size,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }

        // VectorPop
        {
            let mut task = make_task(
                repeat_instruction(
                    Instruction::Call {
                        function_name: Functions::VectorPop,
                        generic_arguments: Box::new([]),
                        inputs: vec![0],
                        outputs: vec![1, 2],
                    },
                    BATCH_LEN,
                ),
                3,
            );
            set_slot(&mut task, 0, vec_val);
            assert_runs_finished(&mut task);

            group.bench_with_input(
                BenchmarkId::new("vector_pop_size", size),
                &size,
                |benchmark, _| {
                    benchmark.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }
    }

    // Vector build loop (VectorNew + N VectorPush inside VM)
    for n in [10i64, 100, 1_000] {
        // slot 0: vec, slot 1: counter, slot 2: step (1), slot 3: limit (n), slot 4: cond
        let instructions = vec![
            Instruction::Call {
                function_name: Functions::VectorNew,
                generic_arguments: Box::new([]),
                inputs: vec![],
                outputs: vec![0],
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Call {
                function_name: Functions::VectorPush,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![0],
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1, 2],
                outputs: vec![1],
            },
            Instruction::Call {
                function_name: Functions::LessThanInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1, 3],
                outputs: vec![4],
            },
            Instruction::ConditionalJump {
                condition: 4,
                true_target_position: 2,
                false_target_position: 6,
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(n),
            },
        ];
        let mut task = make_task(instructions, 5);
        set_slot(&mut task, 2, RuntimeValue::Integer(1));
        set_slot(&mut task, 3, RuntimeValue::Integer(n));
        assert_runs_finished(&mut task);

        group.bench_with_input(
            BenchmarkId::new("vector_build_loop", n),
            &n,
            |benchmark, _| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            },
        );
    }

    group.finish();
}

fn bench_logging_channel(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("characteristics/logging_channel");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    let bind_instr = Instruction::Bind {
        slot: 0,
        type_name: PrimitiveType::Integer,
        value: Literal::Integer(1),
    };
    let instructions = repeat_instruction(bind_instr, BATCH_LEN);

    // 1. Disconnected receiver
    {
        let mut task = make_task(instructions.clone(), 1);
        assert_runs_finished(&mut task);
        group.bench_function("disconnected_receiver", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    // 2. Bounded(4096) with active draining
    {
        let (sender, receiver) = bounded(4096);
        let mut task = make_task_with_env(
            instructions.clone(),
            1,
            Arc::new(DashMap::new()),
            make_namespaces(&[]),
            sender,
        );
        assert_runs_finished(&mut task);
        for _ in receiver.try_iter() {}

        group.bench_function("bounded_4096_drained", |benchmark| {
            benchmark.iter_batched(
                || {
                    for _ in receiver.try_iter() {}
                },
                |()| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                },
                BatchSize::SmallInput,
            );
        });
    }

    // 3. Bounded(4096) saturated/full (receiver alive, not drained)
    {
        let (sender, _receiver) = bounded(4096);
        let mut task = make_task_with_env(
            instructions.clone(),
            1,
            Arc::new(DashMap::new()),
            make_namespaces(&[]),
            sender,
        );
        // Saturate channel before measuring
        for _ in 0..80 {
            task.instruction_pointer = 0;
            let _ = task.run_until_yield();
        }
        group.bench_function("bounded_4096_full", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    // 4. Unbounded channel drained
    {
        let (sender, receiver) = unbounded();
        let mut task = make_task_with_env(
            instructions,
            1,
            Arc::new(DashMap::new()),
            make_namespaces(&[]),
            sender,
        );
        assert_runs_finished(&mut task);
        for _ in receiver.try_iter() {}

        group.bench_function("unbounded_drained", |benchmark| {
            benchmark.iter_batched(
                || {
                    for _ in receiver.try_iter() {}
                },
                |()| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                },
                BatchSize::SmallInput,
            );
        });
    }

    group.finish();
}

type TrapCase<'a> = (
    &'a str,
    Vec<BenchInstruction>,
    Vec<(u64, RuntimeValue)>,
    usize,
);

fn bench_trap_paths(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("characteristics/trap_paths");

    let trap_cases: Vec<TrapCase<'_>> = vec![
        (
            "division_by_zero",
            vec![Instruction::Call {
                function_name: Functions::DivInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            }],
            vec![
                (0, RuntimeValue::Integer(10)),
                (1, RuntimeValue::Integer(0)),
            ],
            3,
        ),
        (
            "vector_index_out_of_bounds",
            vec![Instruction::Call {
                function_name: Functions::VectorGet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            }],
            vec![(0, make_int_vector(2)), (1, RuntimeValue::Integer(99))],
            3,
        ),
        (
            "string_index_out_of_bounds",
            vec![Instruction::Call {
                function_name: Functions::StringGetCharacter,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            }],
            vec![
                (0, RuntimeValue::String(Arc::from("hi"))),
                (1, RuntimeValue::Integer(99)),
            ],
            3,
        ),
        (
            "unwrap_none",
            vec![Instruction::Call {
                function_name: Functions::UnwrapSome,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            }],
            vec![(0, RuntimeValue::Option(None))],
            2,
        ),
        (
            "unwrap_err_on_ok",
            vec![Instruction::Call {
                function_name: Functions::UnwrapOk,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            }],
            vec![(
                0,
                RuntimeValue::Result(Err(Arc::new(RuntimeValue::String(Arc::from("err"))))),
            )],
            2,
        ),
        (
            "unwrap_ok_on_err",
            vec![Instruction::Call {
                function_name: Functions::UnwrapErr,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            }],
            vec![(
                0,
                RuntimeValue::Result(Ok(Arc::new(RuntimeValue::Integer(1)))),
            )],
            2,
        ),
        (
            "uninitialized_slot",
            vec![Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            }],
            vec![(0, RuntimeValue::Integer(1))],
            3,
        ),
        (
            "verifier_bug_unbound_slot",
            vec![Instruction::Call {
                function_name: Functions::Not,
                generic_arguments: Box::new([]),
                inputs: vec![99],
                outputs: vec![0],
            }],
            vec![],
            1,
        ),
        (
            "verifier_bug_type_mismatch",
            vec![Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Boolean(true),
            }],
            vec![],
            1,
        ),
    ];

    for (name, instructions, init_slots, slots_size) in trap_cases {
        let mut task = make_task(instructions, slots_size);
        for (slot, val) in init_slots {
            set_slot(&mut task, slot, val);
        }
        assert!(task.run_until_yield().is_err(), "expected trap for {name}");

        group.bench_function(name, |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    group.finish();
}

pub fn bench_all_characteristics(criterion: &mut Criterion) {
    bench_task_lifecycle(criterion);
    bench_slot_management(criterion);
    bench_execution_budget(criterion);
    bench_control_flow_scaling(criterion);
    bench_call_return_roundtrip(criterion);
    bench_global_memory_and_namespaces(criterion);
    bench_data_scaling(criterion);
    bench_logging_channel(criterion);
    bench_trap_paths(criterion);
}
