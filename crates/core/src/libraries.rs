//! What the account file keeps of the `SharePoint` libraries an account syncs, each below its account
//! (ARCHITECTURE §5, "SharePoint libraries"), and the rules for reading it back.
//!
//! - **A library is no account.** Its record is in a list of its own, so nothing that goes through the accounts
//!   (signing in and out, the window's list, the password store) ever meets one. It has no identity, no client and no
//!   sign-in, and names the account whose session it uses.
//! - **Its id is of the same kind as an account's**, and no account and no other library has it. Whatever goes by such an id
//!   works for it as it is: the state database, the journals, the queue of databases to delete and the
//!   folders to be moved back.
//! - **The drive's id is what the library is.** It never changes in a record.
//! - **Only an account of an organisation has libraries.** None is there twice under one account, and
//!   the account's own drive is none: two engines would then sync one drive. Two accounts may have
//!   the same library, each with a folder of its own.
//! - **It ends with its account.** One whose account was being signed out as the daemon stopped goes with it. One whose
//!   account is not in the file is dropped, and with the same care as an account's record: the
//!   file is set aside, and its database is not queued, as both may be a newer Asya Drive's.
//!
//! What runs for a library is [`crate::live::Library`]. Whether it takes changes is found out by its engine, or by a look at
//! its columns, and kept here for the next one ([`crate::syncing::writing`]).

use std::{
    collections::{HashMap, HashSet},
    fmt,
};

use asya_drive_ipc::types::{AccountKind, NAME_MAX, is_id};
use asya_drive_onedrive::{DriveId, ItemId, SharePointAddress};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::{
    file::{AccountRecord, TreeNoticeRecord, tidy_database_id, tidy_folder},
    names,
    syncing::record::FolderRecord,
};

/// The most libraries kept, of all accounts together: far beyond any real use.
pub(crate) const MAX_LIBRARIES: usize = 1000;

/// The longest title kept, in characters. `SharePoint` allows 255.
const TITLE_MAX: usize = 255;

/// The title of a library whose own has nothing that can be shown.
const NO_TITLE: &str = "Library";

/// A folder of a library that its setup starts with: a shortcut or an address led to it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartsWith {
    /// Its id in the library.
    pub id: String,
    /// Its name, to show until the library is listed: text from outside.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Without the name.
impl fmt::Debug for StartsWith {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StartsWith").finish_non_exhaustive()
    }
}

/// Whether what is changed here can reach the library (ARCHITECTURE §5, "Read-only libraries"). No field of
/// Graph says so beforehand: the first upload does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Writing {
    /// Not known yet: the first upload goes alone.
    #[default]
    NotKnown,
    /// An upload was taken as it is.
    Possible,
    /// Read-only here: every file wants to be checked out before a change, and checked in after it.
    CheckOut,
    /// Read-only here: details have to be filled in for every file.
    RequiredColumns,
    /// Read-only here: somebody has to approve each change.
    Approval,
    /// Read-only here: what it serves is protected for each person.
    Protected,
    /// Read-only here, for a reason that is none of these.
    Refused,
}

impl Writing {
    #[expect(
        clippy::trivially_copy_pass_by_ref,
        reason = "serde calls it with a reference"
    )]
    fn is_not_known(&self) -> bool {
        *self == Self::NotKnown
    }

    /// Files are only read in this library.
    pub(crate) fn is_read_only(self) -> bool {
        !matches!(self, Self::NotKnown | Self::Possible)
    }
}

