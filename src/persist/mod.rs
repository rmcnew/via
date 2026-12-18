//! Persistent data: crash recovery (design §5.7) and the persistence skip list (design §18).
//!
//! Every change to a buffer with a file is journaled, so that a crash, a kill, or a lost
//! terminal loses at most the edits not yet handed to the journal writer. A buffer's recovery
//! data is a snapshot of its text plus an append-only journal of the transactions since
//! ([`format`](mod@format)), in a private directory of its own ([`store`]) that the editing
//! process holds a lock on (G8). One writer thread ([`spawn`]) writes all of it; the
//! [`RecoveryRegistry`] lets the panic hook and the signal task write final snapshots.
//!
//! Files on the [`SkipList`] keep their recovery data in the runtime directory, which is
//! cleared on reboot, so that secrets edited in temporary directories never reach persistent
//! storage (D38, G26).

pub mod format;
mod registry;
mod service;
mod skip;
pub mod store;

pub use registry::{FinalSnapshots, RecoveryRegistry};
pub use service::{
    DEFAULT_COMPACT_BYTES, DEFAULT_COMPACT_RECORDS, DEFAULT_MAX_READ, DEFAULT_SYNC_MS,
    PersistConfig, PersistError, PersistRequest, QUEUE, host_name, spawn,
};
pub use skip::{DEFAULT_SKIP, SkipList};
