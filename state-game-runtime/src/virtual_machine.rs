//! Internal VM subsystem combining instruction definitions, type representation,
//! lowering/verification passes, task execution, and cooperative scheduling.

mod event;
mod instruction;
mod macros;
mod runtime_task;
mod scheduler;
pub mod types;
mod verifier;

#[cfg(test)]
mod test;
