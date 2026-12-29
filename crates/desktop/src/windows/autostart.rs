//! The user's `Run` key: what Windows starts when they log in.
//!
//! What the user switches off in the Task Manager or the Settings stays in that key; a second one says so. It is
//! read and never written: whoever switched it off there does not want a program to undo it.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{ffi::c_void, io, path::PathBuf, ptr, sync::Arc};

use asya_drive_portable::windows::wide;
use tokio::sync::watch;
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS},
    System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_BINARY, RRF_RT_REG_SZ, RegDeleteKeyValueW,
        RegGetValueW, RegSetKeyValueW,
    },
};

use crate::autostart::{AutostartError, StartAtLogin, elsewhere};

/// Where both keys are.
const PLACE: &str = r"Software\Microsoft\Windows\CurrentVersion";
const RUN: &str = "Run";
/// What the Task Manager keeps. Microsoft does not describe it: twelve bytes, of which the first is odd for what is
/// switched off.
const APPROVED: &str = r"Explorer\StartupApproved\Run";
/// Our entry's name, which the user sees there.
const NAME: &str = "Asya Drive";
/// The longest command that Windows starts from there.
const LONGEST: usize = 260;

/// Starting at login, on or off.
#[derive(Debug, Clone)]
pub struct Autostart {
    program: Option<PathBuf>,
    place: String,
    told: Arc<watch::Sender<StartAtLogin>>,
}

impl Autostart {
    /// For the daemon's `program`, an absolute path; `None` when Asya Drive is not installed.
    #[must_use]
    pub fn new(program: Option<PathBuf>) -> Self {
        Self {
            program,
            place: PLACE.to_owned(),
            told: Arc::new(watch::Sender::new(StartAtLogin::Untold)),
        }
    }

    /// Windows tells nothing by itself: [`Autostart::state`] asks.
    #[must_use]
    pub fn granted(&self) -> watch::Receiver<StartAtLogin> {
        self.told.subscribe()
    }

    /// Windows asks nobody.
    #[must_use]
    pub fn may_ask_the_user(&self) -> bool {
        false
    }

    /// Whether the daemon starts at login. An entry of ours for a program that was elsewhere gets the place where
    /// it is now.
    ///
    /// # Errors
    ///
    /// [`AutostartError::NotInstalled`] or [`AutostartError::System`].
    pub async fn state(&self) -> Result<StartAtLogin, AutostartError> {
        elsewhere(self, |this| {
            let command = this.command()?;
            let Some(entry) = this.read(RUN, RRF_RT_REG_SZ)? else {
                return Ok(StartAtLogin::Off);
            };
            if entry != with_end(&command) {
                this.write(&command)?;
            }
            Ok(if this.is_switched_off()? {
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
    /// [`AutostartError::Denied`] when the user switched it off in Windows' own settings, where it can be switched on
    /// again; [`AutostartError::NotInstalled`] or [`AutostartError::System`].
    pub async fn set(&self, on: bool) -> Result<(), AutostartError> {
        elsewhere(self, move |this| {
            let command = this.command()?;
            if !on {
                return this.remove();
            }
            this.write(&command)?;
            if this.is_switched_off()? {
                return Err(AutostartError::Denied);
            }
            Ok(())
        })
        .await
    }

    /// The command as text without its end.
    fn command(&self) -> Result<Vec<u16>, AutostartError> {
        let program = self.program.as_ref().ok_or(AutostartError::NotInstalled)?;
        let quote = u16::from(b'"');
        let mut command = vec![quote];
        // Without the zero at the end.
        let program = wide(program.as_os_str()).map_err(AutostartError::System)?;
        command.extend(program.iter().take_while(|unit| **unit != 0));
        command.push(quote);
        if command.len() > LONGEST {
            let error = io::Error::new(
                io::ErrorKind::InvalidInput,
                "the program is in a folder with too long a path",
            );
            return Err(AutostartError::System(error));
        }
        Ok(command)
    }

    fn key(&self, below: &str) -> Vec<u16> {
        named(&format!(r"{}\{below}", self.place))
    }

    fn is_switched_off(&self) -> Result<bool, AutostartError> {
        let kept = self.read(APPROVED, RRF_RT_REG_BINARY)?;
        // The value is bytes; the first one is the lower half of the first unit.
        Ok(kept.is_some_and(|kept| kept.first().is_some_and(|first| first & 1 == 1)))
    }

    /// Our value of the key `below`, in units of two bytes; `None` when there is none.
    fn read(&self, below: &str, kind: u32) -> Result<Option<Vec<u16>>, AutostartError> {
        let (key, name) = (self.key(below), named(NAME));
        // A path can be no longer than this, and Windows never keeps more there.
        let mut value = vec![0_u16; 32 * 1024];
        let mut size = bytes(&value);
        // SAFETY: both names end with a zero, and `size` is the size of `value` in bytes.
        let result = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                kind,
                ptr::null_mut(),
                value.as_mut_ptr().cast::<c_void>(),
                &raw mut size,
            )
        };
        match result {
            ERROR_SUCCESS => {
                value.truncate((size as usize).div_ceil(2));
                Ok(Some(value))
            }
            // Something that is not ours to understand: it is replaced as any other entry.
            ERROR_MORE_DATA => Ok(Some(Vec::new())),
            ERROR_FILE_NOT_FOUND => Ok(None),
            error => Err(refused(error)),
        }
    }

    fn write(&self, command: &[u16]) -> Result<(), AutostartError> {
        let (key, name, value) = (self.key(RUN), named(NAME), with_end(command));
        // SAFETY: both names and the value end with a zero, and the size is the value's in bytes.
        let result = unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                REG_SZ,
                value.as_ptr().cast::<c_void>(),
                bytes(&value),
            )
        };
        if result == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(refused(result))
        }
    }

