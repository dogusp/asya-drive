//! Which Windows this is.
#![allow(
    unsafe_code,
    reason = "Windows' own call; the standard library has none for it"
)]

use windows_sys::{
    Wdk::System::SystemServices::RtlGetVersion, Win32::System::SystemInformation::OSVERSIONINFOW,
};

use crate::{Surroundings, system::System};

impl System {
    /// The computer this runs on.
    #[must_use]
    pub fn detect(_: Surroundings) -> Self {
        let mut version = OSVERSIONINFOW {
            dwOSVersionInfoSize: u32::try_from(size_of::<OSVERSIONINFOW>()).unwrap_or(0),
            ..OSVERSIONINFOW::default()
        };
        // Unlike `GetVersionExW` this tells the true version to every program.
        // SAFETY: the structure's size is in it.
        let status = unsafe { RtlGetVersion(&raw mut version) };
        let version = (status == 0).then(|| {
            let OSVERSIONINFOW {
                dwMajorVersion: major,
                dwMinorVersion: minor,
                dwBuildNumber: build,
                ..
            } = version;
            format!("{major}.{minor}.{build}")
        });
        Self {
            distribution: Some("windows".to_owned()),
            kernel: version.clone(),
            version,
            ..Self::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_windows_has_a_version() {
        let version = System::detect(Surroundings::Native).version.unwrap();
        let numbers: Vec<u32> = version.split('.').map(|n| n.parse().unwrap()).collect();
        assert!(
            numbers.len() == 3 && numbers[0] >= 10 && numbers[2] > 0,
            "{version}"
        );
    }
}
