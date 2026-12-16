//! The terminal user interface (design §8): terminal lifecycle, input decoding, and rendering.
//!
//! The UI reads the core's state and turns terminal input into core events; it never talks to
//! services.

mod input;
mod render;
mod sanitize;
pub mod terminal;

pub use input::{decode_event, decode_key};
pub use render::draw;
pub use sanitize::{sanitize, sanitize_lines, sanitize_tail, sanitize_to_width};
