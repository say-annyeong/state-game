use std::{hint::black_box, sync::Arc};

use criterion::{Criterion, Throughput};
use dashmap::try_result::TryResult;

use state_game_core::{Identifier, Namespace};
use state_game_runtime::virtual_machine::{
    instruction::{Functions, Instruction, Literal, SpecialFunctions},
    types::{PrimitiveType, RuntimeValue},
};

use super::helpers::{
    BATCH_LEN, BenchInstruction, assert_runs_finished, make_disconnected_sender,
    make_global_memory, make_int_persistent_vector, make_namespaces, make_task, make_task_with_env,
    repeat_instruction, set_slot,
};

fn compare_instruction_batch<F>(
    criterion: &mut Criterion,
    group_name: &str,
    instruction: BenchInstruction,
    initial_slots: &[(u64, RuntimeValue)],
    slots_size: usize,
    mut native_batch: F,
) where
    F: FnMut(),
{
    let mut group = criterion.benchmark_group(group_name);
    group.throughput(Throughput::Elements(BATCH_LEN as u64));

    group.bench_function("native", |benchmark| {
        benchmark.iter(&mut native_batch);
    });

    let mut task = make_task(repeat_instruction(instruction, BATCH_LEN), slots_size);
    for (slot, value) in initial_slots {
        set_slot(&mut task, *slot, value.clone());
    }
    assert_runs_finished(&mut task);

    group.bench_function("runtime_task", |benchmark| {
        benchmark.iter(|| {
            task.instruction_pointer = 0;
            let _ = black_box(task.run_until_yield());
        });
    });

    group.finish();
}

