//! Internal VM subsystem combining instruction definitions, type representation,
//! lowering/verification passes, task execution, and cooperative scheduling.

mod event;
pub mod instruction;
mod macros;
mod runtime_task;
mod scheduler;
pub mod types;
mod verifier;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use dashmap::DashMap;
    use state_game_core::Namespace;

    use super::{
        event::{RuntimeTaskYield, TrapReason},
        instruction::{Functions, Instruction, Literal, SpecialFunctions},
        scheduler::{Scheduler, SchedulerOption},
        types::{
            ConcreteType, ConcreteTypeInterner, GenericTypeInterner, PrimitiveType, RuntimeValue,
            TypeExpression,
        },
        verifier::{
            instruction_verifier::{InstructionVerifier, VerifyError},
            preprocessing::Preprocessing,
            virtual_machine_instruction_metadata::{
                ConcreteFunctionMetadata, ExpressionFunctionMetadata,
            },
        },
    };

    fn int_type() -> ConcreteType {
        ConcreteType::Primitive(PrimitiveType::Integer)
    }

    fn str_type() -> ConcreteType {
        ConcreteType::Primitive(PrimitiveType::String)
    }

    fn bool_type() -> ConcreteType {
        ConcreteType::Primitive(PrimitiveType::Boolean)
    }

    fn unit_type() -> ConcreteType {
        ConcreteType::Primitive(PrimitiveType::Unit)
    }

    fn make_scheduler(
        functions: Vec<(
            ConcreteFunctionMetadata,
            Arc<[super::instruction::ConcreteInstruction]>,
        )>,
        allowed_namespaces: Vec<&str>,
    ) -> Scheduler {
        let namespaces: Arc<[Namespace]> = allowed_namespaces
            .into_iter()
            .map(|s| Namespace(Arc::from(s)))
            .collect();
        Scheduler::new(functions, Arc::new(DashMap::new()), namespaces)
    }

    /// Verifies verifier/runtime parity for `VectorNew`, `VectorPush`, `VectorGet`,
    /// `StringToInteger`, `StringToFloat`, and `StringToBoolean`.
    #[test]
    fn test_vector_and_string_parsing_match_verifier_and_runtime() {
        let mut concrete_interner = ConcreteTypeInterner::new();
        let vec_int_id = concrete_interner.intern(int_type());
        let vec_int_ty = ConcreteType::Vector(vec_int_id);
        let opt_int_id = concrete_interner.intern(int_type());
        let opt_int_ty = ConcreteType::Option(opt_int_id);
        let opt_float_id = concrete_interner.intern(ConcreteType::Primitive(PrimitiveType::Float));
        let opt_float_ty = ConcreteType::Option(opt_float_id);
        let opt_bool_id = concrete_interner.intern(bool_type());
        let opt_bool_ty = ConcreteType::Option(opt_bool_id);

        let metadata = ConcreteFunctionMetadata {
            function_identifier: 1,
            sub_function_identifier: 0,
            slot_types: vec![
                vec_int_ty.clone(),
                int_type(),
                int_type(),
                int_type(),
                str_type(),
                opt_int_ty,
                bool_type(),
                int_type(),
                str_type(),
                opt_float_ty,
                str_type(),
                opt_bool_ty,
            ],
            input_types: vec![],
            output_types: vec![],
        };

        let instructions: Arc<[super::instruction::ConcreteInstruction]> = Arc::from(vec![
            Instruction::Call {
                function_name: Functions::VectorNew,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![],
                output: 0,
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(42),
            },
            Instruction::Call {
                function_name: Functions::VectorPush,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![0, 1],
                output: 0,
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Call {
                function_name: Functions::VectorGet,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![0, 2],
                output: 3,
            },
            Instruction::Bind {
                slot: 4,
                type_name: PrimitiveType::String,
                value: Literal::String("123".to_string()),
            },
            Instruction::Call {
                function_name: Functions::StringToInteger,
                generic_arguments: Box::new([]),
                inputs: vec![4],
                output: 5,
            },
            Instruction::Call {
                function_name: Functions::IsSome,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![5],
                output: 6,
            },
            Instruction::Call {
                function_name: Functions::UnwrapSome,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![5],
                output: 7,
            },
            Instruction::Bind {
                slot: 8,
                type_name: PrimitiveType::String,
                value: Literal::String("3.5".to_string()),
            },
            Instruction::Call {
                function_name: Functions::StringToFloat,
                generic_arguments: Box::new([]),
                inputs: vec![8],
                output: 9,
            },
            Instruction::Bind {
                slot: 10,
                type_name: PrimitiveType::String,
                value: Literal::String("true".to_string()),
            },
            Instruction::Call {
                function_name: Functions::StringToBoolean,
                generic_arguments: Box::new([]),
                inputs: vec![10],
                output: 11,
            },
        ]);

        let functions = vec![(metadata, instructions)];
        let verifier = InstructionVerifier::new(
            Arc::from(functions.clone()),
            GenericTypeInterner::new(),
            concrete_interner,
        );
        assert_eq!(verifier.verify(), vec![]);

        let mut scheduler = make_scheduler(functions, vec![]);
        let task_id = scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert!(traps.is_empty(), "unexpected traps: {traps:?}");
        assert!(scheduler.is_idle());

        let slots = scheduler.read_slots(task_id).unwrap();
        assert_eq!(*slots[3].integer(), 42);
        assert!(*slots[6].boolean());
        assert_eq!(*slots[7].integer(), 123);
        assert!(matches!(&*slots[9], RuntimeValue::Option(Some(v)) if *v.float() == 3.5));
        assert!(matches!(&*slots[11], RuntimeValue::Option(Some(v)) if *v.boolean()));
    }

    /// Verifies that `DefinedCall` preserves out-of-order and duplicate argument slots
    /// and that `resume_call` overwrites destination slots without shifting indices.
    #[test]
    fn test_defined_call_preserves_order_duplicates_and_resume_overwrite() {
        let parent_meta = ConcreteFunctionMetadata {
            function_identifier: 1,
            sub_function_identifier: 0,
            slot_types: vec![int_type(), str_type(), int_type(), int_type(), int_type()],
            input_types: vec![],
            output_types: vec![],
        };
        let parent_instrs: Arc<[super::instruction::ConcreteInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(10),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::String,
                value: Literal::String("hello".to_string()),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(999),
            },
            Instruction::Bind {
                slot: 4,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(777),
            },
            Instruction::DefinedCall {
                function_identifier: 2,
                generic_arguments: Box::new([]),
                inputs: vec![1, 0, 0],
                outputs: vec![3],
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![3, 4],
                output: 2,
            },
        ]);

        let callee_meta = ConcreteFunctionMetadata {
            function_identifier: 2,
            sub_function_identifier: 0,
            slot_types: vec![
                str_type(),
                int_type(),
                int_type(),
                int_type(),
                str_type(),
                int_type(),
                int_type(),
                int_type(),
            ],
            input_types: vec![str_type(), int_type(), int_type()],
            output_types: vec![int_type()],
        };
        let callee_instrs: Arc<[super::instruction::ConcreteInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 3,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::GetInputSlot,
                generic_arguments: Box::new([str_type()]),
                inputs: vec![3],
                output: 4,
            },
            Instruction::Call {
                function_name: Functions::StringLength,
                generic_arguments: Box::new([]),
                inputs: vec![4],
                output: 5,
            },
            Instruction::Bind {
                slot: 3,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::GetInputSlot,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![3],
                output: 6,
            },
            Instruction::Bind {
                slot: 3,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(2),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::GetInputSlot,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![3],
                output: 7,
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![5, 6],
                output: 5,
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![5, 7],
                output: 5,
            },
            Instruction::ReturnDefinedCall {
                function_identifier: 2,
                outputs: vec![5],
            },
        ]);

        let functions = vec![(parent_meta, parent_instrs), (callee_meta, callee_instrs)];
        let verifier = InstructionVerifier::new(
            Arc::from(functions.clone()),
            GenericTypeInterner::new(),
            ConcreteTypeInterner::new(),
        );
        assert_eq!(verifier.verify(), vec![]);

        let mut scheduler = make_scheduler(functions, vec![]);
        let parent_id = scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert!(traps.is_empty(), "unexpected traps: {traps:?}");
        assert!(scheduler.is_idle());

        let slots = scheduler.read_slots(parent_id).unwrap();
        assert_eq!(slots.len(), 5);
        assert_eq!(*slots[3].integer(), 25);
        assert_eq!(*slots[4].integer(), 777);
        assert_eq!(*slots[2].integer(), 25 + 777);
    }

    /// Verifies that values written to `output_slots` are forwarded directly into
    /// a chained task's `input_slots` via `Scheduler::spawn_from_output`.
    #[test]
    fn test_output_slots_forwarded_to_next_task_input_slots() {
        let mut concrete_interner = ConcreteTypeInterner::new();
        let res_unit_str = ConcreteType::Result {
            ok: concrete_interner.intern(unit_type()),
            err: concrete_interner.intern(str_type()),
        };

        let producer_meta = ConcreteFunctionMetadata {
            function_identifier: 1,
            sub_function_identifier: 0,
            slot_types: vec![int_type(), str_type(), int_type(), res_unit_str.clone()],
            input_types: vec![],
            output_types: vec![],
        };
        let producer_instrs: Arc<[super::instruction::ConcreteInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::String,
                value: Literal::String("ok_val".to_string()),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteOutputSlot,
                generic_arguments: Box::new([str_type()]),
                inputs: vec![0, 1],
                output: 3,
            },
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(55),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteOutputSlot,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![0, 2],
                output: 3,
            },
        ]);

        let consumer_meta = ConcreteFunctionMetadata {
            function_identifier: 2,
            sub_function_identifier: 0,
            slot_types: vec![int_type(), str_type(), int_type()],
            input_types: vec![],
            output_types: vec![],
        };
        let consumer_instrs: Arc<[super::instruction::ConcreteInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::GetInputSlot,
                generic_arguments: Box::new([str_type()]),
                inputs: vec![0],
                output: 1,
            },
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(1),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::GetInputSlot,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![0],
                output: 2,
            },
        ]);

        let functions = vec![
            (producer_meta, producer_instrs),
            (consumer_meta, consumer_instrs),
        ];
        let verifier = InstructionVerifier::new(
            Arc::from(functions.clone()),
            GenericTypeInterner::new(),
            concrete_interner,
        );
        assert_eq!(verifier.verify(), vec![]);

        let mut scheduler = make_scheduler(functions, vec![]);
        let producer_id = scheduler.spawn(1, vec![]).unwrap();
        assert!(scheduler.tick(SchedulerOption::default()).is_empty());

        let producer_outputs = scheduler.read_output_slots(producer_id).unwrap();
        assert_eq!(producer_outputs.len(), 2);
        assert_eq!(producer_outputs[0].string().as_ref(), "ok_val");
        assert_eq!(*producer_outputs[1].integer(), 55);

        let consumer_id = scheduler.spawn_from_output(2, producer_id).unwrap();
        assert!(scheduler.tick(SchedulerOption::default()).is_empty());

        let consumer_slots = scheduler.read_slots(consumer_id).unwrap();
        assert_eq!(consumer_slots[1].string().as_ref(), "ok_val");
        assert_eq!(*consumer_slots[2].integer(), 55);
    }

    /// Verifies that reading an uninitialized slot across an untaken branch traps with
    /// `UninitializedSlotTrap` and that `InstructionVerifier` catches mismatched
    /// `ReturnDefinedCall.function_identifier`.
    #[test]
    fn test_uninitialized_slot_trap_and_return_function_mismatch() {
        let meta = ConcreteFunctionMetadata {
            function_identifier: 1,
            sub_function_identifier: 0,
            slot_types: vec![bool_type(), int_type(), int_type()],
            input_types: vec![],
            output_types: vec![int_type()],
        };
        let instrs: Arc<[super::instruction::ConcreteInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Boolean,
                value: Literal::Boolean(false),
            },
            Instruction::ConditionalJump {
                condition: 0,
                true_target_position: 2,
                false_target_position: 3,
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(10),
            },
            Instruction::Call {
                function_name: Functions::AddInteger,
                generic_arguments: Box::new([]),
                inputs: vec![1, 1],
                output: 2,
            },
            Instruction::ReturnDefinedCall {
                function_identifier: 2,
                outputs: vec![2],
            },
        ]);

        let other_meta = ConcreteFunctionMetadata {
            function_identifier: 2,
            sub_function_identifier: 0,
            slot_types: vec![int_type()],
            input_types: vec![],
            output_types: vec![int_type()],
        };

        let functions = vec![(meta, instrs), (other_meta, Arc::from(vec![]))];

        let verifier = InstructionVerifier::new(
            Arc::from(functions.clone()),
            GenericTypeInterner::new(),
            ConcreteTypeInterner::new(),
        );
        let errors = verifier.verify();
        assert!(errors.contains(&VerifyError::ReturnFunctionMismatch {
            instruction_pointer: 4,
            expected: 1,
            found: 2,
        }));

        let mut scheduler = make_scheduler(functions, vec![]);
        scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert_eq!(traps.len(), 1);
        assert!(matches!(
            traps[0].1.reason,
            TrapReason::UninitializedSlotTrap { slot: 1 }
        ));
    }

    /// Verifies that a child task trap propagates up to its waiting parent task
    /// as `TrapReason::ChildTaskTrapped`.
    #[test]
    fn test_child_trap_propagates_to_parent() {
        let parent_meta = ConcreteFunctionMetadata {
            function_identifier: 1,
            sub_function_identifier: 0,
            slot_types: vec![int_type()],
            input_types: vec![],
            output_types: vec![],
        };
        let parent_instrs: Arc<[super::instruction::ConcreteInstruction]> =
            Arc::from(vec![Instruction::DefinedCall {
                function_identifier: 2,
                generic_arguments: Box::new([]),
                inputs: vec![],
                outputs: vec![0],
            }]);

        let child_meta = ConcreteFunctionMetadata {
            function_identifier: 2,
            sub_function_identifier: 0,
            slot_types: vec![int_type(), int_type(), int_type()],
            input_types: vec![],
            output_types: vec![int_type()],
        };
        let child_instrs: Arc<[super::instruction::ConcreteInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(10),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Call {
                function_name: Functions::DivInteger,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                output: 2,
            },
            Instruction::ReturnDefinedCall {
                function_identifier: 2,
                outputs: vec![2],
            },
        ]);

        let mut scheduler = make_scheduler(
            vec![(parent_meta, parent_instrs), (child_meta, child_instrs)],
            vec![],
        );
        let parent_id = scheduler.spawn(1, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());

        assert!(scheduler.is_idle());
        assert_eq!(traps.len(), 2);
        assert!(matches!(traps[0].1.reason, TrapReason::DivisionByZero));
        assert_eq!(traps[1].0, parent_id);
        assert!(matches!(
            traps[1].1.reason,
            TrapReason::ChildTaskTrapped { .. }
        ));
    }

    /// Verifies instruction step budget enforcement on an infinite `Jump` loop
    /// and namespace write permission enforcement in `WriteGlobalMemory`.
    #[test]
    fn test_instruction_budget_stops_infinite_loop_and_global_memory_permission() {
        let mut concrete_interner = ConcreteTypeInterner::new();
        let res_unit_str = ConcreteType::Result {
            ok: concrete_interner.intern(unit_type()),
            err: concrete_interner.intern(str_type()),
        };

        let loop_meta = ConcreteFunctionMetadata {
            function_identifier: 1,
            sub_function_identifier: 0,
            slot_types: vec![],
            input_types: vec![],
            output_types: vec![],
        };
        let loop_instrs: Arc<[super::instruction::ConcreteInstruction]> =
            Arc::from(vec![Instruction::Jump { target_position: 0 }]);

        let mem_meta = ConcreteFunctionMetadata {
            function_identifier: 2,
            sub_function_identifier: 0,
            slot_types: vec![
                str_type(),
                str_type(),
                int_type(),
                res_unit_str.clone(),
                res_unit_str,
            ],
            input_types: vec![],
            output_types: vec![],
        };
        let mem_instrs: Arc<[super::instruction::ConcreteInstruction]> = Arc::from(vec![
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::String,
                value: Literal::String("allowed_ns".to_string()),
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::String,
                value: Literal::String("k".to_string()),
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(7),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteGlobalMemory,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![0, 1, 2],
                output: 3,
            },
            Instruction::Bind {
                slot: 0,
                type_name: PrimitiveType::String,
                value: Literal::String("forbidden_ns".to_string()),
            },
            Instruction::SpecialCall {
                function_name: SpecialFunctions::WriteGlobalMemory,
                generic_arguments: Box::new([int_type()]),
                inputs: vec![0, 1, 2],
                output: 4,
            },
        ]);

        let mut scheduler = make_scheduler(
            vec![(loop_meta, loop_instrs), (mem_meta, mem_instrs)],
            vec!["allowed_ns"],
        );
        scheduler.spawn(1, vec![]).unwrap();
        let mut opt = SchedulerOption::default();
        opt.max_instructions_per_run = Some(50);
        let traps = scheduler.tick(opt);
        assert_eq!(traps.len(), 1);
        assert!(matches!(
            traps[0].1.reason,
            TrapReason::InstructionBudgetExceeded {
                executed: 50,
                limit: 50
            }
        ));

        let mem_id = scheduler.spawn(2, vec![]).unwrap();
        let mem_traps = scheduler.tick(SchedulerOption::default());
        assert!(mem_traps.is_empty());
        let mem_slots = scheduler.read_slots(mem_id).unwrap();
        assert!(matches!(&*mem_slots[3], RuntimeValue::Result(Ok(_))));
        assert!(matches!(
            &*mem_slots[4],
            RuntimeValue::Result(Err(msg)) if msg.string().as_ref() == "permission denied"
        ));
    }

    /// Verifies end-to-end lowering (`Preprocessing`), static checks (`InstructionVerifier`),
    /// and execution (`Scheduler`) for a generic vector program.
    #[test]
    fn test_preprocessing_to_verifier_to_scheduler_pipeline() {
        let mut expr_interner = GenericTypeInterner::new();
        let vec_int_expr = TypeExpression::Vector(
            expr_interner.intern(TypeExpression::Primitive(PrimitiveType::Integer)),
        );

        let expr_meta = ExpressionFunctionMetadata {
            function_identifier: 10,
            slot_types: vec![
                vec_int_expr,
                TypeExpression::Primitive(PrimitiveType::Integer),
                TypeExpression::Primitive(PrimitiveType::Integer),
                TypeExpression::Primitive(PrimitiveType::Integer),
            ],
            input_types: vec![],
            output_types: vec![TypeExpression::Primitive(PrimitiveType::Integer)],
        };
        let expr_instrs: Arc<[super::instruction::ExpressionInstruction]> = Arc::from(vec![
            Instruction::Call {
                function_name: Functions::VectorNew,
                generic_arguments: Box::new([TypeExpression::Primitive(PrimitiveType::Integer)]),
                inputs: vec![],
                output: 0,
            },
            Instruction::Bind {
                slot: 1,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(99),
            },
            Instruction::Call {
                function_name: Functions::VectorPush,
                generic_arguments: Box::new([]),
                inputs: vec![0, 1],
                output: 0,
            },
            Instruction::Bind {
                slot: 2,
                type_name: PrimitiveType::Integer,
                value: Literal::Integer(0),
            },
            Instruction::Call {
                function_name: Functions::VectorGet,
                generic_arguments: Box::new([]),
                inputs: vec![0, 2],
                output: 3,
            },
            Instruction::ReturnDefinedCall {
                function_identifier: 10,
                outputs: vec![3],
            },
        ]);

        let input_program = vec![(expr_meta, expr_instrs)];
        let (concrete_program, generic_interner, concrete_interner) =
            Preprocessing::with_interner(&input_program, expr_interner).preprocess();

        let verifier = InstructionVerifier::new(
            Arc::from(concrete_program.clone()),
            generic_interner,
            concrete_interner,
        );
        assert_eq!(verifier.verify(), vec![]);

        let mut scheduler = make_scheduler(concrete_program, vec![]);
        let tid = scheduler.spawn(10, vec![]).unwrap();
        let traps = scheduler.tick(SchedulerOption::default());
        assert!(traps.is_empty());
        assert_eq!(*scheduler.read_output_slots(tid).unwrap()[0].integer(), 99);

        let _ = RuntimeTaskYield::Finished;
    }
}
