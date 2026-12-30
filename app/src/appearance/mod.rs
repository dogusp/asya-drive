//! How the window should look: light or dark, high contrast, reduced motion and the text scale (DESIGN §3.1, §3.2, §13),
//! as the desktop or the system says, followed live.
//!
//! On Linux the Settings portal says it (`portal`), on Windows and a Mac the system itself (`system`). Where nothing
//! says light or dark, [`Scheme::Unknown`] tells the view to use what Qt's platform theme says
//! (`Qt.styleHints.colorScheme`), which on Windows and a Mac is always so.

#[cfg(target_os = "linux")]
mod portal;
#[cfg(not(target_os = "linux"))]
mod system;

#[cfg(target_os = "linux")]
pub use portal::{Desktop, KEYS, NAMESPACES, Setting, Settings, Watch};
#[cfg(not(target_os = "linux"))]
pub use system::Watch;

/// What the user chose in Settings (DESIGN §9.2). The numbers are `Theme.Choice`'s in QML, and the
/// rows' in the combo box.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    /// As the desktop is.
    #[default]
    FollowSystem,
    /// Light.
    Light,
    /// Dark.
    Dark,
}

impl Choice {
    /// Every choice, in the order of their numbers.
    pub const ALL: [Self; 3] = [Self::FollowSystem, Self::Light, Self::Dark];

    /// Its number.
    #[must_use]
    pub const fn number(self) -> u8 {
        match self {
            Self::FollowSystem => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    /// The word the window's file has for it.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::FollowSystem => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    /// The choice with this word.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|choice| choice.name() == name)
    }
}

/// The text scale's bounds (DESIGN §3.2).
const MIN_TEXT_SCALE: f64 = 1.0;
const MAX_TEXT_SCALE: f64 = 2.0;

/// Light or dark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scheme {
    /// Nobody said it: follow Qt's platform theme.
    #[default]
    Unknown,
    /// Light.
    Light,
    /// Dark.
    Dark,
}

/// How the window should look.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Appearance {
    /// Light or dark.
    pub scheme: Scheme,
    /// The user asked for high contrast.
    pub high_contrast: bool,
    /// The user asked for less motion.
    pub reduced_motion: bool,
    /// The factor every text size is multiplied by, 1.0–2.0.
    pub text_scale: f64,
}

impl Default for Appearance {
    /// What the window uses until it is told, and when it never is.
    fn default() -> Self {
        Self {
            scheme: Scheme::Unknown,
            high_contrast: false,
            reduced_motion: false,
            text_scale: MIN_TEXT_SCALE,
        }
    }
}

fn clamp_text_scale(scale: Option<f64>) -> f64 {
    match scale {
        Some(scale) if scale.is_finite() => scale.clamp(MIN_TEXT_SCALE, MAX_TEXT_SCALE),
        _ => MIN_TEXT_SCALE,
    }
}
