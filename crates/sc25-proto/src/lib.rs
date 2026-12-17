//! Core protocol library for the Survivalcraft 2.5 UDP-over-UDP bridge.
//!
//! - [`sc25`]: Native Survivalcraft 2.5 UDP discovery (`SCDQ` / `SCSI`) codec and wire constants.
//! - [`tunnel`]: Compact zero-allocation binary codec for the host-to-relay UDP-over-UDP tunnel.
//! - [`error`]: Typed error definitions without panics or `unwrap()` in network parsing paths.

pub mod error;
pub mod sc25;
pub mod tunnel;

pub use error::{Sc25Error, TunnelError};
