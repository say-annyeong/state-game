use std::{hint::black_box, sync::Arc};

use criterion::{BatchSize, BenchmarkId, Criterion, Throughput};
use dashmap::DashMap;
use state_game_core::{Identifier, Namespace};
use state_game_runtime::virtual_machine::{
    event::RuntimeTaskYield,
    instruction::{ConcreteInstruction, Functions, Instruction, Literal},
    runtime_task::RuntimeTask,
    types::{PrimitiveType, RuntimeValue},
};

use super::helpers::{
    BenchInstruction, assert_runs_finished, make_disconnected_sender, make_task, set_slot,
};

const SCALING_SIZES: [usize; 11] = [1, 4, 8, 16, 32, 64, 128, 256, 512, 1_024, 4_096];
const ACCESS_BATCH_SIZES: [usize; 4] = [1, 64, 256, 1_024];

#[derive(Clone, Copy)]
enum Pattern {
    SameAdd,
    AlternatingAddMul,
    Mixed,
}

fn call(function_name: Functions, inputs: &[u64], output: u64) -> BenchInstruction {
    Instruction::Call {
        function_name,
        generic_arguments: Box::new([]),
        inputs: inputs.to_vec(),
        outputs: vec![output],
    }
}

fn instructions_for_pattern(pattern: Pattern, count: usize) -> Vec<BenchInstruction> {
    (0..count)
        .map(|index| match pattern {
            Pattern::SameAdd => call(Functions::AddInteger, &[0, 1], 2),
            Pattern::AlternatingAddMul if index % 2 == 0 => call(Functions::AddInteger, &[0, 1], 2),
            Pattern::AlternatingAddMul => call(Functions::MulInteger, &[0, 1], 2),
            Pattern::Mixed => match index % 5 {
                0 => call(Functions::AddInteger, &[0, 1], 2),
                1 => call(Functions::MulInteger, &[0, 1], 2),
                2 => call(Functions::LessThanInteger, &[0, 1], 3),
                3 => Instruction::Bind {
                    slot: 4,
                    type_name: PrimitiveType::Boolean,
                    value: Literal::Boolean(true),
                },
                _ => Instruction::ConditionalJump {
                    condition: 3,
                    true_target_position: index + 1,
                    false_target_position: index + 1,
                },
            },
        })
        .collect()
}

fn make_pattern_task(pattern: Pattern, count: usize) -> RuntimeTask {
    let mut task = make_task(instructions_for_pattern(pattern, count), 5);
    set_slot(&mut task, 0, RuntimeValue::Integer(6));
    set_slot(&mut task, 1, RuntimeValue::Integer(7));
    assert_runs_finished(&mut task);
    task
}

fn native_pattern(pattern: Pattern, count: usize) {
    let left = black_box(6_i64);
    let right = black_box(7_i64);
    let mut output = 0_i64;
    let mut comparison = false;
    for index in 0..count {
        match pattern {
            Pattern::SameAdd => output = black_box(left.wrapping_add(right)),
            Pattern::AlternatingAddMul if index % 2 == 0 => {
                output = black_box(left.wrapping_add(right));
            }
            Pattern::AlternatingAddMul => output = black_box(left.wrapping_mul(right)),
            Pattern::Mixed => match index % 5 {
                0 => output = black_box(left.wrapping_add(right)),
                1 => output = black_box(left.wrapping_mul(right)),
                2 => comparison = black_box(left < right),
                3 => output = black_box(index as i64),
                _ => output = black_box(if comparison { left } else { right }),
            },
        }
    }
    black_box(output);
}

fn bench_empty_task(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("vs_native/vm_core/empty_task");
    group.bench_function("native_empty", |b| {
        b.iter(|| black_box(()));
    });

    let mut task = make_task(Vec::new(), 0);
    assert_runs_finished(&mut task);
    group.bench_function("runtime_task", |b| {
        b.iter(|| {
            task.instruction_pointer = 0;
            let _ = black_box(task.run_until_yield());
        });
    });
    group.finish();
}

