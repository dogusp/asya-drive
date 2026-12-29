//! Which macOS this is.

use crate::{Surroundings, system::System};

/// Where the system describes itself.
const VERSION: &str = "/System/Library/CoreServices/SystemVersion.plist";

impl System {
    /// The computer this runs on.
    #[must_use]
    pub fn detect(_: Surroundings) -> Self {
        let described = std::fs::read_to_string(VERSION).unwrap_or_default();
        let kernel = rustix::system::uname();
        Self {
            distribution: Some("macos".to_owned()),
            version: version(&described),
            kernel: kernel.release().to_str().ok().and_then(numbers),
            ..Self::default()
        }
    }
}

/// The version in the system's description of itself.
fn version(described: &str) -> Option<String> {
    let (_, rest) = described.split_once("<key>ProductVersion</key>")?;
    let (value, _) = rest
        .trim_start()
        .strip_prefix("<string>")?
        .split_once('<')?;
    numbers(value)
}

/// `text`, when it is numbers with dots between them.
fn numbers(text: &str) -> Option<String> {
    let fits = text.len() <= 32
        && text
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()));
    fits.then(|| text.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_mac_has_a_version_and_a_kernel() {
        let system = System::detect(Surroundings::Native);
        assert!(
            system.version.is_some() && system.kernel.is_some(),
            "{system:?}"
        );
    }

    #[test]
    fn only_numbers_are_taken() {
        let described = |value| format!("<key>ProductVersion</key>\n\t<string>{value}</string>");
        assert_eq!(version(&described("26.1")).as_deref(), Some("26.1"));
        for bad in ["", "26.", "anna", "26.1 anna"] {
            assert_eq!(version(&described(bad)), None, "{bad}");
        }
        assert_eq!(version("<key>ProductVersion</key>"), None);
    }
}
