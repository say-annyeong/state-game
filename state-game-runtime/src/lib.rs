#![allow(clippy::result_large_err)]
#![allow(clippy::type_complexity)]
#![allow(clippy::too_many_arguments)]
#![allow(unused)] // TODO: remove once public runtime entry points are wired up.
#![deny(unused_mut)]
#![warn(unused_imports)]

//! Sandboxed virtual machine, verification pipeline, and persistent data structures
//! for `state-game`.
//!
//! # Intent
//! Serves as the single verification and execution trust boundary between
//! unverified mod IR and host execution.
//!
//! # Exclusions
//! - `runtime_engine` and `runtime_task` remain crate-private until the public
//!   `ProgramCandidate` and `state-game-core` `State` contracts are finalized.

pub mod persistent_vector;
mod runtime_engine;
mod virtual_machine;
