//! Git via the CLI: worktrees, structured diffs, status, commits. Windows-safe (argv only, no shell).

pub mod cli;
pub mod diff;
pub mod push;
pub mod status;
pub mod worktree;

pub use cli::{GitError, GitResult};
