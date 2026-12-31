//! Carrick: send files from one computer to another, wherever they are.
//!
//! Direct when the network allows it, through a relay when it does not,
//! encrypted end to end, verified piece by piece, and able to carry on by
//! itself after a dropped connection or a restart.

pub mod access;
pub mod approval;
pub mod choices;
pub mod date;
pub mod events;
pub mod exits;
pub mod gate;
pub mod home;
pub mod identity;
pub mod lan;
pub mod lock;
pub mod manifest;
pub mod net;
#[cfg(all(windows, feature = "store"))]
pub mod package;
pub mod proto;
pub mod recv;
pub mod report;
pub mod running;
pub mod send;
pub mod system;
#[cfg(not(feature = "store"))]
pub mod update;

pub use tokio_util::sync::CancellationToken;

/// This program's version. The copy of the Microsoft Store has its own.
pub const VERSION: &str = if cfg!(feature = "store") {
    include_str!("../../../packaging/msix/version.txt").trim_ascii()
} else {
    env!("CARGO_PKG_VERSION")
};
