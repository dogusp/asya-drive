//! A launch agent of the user's: a file in `~/Library/LaunchAgents`, which macOS reads when they log in.
//!
//! It is not registered through `SMAppService`: that starts a second daemon at once, and ends the one that runs when
//! it is turned off. The file says what happens at the next login and touches nothing that runs. `SMAppService` is
//! asked whether the user switched it off in the System Settings, which leaves the file where it is.
//!
//! A program on the disk image that Asya Drive comes in, or in the place where macOS runs an app that was only
//! downloaded, is not there at the next login. It counts as not installed: its path is written nowhere, and the agent of
//! an installed one stays as it is.
#![allow(
    unsafe_code,
    reason = "Apple's own call; the standard library has none for it"
)]

use std::{
    fs, io,
    os::unix::fs::OpenOptionsExt as _,
    path::{Path, PathBuf},
    sync::Arc,
};

use objc2_foundation::NSURL;
use objc2_service_management::{SMAppService, SMAppServiceStatus};
use tokio::sync::watch;

use crate::{
    APPLICATION_ID,
    autostart::{AutostartError, StartAtLogin, elsewhere, stays_there},
};

/// The agent's name, and its file's.
const LABEL: &str = "io.github.dogusp.AsyaDrive.daemon";

/// Starting at login, on or off.
#[derive(Debug, Clone)]
pub struct Autostart {
    program: Option<PathBuf>,
    agents: PathBuf,
    told: Arc<watch::Sender<StartAtLogin>>,
}

impl Autostart {
    /// For the daemon's `program`, an absolute path, and the user's folder `agents` (`~/Library/LaunchAgents`). `None`
    /// when Asya Drive is not installed, which a `program` that is not where it stays is taken for too.
    #[must_use]
    pub fn new(program: Option<PathBuf>, agents: PathBuf) -> Self {
        Self {
            program,
            agents,
            told: Arc::new(watch::Sender::new(StartAtLogin::Untold)),
        }
    }

    /// macOS tells nothing by itself: [`Autostart::state`] asks.
    #[must_use]
    pub fn granted(&self) -> watch::Receiver<StartAtLogin> {
        self.told.subscribe()
    }

    /// macOS only tells the user, and does not wait for an answer.
    #[must_use]
    pub fn may_ask_the_user(&self) -> bool {
        false
    }

    /// Whether the daemon starts at login. An agent of ours for a program that was elsewhere gets the place where it
    /// is now.
    ///
    /// # Errors
    ///
    /// [`AutostartError::NotInstalled`] or [`AutostartError::System`].
    pub async fn state(&self) -> Result<StartAtLogin, AutostartError> {
        elsewhere(self, |this| {
            let (program, file) = this.program_and_file()?;
            let kept = match fs::read(&file) {
                Ok(kept) => kept,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    return Ok(StartAtLogin::Off);
                }
                Err(error) => return Err(AutostartError::System(error)),
            };
            let agent = agent(program)?;
            if kept != agent.as_bytes() {
                write(&this.agents, &file, &agent).map_err(AutostartError::System)?;
            }
            Ok(if is_switched_off(&file) {
                StartAtLogin::Off
            } else {
                StartAtLogin::On
            })
        })
        .await
    }

    /// Turns starting at login on or off. Once it returned `Ok`, it is so.
    ///
    /// # Errors
    ///
    /// [`AutostartError::Denied`] when the user switched it off in the System Settings, where it can be switched on
    /// again; [`AutostartError::NotInstalled`] or [`AutostartError::System`].
    pub async fn set(&self, on: bool) -> Result<(), AutostartError> {
        elsewhere(self, move |this| {
            let (program, file) = this.program_and_file()?;
            if on {
                write(&this.agents, &file, &agent(program)?).map_err(AutostartError::System)?;
                return if is_switched_off(&file) {
                    Err(AutostartError::Denied)
                } else {
                    Ok(())
                };
            }
            match fs::remove_file(&file) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    Err(AutostartError::System(error))
                }
                _ => Ok(()),
            }
        })
        .await
    }

    fn program_and_file(&self) -> Result<(&Path, PathBuf), AutostartError> {
        let program = self.program.as_deref();
        let program = program.ok_or(AutostartError::NotInstalled)?;
        // The start disk has a name under `/Volumes` too, which is a link to `/`. One that is gone already is judged by
        // its name.
        let place = program.canonicalize();
        if !stays_there(place.as_deref().unwrap_or(program)) {
            return Err(AutostartError::NotInstalled);
        }
        Ok((program, self.agents.join(format!("{LABEL}.plist"))))
    }
}

/// What the agent's file says.
fn agent(program: &Path) -> Result<String, AutostartError> {
    let program = program
        .to_str()
        .filter(|path| !path.contains(char::is_control));
    let Some(program) = program else {
        let error = io::Error::new(
            io::ErrorKind::InvalidInput,
            "the program's path cannot be written into the agent's file",
        );
        return Err(AutostartError::System(error));
    };
    let program = program
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    Ok(format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>{LABEL}</string>
	<key>AssociatedBundleIdentifiers</key>
	<string>{APPLICATION_ID}</string>
	<key>ProgramArguments</key>
	<array>
		<string>{program}</string>
	</array>
	<key>LimitLoadToSessionType</key>
	<string>Aqua</string>
	<key>RunAtLoad</key>
	<true/>
</dict>
</plist>
"#
    ))
}

