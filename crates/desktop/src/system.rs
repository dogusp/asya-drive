//! What a problem report says of the computer (DESIGN §9.5): the system, its version, the kernel, the desktop.
//!
//! Only what many computers have in common: never the names of the computer or of its user, nor its ids.

/// The computer, as far as a report names it. What could not be read is absent.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct System {
    /// The distribution's id: `fedora`, `debian`; `windows` and `macos`.
    pub distribution: Option<String>,
    /// Its version: `45`, `13`; `10.0.26100` on Windows, `26.1` on a Mac.
    pub version: Option<String>,
    /// Which variant of it: `kde`, `silverblue`.
    pub variant: Option<String>,
    /// The kernel's version, its numbers alone.
    pub kernel: Option<String>,
    /// The desktops the session names, most specific first; none on Windows and on a Mac, which have one.
    pub desktop: Vec<&'static str>,
    /// The kind of session, on Linux.
    pub session: Option<&'static str>,
}
