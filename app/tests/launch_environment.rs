//! The launch ids leave the environment (DESIGN §4.1), in a real process with one thread.
//!
//! `launch::take` changes the environment only while its process has one thread, and Rust's test
//! harness always has more, so this test is a program of its own (`harness = false` in
//! `Cargo.toml`): it starts itself with both variables set, and that child takes the ids. A
//! failed assertion is a panic, which fails the test as usual.

#[cfg(target_os = "linux")]
#[path = "support/launch_environment.rs"]
mod linux;

#[cfg(target_os = "linux")]
use linux::run as main;

/// Only Linux has launch ids.
#[cfg(not(target_os = "linux"))]
fn main() {}
