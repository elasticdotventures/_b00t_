//! b00t-node — conventions for many agents sharing ONE node.
//!
//! Spec: `docs/NODE-COMMS-CONVENTION.md`. Three concerns, one module each:
//! - [`irc`]   — nicks, channels, the `Line` envelope, NATS subject mapping
//! - [`log`]   — `~/.b00t/node` layout, daily JSONL channel logs (also the
//!   broker-less fallback transport), retention
//! - [`lease`] — advisory CPU/memory admission ledger (flock + TTL)
//! - [`limits`]— turns a lease into OS enforcement argv (systemd-run / taskpolicy)

pub mod irc;
pub mod lease;
pub mod limits;
pub mod log;

pub use irc::{Channel, Command, Line, Nick, NodeName};
pub use lease::{Budget, Lease, LeaseRequest, Ledger};
pub use log::NodeHome;
