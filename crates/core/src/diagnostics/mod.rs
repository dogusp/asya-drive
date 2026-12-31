//! "Save diagnostics" (DESIGN §9.5): a few text files for a problem report, which the user reads before
//! they are saved, and which Asya Drive itself sends nowhere.
//!
//! A report is meant to be public. So it is not the daemon's state with the private parts taken out, but
//! is put together from single facts chosen for it (`facts`) and from the parts of the last log lines that
//! are listed (`log`): what nobody thought of is missing, not published. The user may let names in, of
//! files, folders and accounts; whatever text comes in with them goes through `clean` first. What is
//! shown is what is saved, byte for byte: the archive (`archive`) is made of the preview's own texts.

mod archive;
mod clean;
mod facts;
mod log;

use std::{fs::File, io, sync::Arc};

use asya_drive_ipc::{
    DaemonError, OwnedFile,
    types::{DiagnosticsFile, DiagnosticsPreview},
};
use asya_drive_log::{Entry, chain};
use asya_drive_portable::{is_ordinary, write_all_at};
use tracing::{info, warn};
use zbus::names::OwnedUniqueName;

use crate::{Running, ids::new_id, live::SignIn, shared::State};
use clean::Private;
use log::Numbers;

/// The most bytes of one file, about.
const TEXT_MAX: usize = 512 * 1024;

/// How many previews are kept for one connection: a second one may be asked for while the first is made.
const KEPT_EACH: usize = 2;

/// How many for all of them.
const KEPT: usize = 8;

/// Fields of the stored identities that hold names and no ids.
const SHOWN: [&str; 3] = ["email", "display_name", "organisation"];

/// The previews that can be saved, the oldest first.
#[derive(Default)]
pub(crate) struct Previews(Vec<Preview>);

/// A report as it was shown.
pub(crate) struct Preview {
    id: String,
    caller: OwnedUniqueName,
    files: Arc<Vec<DiagnosticsFile>>,
}

impl Previews {
    /// Keeps one, and forgets the oldest there is no room for.
    pub(crate) fn add(&mut self, preview: Preview) {
        let caller = preview.caller.clone();
        self.0.push(preview);
        let of_caller = self.0.iter().filter(|kept| kept.caller == caller).count();
        let oldest = if of_caller > KEPT_EACH {
            self.0.iter().position(|kept| kept.caller == caller)
        } else {
            (self.0.len() > KEPT).then_some(0)
        };
        if let Some(oldest) = oldest {
            self.0.remove(oldest);
        }
    }

    pub(crate) fn get(
        &self,
        caller: &OwnedUniqueName,
        id: &str,
    ) -> Option<Arc<Vec<DiagnosticsFile>>> {
        let found = self
            .0
            .iter()
            .find(|kept| kept.id == id && kept.caller == *caller)?;
        Some(Arc::clone(&found.files))
    }

    /// Forgets those of a connection that is gone.
    pub(crate) fn forget(&mut self, caller: &OwnedUniqueName) {
        self.0.retain(|kept| kept.caller != *caller);
    }
}

/// Whether `text` has the shape of a name a program gives to something: a code, a state, a variant. A
/// path, a file with an ending, a sentence and an address have not.
fn is_word(text: &str) -> bool {
    (1..=40).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-()".contains(&b))
}

impl Running {
    /// The report as it would be saved now, with the names of files, folders and accounts if `names`.
    pub(crate) async fn prepare_diagnostics(
        &self,
        caller: OwnedUniqueName,
        names: bool,
    ) -> Result<DiagnosticsPreview, DaemonError> {
        let id = new_id().map_err(|error| {
            DaemonError::Failed(format!("cannot name the report: {}", chain(&error)))
        })?;
        let settings = self.settings().await;
        let running = Self {
            shared: Arc::clone(&self.shared),
        };
        // Half a megabyte of text is gone over: not on a thread that answers others.
        let files = tokio::task::spawn_blocking(move || {
            running.report(&settings, &asya_drive_log::recent(), names)
        })
        .await
        .map_err(|error| DaemonError::Failed(format!("cannot prepare the report: {error}")))?;
        self.shared.life.keep_preview(Preview {
            id: id.clone(),
            caller,
            files: Arc::new(files.clone()),
        });
        Ok(DiagnosticsPreview { id, files })
    }

