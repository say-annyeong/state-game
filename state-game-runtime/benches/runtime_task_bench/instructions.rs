use std::{hint::black_box, sync::Arc};

use criterion::{BatchSize, Criterion, Throughput};
use dashmap::DashMap;

use state_game_core::{Identifier, Namespace};
use state_game_runtime::virtual_machine::{
    event::RuntimeTaskYield,
    instruction::{Functions, Instruction, Literal, SpecialFunctions},
    types::{PrimitiveType, RuntimeValue},
};

use super::helpers::{
    BATCH_LEN, BenchInstruction, assert_runs_finished, make_disconnected_sender,
    make_global_memory, make_int_vector, make_namespaces, make_task, make_task_with_env,
    repeat_instruction, set_slot,
};

fn bench_repeated_call(
    group: &mut criterion::BenchmarkGroup<'_, criterion::measurement::WallTime>,
    bench_name: &str,
    instruction: BenchInstruction,
    initial_slots: &[(u64, RuntimeValue)],
    slots_size: usize,
) {
    let mut task = make_task(repeat_instruction(instruction, BATCH_LEN), slots_size);
    for (slot, value) in initial_slots {
        set_slot(&mut task, *slot, value.clone());
    }
    assert_runs_finished(&mut task);

    group.bench_function(bench_name, |benchmark| {
        benchmark.iter(|| {
            task.instruction_pointer = 0;
            let outcome = task.run_until_yield();
            let _ = black_box(outcome);
        });
    });
}

fn bench_bind_instructions(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("instructions/bind");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    let long_string = "state_game_runtime_benchmark_payload_".repeat(8);
    let cases: [(&str, PrimitiveType, Literal); 7] = [
        ("unit", PrimitiveType::Unit, Literal::Unit),
        ("integer", PrimitiveType::Integer, Literal::Integer(42)),
        (
            "float",
            PrimitiveType::Float,
            Literal::Float(std::f64::consts::PI),
        ),
        (
            "character",
            PrimitiveType::Character,
            Literal::Character('K'),
        ),
        ("boolean", PrimitiveType::Boolean, Literal::Boolean(true)),
        (
            "string_short",
            PrimitiveType::String,
            Literal::String("hello".to_string()),
        ),
        (
            "string_long_296b",
            PrimitiveType::String,
            Literal::String(long_string),
        ),
    ];

    for (name, type_name, value) in cases {
        let instruction = Instruction::Bind {
            slot: 0,
            type_name,
            value,
        };
        bench_repeated_call(&mut group, name, instruction, &[], 1);
    }

    group.finish();
}

fn bench_integer_arithmetic(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("instructions/call_int_arithmetic");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    let int_ops: [(&str, Functions, i64, i64); 8] = [
        ("add_integer", Functions::AddInteger, 123_456, 789_012),
        ("sub_integer", Functions::SubInteger, 123_456, 789_012),
        ("mul_integer", Functions::MulInteger, 123_456, 789),
        ("div_integer", Functions::DivInteger, 123_456_789, 97),
        ("rem_integer", Functions::RemInteger, 123_456_789, 97),
        (
            "rem_euclid_integer_pos",
            Functions::RemEuclidInteger,
            123_456_789,
            97,
        ),
        (
            "rem_euclid_integer_neg",
            Functions::RemEuclidInteger,
            -123_456_789,
            97,
        ),
        ("pow_integer", Functions::PowInteger, 3, 12),
    ];

    for (name, function_name, lhs, rhs) in int_ops {
        let instruction = Instruction::Call {
            function_name,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        };
        bench_repeated_call(
            &mut group,
            name,
            instruction,
            &[
                (0, RuntimeValue::Integer(lhs)),
                (1, RuntimeValue::Integer(rhs)),
            ],
            3,
        );
    }

    group.finish();
}