fn bench_bind_vs_native(criterion: &mut Criterion) {
    compare_instruction_batch(
        criterion,
        "vs_native/instructions/bind_integer",
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(42),
        },
        &[],
        1,
        || {
            let mut slot;
            for _ in 0..BATCH_LEN {
                slot = black_box(42_i64);
                black_box(&slot);
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/bind_float",
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Float,
            value: Literal::Float(std::f64::consts::PI),
        },
        &[],
        1,
        || {
            let mut slot;
            for _ in 0..BATCH_LEN {
                slot = black_box(std::f64::consts::PI);
                black_box(&slot);
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/bind_string_short",
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::String,
            value: Literal::String("hello".to_string()),
        },
        &[],
        1,
        || {
            let source = black_box("hello");
            for _ in 0..BATCH_LEN {
                let value: Arc<str> = Arc::from(source.to_string());
                black_box(value);
            }
        },
    );
}

fn bench_int_arithmetic_vs_native(criterion: &mut Criterion) {
    compare_instruction_batch(
        criterion,
        "vs_native/instructions/add_integer",
        Instruction::Call {
            function_name: Functions::AddInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Integer(123_456)),
            (1, RuntimeValue::Integer(789_012)),
        ],
        3,
        || {
            let a = black_box(123_456_i64);
            let b = black_box(789_012_i64);
            for _ in 0..BATCH_LEN {
                black_box(a.wrapping_add(b));
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/sub_integer",
        Instruction::Call {
            function_name: Functions::SubInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Integer(123_456)),
            (1, RuntimeValue::Integer(789_012)),
        ],
        3,
        || {
            let a = black_box(123_456_i64);
            let b = black_box(789_012_i64);
            for _ in 0..BATCH_LEN {
                black_box(a.wrapping_sub(b));
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/mul_integer",
        Instruction::Call {
            function_name: Functions::MulInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Integer(123_456)),
            (1, RuntimeValue::Integer(789)),
        ],
        3,
        || {
            let a = black_box(123_456_i64);
            let b = black_box(789_i64);
            for _ in 0..BATCH_LEN {
                black_box(a.wrapping_mul(b));
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/div_integer",
        Instruction::Call {
            function_name: Functions::DivInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Integer(123_456_789)),
            (1, RuntimeValue::Integer(97)),
        ],
        3,
        || {
            let a = black_box(123_456_789_i64);
            let b = black_box(97_i64);
            for _ in 0..BATCH_LEN {
                let res = if b == 0 {
                    None
                } else {
                    Some(a.wrapping_div(b))
                };
                black_box(res);
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/rem_euclid_integer",
        Instruction::Call {
            function_name: Functions::RemEuclidInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Integer(-123_456_789)),
            (1, RuntimeValue::Integer(97)),
        ],
        3,
        || {
            let a = black_box(-123_456_789_i64);
            let b = black_box(97_i64);
            for _ in 0..BATCH_LEN {
                let res = if b == 0 {
                    None
                } else {
                    Some(a.wrapping_rem_euclid(b))
                };
                black_box(res);
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/pow_integer",
        Instruction::Call {
            function_name: Functions::PowInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Integer(3)),
            (1, RuntimeValue::Integer(12)),
        ],
        3,
        || {
            let a = black_box(3_i64);
            let b = black_box(12_i64);
            for _ in 0..BATCH_LEN {
                let exp = u32::try_from(b).unwrap_or(0);
                black_box(a.wrapping_pow(exp));
            }
        },
    );
}

fn bench_float_and_logic_vs_native(criterion: &mut Criterion) {
    compare_instruction_batch(
        criterion,
        "vs_native/instructions/add_float",
        Instruction::Call {
            function_name: Functions::AddFloat,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Float(123.456)),
            (1, RuntimeValue::Float(2.5)),
        ],
        3,
        || {
            let a = black_box(123.456_f64);
            let b = black_box(2.5_f64);
            for _ in 0..BATCH_LEN {
                black_box(a + b);
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/div_float",
        Instruction::Call {
            function_name: Functions::DivFloat,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Float(123.456)),
            (1, RuntimeValue::Float(2.5)),
        ],
        3,
        || {
            let a = black_box(123.456_f64);
            let b = black_box(2.5_f64);
            for _ in 0..BATCH_LEN {
                black_box(a / b);
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/pow_float",
        Instruction::Call {
            function_name: Functions::PowFloat,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Float(123.456)),
            (1, RuntimeValue::Float(2.5)),
        ],
        3,
        || {
            let a = black_box(123.456_f64);
            let b = black_box(2.5_f64);
            for _ in 0..BATCH_LEN {
                black_box(a.powf(b));
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/less_than_integer",
        Instruction::Call {
            function_name: Functions::LessThanInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Integer(100)),
            (1, RuntimeValue::Integer(200)),
        ],
        3,
        || {
            let a = black_box(100_i64);
            let b = black_box(200_i64);
            for _ in 0..BATCH_LEN {
                black_box(a < b);
            }
        },
    );

    compare_instruction_batch(
        criterion,
        "vs_native/instructions/and_boolean",
        Instruction::Call {
            function_name: Functions::And,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::Boolean(true)),
            (1, RuntimeValue::Boolean(false)),
        ],
        3,
        || {
            let a = black_box(true);
            let b = black_box(false);
            for _ in 0..BATCH_LEN {
                black_box(a && b);
            }
        },
    );
}

fn bench_string_vs_native(criterion: &mut Criterion) {
    let s1: Arc<str> = Arc::from("state_game_runtime_value");
    let s2: Arc<str> = Arc::from("state_game_runtime_value");
    compare_instruction_batch(
        criterion,
        "vs_native/instructions/equal_string",
        Instruction::Call {
            function_name: Functions::EqualString,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::String(s1.clone())),
            (1, RuntimeValue::String(s2.clone())),
        ],
        3,
        move || {
            let a = black_box(&s1);
            let b = black_box(&s2);
            for _ in 0..BATCH_LEN {
                black_box(a == b);
            }
        },
    );

    let utf8_str: Arc<str> = Arc::from("상태_게임_런타임_가상머신_성능_테스트");
    compare_instruction_batch(
        criterion,
        "vs_native/instructions/string_length_utf8",
        Instruction::Call {
            function_name: Functions::StringLength,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(0, RuntimeValue::String(utf8_str.clone()))],
        2,
        move || {
            let s = black_box(&utf8_str);
            for _ in 0..BATCH_LEN {
                black_box(s.chars().count() as i64);
            }
        },
    );

    let char_str: Arc<str> = Arc::from("state_game_runtime_vm_benchmark");
    compare_instruction_batch(
        criterion,
        "vs_native/instructions/string_get_character",
        Instruction::Call {
            function_name: Functions::StringGetCharacter,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::String(char_str.clone())),
            (1, RuntimeValue::Integer(15)),
        ],
        3,
        move || {
            let s = black_box(&char_str);
            let idx = black_box(15_usize);
            for _ in 0..BATCH_LEN {
                black_box(s.chars().nth(idx));
            }
        },
    );

    let part_a: Arc<str> = Arc::from("state_game_");
    let part_b: Arc<str> = Arc::from("runtime_vm");
    compare_instruction_batch(
        criterion,
        "vs_native/instructions/string_combine",
        Instruction::Call {
            function_name: Functions::StringCombine,
            generic_arguments: Box::new([]),
            inputs: vec![0, 1],
            outputs: vec![2],
        },
        &[
            (0, RuntimeValue::String(part_a.clone())),
            (1, RuntimeValue::String(part_b.clone())),
        ],
        3,
        move || {
            let a = black_box(&part_a);
            let b = black_box(&part_b);
            for _ in 0..BATCH_LEN {
                let mut combined = String::with_capacity(a.len() + b.len());
                combined.push_str(a);
                combined.push_str(b);
                let out: Arc<str> = Arc::from(combined);
                black_box(out);
            }
        },
    );

    let num_str: Arc<str> = Arc::from("123456789");
    compare_instruction_batch(
        criterion,
        "vs_native/instructions/string_to_integer",
        Instruction::Call {
            function_name: Functions::StringToInteger,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(0, RuntimeValue::String(num_str.clone()))],
        2,
        move || {
            let s = black_box(&num_str);
            for _ in 0..BATCH_LEN {
                black_box(s.parse::<i64>().ok());
            }
        },
    );
}

fn bench_vector_and_wrapper_vs_native(criterion: &mut Criterion) {
    // VectorPush on 1000-element vector: native Vec::clone+push vs native PersistentVector::push vs RuntimeTask
    {
        let mut group = criterion.benchmark_group("vs_native/instructions/vector_push_1000");
        group.throughput(Throughput::Elements(BATCH_LEN as u64));

        let native_vec: Vec<i64> = (0..1000).collect();
        group.bench_function("native_std_vec_clone_push", |benchmark| {
            benchmark.iter(|| {
                let v = black_box(&native_vec);
                let elem = black_box(42_i64);
                for _ in 0..BATCH_LEN {
                    let mut cloned = v.clone();
                    cloned.push(elem);
                    black_box(cloned);
                }
            });
        });

        let pvec = make_int_persistent_vector(1000);
        group.bench_function("native_persistent_vector_push", |benchmark| {
            benchmark.iter(|| {
                let v = black_box(&pvec);
                let elem = Arc::new(RuntimeValue::Integer(black_box(42)));
                for _ in 0..BATCH_LEN {
                    let next = v.push(elem.clone());
                    black_box(next);
                }
            });
        });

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
        set_slot(&mut task, 0, RuntimeValue::Vector(pvec));
        set_slot(&mut task, 1, RuntimeValue::Integer(42));
        assert_runs_finished(&mut task);

        group.bench_function("runtime_task", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });

        group.finish();
    }

    // VectorGet on 1000-element vector
    {
        let mut group = criterion.benchmark_group("vs_native/instructions/vector_get_1000");
        group.throughput(Throughput::Elements(BATCH_LEN as u64));

        let native_vec: Vec<i64> = (0..1000).collect();
        group.bench_function("native_std_vec_get", |benchmark| {
            benchmark.iter(|| {
                let v = black_box(&native_vec);
                let idx = black_box(500_usize);
                for _ in 0..BATCH_LEN {
                    black_box(v.get(idx).copied());
                }
            });
        });

        let pvec = make_int_persistent_vector(1000);
        group.bench_function("native_persistent_vector_get", |benchmark| {
            benchmark.iter(|| {
                let v = black_box(&pvec);
                let idx = black_box(500_usize);
                for _ in 0..BATCH_LEN {
                    black_box(v.get(idx));
                }
            });
        });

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
        set_slot(&mut task, 0, RuntimeValue::Vector(pvec));
        set_slot(&mut task, 1, RuntimeValue::Integer(500));
        assert_runs_finished(&mut task);

        group.bench_function("runtime_task", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });

        group.finish();
    }

    // UnwrapSome
    compare_instruction_batch(
        criterion,
        "vs_native/instructions/unwrap_some",
        Instruction::Call {
            function_name: Functions::UnwrapSome,
            generic_arguments: Box::new([]),
            inputs: vec![0],
            outputs: vec![1],
        },
        &[(
            0,
            RuntimeValue::Option(Some(Arc::new(RuntimeValue::Integer(42)))),
        )],
        2,
        || {
            let opt = black_box(Some(42_i64));
            for _ in 0..BATCH_LEN {
                let out = match opt {
                    Some(v) => Ok(v),
                    None => Err(()),
                };
                let _ = black_box(out);
            }
        },
    );
}

fn bench_special_calls_vs_native(criterion: &mut Criterion) {
    // ReadGlobalMemory vs native DashMap::try_get
    {
        let mut group = criterion.benchmark_group("vs_native/instructions/read_global_memory");
        group.throughput(Throughput::Elements(BATCH_LEN as u64));

        let map = make_global_memory(&[("game", "score", RuntimeValue::Integer(100))]);
        let ns_arc: Arc<str> = Arc::from("game");
        let key_arc: Arc<str> = Arc::from("score");

        group.bench_function("native_dashmap_try_get", |benchmark| {
            benchmark.iter(|| {
                for _ in 0..BATCH_LEN {
                    let key = (Namespace(ns_arc.clone()), Identifier(key_arc.clone()));
                    let res = match map.try_get(&key) {
                        TryResult::Present(v) => Ok(v.value().clone()),
                        _ => Err("absent"),
                    };
                    let _ = black_box(res);
                }
            });
        });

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
        set_slot(&mut task, 0, RuntimeValue::String(ns_arc));
        set_slot(&mut task, 1, RuntimeValue::String(key_arc));
        assert_runs_finished(&mut task);

        group.bench_function("runtime_task", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });

        group.finish();
    }

    // WriteGlobalMemory vs native DashMap::try_entry + namespace scan
    {
        let mut group = criterion.benchmark_group("vs_native/instructions/write_global_memory");
        group.throughput(Throughput::Elements(BATCH_LEN as u64));

        let map = make_global_memory(&[("game", "score", RuntimeValue::Integer(0))]);
        let namespaces = make_namespaces(&["game"]);
        let ns_arc: Arc<str> = Arc::from("game");
        let key_arc: Arc<str> = Arc::from("score");

        group.bench_function("native_dashmap_try_entry", |benchmark| {
            benchmark.iter(|| {
                for _ in 0..BATCH_LEN {
                    if namespaces
                        .iter()
                        .any(|allowed| allowed.0.as_ref() == ns_arc.as_ref())
                    {
                        let key = (Namespace(ns_arc.clone()), Identifier(key_arc.clone()));
                        if let Some(entry) = map.try_entry(key) {
                            entry.insert(RuntimeValue::Integer(99));
                        }
                    }
                }
            });
        });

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
            map.clone(),
            namespaces,
            make_disconnected_sender(),
        );
        set_slot(&mut task, 0, RuntimeValue::String(ns_arc));
        set_slot(&mut task, 1, RuntimeValue::String(key_arc));
        set_slot(&mut task, 2, RuntimeValue::Integer(99));
        assert_runs_finished(&mut task);

        group.bench_function("runtime_task", |benchmark| {
            benchmark.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });

        group.finish();
    }
}

pub fn bench_instructions_vs_native(criterion: &mut Criterion) {
    bench_bind_vs_native(criterion);
    bench_int_arithmetic_vs_native(criterion);
    bench_float_and_logic_vs_native(criterion);
    bench_string_vs_native(criterion);
    bench_vector_and_wrapper_vs_native(criterion);
    bench_special_calls_vs_native(criterion);
}
