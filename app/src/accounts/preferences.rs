//! The texts of Settings › General and Settings › Sync (DESIGN §9.2, §9.3): what each switch shows
//! and the line under it. What the daemon can't say is said to be unknown, never shown as off.

use asya_drive_ipc::types::{Appearance, LoginAnswer, Settings, StartAtLogin};

use super::view::{Action, Button, SwitchView};
use crate::{appearance::Choice, text::details_from_outside};

/// While the desktop has not answered for a while.
const ASKING: &str =
    "Waiting for your desktop's answer. It may be asking you in a window of its own.";

/// It does not allow it.
const DENIED: &str = "Your desktop didn't allow Asya Drive to start at login. You can allow it in \
                      your desktop's settings for background apps.";

/// It did not answer.
const UNANSWERED: &str = "Your desktop didn't answer. If it still asks, answer there and this \
                          changes by itself; otherwise try again.";

const NOT_TURNED_OFF: &str = "Asya Drive couldn't turn this off, because your desktop doesn't let \
                              it run in the background. Turn it off in your desktop's settings \
                              for background apps.";

const FOR_EVERYONE: &str = "Turned on for every user of this computer by its administrator.";

const MASKED: &str = "The service asya-drived is blocked (masked) on this computer, so it can't \
                      start by itself.";

const NO_SYSTEMD: &str = "This system has no systemd for your user, which Asya Drive needs to \
                          start at login. Open Asya Drive after you log in, or start asya-drived \
                          from your desktop's autostart settings.";

const NOT_INSTALLED: &str =
    "This is a development build. Start at login works once Asya Drive is installed.";

/// What went wrong is in the details.
const NOT_CHANGED: &str = "This couldn't be changed.";

/// Nobody can say whether it starts at login.
const LOGIN_UNKNOWN: &str = "Asya Drive can't tell whether it starts when you log in. Turn this \
                             on to make sure.";

const NO_TRAY: &str = "Your desktop has no tray that shows it at the moment.";

const TRAY_UNKNOWN: &str = "Asya Drive can't tell yet whether your desktop has a tray.";

const METERED: &str = "This network is metered now.";

const METERED_UNKNOWN: &str =
    "Your system doesn't say whether this network is metered, so no file waits.";

/// How the window's own request to start at login, or not to, stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Request<'a> {
    /// The desktop is being asked.
    pub asking: bool,
    /// It has been for a while.
    pub slow: bool,
    /// The daemon failed to take the request, and what it said.
    pub failed: Option<&'a str>,
}

/// "Start Asya Drive when you log in".
#[must_use]
pub fn login(state: &StartAtLogin, request: Request<'_>) -> SwitchView {
    let view = SwitchView {
        on: state.on,
        ..SwitchView::default()
    };
    if request.asking {
        return SwitchView {
            busy: true,
            line: if request.slow { ASKING } else { "" },
            ..view
        };
    }
    let line = |line| SwitchView {
        line,
        ..view.clone()
    };
    let held = |text| SwitchView {
        held: true,
        ..line(text)
    };
    let failed = |details: Option<&str>| SwitchView {
        warning: true,
        details: details.map(details_from_outside).unwrap_or_default(),
        retry: Button::new("Try again", Action::RetryLogin),
        ..line(NOT_CHANGED)
    };
    if let Some(details) = request.failed {
        return failed(Some(details));
    }
    match state.answer {
        None if state.on.is_none() => line(LOGIN_UNKNOWN),
        // `Asking` is `request.asking` as well.
        None | Some(LoginAnswer::Asking) => view,
        Some(LoginAnswer::Denied) => SwitchView {
            warning: true,
            ..line(DENIED)
        },
        Some(LoginAnswer::Unanswered) => line(UNANSWERED),
        Some(LoginAnswer::NotTurnedOff) => SwitchView {
            warning: true,
            ..line(NOT_TURNED_OFF)
        },
        Some(LoginAnswer::OnForEveryone) => held(FOR_EVERYONE),
        Some(LoginAnswer::Masked) => held(MASKED),
        Some(LoginAnswer::NoSystemd) => held(NO_SYSTEMD),
        Some(LoginAnswer::NotInstalled) => held(NOT_INSTALLED),
        Some(LoginAnswer::NoEffect | LoginAnswer::Failed | LoginAnswer::Unknown) => {
            failed(state.details.as_deref())
        }
    }
}

/// "Show in the system tray", which is `shown`; `fresh` when nothing newer is on its way.
#[must_use]
pub fn tray(settings: &Settings, shown: bool, fresh: bool) -> SwitchView {
    SwitchView {
        on: Some(shown),
        line: match settings.tray_available {
            Some(false) if shown => NO_TRAY,
            None if shown && fresh => TRAY_UNKNOWN,
            _ => "",
        },
        ..SwitchView::default()
    }
}

/// "Pause large transfers on metered networks", which is `on`.
#[must_use]
pub fn metered(settings: &Settings, on: bool) -> SwitchView {
    SwitchView {
        on: Some(on),
        line: match settings.metered {
            Some(true) => METERED,
            None if on => METERED_UNKNOWN,
            _ => "",
        },
        ..SwitchView::default()
    }
}

/// The choice the daemon keeps; `None` for one of a newer daemon.
#[must_use]
pub const fn choice(appearance: Appearance) -> Option<Choice> {
    match appearance {
        Appearance::System => Some(Choice::FollowSystem),
        Appearance::Light => Some(Choice::Light),
        Appearance::Dark => Some(Choice::Dark),
        Appearance::Unknown => None,
    }
}

