//! bitcoindtop: a btop-style terminal dashboard for a Bitcoin Core node.
//!
//! Everything testable lives in this library; the binary (`src/main.rs`) only reads the command line,
//! starts the program and turns the outcome into an exit code.

// No unsafe code in bitcoindtop. Also set in Cargo.toml; repeated here so it is visible in the
// source and holds even if the manifest's lints are ever changed by mistake.
#![forbid(unsafe_code)]

pub mod cli;
pub mod collector;
pub mod config;
pub mod demo;
pub mod format;
pub mod io;
pub mod limits;
pub mod log;
pub mod model;
pub mod net;
pub mod node;
pub mod nodelog;
pub mod paths;
pub mod price;
pub mod rand;
pub mod rpc;
pub mod sanitize;
pub mod secret;
pub mod system;
pub mod time;
pub mod ui;

#[cfg(test)]
mod test_util;
