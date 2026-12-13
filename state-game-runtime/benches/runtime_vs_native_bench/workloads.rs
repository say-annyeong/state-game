use std::{collections::HashMap, hint::black_box, sync::Arc};

use criterion::{BenchmarkId, Criterion, Throughput};
use dashmap::{DashMap, try_result::TryResult};

use state_game_core::{Identifier, Namespace};
use state_game_runtime::virtual_machine::{
    event::RuntimeTaskYield,
    instruction::{ConcreteInstruction, Functions, Instruction, Literal, SpecialFunctions},
    runtime_task::RuntimeTask,
    types::{PrimitiveType, RuntimeValue, persistent_vector::PersistentVector},
};

use super::helpers::{
    BATCH_LEN, assert_runs_finished, build_counter_loop_instructions, make_disconnected_sender,
    make_global_memory, make_namespaces, make_task, make_task_with_env, set_slot,
    verify_instructions,
};

#[inline(never)]
fn native_add_four(a: i64, b: i64, c: i64, d: i64) -> i64 {
    a.wrapping_add(b).wrapping_add(c).wrapping_add(d)
}

#[inline(never)]
fn native_recursive_call(depth: usize, value: i64) -> i64 {
    if depth == 0 {
        black_box(value)
    } else {
        native_recursive_call(depth - 1, black_box(value))
    }
}

#[inline(never)]
fn native_checked_div(a: i64, b: i64) -> Result<i64, &'static str> {
    if b == 0 {
        Err("division by zero")
    } else {
        Ok(a.wrapping_div(b))
    }
}

fn bench_counter_loop_vs_native(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("vs_native/workloads/counter_loop");

    for iterations in [100_i64, 1_000, 10_000] {
        group.throughput(Throughput::Elements(iterations as u64));

        group.bench_with_input(
            BenchmarkId::new("native", iterations),
            &iterations,
            |benchmark, &n| {
                benchmark.iter(|| {
                    let limit = black_box(n);
                    let step = black_box(1_i64);
                    let mut acc = black_box(0_i64);
                    while acc < limit {
                        // Prevent LLVM from collapsing the loop into O(1) closed form.
                        acc = black_box(acc.wrapping_add(step));
                    }
                    black_box(acc);
                });
            },
        );

        let mut task = make_task(build_counter_loop_instructions(iterations), 5);
        set_slot(&mut task, 1, RuntimeValue::Integer(1));
        set_slot(&mut task, 2, RuntimeValue::Integer(iterations));
        assert_runs_finished(&mut task);

        group.bench_with_input(
            BenchmarkId::new("runtime_task", iterations),
            &iterations,
            |benchmark, _| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            },
        );

        group.bench_with_input(
            BenchmarkId::new("runtime_task_with_budget", iterations),
            &iterations,
            |benchmark, _| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let maximum_steps = (3 * iterations + 4) as u64;
                    let _ = black_box(task.run_until_yield_with_budget(Some(maximum_steps), None));
                });
            },
        );
    }

    group.finish();
}

fn bench_fibonacci_vs_native(criterion: &mut Criterion) {
    let n = 50_i64;
    let expected_fib_50 = 12_586_269_025_i64;

    let mut group = criterion.benchmark_group("vs_native/workloads/fibonacci_50");
    group.throughput(Throughput::Elements(n as u64));

    group.bench_function("native", |benchmark| {
        benchmark.iter(|| {
            let limit = black_box(n);
            let mut a = black_box(0_i64);
            let mut b = black_box(1_i64);
            let mut i = 0_i64;
            while i < limit {
                let next = black_box(a.wrapping_add(b));
                a = b;
                b = next;
                i += 1;
            }
            debug_assert_eq!(a, expected_fib_50);
            black_box(a);
        });
    });

    let instructions = vec![
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(0),
        },
        Instruction::Bind {
            slot: 1,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(1),
        },
        Instruction::Bind {
            slot: 2,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(0),
        },
        Instruction::Call {
            function_name: Functions::LessThanInteger,
            generic_arguments: Box::new([]),
            inputs: vec![2, 3],
            outputs: vec![6],
        },
        Instruction::ConditionalJump {
            condition: 6,
            true_target_position: 5,
            false_target_position: 10,
        },
        Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![5],
        },
        Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![1, 7],
            outputs: vec![0],
        },
        Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![5, 7],
            outputs: vec![1],
        },
        Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![2, 4],
            outputs: vec![2],
        },
        Instruction::Jump { target_position: 3 },
        Instruction::Bind {
            slot: 8,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(0),
        },
    ];

    let mut task = make_task(instructions, 9);
    set_slot(&mut task, 3, RuntimeValue::Integer(n));
    set_slot(&mut task, 4, RuntimeValue::Integer(1));
    set_slot(&mut task, 7, RuntimeValue::Integer(0));
    assert_runs_finished(&mut task);
    assert_eq!(*task.slots[0].integer(), expected_fib_50);

    group.bench_function("runtime_task", |benchmark| {
        benchmark.iter(|| {
            task.instruction_pointer = 0;
            let _ = black_box(task.run_until_yield());
        });
    });

    group.finish();
}

