//! Release builds compile contracts out (design D34, AGENTS.md §7.1): a call that violates a
//! precondition must not panic, and the function's own check must handle the input.
//!
//! Run with `cargo test --release --test release_contracts`. In debug builds the contracts
//! panic by design, so this file compiles to no tests there.
#![cfg(not(debug_assertions))]

use vied::core::options::{OptionContext, OptionId, OptionStore};
use vied::core::text::{ByteIdx, LineIdx, Text, TextError};

#[test]
fn violated_preconditions_return_errors_instead_of_panicking() {
    let text = Text::from("abc");
    assert_eq!(
        text.byte_to_char(ByteIdx::new(10)),
        Err(TextError::ByteOutOfBounds { offset: 10, len: 3 })
    );
    assert_eq!(
        text.line_to_byte(LineIdx::new(5)),
        Err(TextError::LineOutOfBounds { line: 5, count: 1 })
    );
    // Reading a boolean option as a number violates a contract; the body still answers.
    assert_eq!(
        OptionStore::default().number(OptionId::Wrap, OptionContext::default()),
        0
    );
}
