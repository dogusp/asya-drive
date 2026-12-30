//! Telling the user what needs them (`docs/DESIGN.md` §11.1).
//!
//! A notification has a [`NotificationKey`]; showing another one under the same key replaces it.
//! What the user answers comes back as an [`Activated`], only for a notification this daemon has
//! on the screen, and only for something it offered.

use crate::{ActivationToken, Sentence};

pub use crate::sys::notifications::*;

/// The most characters of a title (DESIGN §11.1).
pub const TITLE_LIMIT: usize = 100;
/// The most characters of a body.
pub const BODY_LIMIT: usize = 500;
/// The most characters of a button.
pub const BUTTON_LIMIT: usize = 40;
/// The most notifications kept on the screen; the oldest is withdrawn for one more.
pub const MOST_SHOWN: usize = 64;

/// Which notification: one per kind and account, for example `conflicts.3f2a`. 1 to 128 ASCII
/// letters, digits, `.`, `-` and `_`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct NotificationKey(String);

impl NotificationKey {
    /// Checks `key`; `None` when it is empty, too long or holds another character.
    #[must_use]
    pub fn new(key: &str) -> Option<Self> {
        let allowed = |byte: u8| byte.is_ascii_alphanumeric() || b".-_".contains(&byte);
        let good = (1..=128).contains(&key.len()) && key.bytes().all(allowed);
        good.then(|| Self(key.to_owned()))
    }

    /// The key as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a notification says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    /// The title, cut to [`TITLE_LIMIT`] characters.
    pub title: Sentence,
    /// The text below it, cut to [`BODY_LIMIT`] characters.
    pub body: Sentence,
    /// The one button, if any: "Review", "Sign in". A click on the notification itself is always
    /// an answer.
    pub button: Option<String>,
    /// It makes no sound and may stay out of the way: for something that goes on by itself. Linux only has a word for
    /// it.
    pub quiet: bool,
}

/// What the user pressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pressed {
    /// The notification itself.
    Notification,
    /// Its button.
    Button,
}

/// The user answered a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activated {
    /// Which one.
    pub key: NotificationKey,
    /// What they pressed.
    pub pressed: Pressed,
    /// What lets the window take the focus, when the desktop gave it.
    pub token: Option<ActivationToken>,
}
