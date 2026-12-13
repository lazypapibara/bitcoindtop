//! The model: plain calculations on what the node reports, with no knowledge of the screen or the
//! network. Everything here is a pure function or a small bounded state
//! updated with readings, so it is tested with made-up values and runs the same against the real or
//! the simulated node. Nothing is written to disk: histories live in memory, bounded.

pub mod blocks;
pub mod chain;
pub mod events;
pub mod fees;
pub mod history;
pub mod miner;
pub mod node;
pub mod peers;
pub mod projected;
pub mod rates;
pub mod star;
