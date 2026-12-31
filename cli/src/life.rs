//! The commands about Asya Drive as a whole: its settings, large files on a metered network, and
//! stopping it.

use std::fmt::Write as _;

use asya_drive_ipc::{
    Activation, DaemonClient, Error as IpcError, OwnerCheck, connect,
    types::{LoginAnswer, Settings, StartAtLogin},
};
use asya_drive_log::escape;
use serde_json::{Value, json};

use crate::{
    arguments::{self, Of, Setting},
    libraries::places,
    run::{Failure, note, pick, print},
    show,
    sync::account_json,
};

/// Stops the service, and the window with it. One that does not run is stopped already.
pub(crate) async fn quit(as_json: bool) -> Result<(), Failure> {
    let was_running = match connect(&OwnerCheck::for_this_program(), Activation::Never).await {
        Ok(daemon) => {
            daemon.quit().await?;
            true
        }
        Err(IpcError::NotRunning) => false,
        Err(error) => return Err(error.into()),
    };
    if as_json {
        print(&show::json(&json!({ "was_running": was_running })))?;
    } else if was_running {
        print("Asya Drive stops. Nothing syncs until it is started again.\n")?;
    } else {
        note("Asya Drive isn't running.");
    }
    Ok(())
}

/// Lets the large files of the account go on a metered network, until all of them are synced.
pub(crate) async fn sync_anyway(daemon: &DaemonClient, asked: &Of) -> Result<(), Failure> {
    let accounts = places(daemon).await?;
    let account = &pick(&accounts, asked.account.as_deref())?;
    let waiting = daemon.sync_progress(&account.id).await?;
    if waiting.metered_files > 0 {
        daemon.sync_anyway(&account.id).await?;
    }
    if asked.json {
        print(&show::json(&json!({
            "account": account_json(account),
            "files": waiting.metered_files,
            "bytes": waiting.metered_bytes,
        })))?;
    } else if waiting.metered_files > 0 {
        print(&format!(
            "Syncing {} ({}) on this network.\n",
            if waiting.metered_files == 1 {
                "1 file that waited".to_owned()
            } else {
                format!("{} files that waited", waiting.metered_files)
            },
            show::size(waiting.metered_bytes)
        ))?;
    } else {
        note("No file waits for an unmetered network.");
    }
    Ok(())
}

/// What stands between a wish and starting at login, as a sentence (DESIGN §9.2, for a terminal).
fn login_words(answer: LoginAnswer) -> &'static str {
    match answer {
        LoginAnswer::Asking => "Your desktop may be asking you about it now.",
        LoginAnswer::Denied if cfg!(windows) => {
            "It is turned off in Windows' settings: Apps, Startup. Only there it can be turned on again."
        }
        LoginAnswer::Denied if cfg!(target_os = "macos") => {
            "It is turned off in the Mac's settings: General, Login Items. Only there it can be turned on again."
        }
        LoginAnswer::Denied => {
            "Your desktop doesn't allow it. Its settings for background apps can change that."
        }
        LoginAnswer::Unanswered => {
            "Your desktop didn't answer, so Asya Drive doesn't know whether it will start."
        }
        LoginAnswer::NotTurnedOff => {
            "It couldn't be turned off: your desktop doesn't let Asya Drive run in the background."
        }
        LoginAnswer::OnForEveryone => {
            "It is turned on for everyone who uses this computer; an administrator can change that."
        }
        LoginAnswer::Masked => {
            "The service is masked: `systemctl --user unmask asya-drived.service` allows it again."
        }
        LoginAnswer::NoSystemd => {
            "There is no systemd for this user; start asya-drived as your system starts programs."
        }
        LoginAnswer::NotInstalled if cfg!(target_os = "macos") => {
            "It does so only from the Applications folder: drag Asya Drive there and open it from there."
        }
        LoginAnswer::NotInstalled => "The service isn't installed on this computer.",
        LoginAnswer::NoEffect => "The system accepted the change, and nothing changed.",
        LoginAnswer::Failed => "The system reported an error.",
        LoginAnswer::Unknown => "The answer is one this version doesn't know.",
    }
}

fn on_off(on: bool) -> &'static str {
    if on { "on" } else { "off" }
}

fn login_text(login: &StartAtLogin) -> String {
    let mut text = login.on.map_or("not known", on_off).to_owned();
    if let Some(answer) = login.answer {
        text.push_str(". ");
        text.push_str(login_words(answer));
    }
    if let Some(details) = &login.details {
        text.push_str(" (");
        text.push_str(&escape(details));
        text.push(')');
    }
    text
}

