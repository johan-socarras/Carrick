//! Carrick: send files from one computer to another, wherever they are.
//!
//! Direct when the network allows it, through a relay when it does not,
//! encrypted end to end, verified piece by piece, and able to carry on by
//! itself after a dropped connection or a restart.

pub mod access;
pub mod date;
pub mod events;
pub mod exits;
pub mod gate;
pub mod home;
pub mod lan;
pub mod manifest;
pub mod net;
pub mod proto;
pub mod recv;
pub mod report;
pub mod running;
pub mod send;
pub mod system;
pub mod update;

pub use tokio_util::sync::CancellationToken;