fn bench_function_call_vs_native(criterion: &mut Criterion) {
    // 1. Single 4-arg function call roundtrip
    {
        let mut group = criterion.benchmark_group("vs_native/workloads/call_4_args_roundtrip");

        group.bench_function("native", |benchmark| {
            benchmark.iter(|| {
                let res = native_add_four(black_box(1), black_box(2), black_box(3), black_box(4));
                black_box(res);
            });
        });

        let parent_instructions: Arc<[ConcreteInstruction]> =
            Arc::from(verify_instructions(vec![Instruction::DefinedCall {
                function_identifier: 2,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1, 2, 3],
                outputs: vec![4],
            }]));
        let child_instructions: Arc<[ConcreteInstruction]> = Arc::from(verify_instructions(vec![
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![4],
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![4, 2],
                outputs: vec![4],
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![4, 3],
                outputs: vec![4],
            },
            Instruction::ReturnDefinedCall {
                function_identifier: 2,
                outputs: vec![4],
            },
        ]));

        let mut parent = RuntimeTask::new(
            make_disconnected_sender(),
            1,
            parent_instructions,
            Arc::new(DashMap::new()),
            make_namespaces(&[]),
            5,
        );
        for slot in 0..4 {
            set_slot(&mut parent, slot, RuntimeValue::Integer((slot + 1) as i64));
        }

        group.bench_function("runtime_task", |benchmark| {
            benchmark.iter(|| {
                parent.instruction_pointer = 0;
                let (inputs, dest) = match parent.run_until_yield().unwrap() {
                    RuntimeTaskYield::Call {
                        inputs,
                        destination_slots,
                        ..
                    } => (inputs, destination_slots),
                    _ => unreachable!(),
                };
                let mut child = parent.call_function(2, 0, child_instructions.clone(), inputs, 5);
                let outputs = match child.run_until_yield().unwrap() {
                    RuntimeTaskYield::Return { outputs, .. } => outputs,
                    _ => unreachable!(),
                };
                parent.resume_call(dest.into_iter().zip(outputs)).unwrap();
                let finished = parent.run_until_yield().unwrap();
                black_box(finished);
            });
        });

        group.finish();
    }

    // 2. Depth-8 nested call chain
    {
        let depth = 8_usize;
        let mut group = criterion.benchmark_group("vs_native/workloads/nested_call_depth_8");

        group.bench_function("native", |benchmark| {
            benchmark.iter(|| {
                let res = native_recursive_call(black_box(depth), black_box(99));
                black_box(res);
            });
        });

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

        group.bench_function("runtime_task", |benchmark| {
            benchmark.iter(|| {
                root_task.instruction_pointer = 0;
                let mut stack: Vec<(RuntimeTask, Vec<u64>)> = Vec::with_capacity(depth);

                match root_task.run_until_yield().unwrap() {
                    RuntimeTaskYield::Call {
                        inputs,
                        destination_slots,
                        ..
                    } => {
                        let child =
                            root_task.call_function(2, 0, caller_instructions.clone(), inputs, 2);
                        stack.push((child, destination_slots));
                    }
                    _ => unreachable!(),
                }

                for level in 1..depth {
                    let is_leaf = level + 1 == depth;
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
                            } => (
                                top.call_function(2, 0, next_instrs, inputs, 2),
                                destination_slots,
                            ),
                            _ => unreachable!(),
                        }
                    };
                    stack.push(child);
                }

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
        });

        group.finish();
    }
}