fn bench_dispatch_patterns(criterion: &mut Criterion) {
    // Call/Bind use the normal Advance path; their timing also includes opcode and
    // value/slot work because this instruction set has no side-effect-free NOP.
    let mut group = criterion.benchmark_group("vs_native/vm_core/instruction_patterns");
    for count in SCALING_SIZES {
        group.throughput(Throughput::Elements(count as u64));
        for (name, pattern) in [
            ("same_add", Pattern::SameAdd),
            ("alternating_add_mul", Pattern::AlternatingAddMul),
            ("mixed", Pattern::Mixed),
        ] {
            group.bench_with_input(
                BenchmarkId::new(format!("native_{name}"), count),
                &count,
                |b, &n| b.iter(|| native_pattern(pattern, n)),
            );

            let mut task = make_pattern_task(pattern, count);
            group.bench_with_input(
                BenchmarkId::new(format!("runtime_task_{name}"), count),
                &count,
                |b, _| {
                    b.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }
    }
    group.finish();
}

fn bench_jump_dispatch_proxy(criterion: &mut Criterion) {
    // The instruction set has no NOP. Forward Jump measures dispatch plus
    // jump logging/control-flow work, so it is deliberately not labelled NOP.
    let mut group = criterion.benchmark_group("vs_native/vm_core/forward_jump_proxy");
    for count in [64_usize, 256, 1_024] {
        group.throughput(Throughput::Elements(count as u64));
        let instructions = (0..count)
            .map(|index| Instruction::Jump {
                target_position: index + 1,
            })
            .collect();
        let mut task = make_task(instructions, 0);
        assert_runs_finished(&mut task);
        group.bench_with_input(BenchmarkId::new("runtime_task", count), &count, |b, _| {
            b.iter(|| {
                task.instruction_pointer = 0;
                let _ = black_box(task.run_until_yield());
            });
        });
    }
    group.finish();
}

fn slot_read_instruction(same_slot: bool) -> BenchInstruction {
    // There is no standalone local-read opcode; AddInteger exercises slot reads,
    // dispatch, and a result write together.
    call(
        Functions::AddInteger,
        if same_slot { &[0, 0] } else { &[0, 1] },
        2,
    )
}

fn bench_slot_access(criterion: &mut Criterion) {
    let mut reads = criterion.benchmark_group("vs_native/slots/read_local_integer");
    for count in ACCESS_BATCH_SIZES {
        reads.throughput(Throughput::Elements(count as u64));
        for same_slot in [true, false] {
            let label = if same_slot {
                "same_slot"
            } else {
                "different_slots"
            };
            let left = black_box(6_i64);
            let right = black_box(7_i64);
            reads.bench_with_input(
                BenchmarkId::new(format!("native_{label}"), count),
                &count,
                |b, &n| {
                    b.iter(|| {
                        for _ in 0..n {
                            let (a, c) = if same_slot {
                                (left, left)
                            } else {
                                (left, right)
                            };
                            black_box(a.wrapping_add(c));
                        }
                    });
                },
            );

            let mut task = make_task(
                std::iter::repeat_n(slot_read_instruction(same_slot), count).collect(),
                3,
            );
            set_slot(&mut task, 0, RuntimeValue::Integer(6));
            set_slot(&mut task, 1, RuntimeValue::Integer(7));
            assert_runs_finished(&mut task);
            reads.bench_with_input(
                BenchmarkId::new(format!("runtime_task_{label}"), count),
                &count,
                |b, _| {
                    b.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }
    }
    reads.finish();

    let mut writes = criterion.benchmark_group("vs_native/slots/write_local_integer");
    for count in ACCESS_BATCH_SIZES {
        writes.throughput(Throughput::Elements(count as u64));
        for same_slot in [true, false] {
            let label = if same_slot {
                "same_slot"
            } else {
                "different_slots"
            };
            writes.bench_with_input(
                BenchmarkId::new(format!("native_{label}"), count),
                &count,
                |b, &n| {
                    b.iter(|| {
                        let mut slots = [0_i64; 2];
                        for index in 0..n {
                            let slot = if same_slot { 0 } else { index % 2 };
                            slots[slot] = black_box(42_i64);
                        }
                        black_box(slots);
                    });
                },
            );

            let instructions = (0..count)
                .map(|index| Instruction::Bind {
                    slot: if same_slot { 0 } else { (index % 2) as u64 },
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(42),
                })
                .collect();
            let mut task = make_task(instructions, 2);
            assert_runs_finished(&mut task);
            writes.bench_with_input(
                BenchmarkId::new(format!("runtime_task_{label}"), count),
                &count,
                |b, _| {
                    b.iter(|| {
                        task.instruction_pointer = 0;
                        let _ = black_box(task.run_until_yield());
                    });
                },
            );
        }
    }
    writes.finish();
}

#[derive(Clone, Copy)]
enum BranchPattern {
    AlwaysTrue,
    AlwaysFalse,
    Alternating,
}

fn branch_task(count: usize, pattern: BranchPattern) -> RuntimeTask {
    let (initial, after_true, after_false) = match pattern {
        BranchPattern::AlwaysTrue => (true, true, false),
        BranchPattern::AlwaysFalse => (false, true, false),
        BranchPattern::Alternating => (true, false, true),
    };
    let instructions = vec![
        Instruction::ConditionalJump {
            condition: 0,
            true_target_position: 1,
            false_target_position: 3,
        },
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Boolean,
            value: Literal::Boolean(after_true),
        },
        Instruction::Jump { target_position: 5 },
        Instruction::Bind {
            slot: 0,
            type_name: PrimitiveType::Boolean,
            value: Literal::Boolean(after_false),
        },
        Instruction::Jump { target_position: 5 },
        call(Functions::AddInteger, &[1, 2], 1),
        call(Functions::LessThanInteger, &[1, 3], 4),
        Instruction::ConditionalJump {
            condition: 4,
            true_target_position: 0,
            false_target_position: 8,
        },
        Instruction::Bind {
            slot: 5,
            type_name: PrimitiveType::Integer,
            value: Literal::Integer(count as i64),
        },
    ];
    let mut task = make_task(instructions, 6);
    set_slot(&mut task, 0, RuntimeValue::Boolean(initial));
    set_slot(&mut task, 1, RuntimeValue::Integer(0));
    set_slot(&mut task, 2, RuntimeValue::Integer(1));
    set_slot(&mut task, 3, RuntimeValue::Integer(count as i64));
    assert_runs_finished(&mut task);
    assert_eq!(*task.slots[1].integer(), count as i64);
    let expected_final_condition = match pattern {
        BranchPattern::AlwaysTrue => true,
        BranchPattern::AlwaysFalse => false,
        BranchPattern::Alternating => count % 2 == 0,
    };
    assert_eq!(*task.slots[0].boolean(), expected_final_condition);
    task
}

fn native_branches(count: usize, pattern: BranchPattern) {
    let mut condition = !matches!(pattern, BranchPattern::AlwaysFalse);
    let mut result = 0_i64;
    for _ in 0..count {
        result = black_box(if black_box(condition) { 1 } else { 0 });
        condition = match pattern {
            BranchPattern::AlwaysTrue => true,
            BranchPattern::AlwaysFalse => false,
            BranchPattern::Alternating => !condition,
        };
    }
    black_box(result);
}

fn bench_conditional_branches(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("vs_native/control_flow/conditional_branch");
    for count in [64_usize, 1_024] {
        group.throughput(Throughput::Elements(count as u64));
        for (label, pattern) in [
            ("always_true", BranchPattern::AlwaysTrue),
            ("always_false", BranchPattern::AlwaysFalse),
            ("alternating", BranchPattern::Alternating),
        ] {
            group.bench_with_input(
                BenchmarkId::new(format!("native_{label}"), count),
                &count,
                |b, &n| b.iter(|| native_branches(n, pattern)),
            );
            group.bench_with_input(
                BenchmarkId::new(format!("runtime_task_{label}"), count),
                &count,
                |b, _| {
                    // Recreate the toggling condition/counter outside the timed routine.
                    b.iter_batched_ref(
                        || branch_task(count, pattern),
                        |task| {
                            let _ = black_box(task.run_until_yield());
                        },
                        BatchSize::SmallInput,
                    );
                },
            );
        }
    }
    group.finish();
}

fn bench_budget_checks(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("vs_native/vm_execution/budget_check");
    for count in [64_usize, 256, 1_024] {
        group.throughput(Throughput::Elements(count as u64));
        let instructions = || {
            std::iter::repeat_n(
                Instruction::Bind {
                    slot: 0,
                    type_name: PrimitiveType::Integer,
                    value: Literal::Integer(42),
                },
                count,
            )
            .collect::<Vec<_>>()
        };

        let mut unbudgeted = make_task(instructions(), 1);
        assert_runs_finished(&mut unbudgeted);
        group.bench_with_input(
            BenchmarkId::new("without_step_budget", count),
            &count,
            |b, _| {
                b.iter(|| {
                    unbudgeted.instruction_pointer = 0;
                    let _ = black_box(unbudgeted.run_until_yield());
                });
            },
        );

        let mut budgeted = make_task(instructions(), 1);
        assert_runs_finished(&mut budgeted);
        group.bench_with_input(
            BenchmarkId::new("step_budget_not_exhausted", count),
            &count,
            |b, _| {
                b.iter(|| {
                    budgeted.instruction_pointer = 0;
                    let _ =
                        black_box(budgeted.run_until_yield_with_budget(Some(count as u64), None));
                });
            },
        );
    }
    group.finish();
}

fn bench_task_creation_and_yield(criterion: &mut Criterion) {
    let mut creation = criterion.benchmark_group("vs_native/vm_execution/task_creation");
    let sender = make_disconnected_sender();
    let instructions: Arc<[ConcreteInstruction]> = Arc::from([]);
    let global_memory = Arc::new(DashMap::<(Namespace, Identifier), RuntimeValue>::new());
    let namespaces: Arc<[Namespace]> = Arc::from([]);
    for slots_size in [0_usize, 16, 128, 1_024] {
        creation.bench_with_input(
            BenchmarkId::new("runtime_new_task", slots_size),
            &slots_size,
            |b, &size| {
                b.iter(|| {
                    black_box(RuntimeTask::new(
                        sender.clone(),
                        1,
                        instructions.clone(),
                        global_memory.clone(),
                        namespaces.clone(),
                        size,
                    ));
                });
            },
        );
    }
    creation.finish();

    let mut group = criterion.benchmark_group("vs_native/vm_execution/yield_resume");
    let mut call_task = make_task(
        vec![Instruction::DefinedCall {
            function_identifier: 2,
            generic_arguments: Box::new([]),
            inputs: vec![],
            outputs: vec![0],
        }],
        1,
    );
    assert!(matches!(
        call_task.run_until_yield().unwrap(),
        RuntimeTaskYield::Call { .. }
    ));
    call_task.instruction_pointer = 0;
    group.bench_function("defined_call_yield", |b| {
        b.iter(|| {
            call_task.instruction_pointer = 0;
            let _ = black_box(call_task.run_until_yield());
        });
    });

    let mut return_task = make_task(
        vec![Instruction::ReturnDefinedCall {
            function_identifier: 2,
            outputs: vec![],
        }],
        0,
    );
    assert!(matches!(
        return_task.run_until_yield().unwrap(),
        RuntimeTaskYield::Return { .. }
    ));
    return_task.instruction_pointer = 0;
    group.bench_function("defined_return_yield", |b| {
        b.iter(|| {
            return_task.instruction_pointer = 0;
            let _ = black_box(return_task.run_until_yield());
        });
    });

    let mut resume_task = make_task(
        vec![Instruction::DefinedCall {
            function_identifier: 2,
            generic_arguments: Box::new([]),
            inputs: vec![],
            outputs: vec![0],
        }],
        1,
    );
    group.bench_function("call_yield_resume_and_finish", |b| {
        b.iter(|| {
            resume_task.instruction_pointer = 0;
            let yielded = resume_task.run_until_yield().unwrap();
            black_box(yielded);
            resume_task
                .resume_call([(0, Arc::new(RuntimeValue::Integer(42)))])
                .unwrap();
            let _ = black_box(resume_task.run_until_yield());
        });
    });
    group.finish();
}

pub fn bench_execution_overhead(criterion: &mut Criterion) {
    bench_empty_task(criterion);
    bench_dispatch_patterns(criterion);
    bench_jump_dispatch_proxy(criterion);
    bench_slot_access(criterion);
    bench_conditional_branches(criterion);
    bench_budget_checks(criterion);
    bench_task_creation_and_yield(criterion);
}