fn bench_float_arithmetic(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("instructions/call_float_arithmetic");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    let float_ops: [(&str, Functions); 5] = [
        ("add_float", Functions::AddFloat),
        ("sub_float", Functions::SubFloat),
        ("mul_float", Functions::MulFloat),
        ("div_float", Functions::DivFloat),
        ("pow_float", Functions::PowFloat),
    ];

    for (name, function_name) in float_ops {
        let instruction = Instruction::Call {
            function_name,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        };
        bench_repeated_call(
            &mut group,
            name,
            instruction,
            &[
                (0, RuntimeValue::Float(123.456)),
                (1, RuntimeValue::Float(2.5)),
            ],
            3,
        );
    }

    group.finish();
}

fn bench_comparisons(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("instructions/call_comparisons");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    let int_cmp_ops: [(&str, Functions); 4] = [
        ("equal_integer", Functions::EqualInteger),
        ("not_equal_integer", Functions::NotEqualInteger),
        ("greater_than_integer", Functions::GreaterThanInteger),
        ("less_than_integer", Functions::LessThanInteger),
    ];

    for (name, function_name) in int_cmp_ops {
        let instruction = Instruction::Call {
            function_name,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        };
        bench_repeated_call(
            &mut group,
            name,
            instruction,
            &[
                (0, RuntimeValue::Integer(100)),
                (1, RuntimeValue::Integer(200)),
            ],
            3,
        );
    }

    let float_cmp_ops: [(&str, Functions); 2] = [
        ("greater_than_float", Functions::GreaterThanFloat),
        ("less_than_float", Functions::LessThanFloat),
    ];

    for (name, function_name) in float_cmp_ops {
        let instruction = Instruction::Call {
            function_name,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        };
        bench_repeated_call(
            &mut group,
            name,
            instruction,
            &[(0, RuntimeValue::Float(1.5)), (1, RuntimeValue::Float(2.5))],
            3,
        );
    }

    group.finish();
}

fn bench_boolean_logic(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("instructions/call_boolean_logic");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    bench_repeated_call(
        &mut group,
        "not",
        Instruction::Call {
            function_name: Functions::Not,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![2],
        },
        &[(0, RuntimeValue::Boolean(true))],
        3,
    );

    for (name, function_name) in [
        ("and", Functions::And),
        ("or", Functions::Or),
        ("xor", Functions::Xor),
    ] {
        bench_repeated_call(
            &mut group,
            name,
            Instruction::Call {
                function_name,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                outputs: vec![2],
            },
            &[
                (0, RuntimeValue::Boolean(true)),
                (1, RuntimeValue::Boolean(false)),
            ],
            3,
        );
    }

    group.finish();
}

fn bench_string_operations(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("instructions/call_string");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    bench_repeated_call(
        &mut group,
        "equal_string_hit",
        Instruction::Call {
            function_name: Functions::EqualString,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (
                0,
                RuntimeValue::String(Arc::from("state_game_runtime_value")),
            ),
            (
                1,
                RuntimeValue::String(Arc::from("state_game_runtime_value")),
            ),
        ],
        3,
    );

    bench_repeated_call(
        &mut group,
        "equal_string_miss",
        Instruction::Call {
            function_name: Functions::EqualString,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (
                0,
                RuntimeValue::String(Arc::from("state_game_runtime_value_a")),
            ),
            (
                1,
                RuntimeValue::String(Arc::from("state_game_runtime_value_b")),
            ),
        ],
        3,
    );

    bench_repeated_call(
        &mut group,
        "string_length_ascii",
        Instruction::Call {
            function_name: Functions::StringLength,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(
            0,
            RuntimeValue::String(Arc::from("state_game_runtime_vm_ascii")),
        )],
        2,
    );

    bench_repeated_call(
        &mut group,
        "string_length_utf8",
        Instruction::Call {
            function_name: Functions::StringLength,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(
            0,
            RuntimeValue::String(Arc::from("상태_게임_런타임_가상머신_테스트")),
        )],
        2,
    );

    bench_repeated_call(
        &mut group,
        "string_get_character",
        Instruction::Call {
            function_name: Functions::StringGetCharacter,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::String(Arc::from("state_game_runtime_vm"))),
            (1, RuntimeValue::Integer(11)),
        ],
        3,
    );

    bench_repeated_call(
        &mut group,
        "string_combine",
        Instruction::Call {
            function_name: Functions::StringCombine,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::String(Arc::from("state_game_"))),
            (1, RuntimeValue::String(Arc::from("runtime_vm"))),
        ],
        3,
    );

    bench_repeated_call(
        &mut group,
        "string_to_integer_ok",
        Instruction::Call {
            function_name: Functions::StringToInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(0, RuntimeValue::String(Arc::from("123456789")))],
        2,
    );

    bench_repeated_call(
        &mut group,
        "string_to_integer_err",
        Instruction::Call {
            function_name: Functions::StringToInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(0, RuntimeValue::String(Arc::from("not_an_integer")))],
        2,
    );

    bench_repeated_call(
        &mut group,
        "string_to_float_ok",
        Instruction::Call {
            function_name: Functions::StringToFloat,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(0, RuntimeValue::String(Arc::from("123.456789")))],
        2,
    );

    bench_repeated_call(
        &mut group,
        "string_to_float_err",
        Instruction::Call {
            function_name: Functions::StringToFloat,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(0, RuntimeValue::String(Arc::from("not_a_float")))],
        2,
    );

    bench_repeated_call(
        &mut group,
        "string_to_boolean_ok",
        Instruction::Call {
            function_name: Functions::StringToBoolean,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(0, RuntimeValue::String(Arc::from("true")))],
        2,
    );

    bench_repeated_call(
        &mut group,
        "string_to_boolean_err",
        Instruction::Call {
            function_name: Functions::StringToBoolean,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(0, RuntimeValue::String(Arc::from("invalid_bool")))],
        2,
    );

    group.finish();
}