/// One `SharePoint` library as it is kept between runs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LibraryRecord {
    /// 32 hexadecimal digits, random, never reused, of the same kind as an account's.
    pub(crate) id: String,
    /// The id of the account it belongs to.
    pub(crate) account: String,
    /// The library as a drive.
    pub(crate) drive_id: String,
    /// Its address in the browser, when Microsoft gave one that may be opened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) address: Option<String>,
    /// Its site's title, or the name in the address; `None` for one of the organisation's root site whose title is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) site: Option<String>,
    /// Its own title.
    pub(crate) name: String,
    /// The folder that alone starts checked in its setup, until that is finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) starts_with: Option<StartsWith>,
    /// Whether changes can reach it.
    #[serde(default, skip_serializing_if = "Writing::is_not_known")]
    pub(crate) writing: Writing,
    /// The user wants to know again whether changes can reach it, and no upload has shown it since.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) tries_again: bool,
    /// When it was found out that it takes no changes, in seconds since 1970, until the user has read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) read_only_since: Option<i64>,
    /// See [`AccountRecord::database_id`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) database_id: Option<String>,
    /// See [`AccountRecord::tree_notice`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tree_notice: Option<TreeNoticeRecord>,
    /// Its sync folder; `None` until the user finished the setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) folder: Option<FolderRecord>,
    /// The user paused syncing it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) paused: bool,
}

/// Without what tells who the user works for.
impl fmt::Debug for LibraryRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LibraryRecord")
            .field("id", &self.id)
            .field("account", &self.account)
            .field("has_folder", &self.folder.is_some())
            .field("paused", &self.paused)
            .field("writing", &self.writing)
            .finish_non_exhaustive()
    }
}

impl LibraryRecord {
    /// The record of `library`, which `account` is to sync, with the name of its site as far as it is known.
    pub(crate) fn new(
        id: String,
        account: &str,
        library: &asya_drive_onedrive::Library,
        site: Option<String>,
        starts_with: Option<StartsWith>,
    ) -> Self {
        let mut record = Self {
            id,
            account: account.to_owned(),
            drive_id: library.drive.as_str().to_owned(),
            address: library.address.clone(),
            site,
            name: library.name.clone(),
            starts_with,
            writing: Writing::NotKnown,
            tries_again: false,
            read_only_since: None,
            database_id: None,
            tree_notice: None,
            folder: None,
            paused: false,
        };
        // Names and address are text from outside: the rules are those for what is read back.
        record.tidy();
        record
    }

    /// The site and the library, as one name no longer than an account's.
    pub(crate) fn shown_name(&self) -> String {
        let whole = match &self.site {
            Some(site) => format!("{site} - {}", self.name),
            None => self.name.clone(),
        };
        names::truncate(&whole, NAME_MAX)
    }

    /// Sets right the parts a file may hold but the daemon never writes; returns whether there were any.
    fn tidy(&mut self) -> bool {
        let name = title(&self.name).unwrap_or_else(|| NO_TITLE.to_owned());
        let site = self.site.as_deref().and_then(title);
        let mut changed = name != self.name || site != self.site;
        self.name = name;
        self.site = site;
        // It is opened in the browser.
        let is_wrong = |address: &mut String| {
            !address.starts_with("https://") || SharePointAddress::parse(address).is_err()
        };
        changed |= self.address.take_if(is_wrong).is_some();
        let is_none = |folder: &mut StartsWith| ItemId::new(&folder.id).is_err();
        changed |= self.starts_with.take_if(is_none).is_some();
        if let Some(folder) = &mut self.starts_with {
            let name = folder.name.as_deref().and_then(title);
            changed |= name != folder.name;
            folder.name = name;
        }
        if !self.writing.is_read_only() {
            changed |= self.read_only_since.take().is_some();
        }
        changed |= tidy_database_id(&mut self.database_id);
        changed | tidy_folder(&mut self.folder)
    }
}

/// `text` as a title that can be shown; `None` when nothing of it can.
fn title(text: &str) -> Option<String> {
    let title = names::truncate(&names::clean(text), TITLE_MAX);
    (!title.is_empty()).then_some(title)
}

/// The libraries of an account file.
#[derive(Debug, Default)]
pub(crate) struct Read {
    /// Those whose account is there, in the file's order.
    pub(crate) kept: Vec<LibraryRecord>,
    /// Those whose account is being given up: they go with it.
    pub(crate) ended: Vec<LibraryRecord>,
    /// Something was dropped or set right: the original file is to be kept.
    pub(crate) broke_a_rule: bool,
}

