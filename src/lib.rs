//! narsil: a persistent agent harness. Everything lives in this library, so
//! that the terminal build and the desktop build are the same code: `cli` is
//! the command line and the TUI, and with the `desktop` feature `narsil ui`
//! opens the window as well.

mod activity;
mod attach;
mod cli;
mod client;
mod config;
mod context;
mod daemon;
#[cfg(feature = "desktop")]
mod desktop;
mod doctor;
mod engine;
mod goals;
mod k8s;
mod mcp;
mod memory;
mod obsidian;
mod pack;
mod phone;
mod proto;
mod provider;
mod remote;
mod runview;
mod secrets;
mod service;
mod setup;
mod store;
mod telemetry;
mod tools;
mod tui;
mod types;
mod update;
mod usage;
mod util;
mod view;
mod voice;
mod work;

pub use cli::main;

/// The version this binary reports. A release is built by GoReleaser from a
/// git tag, and the tag is the version; a plain `cargo build` falls back to
/// the one in Cargo.toml.
pub const VERSION: &str = match option_env!("NARSIL_VERSION") {
    Some(tagged) => tagged,
    None => env!("CARGO_PKG_VERSION"),
};
