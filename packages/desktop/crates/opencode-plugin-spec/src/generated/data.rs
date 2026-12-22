//! Data the host and plugins pass each other.
//! Generated from crates/opencode-plugin-spec/contract.json by `cargo run -p opencode-plugin-spec -- --write`. Do not edit.

use serde::{Deserialize, Serialize};

use super::*;
use crate::impl_record;

mod part_1;
pub use part_1::*;

mod part_2;
pub use part_2::*;

mod part_3;
pub use part_3::*;