/// Reads the libraries in `values` by the rules of the module documentation. `accounts` are the accounts that
/// stay, `ended` the ids of those given up, and `known` every id in use, to which the libraries' are added.
pub(crate) fn read(
    values: Vec<serde_json::Value>,
    accounts: &[AccountRecord],
    ended: &HashSet<String>,
    known: &mut HashSet<String>,
) -> Read {
    let mut read = Read::default();
    // The drives of each account that can have libraries; its own is the first.
    let mut drives: HashMap<&str, Vec<DriveId>> = accounts
        .iter()
        .filter(|account| account.identity.kind() == AccountKind::Work)
        .filter_map(|account| {
            let own = DriveId::new(account.identity.drive_id()?).ok()?;
            Some((account.id.as_str(), vec![own]))
        })
        .collect();
    for value in values {
        let record = LibraryRecord::deserialize(value).ok();
        let record = record.filter(|record| is_id(&record.id));
        let read_whole = record.and_then(|record| {
            let drive = DriveId::new(&record.drive_id).ok()?;
            Some((record, drive))
        });
        let Some((mut record, drive)) = read_whole else {
            warn!("dropped the record of a library that cannot be read; its folder stays as it is");
            read.broke_a_rule = true;
            continue;
        };
        if !known.insert(record.id.clone()) {
            warn!(library = %record.id, "dropped the record of a library whose id is in use already");
            read.broke_a_rule = true;
            continue;
        }
        if !ended.contains(&record.account) {
            let Some(others) = drives.get_mut(record.account.as_str()) else {
                warn!(library = %record.id, "dropped the record of a library without an account that can have one; its folder stays as it is");
                read.broke_a_rule = true;
                continue;
            };
            if others.iter().any(|other| other.same_drive(&drive)) {
                warn!(library = %record.id, "dropped the record of a library that its account syncs already; its folder stays as it is");
                read.broke_a_rule = true;
                continue;
            }
            if read.kept.len() >= MAX_LIBRARIES {
                warn!(library = %record.id, "dropped the record of a library past the limit; its folder stays as it is");
                read.broke_a_rule = true;
                continue;
            }
            others.push(drive);
        }
        if record.tidy() {
            warn!(library = %record.id, "the record of a library held something it may not; it was set right");
            read.broke_a_rule = true;
        }
        if ended.contains(&record.account) {
            read.ended.push(record);
        } else {
            read.kept.push(record);
        }
    }
    read
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
pub(crate) mod tests {
    use super::*;
    use crate::file::tests::{google_record, personal_identity, record};
    use crate::syncing::record::tests::folder;

    /// Library `n` of `account`.
    pub(crate) fn library(n: u8, account: &AccountRecord) -> LibraryRecord {
        LibraryRecord {
            id: format!("{:032x}", 0x1000 + u32::from(n)),
            account: account.id.clone(),
            drive_id: format!("b!library{n}"),
            address: Some("https://example.sharepoint.com/sites/Team/Plans".to_owned()),
            site: Some("Team".to_owned()),
            name: format!("Plans {n}"),
            starts_with: None,
            writing: Writing::NotKnown,
            tries_again: false,
            read_only_since: None,
            database_id: None,
            tree_notice: None,
            folder: None,
            paused: false,
        }
    }

    /// `libraries` read back below `accounts`.
    fn read_back(libraries: &[LibraryRecord], accounts: &[AccountRecord]) -> Read {
        let values = libraries
            .iter()
            .map(|library| serde_json::to_value(library).unwrap())
            .collect();
        let mut known = accounts.iter().map(|account| account.id.clone()).collect();
        read(values, accounts, &HashSet::new(), &mut known)
    }

    #[test]
    fn a_library_is_read_as_it_was_written() {
        let accounts = [record(1), record(2)];
        let mut whole = library(1, &accounts[0]);
        whole.database_id = Some("a".repeat(32));
        whole.folder = Some(folder("/home/ada/Example/Team - Plans"));
        whole.paused = true;
        whole.writing = Writing::CheckOut;
        whole.read_only_since = Some(1_790_000_000);
        let mut bare = library(2, &accounts[0]);
        bare.address = None;
        bare.site = None;
        bare.tries_again = true;
        // The same library under another account is a folder of its own.
        let mut shared = library(3, &accounts[1]);
        shared.drive_id.clone_from(&whole.drive_id);
        let written = [whole, bare, shared];
        let read = read_back(&written, &accounts);
        assert_eq!(read.kept, written);
        assert!(read.ended.is_empty() && !read.broke_a_rule);
    }

    #[test]
    fn that_nothing_is_known_of_writing_is_not_written() {
        let account = record(1);
        let mut library = library(1, &account);
        let json = |library: &LibraryRecord| serde_json::to_value(library).unwrap();
        assert_eq!(json(&library).get("writing"), None);
        for (writing, text, is_read_only) in [
            (Writing::Possible, "possible", false),
            (Writing::CheckOut, "check_out", true),
            (Writing::RequiredColumns, "required_columns", true),
            (Writing::Approval, "approval", true),
            (Writing::Protected, "protected", true),
            (Writing::Refused, "refused", true),
        ] {
            library.writing = writing;
            assert_eq!(json(&library)["writing"], text);
            assert_eq!(writing.is_read_only(), is_read_only);
        }
        assert!(!Writing::NotKnown.is_read_only());
    }

    #[test]
    fn no_library_is_there_twice_and_none_is_the_accounts_own_drive() {
        let account = record(1);
        let first = library(1, &account);
        let mut again = library(2, &account);
        again.drive_id.clone_from(&first.drive_id);
        let mut own = library(3, &account);
        own.drive_id = account.identity.drive_id().unwrap().to_owned();
        let mut same_id = library(4, &account);
        same_id.id.clone_from(&first.id);
        let mut id_of_account = library(5, &account);
        id_of_account.id.clone_from(&account.id);
        for wrong in [again, own, same_id, id_of_account] {
            let read = read_back(&[first.clone(), wrong], std::slice::from_ref(&account));
            assert_eq!(read.kept, std::slice::from_ref(&first));
            assert!(read.broke_a_rule);
        }
    }

    #[test]
    fn only_an_account_of_an_organisation_that_is_there_has_libraries() {
        let personal = AccountRecord {
            identity: personal_identity(),
            ..record(2)
        };
        let google = google_record(3, Some("ROOT3"));
        let accounts = [record(1), personal, google];
        let libraries = [
            library(1, &accounts[0]),
            library(2, &accounts[1]),
            library(3, &accounts[2]),
            library(4, &record(4)),
        ];
        let read = read_back(&libraries, &accounts);
        assert_eq!(read.kept, libraries[..1]);
        assert!(read.ended.is_empty() && read.broke_a_rule);
    }

    #[test]
    fn what_cannot_be_read_is_dropped_and_the_rest_stays() {
        let account = record(1);
        let good = library(1, &account);
        let with = |field: &str, value: serde_json::Value| {
            let mut json = serde_json::to_value(library(2, &account)).unwrap();
            json[field] = value;
            json
        };
        for bad in [
            5.into(),
            with("id", "../../etc".into()),
            with("drive_id", "a b".into()),
            with("drive_id", "".into()),
            with("writing", "sometimes".into()),
            with("from_the_future", true.into()),
        ] {
            let values = vec![bad, serde_json::to_value(&good).unwrap()];
            let mut known = HashSet::from([account.id.clone()]);
            let accounts = std::slice::from_ref(&account);
            let read = read(values, accounts, &HashSet::new(), &mut known);
            assert_eq!(read.kept, std::slice::from_ref(&good));
            assert!(read.broke_a_rule);
        }
    }

    #[test]
    fn what_is_shown_or_opened_is_set_right() {
        let account = record(1);
        let mut odd = library(1, &account);
        odd.name = " \u{202e} ".to_owned();
        odd.site = Some(format!("Te\u{200b}am\n{}", "x".repeat(400)));
        odd.database_id = Some("../etc".to_owned());
        odd.folder = Some(FolderRecord {
            path: "/home/../etc".to_owned(),
            ..folder("/home/ada/Plans")
        });
        for address in [
            "https://sharepoint.com.example.org/sites/Team",
            "http://example.sharepoint.com/sites/Team",
            "example.sharepoint.com/sites/Team",
            "file:///etc/passwd",
        ] {
            odd.address = Some(address.to_owned());
            let read = read_back(std::slice::from_ref(&odd), std::slice::from_ref(&account));
            assert!(read.broke_a_rule);
            let library = &read.kept[0];
            assert_eq!(library.name, NO_TITLE);
            let site = library.site.as_deref().unwrap();
            assert!(site.starts_with("Team x"), "{site}");
            assert_eq!(site.chars().count(), TITLE_MAX);
            assert_eq!(library.address, None);
            assert_eq!(library.database_id, None);
            assert_eq!(library.folder, None);
            // Set right once, it stays.
            let again = read_back(&read.kept, std::slice::from_ref(&account));
            assert_eq!(again.kept, read.kept);
            assert!(!again.broke_a_rule);
        }
    }

    #[test]
    fn libraries_go_with_an_account_that_is_given_up() {
        let accounts = [record(1)];
        let gone = record(2);
        let values = [library(1, &accounts[0]), library(2, &gone)]
            .iter()
            .map(|library| serde_json::to_value(library).unwrap())
            .collect();
        let mut known = HashSet::from([accounts[0].id.clone(), gone.id.clone()]);
        let ended = HashSet::from([gone.id.clone()]);
        let read = read(values, &accounts, &ended, &mut known);
        assert_eq!(read.kept, [library(1, &accounts[0])]);
        assert_eq!(read.ended, [library(2, &gone)]);
        assert!(!read.broke_a_rule);
    }

    #[test]
    fn the_name_shown_has_both_and_is_no_longer_than_an_accounts() {
        let mut library = library(1, &record(1));
        assert_eq!(library.shown_name(), "Team - Plans 1");
        library.site = None;
        assert_eq!(library.shown_name(), "Plans 1");
        library.site = Some("x".repeat(TITLE_MAX));
        assert_eq!(library.shown_name().chars().count(), NAME_MAX);
    }

    #[test]
    fn what_is_logged_names_nobody() {
        let text = format!("{:?}", library(1, &record(1)));
        for private in ["Team", "Plans", "example", "b!library"] {
            assert!(!text.contains(private), "{text}");
        }
    }
    /// What Microsoft says of a library is made fit for the window and the browser before it is kept.
    #[test]
    fn a_new_record_keeps_the_rules_of_a_read_one() {
        let account = record(1);
        let starts_with = |id: &str| {
            Some(StartsWith {
                id: id.to_owned(),
                name: Some("Pl\u{202e}ans".to_owned()),
            })
        };
        let id = library(1, &account).id;
        let found = library(1, &account);
        let mut new = LibraryRecord {
            name: "\u{202e}".to_owned(),
            address: Some("https://example.com/sites/Team".to_owned()),
            starts_with: starts_with("01FOLDER"),
            ..found
        };
        assert!(new.tidy());
        assert_eq!(new.name, NO_TITLE);
        assert_eq!(new.address, None);
        let folder = new.starts_with.clone().unwrap();
        assert_eq!(folder.name.as_deref(), Some("Plans"));
        // It is read back as it was written.
        let read = read_back(std::slice::from_ref(&new), std::slice::from_ref(&account));
        assert!(!read.broke_a_rule);
        assert_eq!(read.kept, [new.clone()]);
        assert_eq!(read.kept[0].id, id);
        new.starts_with = starts_with("");
        assert!(new.tidy());
        assert_eq!(new.starts_with, None);
    }
}
