//! Internal VM subsystem combining instruction definitions, type representation,
//! lowering/verification passes, task execution, and cooperative scheduling.

pub mod event;
pub mod instruction;
mod macros;
pub mod runtime_task;
mod scheduler;
pub mod types;
mod verifier;

#[cfg(test)]
mod test;
