//! What the user set for how programs look and move, on Windows and a Mac, followed live. Light or dark is not among it:
//! the interface library knows that there. On Linux the Settings portal says all of it at once, and the window asks it.

pub use crate::sys::looks::{Following, NotFollowed};

/// What the user set.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Looks {
    /// A theme with high contrast (Windows), or more contrast (macOS).
    pub high_contrast: bool,
    /// Less motion.
    pub reduced_motion: bool,
    /// The factor for the size of texts; `None` where the system has none, as macOS.
    pub text_scale: Option<f64>,
}
