//! What a report says besides the log: the version, the computer, the settings and the accounts, each
//! fact chosen by hand. By default these are only names Asya Drive itself gives to things, numbers, and yes or
//! no; the names of the user's accounts and folders, and what a provider or the desktop said, come with
//! the names alone (DESIGN §9.5).

use std::{
    collections::BTreeMap,
    fmt::{Display, Write as _},
};

use asya_drive_desktop::system::System;
use asya_drive_ipc::types::Settings;
use serde::Serialize;

use super::{TEXT_MAX, clean::Private, is_word};
use crate::{
    shared::{Entry, Library, State},
    syncing::issues,
};

/// Facts, one on each line.
#[derive(Default)]
struct Facts {
    text: String,
    indent: &'static str,
}

impl Facts {
    fn add(&mut self, name: &str, value: impl Display) {
        // Writing to a `String` cannot fail.
        let _ = writeln!(self.text, "{}{name}: {value}", self.indent);
    }

    fn flag(&mut self, name: &str, flag: Option<bool>) {
        self.add(
            name,
            match flag {
                Some(true) => "yes",
                Some(false) => "no",
                None => "not known",
            },
        );
    }

    /// One of the values of the daemon's interface; nothing without one.
    fn word(&mut self, name: &str, value: Option<impl Serialize>) {
        if let Some(word) = value.and_then(|value| word(&value)) {
            self.add(name, word);
        }
    }

    fn number(&mut self, name: &str, number: Option<u64>) {
        if let Some(number) = number {
            self.add(name, number);
        }
    }

    /// How long ago something was. The time itself would say when the user was at the computer.
    fn ago(&mut self, name: &str, then: Option<i64>, now: i64) {
        if let Some(then) = then {
            let minutes = now.saturating_sub(then) / 60;
            self.add(name, format_args!("{minutes} minutes ago"));
        }
    }

    /// A text from outside, for a report with names.
    fn said(&mut self, name: &str, text: Option<&str>, private: &Private) {
        if let Some(text) = text {
            let text = private.clean(text.trim_end());
            let next = format!("\n{}  ", self.indent);
            self.add(name, text.replace('\n', &next));
        }
    }
}

/// The name a value has in the daemon's interface.
fn word(value: &impl Serialize) -> Option<String> {
    let value = serde_json::to_value(value).ok()?;
    value
        .as_str()
        .filter(|word| is_word(word))
        .map(str::to_owned)
}

pub(super) fn version(flatpak: bool) -> String {
    let mut facts = Facts::default();
    facts.add("Asya Drive", env!("CARGO_PKG_VERSION"));
    let from = if flatpak { "Flatpak" } else { "package" };
    facts.add("Installed as", from);
    facts.add("Architecture", std::env::consts::ARCH);
    facts.text
}

pub(super) fn system(system: &System, session: bool, online: Option<bool>) -> String {
    let mut facts = Facts::default();
    let known = |value: &Option<String>| value.clone().unwrap_or_else(|| "not known".to_owned());
    facts.add("Distribution", known(&system.distribution));
    facts.add("Version", known(&system.version));
    if let Some(variant) = &system.variant {
        facts.add("Variant", variant);
    }
    facts.add("Kernel", known(&system.kernel));
    let desktop = if system.desktop.is_empty() {
        "not known".to_owned()
    } else {
        system.desktop.join(", ")
    };
    facts.add("Desktop", desktop);
    facts.add("Session", system.session.unwrap_or("not known"));
    facts.flag("Uses the desktop", Some(session));
    facts.flag("Network", online);
    facts.text
}

pub(super) fn settings(settings: &Settings, private: &Private, names: bool) -> String {
    let mut facts = Facts::default();
    let login = &settings.start_at_login;
    facts.flag("Start at login", login.on);
    facts.word("Start at login, the desktop's answer", login.answer);
    if names {
        let details = login.details.as_deref();
        facts.said("Start at login, details", details, private);
    }
    facts.flag("Show the tray icon", Some(settings.show_tray));
    facts.flag("The desktop has a tray", settings.tray_available);
    facts.word("Appearance", Some(settings.appearance));
    let waits = Some(settings.pause_on_metered);
    facts.flag("Large files wait on metered networks", waits);
    facts.flag("The network is metered", settings.metered);
    facts.text
}

/// The accounts the user sees and then their libraries, numbered as in the log.
pub(super) fn accounts(state: &State, private: &Private, names: bool, now: i64) -> String {
    let mut text = String::new();
    let shown: Vec<_> = state.all().filter(Entry::visible).collect();
    let count = shown.len();
    let libraries = shown.iter().filter(|live| live.library.is_some()).count();
    let _ = writeln!(text, "Accounts: {}", count - libraries);
    if libraries > 0 {
        let _ = writeln!(text, "SharePoint libraries: {libraries}");
    }
    let queued = state.pending_deletions.len();
    let _ = writeln!(text, "Sign-ins still to delete: {queued}");
    for (n, live) in shown.iter().enumerate() {
        let (kind, first) = match live.library {
            None => ("Account", String::new()),
            Some(library) => {
                let above = shown
                    .iter()
                    .position(|above| above.record.id == library.account);
                ("Library", of_library(library, above))
            }
        };
        let account = first + &account(live, private, names, now);
        if text.len() + account.len() > TEXT_MAX {
            let _ = writeln!(text, "\nThe other {} are left out.", count - n);
            break;
        }
        let _ = write!(text, "\n{kind} {}\n{account}", n + 1);
    }
    text
}

