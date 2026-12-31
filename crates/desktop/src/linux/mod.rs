//! Linux: the portals and the services of the freedesktop.org specifications.

pub(crate) mod autostart;
pub(crate) mod browser;
pub(crate) mod entry;
pub(crate) mod files;
pub(crate) mod network;
pub(crate) mod notifications;
pub(crate) mod sleep;
pub(crate) mod system;
pub(crate) mod trash;
pub(crate) mod tray;
pub(crate) mod window;

use std::fmt::Display;

use rustix::process::{DumpableBehavior, dumpable_behavior};

/// Whether the desktop portal refuses this process, which runs outside a sandbox, whatever it asks.
///
/// The portal opens `/proc/<pid>/root` of whoever calls it, to look for a Flatpak's `.flatpak-info`, and refuses the call
/// when it can't (xdg-desktop-portal 1.14 to 1.22, `open_flatpak_info` in `xdp-app-info-flatpak.c`). The kernel lets
/// nobody but root do that with a process that is not dumpable, which is how the daemon keeps its tokens from the user's
/// other programs (ARCHITECTURE §12). From a Flatpak the portal sees the sandbox's proxy, not this process.
fn portal_refuses_us() -> bool {
    dumpable_behavior().is_ok_and(|behaviour| behaviour != DumpableBehavior::Dumpable)
}

/// Why something that may not have been asked could not do it.
fn said(reason: Option<&impl Display>) -> String {
    reason.map_or_else(|| "not asked".to_owned(), ToString::to_string)
}

/// `text` for something that reads markup: `&`, `<` and `>` as entities.
pub(crate) fn escape_markup(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_escaped() {
        assert_eq!(escape_markup("<b>R&D</b>"), "&lt;b&gt;R&amp;D&lt;/b&gt;");
    }
}
