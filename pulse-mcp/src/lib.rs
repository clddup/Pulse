//! The desktop owns the sampler. Each IPC exchange reads at most one immutable snapshot.
mod ipc;
mod query;
pub use ipc::{Server, request};