impl Facts {
    /// Those of one account or library.
    fn below() -> Self {
        Self {
            text: String::new(),
            indent: "  ",
        }
    }
}

/// What only a library has. `above`: the place of its account among those listed.
fn of_library(library: &Library, above: Option<usize>) -> String {
    let mut facts = Facts::below();
    if let Some(above) = above {
        facts.add("Of account", above + 1);
    }
    facts.word("Writing", Some(library.writing));
    facts.word("Cannot be reached", library.out_of_reach);
    facts.text
}

fn account(live: &Entry<'_>, private: &Private, names: bool, now: i64) -> String {
    let mut facts = Facts::below();
    let (summary, status, problem) = (live.summary(), live.status(), live.problem());
    if names {
        facts.said("Name", Some(&summary.name), private);
        facts.said("E-mail address", Some(&summary.email), private);
        let organisation = problem.organisation.as_deref();
        facts.said("Organisation", organisation, private);
    }
    facts.word("Provider", Some(&summary.provider));
    facts.word("Kind", Some(summary.kind));
    let builtin = live.account.own.client_id.is_builtin();
    facts.flag("Built-in client ID", Some(builtin));
    facts.word("State", Some(status.state));
    facts.word("Reason", status.reason);
    facts.word("Phase", status.phase);
    facts.word("Problem", status.problem);
    facts.word("Folder problem", status.folder_problem);
    facts.word("Notice", status.notice);
    facts.word("Client problem", status.client_problem);
    facts.word("Sign-in expires", status.expiry);
    let details = problem.details.as_deref();
    facts.word("Error", details.and_then(error_code));
    if names {
        facts.said("Details", details, private);
    }
    facts.flag("Being signed out", Some(live.signing_out));
    let storage = live.account.storage();
    facts.word("Storage", Some(storage.level));
    facts.word("Storage problem", storage.last_error);
    // In whole GB: the bytes would be the same nowhere else.
    let gigabytes = |bytes: Option<u64>| bytes.map(|bytes| bytes >> 30);
    facts.number("Storage used, GB", gigabytes(storage.used));
    facts.number("Storage in all, GB", gigabytes(storage.total));
    if let Some(folder) = &live.record.folder {
        if names {
            facts.said("Folder", Some(&folder.path), private);
        }
        facts.flag("Syncs both ways", Some(folder.two_way));
        facts.flag("Paused", Some(live.record.paused));
        facts.flag("Syncs large files anyway", Some(live.anyway));
        facts.ago("Last in step", status.last_sync, now);
        progress(&mut facts, live, now);
    } else {
        facts.add("Folder", "none");
    }
    facts.text
}

/// How far the account's syncing is, and what does not sync.
fn progress(facts: &mut Facts, live: &Entry<'_>, now: i64) {
    let progress = live.progress();
    facts.number("Files", progress.total_files);
    facts.number("Files in step", progress.synced_files);
    facts.add("Downloading", progress.downloading);
    facts.add("Uploading", progress.uploading);
    facts.add("Other changes", progress.applying);
    facts.add("Being confirmed", progress.confirming);
    facts.add("Waiting for an unmetered network", progress.metered_files);
    let trash = live.synced.trash.as_ref();
    facts.word("Trash problem", trash.map(|(problem, _)| *problem));
    let stop = match live.synced.last_stop() {
        None => "no",
        Some((_, false)) => "yes",
        Some((_, true)) => "answered, being carried out",
    };
    facts.add("Safety stop", stop);
    // Without it, that nothing is listed below says nothing.
    facts.flag("Unsynced files known", Some(live.synced.issues_known));
    for group in issues::count(&live.synced.filed, &BTreeMap::new(), now) {
        let (Some(name), Some(section)) = (word(&group.group), word(&group.section)) else {
            continue;
        };
        facts.add(
            "Not synced",
            format_args!("{} {name} ({section})", group.count),
        );
    }
}

/// The code in the first line of an error's details ([`crate::errors`]), which is one of ours.
fn error_code(details: &str) -> Option<&str> {
    let code = details.lines().next()?.strip_prefix("Asya Drive error: ")?;
    is_word(code).then_some(code)
}

#[cfg(test)]
mod tests {
    /// The check box "Include file, folder and account names" says what it adds (DESIGN §9.5). A fact that
    /// is added here comes with the names as well, so its kind has to be in those words.
    #[test]
    fn what_comes_with_the_names_is_what_the_check_box_says() {
        let source = include_str!("facts.rs");
        let code = source.split("\nmod tests {").next().unwrap_or_default();
        let labels: Vec<&str> = code
            .split(".said(")
            .skip(1)
            .filter_map(|call| call.split('"').nth(1))
            .collect();
        assert_eq!(
            labels,
            [
                // Error messages.
                "Start at login, details",
                "Name",
                "E-mail address",
                "Organisation",
                // Error messages.
                "Details",
                "Folder",
            ]
        );
    }
}
