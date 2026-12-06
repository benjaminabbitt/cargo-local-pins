//! local-pins: patch a project's pinned git dependencies with local checkouts.
//!
//! The patches live in a gitignored `.cargo/local-pins.toml`, pulled in by an
//! optional `include` in the project's `.cargo/config.toml`, so the committed
//! manifest and the committed config never carry a local path.

pub use error::{EN_US, Error};

pub mod cargo_config;
pub mod cli;
pub mod config;
pub mod consumer;
pub mod deps;
pub mod errmsg;
pub mod error;
pub mod git;
pub mod gitignore;
pub mod gitremote;
pub mod guard;
pub mod locate;
pub mod logmsg;
pub mod render;
pub mod repin;
pub mod scan;
pub mod select;

/// The loadout document `loadout --format yaml` prints: what local-pins
/// contributes to an agent session (a `run:` fragment) and to setup
/// (`init: tooling`).
pub const LOADOUT: &str = include_str!("loadout.yaml");