    fn report(
        &self,
        settings: &asya_drive_ipc::types::Settings,
        entries: &[Arc<Entry>],
        names: bool,
    ) -> Vec<DiagnosticsFile> {
        let machine = &self.shared.env.machine;
        let mut private = Private::new(&machine.places.home, &machine.device, &machine.host);
        let online = self.shared.life.online();
        let (numbers, accounts) = self.shared.with(|state| {
            add_ids(state, &mut private);
            let accounts = facts::accounts(state, &private, names, crate::unix_now());
            (numbers(state), accounts)
        });
        let flatpak = machine.places.sandbox.is_some();
        let session = machine.desktop.session.is_some();
        [
            ("version.txt", facts::version(flatpak)),
            (
                "system.txt",
                facts::system(&machine.system, session, online),
            ),
            ("settings.txt", facts::settings(settings, &private, names)),
            ("accounts.txt", accounts),
            ("log.txt", log::text(entries, &numbers, &private, names)),
        ]
        .into_iter()
        .map(|(name, text)| DiagnosticsFile {
            name: name.to_owned(),
            size: text.len() as u64,
            text,
        })
        .collect()
    }

    /// Writes the archive of a preview into `file`, in place of what it holds.
    pub(crate) async fn save_diagnostics(
        &self,
        caller: &OwnedUniqueName,
        id: &str,
        file: OwnedFile,
    ) -> Result<(), DaemonError> {
        let files = self.shared.life.preview(caller, id).ok_or_else(|| {
            DaemonError::UnknownCheck("no report was prepared under this id".to_owned())
        })?;
        let now = u64::try_from(crate::unix_now()).unwrap_or_default();
        let written = tokio::task::spawn_blocking(move || {
            let files = files.iter();
            let files = files.map(|file| (file.name.as_str(), file.text.as_str()));
            write(file, &archive::archive(files, now))
        })
        .await
        .unwrap_or_else(|error| Err(io::Error::other(error.to_string())));
        match written {
            Ok(()) => {
                info!("a problem report was saved");
                Ok(())
            }
            Err(error) => {
                warn!(%error, "cannot save a problem report");
                Err(DaemonError::Failed(format!(
                    "cannot write the file: {error}"
                )))
            }
        }
    }
}

/// Writes `bytes` as the whole content of `file`, which has to be a regular one: a pipe or a device would
/// take a part and hold the daemon up.
fn write(file: OwnedFile, bytes: &[u8]) -> io::Result<()> {
    let file = File::from(file);
    if !is_ordinary(&file)? {
        return Err(io::Error::other("it is not a regular file"));
    }
    file.set_len(0)?;
    let written = write_all_at(&file, bytes, 0).and_then(|()| file.sync_all());
    if written.is_err() {
        // Half an archive is none.
        let _ = file.set_len(0);
    }
    written
}

/// The accounts the user sees and then their libraries, by their ids, numbered from 1.
fn numbers(state: &State) -> Numbers {
    let shown = state.all().filter(|live| live.visible());
    let ids = shown.map(|live| live.record.id.clone());
    ids.zip(1..).collect()
}

/// Every id the account file knows, of accounts, libraries, people, organisations, drives, clients and disks.
fn add_ids(state: &State, private: &mut Private) {
    for live in state.all() {
        private.add_id(&live.record.id);
        if let Some(folder) = live.folder() {
            private.add_id(&folder.marker);
            if let Some(disk) = &folder.disk {
                private.add_id(disk);
            }
        }
        if let Some(library) = live.library {
            private.add_id(&library.drive_id);
            continue;
        }
        let own = &live.account.own;
        for identity in [Some(&own.identity), own.replaced_by.as_ref()] {
            if let Some(Ok(value)) = identity.map(serde_json::to_value) {
                add_strings(&value, private);
            }
        }
        for drive in &own.replaced_drives {
            private.add_id(drive);
        }
        add_clients(own, private);
    }
}