/// The same for the daemon.
#[must_use]
pub const fn appearance(choice: Choice) -> Appearance {
    match choice {
        Choice::FollowSystem => Appearance::System,
        Choice::Light => Appearance::Light,
        Choice::Dark => Appearance::Dark,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(on: Option<bool>, answer: Option<LoginAnswer>) -> StartAtLogin {
        StartAtLogin {
            on,
            answer,
            details: Some("org.example.Error\u{202E}".to_owned()),
        }
    }

    fn settings() -> Settings {
        Settings {
            start_at_login: StartAtLogin::default(),
            show_tray: true,
            tray_available: Some(true),
            appearance: Appearance::System,
            pause_on_metered: true,
            metered: Some(false),
        }
    }

    #[test]
    fn every_answer_of_the_desktop_has_its_line() {
        for (on, answer, line, held, warning, retry) in [
            (Some(true), None, "", false, false, false),
            (Some(false), None, "", false, false, false),
            (None, None, LOGIN_UNKNOWN, false, false, false),
            (
                Some(false),
                Some(LoginAnswer::Denied),
                DENIED,
                false,
                true,
                false,
            ),
            (
                None,
                Some(LoginAnswer::Unanswered),
                UNANSWERED,
                false,
                false,
                false,
            ),
            (
                Some(true),
                Some(LoginAnswer::NotTurnedOff),
                NOT_TURNED_OFF,
                false,
                true,
                false,
            ),
            (
                Some(true),
                Some(LoginAnswer::OnForEveryone),
                FOR_EVERYONE,
                true,
                false,
                false,
            ),
            (
                Some(false),
                Some(LoginAnswer::Masked),
                MASKED,
                true,
                false,
                false,
            ),
            (
                Some(false),
                Some(LoginAnswer::NoSystemd),
                NO_SYSTEMD,
                true,
                false,
                false,
            ),
            (
                Some(false),
                Some(LoginAnswer::NotInstalled),
                NOT_INSTALLED,
                true,
                false,
                false,
            ),
            (
                Some(true),
                Some(LoginAnswer::NoEffect),
                NOT_CHANGED,
                false,
                true,
                true,
            ),
            (
                Some(false),
                Some(LoginAnswer::Failed),
                NOT_CHANGED,
                false,
                true,
                true,
            ),
            (
                Some(false),
                Some(LoginAnswer::Unknown),
                NOT_CHANGED,
                false,
                true,
                true,
            ),
        ] {
            let view = login(&state(on, answer), Request::default());
            assert_eq!(view.on, on, "{answer:?}");
            assert_eq!(view.line, line, "{answer:?}");
            assert_eq!(view.held, held, "{answer:?}");
            assert_eq!(view.warning, warning, "{answer:?}");
            assert_eq!(!view.retry.text.is_empty(), retry, "{answer:?}");
            // The details belong to the way out only, and are made safe to show.
            assert_eq!(!view.details.is_empty(), retry, "{answer:?}");
            assert!(!view.details.contains('\u{202E}'), "{answer:?}");
            assert!(!view.busy, "{answer:?}");
        }
    }

    #[test]
    fn the_switch_stays_where_it_was_while_the_desktop_is_asked() {
        for on in [Some(true), Some(false), None] {
            let asked = |slow| {
                login(
                    &state(on, Some(LoginAnswer::Asking)),
                    Request {
                        asking: true,
                        slow,
                        failed: None,
                    },
                )
            };
            assert_eq!(asked(false).on, on);
            assert!(asked(false).busy);
            assert_eq!(asked(false).line, "");
            assert_eq!(asked(true).line, ASKING);
        }
    }

    #[test]
    fn a_request_the_daemon_could_not_take_says_why() {
        let view = login(
            &state(Some(true), None),
            Request {
                failed: Some("the disk is full"),
                ..Request::default()
            },
        );
        assert_eq!(view.line, NOT_CHANGED);
        assert_eq!(view.on, Some(true));
        assert!(view.details.contains("the disk is full"));
        assert_eq!(view.retry.action, Some(Action::RetryLogin));
    }

    #[test]
    fn what_is_not_known_about_the_desktop_is_said() {
        let with = |tray_available, metered| Settings {
            tray_available,
            metered,
            ..settings()
        };
        assert_eq!(tray(&with(Some(true), None), true, true).line, "");
        assert_eq!(tray(&with(Some(false), None), true, true).line, NO_TRAY);
        assert_eq!(tray(&with(None, None), true, true).line, TRAY_UNKNOWN);
        assert_eq!(tray(&with(None, None), true, false).line, "");
        assert_eq!(tray(&with(None, None), false, true).line, "");
        assert_eq!(tray(&with(Some(true), None), false, true).on, Some(false));

        assert_eq!(metered(&with(None, Some(false)), true).line, "");
        assert_eq!(metered(&with(None, Some(true)), true).line, METERED);
        assert_eq!(metered(&with(None, None), true).line, METERED_UNKNOWN);
        assert_eq!(metered(&with(None, None), false).line, "");
    }

    #[test]
    fn an_appearance_goes_to_the_daemon_and_back() {
        for of in Choice::ALL {
            assert_eq!(choice(appearance(of)), Some(of));
        }
        assert_eq!(choice(Appearance::Unknown), None);
    }
}
