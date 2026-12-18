//! Test fakes and shared test suites (AGENTS §13).
//!
//! This module is compiled for the crate's own tests and with the `test-util` feature, for
//! integration tests. It is not part of vied's API. Because `--all-features` builds it as
//! library code, it follows the production rules: no `unwrap` or `expect`, and only the
//! library's own dependencies.

pub mod conformance;
mod memory_env;

pub use memory_env::{MemoryEnv, ScriptedProcess, WriteStep};
