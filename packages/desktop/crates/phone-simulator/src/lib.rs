//! The iOS simulator of a project, live: its screen, and the touches of the user.
//!
//! PhoneSimulator (Apache-2.0, a program of its own) runs the simulators and shares them with the
//! agents. This only talks to it, on this Mac, as its viewer does: protocol version 1.
#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

mod daemon;
mod link;

pub use daemon::{Phone, found, showing};
pub use link::{Command, Frame, Input, Link, State, open};