/// Writes the file in one step: macOS never finds half of it.
fn write(agents: &Path, file: &Path, text: &str) -> io::Result<()> {
    fs::create_dir_all(agents)?;
    let fresh = agents.join(format!(".{LABEL}.{}.new", std::process::id()));
    // What a run of the same number left behind; the name is ours alone.
    match fs::remove_file(&fresh) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let written = (|| {
        let mut options = fs::OpenOptions::new();
        // macOS takes no agent that others may write to.
        let mut new = options
            .write(true)
            .create_new(true)
            .mode(0o644)
            .open(&fresh)?;
        io::Write::write_all(&mut new, text.as_bytes())?;
        new.sync_all()?;
        fs::rename(&fresh, file)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&fresh);
    }
    written
}

/// Whether the user switched the agent off in the System Settings. An agent that macOS does not know yet is not.
fn is_switched_off(file: &Path) -> bool {
    let Some(url) = NSURL::from_file_path(file) else {
        return false;
    };
    // SAFETY: it takes the address of a file, and only reads.
    let status = unsafe { SMAppService::statusForLegacyURL(&url) };
    status == SMAppServiceStatus::RequiresApproval
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    fn installed(home: &Path, program: &str) -> Autostart {
        Autostart::new(Some(PathBuf::from(program)), home.join("LaunchAgents"))
    }

    #[tokio::test]
    async fn it_is_turned_on_and_off_again() {
        let home = tempfile::tempdir().unwrap();
        let autostart = installed(
            home.path(),
            "/Applications/A & B <1>.app/Contents/MacOS/asya-drived",
        );
        assert_eq!(autostart.state().await.unwrap(), StartAtLogin::Off);
        autostart.set(false).await.unwrap();
        autostart.set(true).await.unwrap();
        assert_eq!(autostart.state().await.unwrap(), StartAtLogin::On);

        // As macOS itself reads it.
        let file = home.path().join(format!("LaunchAgents/{LABEL}.plist"));
        let read = |key: &str| {
            let output = Command::new("/usr/bin/plutil")
                .args(["-extract", key, "raw", "-o", "-"])
                .arg(&file)
                .output()
                .unwrap();
            assert!(output.status.success(), "{key}: {output:?}");
            String::from_utf8(output.stdout)
                .unwrap()
                .trim_end()
                .to_owned()
        };
        assert_eq!(
            read("ProgramArguments.0"),
            "/Applications/A & B <1>.app/Contents/MacOS/asya-drived"
        );
        assert_eq!(read("Label"), LABEL);
        assert_eq!(read("RunAtLoad"), "true");
        let lint = Command::new("/usr/bin/plutil")
            .arg("-lint")
            .arg(&file)
            .status();
        assert!(lint.unwrap().success());

        autostart.set(false).await.unwrap();
        assert_eq!(autostart.state().await.unwrap(), StartAtLogin::Off);
        let left = fs::read_dir(home.path().join("LaunchAgents"))
            .unwrap()
            .count();
        assert_eq!(left, 0);
    }

    #[tokio::test]
    async fn an_agent_follows_the_program() {
        let home = tempfile::tempdir().unwrap();
        installed(home.path(), "/old/asya-drived")
            .set(true)
            .await
            .unwrap();
        let moved = installed(home.path(), "/new/asya-drived");
        assert_eq!(moved.state().await.unwrap(), StartAtLogin::On);
        let file = home.path().join(format!("LaunchAgents/{LABEL}.plist"));
        let text = fs::read_to_string(file).unwrap();
        assert!(text.contains("<string>/new/asya-drived</string>"), "{text}");
    }

    #[tokio::test]
    async fn one_on_the_disk_image_changes_nothing() {
        let home = tempfile::tempdir().unwrap();
        let on_the_image = installed(
            home.path(),
            "/Volumes/Asya Drive/Asya Drive.app/Contents/MacOS/asya-drived",
        );
        let refused = on_the_image.set(true).await;
        assert!(matches!(refused, Err(AutostartError::NotInstalled)));
        assert!(!home.path().join("LaunchAgents").exists());

        // Nor does it take the place of one that is installed, or turn that off.
        installed(home.path(), "/Applications/asya-drived")
            .set(true)
            .await
            .unwrap();
        let file = home.path().join(format!("LaunchAgents/{LABEL}.plist"));
        let before = fs::read(&file).unwrap();
        for refused in [
            on_the_image.state().await.map(drop),
            on_the_image.set(true).await,
            on_the_image.set(false).await,
        ] {
            assert!(
                matches!(refused, Err(AutostartError::NotInstalled)),
                "{refused:?}"
            );
        }
        assert_eq!(fs::read(&file).unwrap(), before);
    }

    #[tokio::test]
    async fn without_a_program_nothing_is_written() {
        let home = tempfile::tempdir().unwrap();
        let agents = home.path().join("LaunchAgents");
        let not_installed = Autostart::new(None, agents.clone());
        let refused = not_installed.set(true).await;
        assert!(matches!(refused, Err(AutostartError::NotInstalled)));
        let odd = installed(home.path(), "/a\nb/asya-drived");
        let refused = odd.set(true).await;
        assert!(
            matches!(refused, Err(AutostartError::System(_))),
            "{refused:?}"
        );
        assert!(!agents.exists());
    }
}