fn bench_vector_operations(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("instructions/call_vector");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    bench_repeated_call(
        &mut group,
        "vector_new",
        Instruction::Call {
            function_name: Functions::VectorNew,
            generic_arguments: Box::new([]),
            inputs: vec![],
            outputs: vec![0],
        },
        &[],
        1,
    );

    bench_repeated_call(
        &mut group,
        "vector_push_empty",
        Instruction::Call {
            function_name: Functions::VectorPush,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[(0, make_int_vector(0)), (1, RuntimeValue::Integer(42))],
        3,
    );

    let vec_1000 = make_int_vector(1000);

    bench_repeated_call(
        &mut group,
        "vector_push_1000",
        Instruction::Call {
            function_name: Functions::VectorPush,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[(0, vec_1000.clone()), (1, RuntimeValue::Integer(42))],
        3,
    );

    bench_repeated_call(
        &mut group,
        "vector_get_1000",
        Instruction::Call {
            function_name: Functions::VectorGet,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[(0, vec_1000.clone()), (1, RuntimeValue::Integer(500))],
        3,
    );

    bench_repeated_call(
        &mut group,
        "vector_pop_1000",
        Instruction::Call {
            function_name: Functions::VectorPop,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1, 2],
        },
        &[(0, vec_1000)],
        3,
    );

    group.finish();
}

fn bench_option_and_result_operations(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("instructions/call_option_result");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    let some_val = RuntimeValue::Option(Some(Arc::new(RuntimeValue::Integer(42))));
    let none_val = RuntimeValue::Option(None);
    let ok_val = RuntimeValue::Result(Ok(Arc::new(RuntimeValue::Integer(42))));
    let err_val = RuntimeValue::Result(Err(Arc::new(RuntimeValue::String(Arc::from("err")))));

    let cases: [(&str, Functions, RuntimeValue); 11] = [
        ("is_some_true", Functions::IsSome, some_val.clone()),
        ("is_some_false", Functions::IsSome, none_val.clone()),
        ("is_none_true", Functions::IsNone, none_val),
        ("is_none_false", Functions::IsNone, some_val.clone()),
        ("is_ok_true", Functions::IsOk, ok_val.clone()),
        ("is_ok_false", Functions::IsOk, err_val.clone()),
        ("is_err_true", Functions::IsErr, err_val.clone()),
        ("is_err_false", Functions::IsErr, ok_val.clone()),
        ("unwrap_some", Functions::UnwrapSome, some_val),
        ("unwrap_ok", Functions::UnwrapOk, ok_val),
        ("unwrap_err", Functions::UnwrapErr, err_val),
    ];

    for (name, function_name, input_val) in cases {
        bench_repeated_call(
            &mut group,
            name,
            Instruction::Call {
                function_name,
                generic_arguments: Box::new([]),
                inputs: vec![0],
                outputs: vec![1],
            },
            &[(0, input_val)],
            2,
        );
    }

    group.finish();
}

fn bench_special_calls(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("instructions/special_calls");
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    // ReadGlobalMemory (Present)
    {
        let global_memory = make_global_memory(&[("game", "score", RuntimeValue::Integer(100))]);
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
            global_memory,
            make_namespaces(&["game"]),
            make_disconnected_sender(),
        );
        set_slot(&mut task, 0, RuntimeValue::String(Arc::from("game")));
        set_slot(&mut task, 1, RuntimeValue::String(Arc::from("score")));
        assert_runs_finished(&mut task);

        group.bench_function("read_global_memory_present", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    // ReadGlobalMemory (Absent)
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
            Arc::new(DashMap::new()),
            make_namespaces(&["game"]),
            make_disconnected_sender(),
        );
        set_slot(&mut task, 0, RuntimeValue::String(Arc::from("game")));
        set_slot(&mut task, 1, RuntimeValue::String(Arc::from("missing")));
        assert_runs_finished(&mut task);

        group.bench_function("read_global_memory_absent", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    // WriteGlobalMemory (Occupied overwrite)
    {
        let global_memory = make_global_memory(&[("game", "score", RuntimeValue::Integer(0))]);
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
            global_memory,
            make_namespaces(&["game"]),
            make_disconnected_sender(),
        );
        set_slot(&mut task, 0, RuntimeValue::String(Arc::from("game")));
        set_slot(&mut task, 1, RuntimeValue::String(Arc::from("score")));
        set_slot(&mut task, 2, RuntimeValue::Integer(99));
        assert_runs_finished(&mut task);

        group.bench_function("write_global_memory_overwrite", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    // WriteGlobalMemory (Vacant insert across 64 distinct keys)
    {
        let global_memory = Arc::new(DashMap::new());
        let mut instructions = Vec::with_capacity(BATCH_LEN);
        let slots_size = 2 + BATCH_LEN;
        for idx in 0..BATCH_LEN {
            instructions.push(Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteGlobalMemory,
                generic_arguments: Box::new([]),
                inputs: vec![0, (2 + idx) as u64, 1],
                outputs: vec![(2 + BATCH_LEN) as u64],
            });
        }
        let mut task = make_task_with_env(
            instructions,
            slots_size + 1,
            global_memory.clone(),
            make_namespaces(&["game"]),
            make_disconnected_sender(),
        );
        set_slot(&mut task, 0, RuntimeValue::String(Arc::from("game")));
        set_slot(&mut task, 1, RuntimeValue::Integer(7));
        let keys: Vec<(Namespace, Identifier)> = (0..BATCH_LEN)
            .map(|idx| {
                let name: Arc<str> = Arc::from(format!("key_{idx}"));
                (Namespace(Arc::from("game")), Identifier(name))
            })
            .collect();
        for (idx, (_, identifier)) in keys.iter().enumerate() {
            set_slot(
                &mut task,
                (2 + idx) as u64,
                RuntimeValue::String(identifier.0.clone()),
            );
        }
        assert_runs_finished(&mut task);
        global_memory.clear();

        group.bench_function("write_global_memory_vacant", |benchmark| {
            benchmark.iter_batched(
                || {
                    global_memory.clear();
                },
                |()| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                },
                BatchSize::SmallInput,
            );
        });
    }

    // WriteGlobalMemory (Permission denied)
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
            make_namespaces(&["allowed"]),
            make_disconnected_sender(),
        );
        set_slot(&mut task, 0, RuntimeValue::String(Arc::from("forbidden")));
        set_slot(&mut task, 1, RuntimeValue::String(Arc::from("score")));
        set_slot(&mut task, 2, RuntimeValue::Integer(99));
        assert_runs_finished(&mut task);

        group.bench_function("write_global_memory_denied", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    // GetInstructionPosition
    bench_repeated_call(
        &mut group,
        "get_instruction_position",
        Instruction::SpecialCall {
            function_name: SpecialFunctions::GetInstructionPosition,
            generic_arguments: Box::new([]),
            inputs: vec![],
            outputs: vec![0],
        },
        &[],
        1,
    );

    // GetModificationNamespaceList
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
            make_namespaces(&["core", "chess", "cards", "effects"]),
            make_disconnected_sender(),
        );
        assert_runs_finished(&mut task);

        group.bench_function("get_modification_namespace_list_4", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    // GetInputSlot
    {
        let mut task = make_task(
            repeat_instruction(
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::GetInputSlot,
                    generic_arguments: Box::new([]),
                    inputs: vec![0],
                    outputs: vec![1],
                },
                BATCH_LEN,
            ),
            2,
        );
        task.input_slots = vec![Arc::new(RuntimeValue::Integer(1234))];
        set_slot(&mut task, 0, RuntimeValue::Integer(0));
        assert_runs_finished(&mut task);

        group.bench_function("get_input_slot", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    // WriteOutputSlot (overwrite index 0)
    {
        let mut task = make_task(
            repeat_instruction(
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::WriteOutputSlot,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    outputs: vec![2],
                },
                BATCH_LEN,
            ),
            3,
        );
        task.output_slots = vec![Arc::new(RuntimeValue::Integer(0))];
        set_slot(&mut task, 0, RuntimeValue::Integer(0));
        set_slot(&mut task, 1, RuntimeValue::Integer(77));
        assert_runs_finished(&mut task);

        group.bench_function("write_output_slot_overwrite", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    // WriteOutputSlot (append 64 contiguous slots)
    {
        let mut instructions = Vec::with_capacity(BATCH_LEN);
        for idx in 0..BATCH_LEN {
            instructions.push(Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteOutputSlot,
                generic_arguments: Box::new([]),
                inputs: vec![(1 + idx) as u64, 0],
                outputs: vec![(1 + BATCH_LEN) as u64],
            });
        }
        let mut task = make_task(instructions, BATCH_LEN + 2);
        set_slot(&mut task, 0, RuntimeValue::Integer(77));
        for idx in 0..BATCH_LEN {
            set_slot(
                &mut task,
                (1 + idx) as u64,
                RuntimeValue::Integer(idx as i64),
            );
        }
        assert_runs_finished(&mut task);
        task.output_slots.clear();

        group.bench_function("write_output_slot_append", |benchmark| {
            benchmark.iter(|| {
                task.output_slots.clear();
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    // WriteOutputSlot (out of index error result)
    {
        let mut task = make_task(
            repeat_instruction(
                Instruction::SpecialCall {
                    function_name: SpecialFunctions::WriteOutputSlot,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1],
                    outputs: vec![2],
                },
                BATCH_LEN,
            ),
            3,
        );
        set_slot(&mut task, 0, RuntimeValue::Integer(10));
        set_slot(&mut task, 1, RuntimeValue::Integer(77));
        assert_runs_finished(&mut task);

        group.bench_function("write_output_slot_out_of_index", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }

    group.finish();
}

fn bench_control_flow_and_defined_calls(criterion: &mut Criterion) {
    // Control flow instructions (batched BATCH_LEN jumps)
    {
        let mut group = criterion.benchmark_group("instructions/control_flow");
        group.throughput(Throughput::Elements(BATCH_LEN as u64));

        // Jump chain: i -> i + 1 -> ... -> BATCH_LEN
        {
            let instructions: Vec<BenchInstruction> = (0..BATCH_LEN)
                .map(|i| Instruction::Jump {
                    target_position: i + 1,
                })
                .collect();
            let mut task = make_task(instructions, 1);
            assert_runs_finished(&mut task);

            group.bench_function("jump", |benchmark| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            });
        }

        // ConditionalJump (true branch)
        {
            let instructions: Vec<BenchInstruction> = (0..BATCH_LEN)
                .map(|i| Instruction::ConditionalJump {
                    condition: 0,
                    true_target_position: i + 1,
                    false_target_position: BATCH_LEN,
                })
                .collect();
            let mut task = make_task(instructions, 1);
            set_slot(&mut task, 0, RuntimeValue::Boolean(true));
            assert_runs_finished(&mut task);

            group.bench_function("conditional_jump_true", |benchmark| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            });
        }

        // ConditionalJump (false branch)
        {
            let instructions: Vec<BenchInstruction> = (0..BATCH_LEN)
                .map(|i| Instruction::ConditionalJump {
                    condition: 0,
                    true_target_position: BATCH_LEN,
                    false_target_position: i + 1,
                })
                .collect();
            let mut task = make_task(instructions, 1);
            set_slot(&mut task, 0, RuntimeValue::Boolean(false));
            assert_runs_finished(&mut task);

            group.bench_function("conditional_jump_false", |benchmark| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            });
        }

        group.finish();
    }

    // DefinedCall and ReturnDefinedCall (single yield per run)
    {
        let mut group = criterion.benchmark_group("instructions/defined_call_and_return");
        group.throughput(Throughput::Elements(1));

        // DefinedCall with 0 inputs
        {
            let mut task = make_task(
                vec![Instruction::DefinedCall {
                    function_identifier: 2,
                    generic_arguments: Box::new([]),
                    inputs: vec![],
                    outputs: vec![],
                }],
                1,
            );
            assert!(matches!(
                task.run_until_yield(),
                Ok(RuntimeTaskYield::Call { .. })
            ));

            group.bench_function("defined_call_0_args", |benchmark| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            });
        }

        // DefinedCall with 4 inputs
        {
            let mut task = make_task(
                vec![Instruction::DefinedCall {
                    function_identifier: 2,
                    generic_arguments: Box::new([]),
                    inputs: vec![0, 1, 2, 3],
                    outputs: vec![4],
                }],
                5,
            );
            for slot in 0..4 {
                set_slot(&mut task, slot, RuntimeValue::Integer(slot as i64));
            }
            assert!(matches!(
                task.run_until_yield(),
                Ok(RuntimeTaskYield::Call { .. })
            ));

            group.bench_function("defined_call_4_args", |benchmark| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            });
        }

        // ReturnDefinedCall with explicit outputs
        {
            let mut task = make_task(
                vec![Instruction::ReturnDefinedCall {
                    function_identifier: 2,
                    outputs: vec![0, 1],
                }],
                2,
            );
            set_slot(&mut task, 0, RuntimeValue::Integer(10));
            set_slot(&mut task, 1, RuntimeValue::Integer(20));
            assert!(matches!(
                task.run_until_yield(),
                Ok(RuntimeTaskYield::Return { .. })
            ));

            group.bench_function("return_defined_call_explicit", |benchmark| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            });
        }

        // ReturnDefinedCall falling back to pre-populated output_slots
        {
            let mut task = make_task(
                vec![Instruction::ReturnDefinedCall {
                    function_identifier: 2,
                    outputs: vec![],
                }],
                1,
            );
            task.output_slots = vec![
                Arc::new(RuntimeValue::Integer(10)),
                Arc::new(RuntimeValue::Integer(20)),
            ];
            assert!(matches!(
                task.run_until_yield(),
                Ok(RuntimeTaskYield::Return { .. })
            ));

            group.bench_function("return_defined_call_from_output_slots", |benchmark| {
                benchmark.iter(|| {
                    task.instruction_pointer = 0;
                    let _ = black_box(task.run_until_yield());
                });
            });
        }

        group.finish();
    }
}

pub fn bench_all_instructions(criterion: &mut Criterion) {
    bench_bind_instructions(criterion);
    bench_integer_arithmetic(criterion);
    bench_float_arithmetic(criterion);
    bench_comparisons(criterion);
    bench_boolean_logic(criterion);
    bench_string_operations(criterion);
    bench_vector_operations(criterion);
    bench_option_and_result_operations(criterion);
    bench_special_calls(criterion);
    bench_control_flow_and_defined_calls(criterion);
}
