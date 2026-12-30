//! The way to the daemon on Windows and a Mac: its own place, and what a failed check of who answers there says.

use asya_drive_ipc::{Error, OwnerError, Route, open_route};

use super::{Distrust, detail};

/// Where the link looks for the daemon.
#[derive(Debug, Clone)]
pub enum Bus {
    /// Where this user's daemon answers: the window.
    Session,
    /// Another place: tests.
    At(Route),
}

impl Bus {
    /// The way to the daemon.
    pub(super) async fn open(&self) -> Result<Route, Error> {
        match self {
            Self::Session => open_route().await,
            Self::At(route) => Ok(route.clone()),
        }
    }
}

/// Why the window does not trust what answers in the daemon's place.
pub(super) fn distrust(error: &OwnerError) -> Distrust {
    match error {
        OwnerError::OtherUser => Distrust::OtherUser,
        OwnerError::OtherProgram { program } => {
            Distrust::another_program(&program.to_string_lossy())
        }
        OwnerError::TimedOut => Distrust::NoAnswer,
        OwnerError::Unreadable(source) | OwnerError::Unreachable(source) => {
            Distrust::could_not_check(&source.to_string())
        }
        OwnerError::Connection(source) => Distrust::could_not_check(&detail(source)),
        // `NotRunning` (never shown here), and another daemon than the one that was checked: said in its own words.
        other => Distrust::could_not_check(&other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::io;

    use super::{super::Body, *};

    /// Only what was proved is said: that it is another program or another user's.
    #[test]
    fn each_reason_has_its_words() {
        let gone = || io::Error::other("odd");
        for (error, body, text) in [
            (
                OwnerError::OtherProgram {
                    program: "/tmp/x".into(),
                },
                Body::Isnt,
                "It's another program: \u{2068}/tmp/x\u{2069}.",
            ),
            (
                OwnerError::OtherUser,
                Body::Isnt,
                "It runs as another user.",
            ),
            (
                OwnerError::TimedOut,
                Body::CouldNotMakeSure,
                "The check didn't finish in time.",
            ),
            (
                OwnerError::Unreadable(gone()),
                Body::CouldNotMakeSure,
                "Asya Drive couldn't check it: \u{2068}odd\u{2069}",
            ),
            (
                OwnerError::Unreachable(gone()),
                Body::CouldNotMakeSure,
                "Asya Drive couldn't check it: \u{2068}odd\u{2069}",
            ),
        ] {
            let distrust = distrust(&error);
            assert_eq!(distrust.to_string(), text);
            assert_eq!(distrust.body(), body, "{error:?}");
        }
    }
}