fn bench_vector_build_and_sum_vs_native(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("vs_native/workloads/vector_build_and_sum");

    for size in [100_i64, 1_000] {
        let expected_sum = size * (size - 1) / 2;
        group.throughput(Throughput::Elements(size as u64));

        group.bench_with_input(
            BenchmarkId::new("native_std_vec", size),
            &size,
            |benchmark, &n| {
                benchmark.iter(|| {
                    let len = black_box(n as usize);
                    let mut vec = Vec::new();
                    for i in 0..len {
                        vec.push(black_box(i as i64));
                    }
                    let mut sum = 0_i64;
                    for i in 0..len {
                        sum = sum.wrapping_add(*vec.get(black_box(i)).unwrap());
                    }
                    debug_assert_eq!(sum, expected_sum);
                    black_box(sum);
                });
            },
        );

        group.bench_with_input(
            BenchmarkId::new("native_persistent_vector", size),
            &size,
            |benchmark, &n| {
                benchmark.iter(|| {
                    let len = black_box(n as usize);
                    let mut vec = PersistentVector::new();
                    for i in 0..len {
                        vec = vec.push(Arc::new(RuntimeValue::Integer(black_box(i as i64))));
                    }
                    let mut sum = 0_i64;
                    for i in 0..len {
                        let val = vec.get(black_box(i)).unwrap();
                        sum = sum.wrapping_add(*val.integer());
                    }
                    debug_assert_eq!(sum, expected_sum);
                    black_box(sum);
                });
            },
        );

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
            Instruction::Bind {
                slot: 5,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Call {
                function_name: Functions::LessThanInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1, 3],
                outputs: vec![4],
            },
            Instruction::ConditionalJump {
                condition: 4,
                true_target_position: 5,
                false_target_position: 8,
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
            Instruction::Jump { target_position: 3 },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Call {
                function_name: Functions::LessThanInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1, 3],
                outputs: vec![4],
            },
            Instruction::ConditionalJump {
                condition: 4,
                true_target_position: 11,
                false_target_position: 15,
            },
            Instruction::Call {
                function_name: Functions::VectorGet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![6],
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![5, 6],
                outputs: vec![5],
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1, 2],
                outputs: vec![1],
            },
            Instruction::Jump { target_position: 9 },
            Instruction::Bind {
                slot: 6,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
        ];

        let mut task = make_task(instructions, 7);
        set_slot(&mut task, 2, RuntimeValue::Integer(1));
        set_slot(&mut task, 3, RuntimeValue::Integer(size));
        assert_runs_finished(&mut task);
        assert_eq!(*task.slots[5].integer(), expected_sum);

        group.bench_with_input(
            BenchmarkId::new("runtime_task", size),
            &size,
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

fn bench_string_pipeline_vs_native(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("vs_native/workloads/string_parse_and_combine");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    let raw_num: Arc<str> = Arc::from("12345");
    let suffix: Arc<str> = Arc::from("_ok");
    let expected: Arc<str> = Arc::from("12345_ok");

    group.bench_function("native", |benchmark| {
        benchmark.iter(|| {
            let input = black_box(&raw_num);
            let sfx = black_box(&suffix);
            let exp = black_box(&expected);
            for _ in 0..BATCH_LEN {
                let parsed = input.parse::<i64>().unwrap();
                let added = parsed.wrapping_add(10);
                let mut combined = String::with_capacity(input.len() + sfx.len());
                combined.push_str(input);
                combined.push_str(sfx);
                let out: Arc<str> = Arc::from(combined);
                let eq = out == *exp;
                black_box((added, eq));
            }
        });
    });

    let mut instructions = Vec::with_capacity(BATCH_LEN * 5);
    for _ in 0..BATCH_LEN {
        instructions.push(Instruction::Call {
            function_name: Functions::StringToInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![4],
        });
        instructions.push(Instruction::Call {
            function_name: Functions::UnwrapSome,
            generic_arguments: Box::new([]),
            inputs: vec![4],
            outputs: vec![5],
        });
        instructions.push(Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![5, 3],
            outputs: vec![6],
        });
        instructions.push(Instruction::Call {
            function_name: Functions::StringCombine,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![7],
        });
        instructions.push(Instruction::Call {
            function_name: Functions::EqualString,
            generic_arguments: Box::new([]),
            inputs: vec![7, 2],
            outputs: vec![8],
        });
    }

    let mut task = make_task(instructions, 9);
    set_slot(&mut task, 0, RuntimeValue::String(raw_num));
    set_slot(&mut task, 1, RuntimeValue::String(suffix));
    set_slot(&mut task, 2, RuntimeValue::String(expected));
    set_slot(&mut task, 3, RuntimeValue::Integer(10));
    assert_runs_finished(&mut task);
    assert_eq!(*task.slots[6].integer(), 12355);
    assert!(*task.slots[8].boolean());

    group.bench_function("runtime_task", |benchmark| {
        benchmark.iter(|| {
            task.instruction_pointer = 0;
            let _ = black_box(task.run_until_yield());
        });
    });

    group.finish();
}

fn bench_global_state_rmw_vs_native(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("vs_native/workloads/global_state_read_modify_write");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    let ns_arc: Arc<str> = Arc::from("game");
    let key_arc: Arc<str> = Arc::from("turn");

    // 1. Native HashMap
    {
        let mut map: HashMap<(Namespace, Identifier), i64> = HashMap::new();
        map.insert((Namespace(ns_arc.clone()), Identifier(key_arc.clone())), 0);
        let lookup = (Namespace(ns_arc.clone()), Identifier(key_arc.clone()));

        group.bench_function("native_hashmap", |benchmark| {
            benchmark.iter(|| {
                for _ in 0..BATCH_LEN {
                    let cur = *map.get(&lookup).unwrap();
                    let next = cur.wrapping_add(1);
                    map.insert(lookup.clone(), next);
                    black_box(next);
                }
            });
        });
    }

    // 2. Native DashMap (direct try_get + try_entry)
    {
        let map = make_global_memory(&[("game", "turn", RuntimeValue::Integer(0))]);
        let namespaces = make_namespaces(&["game"]);

        group.bench_function("native_dashmap", |benchmark| {
            benchmark.iter(|| {
                for _ in 0..BATCH_LEN {
                    let key = (Namespace(ns_arc.clone()), Identifier(key_arc.clone()));
                    let cur = match map.try_get(&key) {
                        TryResult::Present(v) => *v.value().integer(),
                        _ => unreachable!(),
                    };
                    let next = cur.wrapping_add(1);
                    if namespaces
                        .iter()
                        .any(|allowed| allowed.0.as_ref() == ns_arc.as_ref())
                        && let Some(entry) = map.try_entry(key)
                    {
                        entry.insert(RuntimeValue::Integer(next));
                    }
                    black_box(next);
                }
            });
        });
    }

    // 3. RuntimeTask VM loop
    {
        let map = make_global_memory(&[("game", "turn", RuntimeValue::Integer(0))]);
        let namespaces = make_namespaces(&["game"]);

        let mut instructions = Vec::with_capacity(BATCH_LEN * 4);
        for _ in 0..BATCH_LEN {
            instructions.push(Instruction::SpecialCall {
                function_name: SpecialFunctions::ReadGlobalMemory,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![3],
            });
            instructions.push(Instruction::Call {
                function_name: Functions::UnwrapOk,
                generic_arguments: Box::new([]),
                inputs: vec![3],
                outputs: vec![4],
            });
            instructions.push(Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![4, 2],
                outputs: vec![4],
            });
            instructions.push(Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteGlobalMemory,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1, 4],
                outputs: vec![5],
            });
        }

        let mut task =
            make_task_with_env(instructions, 6, map, namespaces, make_disconnected_sender());
        set_slot(&mut task, 0, RuntimeValue::String(ns_arc));
        set_slot(&mut task, 1, RuntimeValue::String(key_arc));
        set_slot(&mut task, 2, RuntimeValue::Integer(1));
        assert_runs_finished(&mut task);

        group.bench_function("runtime_task", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    group.finish();
}

fn bench_error_path_vs_native(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("vs_native/workloads/division_by_zero_trap");

    group.bench_function("native_result_err", |benchmark| {
        benchmark.iter(|| {
            let res = native_checked_div(black_box(10), black_box(0));
            let _ = black_box(res);
        });
    });

    let mut task = make_task(
        vec![Instruction::Call {
            function_name: Functions::DivInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        }],
        3,
    );
    set_slot(&mut task, 0, RuntimeValue::Integer(10));
    set_slot(&mut task, 1, RuntimeValue::Integer(0));
    assert!(task.run_until_yield().is_err());

    group.bench_function("runtime_task_trap", |benchmark| {
        benchmark.iter(|| {
            task.instruction_pointer = 0;
            let _ = black_box(task.run_until_yield());
        });
    });

    group.finish();
}

pub fn bench_workloads_vs_native(criterion: &mut Criterion) {
    bench_counter_loop_vs_native(criterion);
    bench_fibonacci_vs_native(criterion);
    bench_function_call_vs_native(criterion);
    bench_vector_build_and_sum_vs_native(criterion);
    bench_string_pipeline_vs_native(criterion);
    bench_global_state_rmw_vs_native(criterion);
    bench_error_path_vs_native(criterion);
}
