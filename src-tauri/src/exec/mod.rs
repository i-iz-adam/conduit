//! Process execution: argv only, never a shell. Timeouts, output caps, cancellation, streamed output
//! events, and whole-process-tree kill (Windows first).

pub mod policy;
pub mod resolve;
pub mod runner;
pub mod stack;

pub use runner::{CancelToken, ExecService, RunResult, RunSpec};