    fn remove(&self) -> Result<(), AutostartError> {
        let (key, name) = (self.key(RUN), named(NAME));
        // SAFETY: both names end with a zero.
        let result = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
        match result {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            error => Err(refused(error)),
        }
    }
}

/// The name of a key or a value, as Windows takes it.
fn named(name: &str) -> Vec<u16> {
    name.encode_utf16().chain([0]).collect()
}

fn with_end(text: &[u16]) -> Vec<u16> {
    let mut text = text.to_vec();
    text.push(0);
    text
}

/// The size in bytes, of what is far smaller than 4 GB.
fn bytes(value: &[u16]) -> u32 {
    u32::try_from(size_of_val(value)).unwrap_or(0)
}

fn refused(error: u32) -> AutostartError {
    AutostartError::System(io::Error::from_raw_os_error(error.cast_signed()))
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Registry::{REG_BINARY, RegDeleteTreeW};

    use super::*;

    /// Keys of the test's own, never the user's real ones.
    struct Place(Autostart);

    impl Place {
        fn new(name: &str, program: &str) -> Self {
            let mut autostart = Autostart::new(Some(PathBuf::from(program)));
            autostart.place = format!(r"Software\AsyaDriveTest-{}-{name}", std::process::id());
            Self(autostart)
        }

        fn task_manager_says(&self, first: u8) {
            let (key, name) = (self.0.key(APPROVED), named(NAME));
            let value = [first, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8];
            // SAFETY: both names end with a zero, and the size is the value's.
            let result = unsafe {
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    REG_BINARY,
                    value.as_ptr().cast(),
                    12,
                )
            };
            assert_eq!(result, ERROR_SUCCESS);
        }
    }

    impl Drop for Place {
        fn drop(&mut self) {
            let key = named(&self.0.place);
            // SAFETY: the name ends with a zero.
            unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, key.as_ptr()) };
        }
    }

    #[tokio::test]
    async fn it_is_turned_on_and_off_again() {
        let place = Place::new("on", r"C:\Programs\Asya Drive\asya-drived.exe");
        assert_eq!(place.0.state().await.unwrap(), StartAtLogin::Off);
        place.0.set(false).await.unwrap();
        place.0.set(true).await.unwrap();
        assert_eq!(place.0.state().await.unwrap(), StartAtLogin::On);
        let entry = place.0.read(RUN, RRF_RT_REG_SZ).unwrap().unwrap();
        assert_eq!(
            String::from_utf16(&entry).unwrap(),
            "\"C:\\Programs\\Asya Drive\\asya-drived.exe\"\0"
        );
        place.0.set(false).await.unwrap();
        assert_eq!(place.0.state().await.unwrap(), StartAtLogin::Off);
    }

    #[tokio::test]
    async fn what_the_user_switched_off_in_windows_stays_off() {
        let place = Place::new("off", r"C:\asya-drived.exe");
        place.0.set(true).await.unwrap();
        for (first, state) in [
            (2, StartAtLogin::On),
            (3, StartAtLogin::Off),
            (6, StartAtLogin::On),
            (7, StartAtLogin::Off),
        ] {
            place.task_manager_says(first);
            assert_eq!(place.0.state().await.unwrap(), state, "{first}");
        }
        let refused = place.0.set(true).await;
        assert!(
            matches!(refused, Err(AutostartError::Denied)),
            "{refused:?}"
        );
    }

    #[tokio::test]
    async fn an_entry_follows_the_program() {
        let mut place = Place::new("moved", r"C:\old\asya-drived.exe");
        place.0.set(true).await.unwrap();
        place.0.program = Some(PathBuf::from(r"D:\new\asya-drived.exe"));
        assert_eq!(place.0.state().await.unwrap(), StartAtLogin::On);
        let entry = place.0.read(RUN, RRF_RT_REG_SZ).unwrap().unwrap();
        assert!(String::from_utf16(&entry).unwrap().contains(r"D:\new"));
    }

    #[tokio::test]
    async fn what_windows_would_not_start_is_not_written() {
        let long = format!(r"C:\{}\asya-drived.exe", "x".repeat(260));
        let place = Place::new("long", &long);
        let refused = place.0.set(true).await;
        assert!(
            matches!(refused, Err(AutostartError::System(_))),
            "{refused:?}"
        );
        assert!(place.0.read(RUN, RRF_RT_REG_SZ).unwrap().is_none());

        let not_installed = Autostart::new(None);
        let refused = not_installed.set(true).await;
        assert!(matches!(refused, Err(AutostartError::NotInstalled)));
        let refused = not_installed.state().await;
        assert!(matches!(refused, Err(AutostartError::NotInstalled)));
    }
}