/// The user's own clients, and the Google projects they belong to: Google's messages name a project by its
/// ID or by its number, with which its client ids begin.
fn add_clients(own: &SignIn, private: &mut Private) {
    for client in std::iter::once(&own.client_id).chain(&own.other_client_ids) {
        if client.is_builtin() {
            continue;
        }
        private.add_id(&client.to_string());
        if let Some(google) = client.google() {
            let id = google.as_str();
            let number = id.find(|c: char| !c.is_ascii_digit()).unwrap_or(id.len());
            private.add_id(&id[..number]);
        }
    }
    if let Some(project) = &own.project {
        private.add_id(project);
    }
}

/// The ids in a stored identity: its texts but the names. Every id has a digit in it, and what kind of
/// account it is has none.
fn add_strings(value: &serde_json::Value, private: &mut Private) {
    match value {
        serde_json::Value::String(text) if text.contains(|c: char| c.is_ascii_digit()) => {
            private.add_id(text);
        }
        serde_json::Value::Object(fields) => {
            for (name, value) in fields {
                if !SHOWN.contains(&name.as_str()) {
                    add_strings(value, private);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::{
        file::tests::{google_record, record},
        libraries::tests::library,
        provider::{ClientId, tests::google_client},
        shared::{Account, Library},
    };

    /// A library is numbered after the accounts, and neither its drive nor its site is named.
    #[test]
    fn a_library_is_in_the_report_without_its_names() {
        let account = record(1);
        let mut below = library(1, &account);
        below.writing = crate::libraries::Writing::CheckOut;
        let (id, drive) = (below.id.clone(), below.drive_id.clone());
        let mut state = State {
            accounts: vec![Account::new(account), Account::new(record(2))],
            libraries: vec![Library::new(below)],
            ..State::default()
        };
        state.libraries[0].out_of_reach = Some(crate::live::OutOfReach::NoAccess);
        assert_eq!(numbers(&state).get(&id), Some(&3));
        let mut private = Private::default();
        add_ids(&state, &mut private);
        assert_eq!(private.clean(&format!("{id} {drive}")), "[id] [id]");
        let text = facts::accounts(&state, &private, false, 0);
        assert!(
            text.starts_with("Accounts: 2\nSharePoint libraries: 1\n"),
            "{text}"
        );
        let (_, library) = text.split_once("\nLibrary 3\n").unwrap();
        assert!(
            library.contains("  Of account: 1\n  Writing: check_out\n"),
            "{text}"
        );
        assert!(
            library.contains("  Cannot be reached: no_access\n"),
            "{text}"
        );
        for private in ["Team", "Plans", "sharepoint.com"] {
            assert!(!text.contains(private), "{text}");
        }
    }

    /// What Google says while its Drive API is off names the user's own project, by number and by ID.
    #[test]
    fn a_report_does_not_name_a_project_of_the_users() {
        let mut account = google_record(1, None);
        account.project = Some("annas-drive-482913".to_owned());
        account.other_client_ids = vec![google_client(2)];
        let mut private = Private::new(Path::new("/home/anna"), "Linux", "");
        add_clients(&Account::new(account).own, &mut private);
        for number in ["123456789011", "123456789012"] {
            let said = format!(
                "Google Drive API has not been used in project {number} before or it is disabled. \
                 Enable it by visiting https://console.developers.google.com/apis?project={number} \
                 then retry. ({number}, annas-drive-482913, {number}-fakefakefake)"
            );
            let clean = private.clean(&said);
            for part in [number, "annas", "482913"] {
                assert!(!clean.contains(part), "{part}: {clean}");
            }
            assert!(
                clean.contains("not been used in project [id] before or it is disabled."),
                "{clean}"
            );
        }
    }

    #[test]
    fn the_built_in_client_is_no_secret_and_one_of_the_users_is() {
        let own = "12345678-0000-0000-0000-000000000001";
        let mut account = record(1);
        let client = asya_drive_onedrive::ClientId::parse(own).unwrap();
        account.other_client_ids = vec![ClientId::Microsoft(client)];
        let mut private = Private::default();
        add_clients(&Account::new(account).own, &mut private);
        assert_eq!(private.clean(&format!("by {own}.")), "by [id].");
    }
}
