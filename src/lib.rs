//! `vied`: a terminal text editor with Vim key bindings, written in async Rust.
//!
//! # Layers (design §4.2)
//!
//! | Module | Layer | Contents |
//! |--------|-------|----------|
//! | [`core`] | core | Pure, synchronous editor logic: text, editing engine, ex commands, options |
//! | [`ui`] | ui | Terminal lifecycle, input decoding, rendering |
//! | [`env`](mod@env), [`files`], [`config`] | services | Environments, file loading, configuration |
//! | [`app`] | app | Startup, the event loop, effect dispatch, shutdown |
//!
//! The core performs no I/O and never waits; the UI never talks to services; services never
//! touch the UI. `tests/layering.rs` enforces these rules.
//!
//! # Dependencies
//!
//! | Crate | Purpose |
//! |-------|---------|
//! | `bytes` | Chunks of file data in environment streams |
//! | `clap` | Command-line arguments |
//! | `contracts` | Design by Contract at module boundaries (checked in debug and test builds) |
//! | `crossterm` | Terminal input as an async stream (same version as ratatui's) |
//! | `futures` | Boxed futures and streams for the `Environment` trait |
//! | `ratatui` | Terminal UI |
//! | `ropey` | The rope that stores buffer text |
//! | `rustix` | `access(2)`, to tell whether the user may write a file (Vim's `readonly`) |
//! | `serde`, `toml` | Configuration files |
//! | `slotmap` | Generational ids for buffers |
//! | `thiserror` | Error types |
//! | `tokio`, `tokio-util` | Async runtime, channels, timers, cancellation |
//! | `tracing`, `tracing-subscriber`, `tracing-appender` | Logging to a file on a background thread |
//! | `unicode-segmentation`, `unicode-width` | Grapheme clusters and display widths |

pub mod app;
pub mod config;
pub mod core;
pub mod env;
mod error;
pub mod files;
#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub mod testing;
pub mod ui;

pub use error::Error;
