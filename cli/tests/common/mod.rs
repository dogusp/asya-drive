//! Where a test's daemon answers, on each system.

#[cfg(not(target_os = "linux"))]
mod direct;
#[cfg(target_os = "linux")]
mod linux;

#[cfg(not(target_os = "linux"))]
pub(crate) use direct::{Service, System};
#[cfg(target_os = "linux")]
pub(crate) use linux::{Service, System};