/// The settings, one on a line.
fn settings_text(settings: &Settings) -> String {
    let mut text = String::new();
    for setting in Setting::ALL {
        let value = match setting {
            Setting::StartAtLogin => login_text(&settings.start_at_login),
            Setting::Tray => {
                let mut value = on_off(settings.show_tray).to_owned();
                if settings.show_tray && settings.tray_available == Some(false) {
                    value.push_str(". This desktop has no place for tray icons.");
                }
                value
            }
            Setting::WaitOnMetered => {
                let mut value = on_off(settings.pause_on_metered).to_owned();
                match settings.metered {
                    Some(true) => value.push_str(". The network is metered now."),
                    Some(false) => value.push_str(". The network isn't metered now."),
                    None => {}
                }
                value
            }
        };
        let _ = writeln!(text, "{:<16} {value}", setting.name());
    }
    text
}

fn login_json(login: &StartAtLogin) -> Value {
    json!({ "on": login.on, "answer": login.answer, "details": login.details })
}

fn settings_json(settings: &Settings) -> Value {
    json!({
        "start_at_login": login_json(&settings.start_at_login),
        "show_tray": settings.show_tray,
        "tray_available": settings.tray_available,
        "appearance": settings.appearance,
        "pause_on_metered": settings.pause_on_metered,
        "metered": settings.metered,
    })
}

/// Why starting at login is not as it was asked; `None` when it is, or when the desktop still asks.
fn not_as_asked(login: &StartAtLogin, on: bool) -> Option<String> {
    let is_open = login.answer == Some(LoginAnswer::Asking);
    (login.on != Some(on) && !is_open).then(|| {
        format!(
            "starting at login was not turned {}. It is {}",
            on_off(on),
            login_text(login)
        )
    })
}

/// Shows the settings, or changes one.
pub(crate) async fn settings(
    daemon: &DaemonClient,
    asked: &arguments::Settings,
) -> Result<(), Failure> {
    let failure = match asked.change {
        None => None,
        Some((Setting::StartAtLogin, on)) => {
            not_as_asked(&daemon.set_start_at_login(on).await?, on)
        }
        Some((Setting::Tray, on)) => {
            daemon.set_show_tray(on).await?;
            None
        }
        Some((Setting::WaitOnMetered, on)) => {
            daemon.set_pause_on_metered(on).await?;
            None
        }
    };
    let now = daemon.settings().await?;
    if asked.json {
        print(&show::json(&settings_json(&now)))?;
    } else if failure.is_none() {
        print(&settings_text(&now))?;
    }
    failure.map_or(Ok(()), |why| Err(Failure::NotSetUp(why)))
}

#[cfg(test)]
mod tests {
    use asya_drive_ipc::types::Appearance;

    use super::*;

    fn settings_with(login: StartAtLogin) -> Settings {
        Settings {
            start_at_login: login,
            show_tray: true,
            tray_available: Some(false),
            appearance: Appearance::System,
            pause_on_metered: false,
            metered: Some(true),
        }
    }

    #[test]
    fn every_setting_has_its_line() {
        let login = StartAtLogin {
            on: Some(true),
            ..StartAtLogin::default()
        };
        assert_eq!(
            settings_text(&settings_with(login)),
            "start-at-login   on\n\
             tray             on. This desktop has no place for tray icons.\n\
             wait-on-metered  off. The network is metered now.\n"
        );
    }

    #[test]
    fn starting_at_login_is_never_said_to_be_what_nobody_knows() {
        let login = |on, answer| StartAtLogin {
            on,
            answer,
            details: Some("said\u{1b}".to_owned()),
        };
        let unheard = login(None, Some(LoginAnswer::Unanswered));
        assert!(login_text(&unheard).starts_with("not known. "));
        assert!(login_text(&unheard).ends_with("(said\\u{1b})"));
        // What was asked is there, or still to come.
        assert_eq!(not_as_asked(&login(Some(true), None), true), None);
        assert_eq!(
            not_as_asked(&login(Some(false), Some(LoginAnswer::Asking)), true),
            None
        );
        for refused in [
            login(Some(false), Some(LoginAnswer::Denied)),
            unheard,
            login(Some(false), Some(LoginAnswer::NoSystemd)),
        ] {
            assert!(not_as_asked(&refused, true).is_some(), "{refused:?}");
        }
        assert!(
            not_as_asked(&login(Some(true), Some(LoginAnswer::OnForEveryone)), false).is_some()
        );
    }
}
