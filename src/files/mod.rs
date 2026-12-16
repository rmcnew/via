//! Reading files into buffers (design §5.6).
//!
//! Writing, the other encodings, `binary`, and external-change detection arrive in M1.11.

mod decode;
mod load;
mod service;

pub use decode::{Decoded, Decoder};
pub use load::{DEFAULT_MAX_FILE_SIZE, LoadError, MIB, load};
pub use service::{FileRequest, run as run_service};
