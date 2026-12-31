//! The account file, `$XDG_STATE_HOME/asya-drive/accounts.json`: what the daemon keeps about each
//! account between runs, and the sign-ins still to delete from the password store. Never a
//! token (ARCHITECTURE §8: refresh tokens live only in the Secret Service).
//!
//! # Writing
//!
//! Every change writes the whole file again, atomically: a new file `.accounts.json.<random>.tmp`
//! is created beside it (`O_EXCL | O_NOFOLLOW`, mode 0600 whatever the umask), written, synced,
//! renamed over `accounts.json`, and the folder is synced. A crash at any point leaves either the
//! old file or the new one, never a mixture; temporary files a crash left behind are removed when
//! the file is next loaded. The folder is the user's own, mode 0700 (the window keeps its own
//! `window.toml` in it too), and nothing in it is followed through a symbolic link.
//!
//! # Changes cut short
//!
//! An account being added is written with `pending: "adding"` before its sign-in is stored, and
//! one being signed out with `pending: "signing_out"` before its sign-in is deleted; the mark is
//! removed once that is done. A record still marked when the file is loaded (the daemon stopped
//! in between) is removed and its sign-in queued for deletion, so neither a half-added account
//! nor a sign-in without an account survives a crash.
//!
//! # Reading
//!
//! A file of a newer format (`version` above [`VERSION`]) stops the daemon rather than being
//! overwritten. A file of an older format is converted as it is read and written back as the format its
//! content needs: [`VERSION`] with libraries, [`WITHOUT_LIBRARIES`] without (see "Formats"). Every new
//! field or value this file may hold raises [`VERSION`], so a file
//! with a field or value this build does not know was not written by Asya Drive: unknown fields are
//! refused, not carried along. A file that cannot be read (not JSON, an unknown field at the
//! top, more than [`MAX_ACCOUNTS`] accounts) is set aside and the daemon starts without accounts.
//! A record that breaks a rule (unreadable, an unknown field, an id that is not an id, a
//! duplicate id, an unknown provider) is dropped and logged, and the original file is set aside
//! before the cleaned one is written, so nothing a person may want back is lost; the sign-in of
//! a dropped record is left in the password store, never queued for deletion (the record may be
//! the account of a newer Asya Drive). Only the cut-short changes above and the conversion are
//! finished without setting the file aside.
//!
//! # Files set aside
//!
//! `accounts.json.set-aside-<unix time>`, with `-2`, `-3`… when that name is taken. A file whose
//! very bytes are set aside already is not kept twice (the daemon may stop between setting it
//! aside and writing the cleaned file, again and again), and only the newest [`KEPT_ASIDE`] are
//! kept. When the original cannot be kept, the daemon does not start: it never overwrites a file
//! it could not read without keeping it ([`FileError::NotKept`]).
//!
//! They hold the accounts' e-mail addresses and names, so none is kept for good: each is removed
//! [`KEPT_ASIDE_FOR`] after it was set aside, at a start or by a look once a day while the daemon
//! runs (decided 2026-12-22: a month is enough to notice missing accounts and look for them). The
//! time is the one in its name; one from the future (the clock was ahead) counts from when it is
//! first seen so. A clock that jumps ahead removes one early: it is a copy for a person to look
//! at, and no sign-in is lost with it.
//!
//! # The queue of sign-ins to delete
//!
//! Each entry holds the account's id and the prompts through which the password store may still
//! save the sign-in later ([`LeftPrompts`]), which decide when it ends ([`crate::deletions`]). It
//! holds no time: no entry ends because of its age. No entry is ever given up to make room:
//! at [`MAX_QUEUED`] a new "Remove anyway" and a new account are refused instead, which takes a
//! password store out of reach for thousands of sign-outs. What must be queued without asking
//! (an addition cut short, a sign-out that found nothing) still is; there is room for that.
//!
//! # The queue of state databases to delete
//!
//! The database of an account that is removed is deleted after the account is gone from this
//! file, or is marked there as signing out, never before: the write that removes the record puts
//! its id in the queue, so a crash
//! in between leaves neither an account without its database nor a database nobody remembers.
//! A record a crash left marked puts its id in both queues. A record that is dropped because it
//! cannot be read does not: its database, like its sign-in, may be a newer Asya Drive's.
//!
//! # Formats
//!
//! - 1 (2026-12-15): `signed_out` is the reason alone, `previous_client_id` one id, the queue a
//!   list of ids.
//! - 2 (2026-12-22): `signed_out` is `{reason, details}`, `details` the text behind **Show
//!   details** (DESIGN §5.2); `other_client_ids` a list; an account's `prompts`; the queue's
//!   entries `{account, prompts}`. Reading format 1: a reason has no details, one previous id
//!   becomes the list, and there are no prompts.
//! - 3 (2026-12-22): an account's `database_id`, the state database it last used
//!   (`crates/state`), so one that is lost or exchanged is noticed; `tree_notice`, what
//!   happened to it, until the user dismisses it; `replaced_drives`, the drives it had before,
//!   whose trees are still to be removed from that database; and `pending_database_deletions`, the ids of
//!   removed accounts whose state databases are still to delete. Reading formats 1 and 2: no
//!   account has a database, and none is to delete.
//! - 4 (2026-12-29): an account's `folder`, its sync folder and how far the user's consent goes
//!   (`syncing/record.rs`); `paused`; and `replaced_by`, the drive that is in the place of its own
//!   until the user decides. Reading formats 1 to 3: no account has a folder. A folder that breaks a
//!   rule is dropped: the account's setup is then not finished, and nothing syncs.
//! - 5 (2026-12-29): accounts of Google's: `provider` is `google`, `identity` theirs
//!   (`provider/identity.rs`), `client_id` one of Google's; `signed_in`, when the account signed in and
//!   until when that is good; `project`, the project of its client; `signed_out` with the reason
//!   `expired`, its `expiry`, and `client_problem`; and the storage's `used_in_drive` and
//!   `used_in_trash`. Never the client's secret, which is in the password store beside the refresh
//!   token. Reading formats 1 to 4: every account is a OneDrive's, and has none of these. A record whose
//!   provider, identity and client do not belong together is dropped as one that cannot be read.
//! - 6 (2026-12-30): files on demand. A folder's `when_opened`, `storage` and `free_up`
//!   (`syncing/record.rs`), and `leaving_folders`: folders of accounts that are gone whose files are still in
//!   a storage folder and have to be moved back. Reading formats 1 to 5: every folder keeps everything on
//!   this computer, and none is to be moved back. An entry of `leaving_folders` that cannot be read is dropped
//!   and the file set aside: the user's files are then still in the storage folder, whose path is in it.
//!   `lost_folders`: storage folders that somebody took away before their files were moved back. Nothing but this list
//!   says where they had been, so an entry stays until the user has pressed its notification, 30 days at most. The same
//!   for files the system kept (`kept`), perhaps (`unsure`), and for a folder whose files cannot be moved back yet (`waits`).
//! - 7 (2026-12-31): `libraries`, the `SharePoint` libraries below their accounts, with the rules of
//!   [`crate::libraries`]. Written only while there is one: without, the file stays of format 6, so that version 1.0.0 can still
//!   read it. With one, that version stops at its start and leaves the file alone, as it does with every newer format; it
//!   can lose no library so. Reading formats 1 to 6: there are none. An entry of `leaving_folders` may have `gives_back`: a
//!   library that is gone, some of whose files may still have no write permission. A folder may have `within`. With either the file is of this
//!   format too, as with whatever else version 1.0.0 does not know: it refuses unknown fields.

use std::{
    collections::HashSet,
    io,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use asya_drive_gdrive as google;
use asya_drive_ipc::types::{Expiry, StatusReason, TreeNotice, check_name, is_id};
use asya_drive_onedrive::Quota;
use asya_drive_secrets::PromptOwner;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::{
    details::{self, Known},
    libraries::{self, LibraryRecord, MAX_LIBRARIES},
    names::Names,
    own_folder::{NotOpened, OwnFolder},
    provider::{ClientId, Identity, Service, is_project},
    syncing::record::FolderRecord,
};

/// The file's name in the state folder.
pub(crate) const FILE: &str = "accounts.json";

/// The newest format this version reads, and the one it writes when there are libraries.
pub(crate) const VERSION: u32 = 7;

/// The format it writes when there are none: the one of version 1.0.0.
const WITHOUT_LIBRARIES: u32 = 6;

/// The largest file read, in bytes: far beyond any real number of accounts, so a file grown by
/// mistake cannot exhaust memory.
const FILE_LIMIT: u64 = 16 * 1024 * 1024;

/// The most accounts the daemon keeps: far beyond any real use. A sign-in of one more is
/// refused, and a file with more is set aside.
pub(crate) const MAX_ACCOUNTS: usize = 1000;

/// How many sign-ins may wait to be deleted before a new "Remove anyway" or a new account is
/// refused.
pub(crate) const MAX_QUEUED: usize = 10_000;

/// The most entries of the queue read: what [`MAX_QUEUED`] lets in, and the entries that are
/// queued without asking (one for each account or library at most, and for the sign-ins running at once).
const QUEUE_LIMIT: usize = MAX_QUEUED + MAX_ACCOUNTS + MAX_LIBRARIES + 100;

/// How many files set aside are kept, the newest.
const KEPT_ASIDE: usize = 5;

/// How long a file set aside is kept, in seconds: 30 days.
pub(crate) const KEPT_ASIDE_FOR: i64 = 30 * DAY;

/// A day, in seconds: also how far ahead of the clock the time of a file set aside may be before
/// it counts as wrong.
const DAY: i64 = 24 * 60 * 60;

/// The most client ids an account keeps beside its current one: each is a change of client id
/// cut short while the password store was saving it, which no one has sixteen of.
pub(crate) const MAX_OTHER_CLIENT_IDS: usize = 16;

/// What the account file holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Stored {
    /// The accounts, in the order they were added.
    pub(crate) accounts: Vec<AccountRecord>,
    /// The `SharePoint` libraries of those accounts, in the order they were added.
    pub(crate) libraries: Vec<LibraryRecord>,
    /// The sign-ins still to be deleted from the password store, the oldest first.
    pub(crate) pending_key_deletions: Vec<QueuedDeletion>,
    /// The removed accounts and libraries whose state databases are still to delete, the oldest first.
    pub(crate) pending_database_deletions: Vec<String>,
    /// The folders of removed accounts and libraries whose files are still to be moved back.
    pub(crate) leaving_folders: Vec<LeavingFolder>,
    /// The folders whose files were not where they were kept, or of which the system kept some, until the user knows.
    pub(crate) lost_folders: Vec<LostFolder>,
}

/// The most entries of [`Stored::lost_folders`]; the oldest goes first.
pub(crate) const MAX_LOST: usize = 20;

/// How long an entry of [`Stored::lost_folders`] is kept, in seconds.
const LOST_FOR: i64 = 30 * 24 * 60 * 60;

/// A folder with files on demand whose files were not where they were kept, so nobody could move them back; or of which
/// the system kept files that had not been synced; or whose files cannot be moved back yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LostFolder {
    /// The id the account has or had.
    pub(crate) account: String,
    /// Its name.
    pub(crate) name: String,
    /// The folder's marker.
    pub(crate) marker: String,
    /// Where the files had been.
    pub(crate) storage: String,
    /// When that was found, in seconds since 1970.
    pub(crate) at: i64,
    /// The files are there: the system kept them in `storage`, which is a folder of its own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) kept: bool,
    /// With `kept`: it may have, there or near it. Nobody can tell any more.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) unsure: bool,
    /// The files are in `storage`, and this is why they cannot be moved back to the folder yet. It is tried again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) waits: Option<String>,
}

/// What is told of a [`LostFolder`]. All of it can be true of one folder, and each is told once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LostKind {
    /// Nobody knows where the files are.
    Gone,
    /// The system kept some.
    Kept,
    /// They cannot be moved back yet.
    Waits,
}

impl LostFolder {
    pub(crate) fn kind(&self) -> LostKind {
        if self.waits.is_some() {
            LostKind::Waits
        } else if self.kept {
            LostKind::Kept
        } else {
            LostKind::Gone
        }
    }
}

/// A folder that no account has any more, whose files are still in its storage folder (files on demand): its account
/// is gone, or took another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LeavingFolder {
    /// The id the account had.
    pub(crate) account: String,
    /// The name it had: until the folder is free, another account is told whose it is.
    pub(crate) name: String,
    /// The folder.
    pub(crate) folder: FolderRecord,
    /// The drive of the library whose folder it was, while files in it may still have no write permission
    /// ([`crate::syncing::writing`]). Only the library's state database knows which, so that stays until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) gives_back: Option<String>,
}

impl LeavingFolder {
    /// The folder of `account`, when something is to be done for its files once that is gone: they are to be moved back, or
    /// to be given their write permission.
    pub(crate) fn of(
        account: &str,
        name: &str,
        folder: &FolderRecord,
        gives_back: Option<&str>,
    ) -> Option<Self> {
        (folder.storage.is_some() || gives_back.is_some()).then(|| Self {
            account: account.to_owned(),
            name: name.to_owned(),
            folder: folder.clone(),
            gives_back: gives_back.map(str::to_owned),
        })
    }

    /// The same for a folder of the library with the drive `drive`. Only where a permission of the file's own keeps it from
    /// being changed was it ever taken away.
    pub(crate) fn drive_to_give_back(drive: &str) -> Option<String> {
        cfg!(unix).then(|| drive.to_owned())
    }
}

/// A sign-in to delete from the password store.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QueuedDeletion {
    /// The id of the account it was for, the key of its item.
    pub(crate) account: String,
    /// The prompts through which the password store may still save the sign-in, after it was
    /// deleted: the entry stays as long as there may be one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) prompts: Vec<LeftPrompts>,
}

/// The prompts of one password store service that asked the user to let a sign-in be saved and
/// may not be answered yet. The daemon stops waiting for one (a sign-in cancelled, a sign-out, the
/// daemon stopping) but never closes it (ARCHITECTURE §8), so the user may still accept it, and the
/// service then saves the sign-in. Nothing tells whether it was answered once the daemon stopped
/// listening; it is over for certain when the service left the bus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct LeftPrompts {
    /// The bus the service is on ([`PromptOwner::bus`]).
    pub(crate) bus: String,
    /// Its unique name there ([`PromptOwner::service`]).
    pub(crate) service: String,
    /// How many there may be, at least 1.
    pub(crate) open: u32,
}

impl LeftPrompts {
    /// The service; `None` when a file edited by hand holds something else.
    pub(crate) fn owner(&self) -> Option<PromptOwner> {
        PromptOwner::new(&self.bus, &self.service)
    }

    fn is_of(&self, owner: &PromptOwner) -> bool {
        self.bus == owner.bus() && self.service == owner.service()
    }

    /// Counts a prompt `owner` is about to show in `list`.
    pub(crate) fn opened(list: &mut Vec<Self>, owner: &PromptOwner) {
        match list.iter_mut().find(|left| left.is_of(owner)) {
            Some(left) => left.open = left.open.saturating_add(1),
            None => list.push(Self {
                bus: owner.bus().to_owned(),
                service: owner.service().to_owned(),
                open: 1,
            }),
        }
    }

    /// Takes a prompt of `owner` that was answered out of `list`.
    pub(crate) fn answered(list: &mut Vec<Self>, owner: &PromptOwner) {
        for left in list.iter_mut().filter(|left| left.is_of(owner)) {
            left.open = left.open.saturating_sub(1);
        }
        list.retain(|left| left.open > 0);
    }

    /// Drops from `list` what the daemon never writes; returns whether there was any.
    fn tidy(list: &mut Vec<Self>) -> bool {
        let count = list.len();
        let mut seen = HashSet::new();
        list.retain(|left| {
            left.open > 0
                && left.owner().is_some()
                && seen.insert((left.bus.clone(), left.service.clone()))
        });
        list.len() != count
    }
}

/// One account as it is kept between runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AccountRecord {
    /// 32 hexadecimal digits, random, never reused; also the key of its sign-in in the password
    /// store.
    pub(crate) id: String,
    /// The provider's id ([`Service::id`]): `onedrive` or `google`.
    pub(crate) provider: String,
    /// The name shown (the service's, the organisation's, or the user's choice).
    pub(crate) name: String,
    /// The canonical identity of its first sign-in (ARCHITECTURE §5), replaced only when the same
    /// person's drive was replaced and the account has no folder.
    pub(crate) identity: Identity,
    /// The client id its stored sign-in was issued to: the built-in one or the user's own.
    pub(crate) client_id: ClientId,
    /// The other client ids its stored sign-in may be for, after changes of client id that may
    /// have been cut short: it is for one of them or for `client_id` (see [`crate::account`]). The one
    /// of the newest change comes first.
    /// At most [`MAX_OTHER_CLIENT_IDS`], none of them `client_id`, none twice.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) other_client_ids: Vec<ClientId>,
    /// The ID of the Google project its client belongs to, when the client's file named it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) project: Option<String>,
    /// When it last signed in, at Google.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) signed_in: Option<SignedInAt>,
    /// The prompts through which the password store may still save a sign-in for it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) prompts: Vec<LeftPrompts>,
    /// Signed out, and why; its stored sign-in is not used again until a new sign-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) signed_out: Option<SignedOutRecord>,
    /// The last storage figures and when they were read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) storage: Option<StoredStorage>,
    /// The id of the state database it last used ([`asya_drive_state::DatabaseId`]): given to
    /// every opening of it, which then notices one that was lost or exchanged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) database_id: Option<String>,
    /// What happened to its state database, until the user dismisses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) tree_notice: Option<TreeNoticeRecord>,
    /// The drives it had before another one was put in their place, while the state database may
    /// still know them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(crate) replaced_drives: Vec<String>,
    /// Its sync folder; `None` until the user finished the setup.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) folder: Option<FolderRecord>,
    /// The user paused syncing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) paused: bool,
    /// The identity with the drive that is in the place of the account's own, which it syncs a
    /// folder with: nothing syncs until the user decides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) replaced_by: Option<Identity>,
    /// A change cut short if the daemon stops now (see the module documentation).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pending: Option<Pending>,
}

impl AccountRecord {
    pub(crate) fn service(&self) -> Service {
        self.identity.service()
    }

    /// Whether provider, identity and clients are of one provider, and the identity can be one.
    fn belongs_together(&self) -> bool {
        let service = self.service();
        Service::of(&self.provider) == Some(service)
            && self.identity.is_valid()
            && self.client_id.service() == service
            && self
                .other_client_ids
                .iter()
                .all(|id| id.service() == service)
            && self
                .replaced_by
                .as_ref()
                .is_none_or(|other| other.service() == service && other.is_valid())
    }
}

/// When an account signed in, and until when that is good if the provider said so: seconds since 1970.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SignedInAt {
    pub(crate) at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) ends: Option<i64>,
}

impl SignedInAt {
    pub(crate) fn of(time: google::SignInTime) -> Self {
        let seconds = |at: SystemTime| {
            at.duration_since(UNIX_EPOCH).map_or(0, |since| {
                i64::try_from(since.as_secs()).unwrap_or(i64::MAX)
            })
        };
        Self {
            at: seconds(time.at),
            ends: time.ends.map(seconds),
        }
    }

    /// The same as Google's crate has it.
    pub(crate) fn time(self) -> google::SignInTime {
        let at = |seconds: i64| {
            let since = Duration::from_secs(u64::try_from(seconds).unwrap_or(0));
            // A time no clock can hold is one of a file edited by hand.
            UNIX_EPOCH.checked_add(since).unwrap_or(UNIX_EPOCH)
        };
        google::SignInTime {
            at: at(self.at),
            ends: self.ends.map(at),
        }
    }

    /// Why it ends by itself, when the provider said that it will.
    pub(crate) fn will_end(self) -> Option<Expiry> {
        self.time().will_end().map(crate::provider::expiry)
    }
}

/// Something that happened to an account's state database, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TreeNoticeRecord {
    pub(crate) what: DatabaseEvent,
    /// Seconds since 1970.
    pub(crate) at: i64,
}

/// What can happen to a state database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DatabaseEvent {
    /// It could not be read, was set aside, and a new one was made.
    Replaced,
    /// It was gone, and a new one was made.
    Lost,
    /// Another one of the account was in its place.
    Exchanged,
}

impl DatabaseEvent {
    /// The notice the interface gives.
    pub(crate) fn notice(self) -> TreeNotice {
        match self {
            Self::Replaced => TreeNotice::Replaced,
            Self::Lost => TreeNotice::Lost,
            Self::Exchanged => TreeNotice::Exchanged,
        }
    }
}

/// Why an account is signed out, and what the provider said.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SignedOutRecord {
    pub(crate) reason: SignedOut,
    /// The text behind **Show details** (DESIGN §5.2), as [`details::tidy`] leaves it. `None` for a reason recorded by format 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) details: Option<String>,
    /// [`SignedOut::Expired`]: whose limit it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) expiry: Option<Expiry>,
    /// [`SignedOut::ClientRefused`] at Google: what is wrong with the user's client, as one of the
    /// interface's codes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) client_problem: Option<String>,
}

impl SignedOutRecord {
    /// `reason` with `details`, made fit to be kept.
    pub(crate) fn new(reason: SignedOut, details: &str) -> Self {
        Self {
            reason,
            details: Some(details::tidy(details, &Known::default())),
            expiry: None,
            client_problem: None,
        }
    }
}

/// Why an account is signed out: an answer of the provider's that stops the account's session
/// and that asking again cannot change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SignedOut {
    /// The provider ended the sign-in (`sign_in_again`).
    Ended,
    /// The sign-in was good for a limited time, which is over ([`SignedOutRecord::expiry`]).
    Expired,
    /// The stored sign-in belongs to another account.
    AccountMismatch,
    /// The organisation requires its administrator to approve the app.
    AdminConsentRequired,
    /// A policy of the organisation blocks the sign-in.
    BlockedByPolicy,
    /// The sign-in no longer grants a permission Asya Drive needs.
    PermissionsNotGranted,
    /// The provider refuses the client (app registration), or answers the refresh with another lasting
    /// error.
    ClientRefused,
}

impl SignedOut {
    /// The reason the interface gives.
    pub(crate) fn reason(self) -> StatusReason {
        match self {
            Self::Ended => StatusReason::Ended,
            Self::Expired => StatusReason::Expired,
            Self::AccountMismatch => StatusReason::AccountMismatch,
            Self::AdminConsentRequired => StatusReason::AdminConsentRequired,
            Self::BlockedByPolicy => StatusReason::BlockedByPolicy,
            Self::PermissionsNotGranted => StatusReason::PermissionsNotGranted,
            Self::ClientRefused => StatusReason::ClientRefused,
        }
    }
}

/// A change in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Pending {
    /// The account is being added: its sign-in may be in the password store or not yet.
    Adding,
    /// The account is being signed out: its sign-in may be deleted already.
    SigningOut,
}

impl Pending {
    /// Which of `prompts` still matter once the account is given up. An account being added has
    /// one sign-in, which was saved or may be through the one prompt that asked for it: the first
    /// one found is that one, and nothing can come after it.
    pub(crate) fn left_prompts(self, prompts: Vec<LeftPrompts>) -> Vec<LeftPrompts> {
        match self {
            Self::Adding => Vec::new(),
            Self::SigningOut => prompts,
        }
    }
}

/// The storage figures as the provider gave them, and when (seconds since 1970).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredStorage {
    pub(crate) total: Option<u64>,
    pub(crate) used: Option<u64>,
    pub(crate) remaining: Option<u64>,
    pub(crate) deleted: Option<u64>,
    pub(crate) state: Option<String>,
    /// At Google, whose storage holds mail and photos too: what the drive's files use, without the
    /// trash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) used_in_drive: Option<u64>,
    /// At Google: what the drive's trash uses.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) used_in_trash: Option<u64>,
    pub(crate) checked_at: i64,
}

impl StoredStorage {
    /// The figures of `quota`, read at `checked_at`.
    pub(crate) fn new(quota: &Quota, checked_at: i64) -> Self {
        Self {
            total: quota.total,
            used: quota.used,
            remaining: quota.remaining,
            deleted: quota.deleted,
            state: quota.state.clone(),
            used_in_drive: None,
            used_in_trash: None,
            checked_at,
        }
    }

    /// The figures of a Google account, read at `checked_at`.
    pub(crate) fn of_google(quota: &google::Quota, checked_at: i64) -> Self {
        Self {
            total: quota.limit,
            used: quota.usage,
            remaining: quota.free(),
            deleted: None,
            state: None,
            // Google counts the trash among the drive's files.
            used_in_drive: quota
                .usage_in_drive
                .map(|used| used.saturating_sub(quota.usage_in_trash.unwrap_or(0))),
            used_in_trash: quota.usage_in_trash,
            checked_at,
        }
    }

    /// The figures as a [`Quota`] again.
    pub(crate) fn quota(&self) -> Quota {
        let mut quota = Quota::default();
        quota.total = self.total;
        quota.used = self.used;
        quota.remaining = self.remaining;
        quota.deleted = self.deleted;
        quota.state.clone_from(&self.state);
        quota
    }
}

/// The file as written.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OnDisk {
    version: u32,
    #[serde(default)]
    accounts: Vec<serde_json::Value>,
    #[serde(default)]
    libraries: Vec<serde_json::Value>,
    #[serde(default)]
    pending_key_deletions: Vec<serde_json::Value>,
    #[serde(default)]
    pending_database_deletions: Vec<serde_json::Value>,
    #[serde(default)]
    leaving_folders: Vec<serde_json::Value>,
    #[serde(default)]
    lost_folders: Vec<serde_json::Value>,
}

/// Why the account file cannot be used.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FileError {
    /// The state folder is not a folder of the user's own (a symbolic link, a file, another
    /// user's folder); it is left as it is.
    #[error("{path} is not a folder of the user's own; it is left as it is")]
    NotOurs {
        /// The folder.
        path: PathBuf,
    },
    /// A newer version of Asya Drive wrote the file: this one does not overwrite it.
    #[error(
        "{path} was written by a newer Asya Drive (format {found}, this one reads up to \
         {VERSION}); start the newer version"
    )]
    Newer {
        /// The file.
        path: PathBuf,
        /// The format it has.
        found: u32,
    },
    /// The file holds something this Asya Drive cannot read, and the original could not be kept
    /// beside it (a full disk, a folder that cannot be written): it is left as it is.
    #[error(
        "{path} holds something Asya Drive cannot read, and it could not be kept beside a new \
         one; it is left as it is"
    )]
    NotKept {
        /// The file.
        path: PathBuf,
        /// The system's error.
        #[source]
        source: io::Error,
    },
    /// The folder or the file could not be read or written.
    #[error("cannot {what} {path}")]
    Io {
        /// What failed: "read", "write", "create".
        what: &'static str,
        /// The folder or file.
        path: PathBuf,
        /// The system's error.
        #[source]
        source: io::Error,
    },
}

/// The account file in a state folder.
#[derive(Debug, Clone)]
pub(crate) struct AccountFile {
    /// `$XDG_STATE_HOME/asya-drive`.
    folder: PathBuf,
}

impl AccountFile {
    /// The file in `folder` (`$XDG_STATE_HOME/asya-drive`); nothing is read or made yet.
    pub(crate) fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    /// The file's path.
    pub(crate) fn path(&self) -> PathBuf {
        self.folder.join(FILE)
    }

    /// Reads the file (an empty [`Stored`] when there is none), removes the records of changes
    /// cut short (queuing their sign-ins for deletion) and the temporary files of writes cut
    /// short, and the files set aside too long ago. Blocking: run it in `spawn_blocking`. Returns
    /// what was cleaned up: when anything changed, the caller writes the file again.
    ///
    /// # Errors
    ///
    /// [`FileError::Newer`] for a newer format, [`FileError::NotKept`] when something in the
    /// file cannot be read and the original cannot be kept, [`FileError::NotOurs`] and
    /// [`FileError::Io`] when the folder or file cannot be used.
    pub(crate) fn load(&self) -> Result<(Stored, Cleaned), FileError> {
        let folder = self.open_folder()?;
        remove_temporaries(&folder);
        remove_old_copies(&folder, crate::unix_now());
        let Some(bytes) = self.read(&folder)? else {
            return Ok((Stored::default(), Cleaned::default()));
        };
        match parse(&bytes) {
            Parsed::Unreadable(why) => {
                self.set_aside(&folder, &bytes, &why.to_string())?;
                // Kept under its new name: nothing of it is read again.
                folder
                    .remove(FILE)
                    .and_then(|()| folder.sync())
                    .map_err(|source| FileError::Io {
                        what: "write",
                        path: self.path(),
                        source,
                    })?;
                Ok((Stored::default(), Cleaned::default()))
            }
            Parsed::Newer(found) => Err(FileError::Newer {
                path: self.path(),
                found,
            }),
            Parsed::Read(stored, cleaned) => {
                if cleaned.set_aside {
                    // The file stays in place until the cleaned one replaces it, so a crash in
                    // between loses nothing.
                    self.set_aside(&folder, &bytes, "records that break a rule were dropped")?;
                }
                Ok((stored, cleaned))
            }
        }
    }

    /// Removes the files set aside too long ago. Blocking: run it in `spawn_blocking`. Failures are
    /// logged: the next look tries again.
    pub(crate) fn remove_old_copies(&self) {
        match self.open_folder() {
            Ok(folder) => remove_old_copies(&folder, crate::unix_now()),
            Err(error) => {
                warn!(error = %asya_drive_log::chain(&error), "cannot look for old account files set aside");
            }
        }
    }

    /// Whether a file set aside is still kept: it may name accounts this one does not. Blocking.
    ///
    /// # Errors
    ///
    /// [`FileError::NotOurs`] and [`FileError::Io`].
    pub(crate) fn keeps_copies(&self) -> Result<bool, FileError> {
        let folder = self.open_folder()?;
        match files_aside(&folder) {
            Ok(kept) => Ok(!kept.is_empty()),
            Err(source) => Err(FileError::Io {
                what: "read",
                path: self.folder.clone(),
                source,
            }),
        }
    }

    /// Writes `stored` atomically (see the module documentation). Blocking: run it in
    /// `spawn_blocking`.
    ///
    /// # Errors
    ///
    /// [`FileError::NotOurs`] and [`FileError::Io`]; the old file is then left as it was.
    pub(crate) fn save(&self, stored: &Stored) -> Result<(), FileError> {
        let folder = self.open_folder()?;
        let write_error = |source: io::Error| FileError::Io {
            what: "write",
            path: self.path(),
            source,
        };
        let text = render(stored).map_err(write_error)?;
        replace(&folder, FILE, text.as_bytes()).map_err(write_error)?;
        debug!("the account file was written");
        Ok(())
    }

    /// Whether the file says that the account or library `id` syncs both ways; false when it cannot be read. Blocking.
    pub(crate) fn syncs_both_ways(&self, id: &str) -> bool {
        let read = self.open_folder().and_then(|folder| self.read(&folder));
        let Ok(Some(bytes)) = read else {
            return false;
        };
        let Parsed::Read(stored, _) = parse(&bytes) else {
            return false;
        };
        let accounts = stored.accounts.iter();
        let accounts = accounts.map(|record| (&record.id, &record.folder));
        let libraries = stored.libraries.iter();
        let libraries = libraries.map(|record| (&record.id, &record.folder));
        accounts
            .chain(libraries)
            .any(|(of, folder)| of == id && folder.as_ref().is_some_and(|folder| folder.two_way))
    }

    /// Writes `text` to the file `name` beside the account file, in the same way. Blocking.
    ///
    /// # Errors
    ///
    /// [`FileError::NotOurs`] and [`FileError::Io`]; the old file is then left as it was.
    pub(crate) fn save_beside(&self, name: &str, text: &str) -> Result<(), FileError> {
        let folder = self.open_folder()?;
        replace(&folder, name, text.as_bytes()).map_err(|source| FileError::Io {
            what: "write",
            path: self.folder.join(name),
            source,
        })
    }

    /// Reads the file `name` beside the account file; `None` when there is none. Blocking.
    ///
    /// # Errors
    ///
    /// [`FileError::NotOurs`] and [`FileError::Io`].
    pub(crate) fn read_beside(&self, name: &str) -> Result<Option<Vec<u8>>, FileError> {
        let folder = self.open_folder()?;
        self.read_file(&folder, name)
    }

    /// Makes the state folder if needed, and opens it after checking it is the user's own
    /// ([`OwnFolder::open`]).
    fn open_folder(&self) -> Result<OwnFolder, FileError> {
        OwnFolder::open(&self.folder).map_err(|error| match error {
            NotOpened::NotOurs => FileError::NotOurs {
                path: self.folder.clone(),
            },
            NotOpened::Io { what, source } => FileError::Io {
                what,
                path: self.folder.clone(),
                source,
            },
        })
    }

    /// The file's bytes, `None` when there is none.
    fn read(&self, folder: &OwnFolder) -> Result<Option<Vec<u8>>, FileError> {
        self.read_file(folder, FILE)
    }

    /// The bytes of the file `name` in `folder`, the state folder; `None` when there is none.
    fn read_file(&self, folder: &OwnFolder, name: &str) -> Result<Option<Vec<u8>>, FileError> {
        folder
            .read(name, FILE_LIMIT)
            .map_err(|source| FileError::Io {
                what: "read",
                path: self.folder.join(name),
                source,
            })
    }

    /// Keeps the file, whose content is `bytes`, under a second name beside it (see the module
    /// documentation), and drops the oldest of those kept before. `why` is logged. What the
    /// daemon could not read of it is lost to the daemon; the sign-ins stay in the password
    /// store.
    fn set_aside(&self, folder: &OwnFolder, bytes: &[u8], why: &str) -> Result<(), FileError> {
        let not_kept = |source: io::Error| FileError::NotKept {
            path: self.path(),
            source,
        };
        let kept = files_aside(folder).map_err(not_kept)?;
        if let Some(same) = kept
            .iter()
            .rev()
            .find(|aside| holds(folder, &aside.name(), bytes))
        {
            warn!(
                why,
                file = same.name(),
                "the account file is set aside already"
            );
            return Ok(());
        }
        let at = crate::unix_now();
        // After those of this very second, so it is the newest of them.
        let n = kept
            .iter()
            .filter(|aside| aside.at == at)
            .map(|aside| aside.n)
            .max()
            .map_or(1, |n| n.saturating_add(1));
        let mut aside = Aside { at, n };
        while let Err(error) = keep(folder, &aside.name(), bytes) {
            // The name appeared since the folder was read: the next one.
            match aside.n.checked_add(1) {
                Some(n) if error.kind() == io::ErrorKind::AlreadyExists => aside.n = n,
                _ => return Err(not_kept(error)),
            }
        }
        warn!(why, file = aside.name(), "the account file was set aside");
        // The one just made always stays, whatever the clock says of the others.
        let surplus = (kept.len() + 1).saturating_sub(KEPT_ASIDE);
        for old in kept.iter().take(surplus) {
            match folder.remove(&old.name()) {
                Ok(()) => debug!(file = old.name(), "removed an old account file"),
                Err(error) => warn!(%error, "cannot remove an old account file set aside"),
            }
        }
        Ok(())
    }
}

/// A file set aside, ordered by age.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Aside {
    /// When, in seconds since 1970.
    at: i64,
    /// 1 for the first of that second, then 2, 3…
    n: u32,
}

impl Aside {
    const PREFIX: &str = "accounts.json.set-aside-";

    fn name(self) -> String {
        match self.n {
            1 => format!("{}{}", Self::PREFIX, self.at),
            n => format!("{}{}-{n}", Self::PREFIX, self.at),
        }
    }

    /// The file `name` names; `None` when it is not exactly a name of ours, which is then
    /// never touched.
    fn parse(name: &str) -> Option<Self> {
        let rest = name.strip_prefix(Self::PREFIX)?;
        let (at, n) = rest.split_once('-').unwrap_or((rest, "1"));
        let aside = Self {
            at: at.parse().ok()?,
            n: n.parse().ok()?,
        };
        (aside.name() == name).then_some(aside)
    }
}

/// The files set aside in `folder`, the oldest first.
fn files_aside(folder: &OwnFolder) -> io::Result<Vec<Aside>> {
    let mut found: Vec<Aside> = folder
        .names()?
        .iter()
        .filter_map(|name| Aside::parse(name))
        .collect();
    found.sort_unstable();
    Ok(found)
}

/// Removes the files set aside more than [`KEPT_ASIDE_FOR`] before `now`, and dates those from
/// the future `now`, so their time comes too. Failures are logged; none is a reason not to start.
fn remove_old_copies(folder: &OwnFolder, now: i64) {
    let kept = match files_aside(folder) {
        Ok(kept) => kept,
        Err(error) => {
            warn!(%error, "cannot look for old account files set aside");
            return;
        }
    };
    for aside in kept {
        let name = aside.name();
        if now.saturating_sub(aside.at) > KEPT_ASIDE_FOR {
            match folder.remove(&name) {
                Ok(()) => debug!(file = name, "removed an old account file"),
                Err(error) => warn!(%error, "cannot remove an old account file set aside"),
            }
        } else if aside.at.saturating_sub(now) > DAY
            && let Err(error) = redate(folder, &name, now)
        {
            warn!(%error, "cannot give an account file set aside a date that is not in the future");
        }
    }
}

/// Renames the file set aside `name` to one of `now`, replacing none.
fn redate(folder: &OwnFolder, name: &str, now: i64) -> io::Result<()> {
    for n in 1..=u32::MAX {
        let new = Aside { at: now, n }.name();
        match folder.rename_new(name, &new) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            other => return other,
        }
    }
    Ok(())
}

/// Whether the file `name` in `folder` is a regular file holding exactly `bytes`.
fn holds(folder: &OwnFolder, name: &str, bytes: &[u8]) -> bool {
    folder
        .read(name, FILE_LIMIT)
        .is_ok_and(|found| found.as_deref() == Some(bytes))
}

/// Keeps the account file, which holds `bytes`, as `name` as well; never replaces a file. A
/// copy, so an editor that changes the account file in place does not change what was kept; when
/// none can be written (a full disk), a second name for the same file, which takes no space.
fn keep(folder: &OwnFolder, name: &str, bytes: &[u8]) -> io::Result<()> {
    if let Err(error) = folder.create(name, bytes) {
        if error.kind() == io::ErrorKind::AlreadyExists {
            return Err(error);
        }
        debug!(%error, "cannot copy the account file; giving it a second name instead");
        folder.link(FILE, name)?;
    }
    folder.sync()
}

/// Puts a file with `bytes` in the place of `name` (see the module documentation).
fn replace(folder: &OwnFolder, name: &str, bytes: &[u8]) -> io::Result<()> {
    folder.replace(name, &temporary_name()?, bytes)?;
    // The new file is in place: calling this a failure would have the caller undo in memory what
    // the file says. Only a power cut now could still bring the old one back.
    if let Err(error) = folder.sync() {
        warn!(%error, "a file was written, but the state folder could not be synced");
    }
    Ok(())
}

/// A fresh temporary file name: `.accounts.json.<32 hex digits>.tmp`.
fn temporary_name() -> io::Result<String> {
    Ok(format!(".{FILE}.{}.tmp", crate::ids::new_id()?))
}

/// Whether `name` is one of our temporary files.
fn is_temporary(name: &str) -> bool {
    name.strip_prefix(".accounts.json.")
        .and_then(|rest| rest.strip_suffix(".tmp"))
        .is_some_and(is_id)
}

/// Removes the temporary files of writes cut short. Failures are only logged: they cost a few
/// bytes, never a file.
fn remove_temporaries(folder: &OwnFolder) {
    let names = match folder.names() {
        Ok(names) => names,
        Err(error) => {
            warn!(%error, "cannot look for the temporary files of writes cut short");
            return;
        }
    };
    for name in names.iter().filter(|name| is_temporary(name)) {
        match folder.remove(name) {
            Ok(()) => debug!("removed a temporary file of a write cut short"),
            Err(error) => warn!(%error, "cannot remove a temporary file of a write cut short"),
        }
    }
}

/// The file as it is written.
#[derive(Serialize)]
struct Rendered<'a> {
    version: u32,
    accounts: &'a [AccountRecord],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    libraries: &'a [LibraryRecord],
    pending_key_deletions: &'a [QueuedDeletion],
    pending_database_deletions: &'a [String],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    leaving_folders: &'a [LeavingFolder],
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    lost_folders: &'a [LostFolder],
}

/// The format `stored` is written in: the oldest that can hold it, so that an older version reads it as long as it can.
fn format_of(stored: &Stored) -> u32 {
    // Version 1.0.0 sets a file aside that has a field it does not know, and everybody would be signed out by it.
    let of_accounts = stored.accounts.iter().filter_map(|one| one.folder.as_ref());
    let of_leaving = stored.leaving_folders.iter().map(|left| &left.folder);
    let is_newer = !stored.libraries.is_empty()
        || (stored.leaving_folders.iter()).any(|left| left.gives_back.is_some())
        || of_accounts
            .chain(of_leaving)
            .any(|folder| folder.within.is_some());
    if is_newer { VERSION } else { WITHOUT_LIBRARIES }
}

/// The file's text for `stored`.
fn render(stored: &Stored) -> io::Result<String> {
    let mut text = serde_json::to_string_pretty(&Rendered {
        version: format_of(stored),
        accounts: &stored.accounts,
        libraries: &stored.libraries,
        pending_key_deletions: &stored.pending_key_deletions,
        pending_database_deletions: &stored.pending_database_deletions,
        leaving_folders: &stored.leaving_folders,
        lost_folders: &stored.lost_folders,
    })
    .map_err(io::Error::other)?;
    text.push('\n');
    Ok(text)
}

/// Why the file cannot be read.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unreadable {
    /// It is not JSON of the file's shape (line and column of the first error).
    #[error("it is not an account file (line {line}, column {column})")]
    Shape {
        /// Where JSON's parser stopped.
        line: usize,
        /// Where JSON's parser stopped.
        column: usize,
    },
    /// It holds more accounts than the daemon keeps.
    #[error("it holds {0} accounts, more than the {MAX_ACCOUNTS} the daemon keeps")]
    TooManyAccounts(usize),
}

impl From<serde_json::Error> for Unreadable {
    fn from(error: serde_json::Error) -> Self {
        Self::Shape {
            line: error.line(),
            column: error.column(),
        }
    }
}

/// What cleaning a parsed file did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Cleaned {
    /// Something was removed or changed: the cleaned file is written back.
    pub(crate) changed: bool,
    /// Something other than a cut-short change was removed or changed: the original file is set
    /// aside before the cleaned one replaces it.
    pub(crate) set_aside: bool,
}

/// What the file's bytes are.
#[derive(Debug)]
pub(crate) enum Parsed {
    /// Not a file this daemon can read.
    Unreadable(Unreadable),
    /// A file of a newer version.
    Newer(u32),
    /// The accounts and the queue, cleaned by the module's rules, and what cleaning did.
    Read(Stored, Cleaned),
}

/// Only the version, read before anything else: a newer file may have any other shape.
#[derive(Deserialize)]
struct VersionOnly {
    version: u32,
}

/// Parses the file's bytes. Total: any bytes give one of the three answers.
pub(crate) fn parse(bytes: &[u8]) -> Parsed {
    let value: serde_json::Value = match serde_json::from_slice(bytes) {
        Ok(value) => value,
        Err(error) => return Parsed::Unreadable(error.into()),
    };
    let version = match VersionOnly::deserialize(&value) {
        Ok(VersionOnly { version }) if version > VERSION => return Parsed::Newer(version),
        Ok(VersionOnly { version }) => version,
        Err(error) => return Parsed::Unreadable(error.into()),
    };
    match OnDisk::deserialize(value) {
        Err(error) => Parsed::Unreadable(error.into()),
        Ok(parsed) if parsed.accounts.len() > MAX_ACCOUNTS => {
            Parsed::Unreadable(Unreadable::TooManyAccounts(parsed.accounts.len()))
        }
        Ok(mut parsed) => {
            if version < VERSION {
                convert(&mut parsed);
            }
            let (stored, mut cleaned) = clean(parsed);
            // An older format, or that of libraries when none is left.
            cleaned.changed |= version != format_of(&stored);
            Parsed::Read(stored, cleaned)
        }
    }
}

/// Turns the parts of a file of format 1 that changed into this format's (see "Formats"); formats
/// 2 and 3 only lack what the later ones added. What is not of format 1's shape is left as it is, for the
/// rules to refuse.
fn convert(parsed: &mut OnDisk) {
    for entry in &mut parsed.pending_key_deletions {
        if entry.is_string() {
            *entry = serde_json::json!({ "account": entry.take() });
        }
    }
    for record in &mut parsed.accounts {
        let Some(record) = record.as_object_mut() else {
            continue;
        };
        if let Some(reason) = record
            .get_mut("signed_out")
            .filter(|value| value.is_string())
        {
            *reason = serde_json::json!({ "reason": reason.take() });
        }
        if !record.contains_key("other_client_ids")
            && let Some(previous) = record.remove("previous_client_id")
        {
            record.insert("other_client_ids".to_owned(), vec![previous].into());
        }
    }
}

/// The file's text for `stored`, for the fuzz entry point.
#[cfg(feature = "fuzzing")]
pub(crate) fn render_for_fuzzing(stored: &Stored) -> io::Result<String> {
    render(stored)
}

/// The queue of sign-ins to delete, as it is cleaned: in order, without duplicates.
#[derive(Default)]
struct Queue {
    entries: Vec<QueuedDeletion>,
    known: HashSet<String>,
}

impl Queue {
    /// Adds `entry`; `false` when the account's sign-in is queued already.
    fn push(&mut self, entry: QueuedDeletion) -> bool {
        let new = self.known.insert(entry.account.clone());
        if new {
            self.entries.push(entry);
        }
        new
    }
}

/// Something other than a cut-short change was removed or changed.
fn dropped(cleaned: &mut Cleaned) {
    cleaned.changed = true;
    cleaned.set_aside = true;
}

/// The queue of sign-ins to delete, without what breaks the rules.
fn key_queue(values: Vec<serde_json::Value>, cleaned: &mut Cleaned) -> Queue {
    let mut queue = Queue::default();
    for value in values {
        let mut entry = match QueuedDeletion::deserialize(value) {
            Ok(entry) if is_id(&entry.account) => entry,
            _ => {
                warn!("dropped an entry of the deletion queue that cannot be read");
                dropped(cleaned);
                continue;
            }
        };
        if LeftPrompts::tidy(&mut entry.prompts) {
            warn!("an entry of the deletion queue held something it may not; it was set right");
            dropped(cleaned);
        }
        if !queue.push(entry) {
            warn!("dropped a second entry of the deletion queue for the same account");
            dropped(cleaned);
        }
    }
    queue
}

/// The queue of state databases to delete, without what breaks the rules.
fn database_queue(values: Vec<serde_json::Value>, cleaned: &mut Cleaned) -> Vec<String> {
    let mut databases = Vec::new();
    let mut known = HashSet::new();
    for value in values {
        match value.as_str() {
            Some(id)
                if is_id(id) && databases.len() < QUEUE_LIMIT && known.insert(id.to_owned()) =>
            {
                databases.push(id.to_owned());
            }
            _ => {
                warn!("dropped an entry of the queue of databases to delete that cannot be read");
                dropped(cleaned);
            }
        }
    }
    databases
}

/// The folders of removed accounts whose files are still to be moved back, without what breaks the rules.
fn leaving_queue(values: Vec<serde_json::Value>, cleaned: &mut Cleaned) -> Vec<LeavingFolder> {
    let mut folders: Vec<LeavingFolder> = Vec::new();
    for value in values {
        match LeavingFolder::deserialize(value) {
            Ok(mut left)
                if is_id(&left.account)
                    && (left.folder.storage.is_some() || left.gives_back.is_some())
                    && left
                        .gives_back
                        .as_ref()
                        .is_none_or(|drive| asya_drive_state::DriveId::new(drive).is_ok())
                    && left.folder.is_valid()
                    && folders
                        .iter()
                        .all(|known| known.folder.marker != left.folder.marker) =>
            {
                if left.folder.tidy() {
                    dropped(cleaned);
                }
                folders.push(left);
            }
            _ => {
                warn!(
                    "dropped the folder of a removed account that cannot be read; its files stay in its storage folder"
                );
                dropped(cleaned);
            }
        }
    }
    folders
}

/// The entries of `lost_folders` that can be read and are to be told of at `now`.
fn lost_queue(values: Vec<serde_json::Value>, now: i64, cleaned: &mut Cleaned) -> Vec<LostFolder> {
    let mut folders: Vec<LostFolder> = Vec::new();
    for value in values {
        match LostFolder::deserialize(value) {
            Ok(lost)
                if is_id(&lost.account)
                    && is_id(&lost.marker)
                    && std::path::Path::new(&lost.storage).is_absolute()
                    && (folders.iter()).all(|known| {
                        (&known.marker, known.kind()) != (&lost.marker, lost.kind())
                    }) =>
            {
                // One from the future stays: at the start of a computer its clock may be behind.
                if now.saturating_sub(lost.at) <= LOST_FOR {
                    folders.push(lost);
                } else {
                    cleaned.changed = true;
                }
            }
            _ => {
                warn!("dropped a note of a folder that is gone, which cannot be read");
                dropped(cleaned);
            }
        }
    }
    let too_many = folders.len().saturating_sub(MAX_LOST);
    folders.drain(..too_many);
    folders
}

/// An account or a library that took another folder may still have an old one to be moved back, but never the one it has.
fn only_left(
    leaving: &mut Vec<LeavingFolder>,
    accounts: &[AccountRecord],
    libraries: &[LibraryRecord],
    cleaned: &mut Cleaned,
) {
    let of_accounts = accounts.iter().filter_map(|record| record.folder.as_ref());
    let of_libraries = libraries.iter().filter_map(|record| record.folder.as_ref());
    let had: HashSet<&str> = of_accounts
        .chain(of_libraries)
        .map(|folder| folder.marker.as_str())
        .collect();
    let before = leaving.len();
    leaving.retain(|left| !had.contains(left.folder.marker.as_str()));
    if leaving.len() != before {
        warn!("dropped folders to be moved back that accounts or libraries still have");
        dropped(cleaned);
    }
}

/// Has the folder of the account or library `id`, which is given up, moved back when its files are in a storage
/// folder, and its files given their write permission when it is a library's (`gives_back`).
fn leave(
    leaving: &mut Vec<LeavingFolder>,
    (id, name): (&str, &str),
    folder: Option<&FolderRecord>,
    gives_back: Option<&str>,
) {
    if let Some(folder) = folder
        && leaving
            .iter()
            .all(|left| left.folder.marker != folder.marker)
    {
        leaving.extend(LeavingFolder::of(id, name, folder, gives_back));
    }
}

/// Names that break the rules get the default name, one no other account has.
fn set_names_right(accounts: &mut [AccountRecord], cleaned: &mut Cleaned) {
    let valid = |name: &str| check_name(name).as_deref() == Ok(name);
    let mut names: Names = accounts
        .iter()
        .map(|record| record.name.as_str())
        .filter(|name| valid(name))
        .collect();
    for record in accounts.iter_mut().filter(|record| !valid(&record.name)) {
        warn!(account = %record.id, "an account's name broke the rules; it gets its default name again");
        record.name = names.take_default(&record.identity);
        dropped(cleaned);
    }
}

/// Applies the rules of the module documentation to a parsed file.
#[expect(clippy::too_many_lines, reason = "one rule after another")]
fn clean(parsed: OnDisk) -> (Stored, Cleaned) {
    let mut cleaned = Cleaned::default();
    let mut queue = key_queue(parsed.pending_key_deletions, &mut cleaned);
    let mut databases = database_queue(parsed.pending_database_deletions, &mut cleaned);
    let mut leaving = leaving_queue(parsed.leaving_folders, &mut cleaned);
    let lost = lost_queue(parsed.lost_folders, crate::unix_now(), &mut cleaned);
    let mut accounts: Vec<AccountRecord> = Vec::new();
    let mut seen = HashSet::new();
    let mut ended = HashSet::new();
    for value in parsed.accounts {
        let mut record = match AccountRecord::deserialize(&value) {
            Ok(record) if is_id(&record.id) => record,
            Ok(_) | Err(_) => {
                warn!(
                    "dropped an account record that cannot be read; its sign-in is left in the password store"
                );
                dropped(&mut cleaned);
                continue;
            }
        };
        // Something the record's parts read past (a field inside the identity this build does
        // not know) would be lost at the next write: the original is kept.
        if serde_json::to_value(&record).ok().as_ref() != Some(&value) {
            warn!(account = %record.id, "an account record holds something this build does not keep; the original file is kept beside the new one");
            dropped(&mut cleaned);
        }
        if !seen.insert(record.id.clone()) {
            warn!(account = %record.id, "dropped a second record with the same account id");
            dropped(&mut cleaned);
            continue;
        }
        if !record.belongs_together() {
            warn!(account = %record.id, "dropped an account of an unknown provider, or whose identity or client is not its provider's; its sign-in is left in the password store");
            dropped(&mut cleaned);
            continue;
        }
        if tidy(&mut record) {
            warn!(account = %record.id, "an account record held something it may not; it was set right");
            dropped(&mut cleaned);
        }
        if let Some(pending) = record.pending {
            debug!(account = %record.id, ?pending, "finishing a change cut short: the account is removed and its sign-in queued for deletion");
            queue_database(&mut databases, &record.id);
            leave(
                &mut leaving,
                (&record.id, &record.name),
                record.folder.as_ref(),
                None,
            );
            ended.insert(record.id.clone());
            queue.push(QueuedDeletion {
                prompts: pending.left_prompts(record.prompts),
                account: record.id,
            });
            cleaned.changed = true;
            continue;
        }
        accounts.push(record);
    }
    set_names_right(&mut accounts, &mut cleaned);
    let libraries = libraries::read(parsed.libraries, &accounts, &ended, &mut seen);
    if libraries.broke_a_rule {
        dropped(&mut cleaned);
    }
    for library in &libraries.ended {
        queue_database(&mut databases, &library.id);
        let name = library.shown_name();
        let gives_back = LeavingFolder::drive_to_give_back(&library.drive_id);
        let folder = library.folder.as_ref();
        leave(
            &mut leaving,
            (&library.id, &name),
            folder,
            gives_back.as_deref(),
        );
    }
    let libraries = libraries.kept;
    // An account that still exists never has its own sign-in queued for deletion: the ids are
    // never reused, so such an entry can only come from a file edited by hand.
    let of_accounts = accounts.iter().map(|account| account.id.as_str());
    let of_libraries = libraries.iter().map(|library| library.id.as_str());
    let live: HashSet<&str> = of_accounts.chain(of_libraries).collect();
    let before = queue.entries.len();
    queue
        .entries
        .retain(|entry| !live.contains(entry.account.as_str()));
    if queue.entries.len() != before {
        warn!("dropped deletions queued for accounts that still exist");
        dropped(&mut cleaned);
    }
    only_left(&mut leaving, &accounts, &libraries, &mut cleaned);
    let before = databases.len();
    databases.retain(|id| !live.contains(id.as_str()));
    if databases.len() != before {
        warn!("dropped database deletions queued for accounts that still exist");
        dropped(&mut cleaned);
    }
    if queue.entries.len() > QUEUE_LIMIT {
        warn!(
            "dropped the entries of the deletion queue past its limit; their sign-ins stay in the password store"
        );
        queue.entries.truncate(QUEUE_LIMIT);
        dropped(&mut cleaned);
    }
    (
        Stored {
            accounts,
            libraries,
            pending_key_deletions: queue.entries,
            pending_database_deletions: databases,
            leaving_folders: leaving,
            lost_folders: lost,
        },
        cleaned,
    )
}

/// Sets right the parts of a record a file may hold but the daemon never writes; returns
/// whether there were any.
fn tidy(record: &mut AccountRecord) -> bool {
    let mut changed = LeftPrompts::tidy(&mut record.prompts);
    if let Some(details) = record
        .signed_out
        .as_mut()
        .and_then(|signed_out| signed_out.details.as_mut())
    {
        let tidied = details::tidy(details, &Known::default());
        changed |= tidied != *details;
        *details = tidied;
    }
    if let Some(signed_out) = &mut record.signed_out
        && signed_out
            .client_problem
            .take_if(|problem| !is_code(problem))
            .is_some()
    {
        changed = true;
    }
    if record
        .project
        .as_deref()
        .is_some_and(|project| !is_project(project))
    {
        record.project = None;
        changed = true;
    }
    changed |= tidy_database_id(&mut record.database_id);
    changed |= tidy_folder(&mut record.folder);
    // Another drive in the place of one it does not use, or the very same one, is no question.
    if let Some(other) = &record.replaced_by
        && (record.folder.is_none()
            || !record.identity.same_user(other)
            || record.identity.same_account(other))
    {
        record.replaced_by = None;
        changed = true;
    }
    let count = record.other_client_ids.len();
    let mut seen = HashSet::from([record.client_id.clone()]);
    record.other_client_ids.retain(|id| seen.insert(id.clone()));
    record.other_client_ids.truncate(MAX_OTHER_CLIENT_IDS);
    changed | (record.other_client_ids.len() != count)
}

/// Drops what is no id of a state database; whether it did.
pub(crate) fn tidy_database_id(id: &mut Option<String>) -> bool {
    id.take_if(|id| !is_id(id)).is_some()
}

/// Sets a folder right, or drops one that breaks a rule: nothing syncs then, and the user chooses the folder
/// again, which is merged. Returns whether there was anything.
pub(crate) fn tidy_folder(folder: &mut Option<FolderRecord>) -> bool {
    let is_dropped = folder.take_if(|folder| !folder.is_valid()).is_some();
    is_dropped || folder.as_mut().is_some_and(FolderRecord::tidy)
}

/// Whether `text` has the form of one of the interface's codes.
fn is_code(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
}

/// Queues the state database of the removed account `id` for deletion; one queued already is not
/// queued twice.
pub(crate) fn queue_database(queue: &mut Vec<String>, id: &str) {
    if !queue.iter().any(|known| known == id) {
        queue.push(id.to_owned());
    }
}

/// Queues the sign-in of account `id` for deletion, which the password store may still save
/// through `prompts`. One queued already gets those added.
pub(crate) fn queue_deletion(queue: &mut Vec<QueuedDeletion>, id: &str, prompts: Vec<LeftPrompts>) {
    if let Some(known) = queue.iter_mut().find(|known| known.account == id) {
        for left in prompts {
            if !known.prompts.contains(&left) {
                known.prompts.push(left);
            }
        }
        LeftPrompts::tidy(&mut known.prompts);
        return;
    }
    queue.push(QueuedDeletion {
        account: id.to_owned(),
        prompts,
    });
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::libraries::tests::library;
    use crate::provider::{google_client, google_identity};
    use crate::testing::{assert_private, link};
    use asya_drive_onedrive::{
        self as onedrive, AccountIdentity, AccountKind, DriveType, IdentityParts, TenantId,
    };
    use proptest::prelude::*;
    use std::collections::BTreeSet;

    pub(crate) fn identity(n: u8) -> Identity {
        Identity::OneDrive(onedrive_identity(n))
    }

    pub(crate) fn onedrive_identity(n: u8) -> AccountIdentity {
        AccountIdentity::new(IdentityParts {
            kind: AccountKind::WorkOrSchool,
            user_id: format!("aaaaaaaa-bbbb-cccc-dddd-0000000000{n:02x}"),
            tenant_id: Some(TenantId::parse("11111111-2222-3333-4444-555555555555").unwrap()),
            drive_id: format!("b!drive{n}"),
            drive_type: DriveType::Business,
            email: format!("user{n}@example.com"),
            display_name: None,
            organisation: Some("Example".to_owned()),
        })
        .unwrap()
    }

    /// A personal account at Microsoft.
    pub(crate) fn personal_identity() -> Identity {
        let parts = IdentityParts {
            kind: AccountKind::Personal,
            user_id: "0a1b2c3d4e5f6a7b".to_owned(),
            tenant_id: None,
            drive_id: "0a1b2c3d4e5f6a7b".to_owned(),
            drive_type: DriveType::Personal,
            email: "p@example.com".to_owned(),
            display_name: None,
            organisation: None,
        };
        Identity::OneDrive(AccountIdentity::new(parts).unwrap())
    }

    pub(crate) fn record(n: u8) -> AccountRecord {
        AccountRecord {
            id: format!("{n:032x}"),
            provider: "onedrive".to_owned(),
            name: format!("Account {n}"),
            identity: identity(n),
            client_id: ClientId::Microsoft(onedrive::ClientId::builtin()),
            other_client_ids: Vec::new(),
            project: None,
            signed_in: None,
            prompts: Vec::new(),
            signed_out: None,
            storage: None,
            database_id: None,
            tree_notice: None,
            replaced_drives: Vec::new(),
            folder: None,
            paused: false,
            replaced_by: None,
            pending: None,
        }
    }

    /// Google account `n`, its drive with the top folder `root`.
    pub(crate) fn google_record(n: u8, root: Option<&str>) -> AccountRecord {
        AccountRecord {
            provider: "google".to_owned(),
            identity: google_identity(n, root),
            client_id: google_client(n),
            project: Some("asya-drive-1".to_owned()),
            signed_in: Some(SignedInAt {
                at: 1_700_000_000,
                ends: Some(1_700_604_800),
            }),
            ..record(n)
        }
    }

    /// A client id of a user's own.
    pub(crate) fn client(n: u8) -> ClientId {
        let text = format!("12345678-0000-0000-0000-0000000000{n:02x}");
        ClientId::Microsoft(onedrive::ClientId::parse(&text).unwrap())
    }

    /// Account `n`'s sign-in, queued.
    fn queued(n: usize) -> QueuedDeletion {
        QueuedDeletion {
            account: format!("{n:032x}"),
            prompts: Vec::new(),
        }
    }

    /// `open` prompts left by the service `:1.{service}`.
    pub(crate) fn left(service: u32, open: u32) -> LeftPrompts {
        LeftPrompts {
            bus: "0123456789abcdef0123456789abcdef".to_owned(),
            service: format!(":1.{service}"),
            open,
        }
    }

    /// What a file that needed no cleaning loads as.
    fn clean_load(stored: Stored) -> (Stored, Cleaned) {
        (stored, Cleaned::default())
    }

    /// The accounts whose sign-ins are queued.
    fn queued_ids(stored: &Stored) -> Vec<&str> {
        stored
            .pending_key_deletions
            .iter()
            .map(|entry| entry.account.as_str())
            .collect()
    }

    fn folder() -> (tempfile::TempDir, AccountFile) {
        let dir = tempfile::tempdir().unwrap();
        let file = AccountFile::new(dir.path().join("state/asya-drive"));
        (dir, file)
    }

    #[test]
    fn a_missing_file_is_no_accounts_and_the_folder_is_private() {
        let (_dir, file) = folder();
        assert_eq!(file.load().unwrap(), clean_load(Stored::default()));
        assert_private(&file.folder);
    }

    #[test]
    fn what_is_saved_is_loaded_and_the_file_is_private() {
        let (_dir, file) = folder();
        let mut second = record(2);
        second.signed_out = Some(SignedOutRecord::new(
            SignedOut::AccountMismatch,
            "Asya Drive error: account_mismatch\n",
        ));
        second.other_client_ids = vec![client(1), client(2)];
        second.folder = Some(FolderRecord {
            last_sync: Some(1_700_000_000),
            seen: [("in_use".to_owned(), 5)].into(),
            held_since: Some(4),
            ..crate::syncing::record::tests::folder("/home/ada/OneDrive")
        });
        second.paused = true;
        second.replaced_by = Some(new_drive(2));
        second.prompts = vec![left(7, 1), left(9, 3)];
        second.storage = Some(StoredStorage {
            total: Some(10),
            used: Some(5),
            remaining: Some(5),
            deleted: None,
            state: Some("normal".to_owned()),
            used_in_drive: None,
            used_in_trash: None,
            checked_at: 1_700_000_000,
        });
        let stored = Stored {
            accounts: vec![record(1), second],
            pending_key_deletions: vec![
                queued(8),
                QueuedDeletion {
                    prompts: vec![left(7, 2)],
                    ..queued(9)
                },
            ],
            libraries: Vec::new(),
            pending_database_deletions: vec![format!("{:032x}", 9)],
            leaving_folders: Vec::new(),
            lost_folders: Vec::new(),
        };
        file.save(&stored).unwrap();
        assert_eq!(file.load().unwrap(), clean_load(stored));
        assert_private(&file.path());
        let text = std::fs::read_to_string(file.path()).unwrap();
        // Version 1.0.0 can read it.
        assert!(text.contains("\"version\": 6,"), "{text}");
        assert!(!text.contains("libraries"), "{text}");
    }

    /// What decides whether a word is kept whose write is reported as failed: only what the file says.
    #[test]
    fn the_file_says_who_syncs_both_ways() {
        let (_dir, file) = folder();
        let (account, below) = (record(1), library(1, &record(1)));
        assert!(!file.syncs_both_ways(&account.id), "there is no file");
        let save = |of_account: bool, of_library: bool| {
            let folder = |path: &str, two_way| FolderRecord {
                two_way,
                ..crate::syncing::record::tests::folder(path)
            };
            let mut stored = Stored {
                accounts: vec![account.clone()],
                libraries: vec![below.clone()],
                ..Stored::default()
            };
            stored.accounts[0].folder = Some(folder("/home/ada/OneDrive", of_account));
            stored.libraries[0].folder = Some(FolderRecord {
                marker: format!("{:032x}", 9),
                ..folder("/home/ada/Plans", of_library)
            });
            file.save(&stored).unwrap();
        };
        for (of_account, of_library) in [(false, false), (true, false), (false, true)] {
            save(of_account, of_library);
            assert_eq!(file.syncs_both_ways(&account.id), of_account);
            assert_eq!(file.syncs_both_ways(&below.id), of_library);
        }
        assert!(!file.syncs_both_ways(&record(2).id));
        std::fs::write(file.path(), "{").unwrap();
        assert!(!file.syncs_both_ways(&below.id));
    }

    #[test]
    fn changes_cut_short_are_finished_at_load() {
        let (_dir, file) = folder();
        let mut adding = record(1);
        adding.pending = Some(Pending::Adding);
        let mut leaving = record(2);
        leaving.pending = Some(Pending::SigningOut);
        file.save(&Stored {
            accounts: vec![adding, leaving, record(3)],
            pending_key_deletions: vec![],
            libraries: Vec::new(),
            pending_database_deletions: vec![],
            leaving_folders: Vec::new(),
            lost_folders: Vec::new(),
        })
        .unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.changed);
        assert_eq!(stored.accounts, [record(3)]);
        assert_eq!(
            queued_ids(&stored),
            [format!("{:032x}", 1), format!("{:032x}", 2)]
        );
        // Their state databases go with them.
        assert_eq!(
            stored.pending_database_deletions,
            [format!("{:032x}", 1), format!("{:032x}", 2)]
        );
    }

    /// The queue of databases: never one of an account that is there, nothing that is no id, none
    /// twice; and a record that is dropped as unreadable queues nothing.
    #[test]
    fn only_databases_of_removed_accounts_are_queued() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let gone = format!("{:032x}", 9);
        let mut unreadable = serde_json::to_value(record(2)).unwrap();
        unreadable["something"] = "new".into();
        let mut odd = serde_json::to_value(record(3)).unwrap();
        odd["database_id"] = "../etc".into();
        let text = serde_json::json!({
            "version": VERSION,
            "accounts": [record(1), unreadable, odd],
            "pending_key_deletions": [],
            "pending_database_deletions": [record(1).id, gone, gone, "../x", 5],
        });
        std::fs::write(file.path(), text.to_string()).unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.changed);
        assert_eq!(stored.accounts, [record(1), record(3)]);
        assert_eq!(stored.pending_database_deletions, [gone]);
    }

    /// It names the only place anybody knows: the user reads it after a restart too.
    #[test]
    fn a_folder_that_is_gone_is_told_of_after_a_restart_too() {
        let (_dir, file) = folder();
        let now = crate::unix_now();
        let lost = |n: u8, at: i64| LostFolder {
            account: record(1).id,
            name: "Home".to_owned(),
            marker: format!("{n:032x}"),
            storage: if cfg!(windows) {
                r"C:\Users\ada\.OneDrive (Asya Drive)".to_owned()
            } else {
                "/home/ada/.OneDrive (Asya Drive)".to_owned()
            },
            at,
            kept: false,
            unsure: false,
            waits: None,
        };
        file.save(&Stored {
            lost_folders: vec![
                lost(1, now),
                lost(2, now - LOST_FOR - 60),
                lost(3, now + LOST_FOR),
            ],
            ..Stored::default()
        })
        .unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert_eq!(stored.lost_folders, [lost(1, now), lost(3, now + LOST_FOR)]);
        assert!(cleaned.changed && !cleaned.set_aside);
        // One that breaks a rule is dropped, and the rest stays.
        let mut bad = lost(3, now);
        bad.storage = "somewhere".to_owned();
        file.save(&Stored {
            lost_folders: vec![bad, lost(4, now), lost(4, now)],
            ..Stored::default()
        })
        .unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert_eq!(stored.lost_folders, [lost(4, now)]);
        assert!(cleaned.changed);
        // Of one folder some files can be gone, others kept by the system and the rest wait: all of it is told.
        let mut kept = lost(4, now);
        (kept.kept, kept.unsure) = (true, true);
        let mut waits = lost(4, now);
        waits.waits = Some("the disk is full".to_owned());
        let both = vec![lost(4, now), kept, waits];
        file.save(&Stored {
            lost_folders: both.clone(),
            ..Stored::default()
        })
        .unwrap();
        assert_eq!(file.load().unwrap().0.lost_folders, both);
        // Without any the file does not mention them.
        file.save(&Stored::default()).unwrap();
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert!(!text.contains("lost_folders"), "{text}");
    }

    /// What a removed account left in a storage folder is moved back at the next start, however the removal
    /// ended: nothing else remembers where the user's files are.
    #[test]
    fn a_folder_to_be_moved_back_is_never_forgotten() {
        use crate::syncing::record::{Step, tests as folders};

        let (_dir, file) = folder();
        let plain = folders::folder("/home/ada/OneDrive");
        let there = |n: u8| FolderRecord {
            marker: format!("{n:032x}"),
            ..folders::stored(plain.clone(), Step::There)
        };
        let left = |n: u8, folder: &FolderRecord| LeavingFolder {
            account: record(n).id,
            name: record(n).name,
            folder: folder.clone(),
            gives_back: None,
        };
        let with = |n: u8, folder: &FolderRecord, pending| AccountRecord {
            folder: Some(folder.clone()),
            pending,
            ..record(n)
        };
        file.save(&Stored {
            accounts: vec![
                with(1, &there(1), Some(Pending::SigningOut)),
                with(2, &plain, Some(Pending::SigningOut)),
                with(3, &there(3), None),
            ],
            // The last one is of an account that has another folder by now.
            leaving_folders: vec![left(9, &there(9)), left(3, &there(8))],
            ..Stored::default()
        })
        .unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.changed && !cleaned.set_aside);
        let kept = [left(9, &there(9)), left(3, &there(8)), left(1, &there(1))];
        assert_eq!(stored.leaving_folders, kept);
        assert_eq!(stored.accounts, [with(3, &there(3), None)]);
        // It stays so when the file is written again.
        file.save(&stored).unwrap();
        assert_eq!(file.load().unwrap().0, stored);
    }

    /// One that cannot be read is in the file set aside, and what an account still has is not to
    /// be taken from it.
    #[test]
    fn an_entry_to_be_moved_back_that_breaks_the_rules_is_set_aside() {
        use crate::syncing::record::{Step, tests as folders};

        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let there = folders::stored(folders::folder("/home/ada/OneDrive"), Step::There);
        let left = |id: &str, folder: &FolderRecord| serde_json::json!({"account": id, "name": "x", "folder": folder});
        let mut plain = there.clone();
        (plain.storage, plain.marker) = (None, "4".repeat(32));
        let mut has = there.clone();
        has.marker = "5".repeat(32);
        let owner = AccountRecord {
            folder: Some(has.clone()),
            ..record(1)
        };
        let gone = format!("{:032x}", 9);
        let text = serde_json::json!({
            "version": VERSION,
            "accounts": [owner],
            "leaving_folders": [
                left(&gone, &there), left(&gone, &there), left("../x", &there),
                left(&record(1).id, &has), left(&record(4).id, &plain), 5,
            ],
        });
        std::fs::write(file.path(), text.to_string()).unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.set_aside);
        let kept: Vec<_> = stored
            .leaving_folders
            .iter()
            .map(|left| &left.account)
            .collect();
        assert_eq!(kept, [&gone]);
    }

    /// Formats 2 and 3 only lack what the later ones added.
    #[test]
    fn a_file_of_format_2_to_6_is_read_as_it_is() {
        for version in [2, 3, 4, 5, 6] {
            let (_dir, file) = folder();
            file.save(&Stored::default()).unwrap();
            let text = serde_json::json!({
                "version": version,
                "accounts": [record(1)],
                "pending_key_deletions": [queued(9)],
            });
            std::fs::write(file.path(), text.to_string()).unwrap();
            let (stored, cleaned) = file.load().unwrap();
            assert_eq!(cleaned.changed, version != 6);
            assert_eq!(stored.accounts, [record(1)]);
            assert_eq!(stored.accounts[0].folder, None);
            assert_eq!(stored.libraries, []);
            assert_eq!(stored.pending_key_deletions, [queued(9)]);
            assert_eq!(stored.pending_database_deletions, Vec::<String>::new());
            assert_eq!(set_aside(&file), Vec::<String>::new());
        }
    }

    /// With a library the file is of a format that version 1.0.0 leaves alone, and without one of its own again.
    #[test]
    fn libraries_are_kept_and_give_the_file_its_newer_format() {
        let (_dir, file) = folder();
        let mut one = library(1, &record(1));
        one.folder = Some(crate::syncing::record::tests::folder("/home/ada/Plans"));
        let stored = Stored {
            accounts: vec![record(1), record(2)],
            libraries: vec![one, library(2, &record(2)), library(3, &record(1))],
            ..Stored::default()
        };
        file.save(&stored).unwrap();
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert!(text.contains("\"version\": 7,"), "{text}");
        assert_eq!(file.load().unwrap(), clean_load(stored.clone()));

        // One written by hand under the older number is kept too, and the number is set right.
        std::fs::write(
            file.path(),
            text.replace("\"version\": 7,", "\"version\": 6,"),
        )
        .unwrap();
        let (read, cleaned) = file.load().unwrap();
        assert_eq!(read, stored);
        assert!(cleaned.changed && !cleaned.set_aside);

        // Without its account a library cannot stay; the file with it is kept.
        file.save(&Stored {
            accounts: Vec::new(),
            ..stored
        })
        .unwrap();
        let (read, cleaned) = file.load().unwrap();
        assert_eq!(read, Stored::default());
        assert!(cleaned.changed && cleaned.set_aside);
        assert_eq!(set_aside(&file).len(), 1);
        file.save(&read).unwrap();
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert!(text.contains("\"version\": 6,"), "{text}");
    }

    /// Every field that version 1.0.0 knows, below the one it is in.
    const OF_1_0_0: [(&str, &str); 14] = [
        (
            "accounts",
            "id provider name identity client_id other_client_ids project signed_in prompts signed_out storage \
             database_id tree_notice replaced_drives folder paused replaced_by pending",
        ),
        (
            "folder",
            "path fs_id inode birth marker disk round state two_way merge excluded last_sync in_step seen held_since \
             when_opened storage free_up foreign_marks own_marks goes_to",
        ),
        ("birth", "sec nsec"),
        ("seen", "kind"),
        // Both that are called so: an account's figures, and where a folder's files are.
        (
            "storage",
            "total used remaining deleted state used_in_drive used_in_trash checked_at path step mode",
        ),
        ("signed_in", "at ends"),
        ("signed_out", "reason details expiry client_problem"),
        ("tree_notice", "what at"),
        ("prompts", "bus service open"),
        ("leaving_folders", "account name folder"),
        (
            "lost_folders",
            "account name marker storage at kept unsure waits",
        ),
        ("pending_key_deletions", "account prompts"),
        (
            "identity",
            "kind user_id tenant_id drive_id drive_type email display_name organisation",
        ),
        (
            "replaced_by",
            "kind user_id tenant_id drive_id drive_type email display_name organisation",
        ),
    ];

    fn is_known(above: &str, name: &str) -> bool {
        let mut all = OF_1_0_0.iter().filter(|(of, _)| *of == above);
        all.any(|(_, names)| names.split_whitespace().any(|known| known == name))
    }

    /// The fields in `value`, which is what `above` holds, that version 1.0.0 does not know. All but `keep` are taken out.
    fn newer(
        value: &mut serde_json::Value,
        above: &str,
        keep: Option<&(String, String)>,
        found: &mut BTreeSet<(String, String)>,
    ) {
        match value {
            serde_json::Value::Array(all) => {
                for value in all {
                    newer(value, above, keep, found);
                }
            }
            serde_json::Value::Object(all) => all.retain(|name, value| {
                let field = (above.to_owned(), name.clone());
                if !is_known(above, name) {
                    let stays = keep == Some(&field);
                    found.insert(field);
                    return stays;
                }
                newer(value, name, keep, found);
                true
            }),
            _ => {}
        }
    }

    /// Records with every field filled. **A new field has to be filled here, not left empty**: the test below then finds it.
    fn filled() -> (Vec<AccountRecord>, Vec<LeavingFolder>) {
        use crate::syncing::record::{Birth, Step, Storage, tests as folders};

        let plain = folders::folder("/home/ada/OneDrive");
        let whole = FolderRecord {
            path: plain.path,
            fs_id: 1,
            inode: 2,
            birth: Some(Birth { sec: 1, nsec: 2 }),
            marker: "4".repeat(32),
            disk: Some("5".repeat(32)),
            round: 1,
            state: plain.state,
            two_way: true,
            merge: true,
            excluded: Some(vec!["01A".to_owned()]),
            last_sync: Some(1),
            in_step: Some(1),
            seen: [("kind".to_owned(), 1)].into(),
            held_since: Some(1),
            when_opened: true,
            storage: Some(Storage {
                path: "/home/ada/.OneDrive".to_owned(),
                step: Step::There,
                mode: 0o700,
            }),
            free_up: true,
            foreign_marks: true,
            own_marks: true,
            goes_to: Some("/home/ada/Files".to_owned()),
            within: Some("Example".to_owned()),
        };
        let prompts = vec![LeftPrompts {
            bus: "bus".to_owned(),
            service: ":1.1".to_owned(),
            open: 1,
        }];
        let account = AccountRecord {
            id: record(1).id,
            provider: record(1).provider,
            name: record(1).name,
            identity: identity(1),
            client_id: record(1).client_id,
            other_client_ids: vec![record(1).client_id],
            project: Some("project".to_owned()),
            signed_in: Some(SignedInAt {
                at: 1,
                ends: Some(2),
            }),
            prompts: prompts.clone(),
            signed_out: Some(SignedOutRecord {
                reason: SignedOut::ClientRefused,
                details: Some("said".to_owned()),
                expiry: Some(Expiry::TestingOrTimeLimit),
                client_problem: Some("code".to_owned()),
            }),
            storage: Some(StoredStorage {
                total: Some(1),
                used: Some(1),
                remaining: Some(1),
                deleted: Some(1),
                state: Some("normal".to_owned()),
                used_in_drive: Some(1),
                used_in_trash: Some(1),
                checked_at: 1,
            }),
            database_id: Some("6".repeat(32)),
            tree_notice: Some(TreeNoticeRecord {
                what: DatabaseEvent::Lost,
                at: 1,
            }),
            replaced_drives: vec!["b!before".to_owned()],
            folder: Some(whole.clone()),
            paused: true,
            replaced_by: Some(identity(2)),
            pending: Some(Pending::Adding),
        };
        let left = LeavingFolder {
            account: record(9).id,
            name: "Team - Plans".to_owned(),
            folder: whole,
            gives_back: Some("b!plans".to_owned()),
        };
        (vec![account], vec![left])
    }

    /// The same for the other lists.
    fn filled_lists() -> (Vec<QueuedDeletion>, Vec<LostFolder>) {
        let queued = QueuedDeletion {
            account: record(9).id,
            prompts: vec![LeftPrompts {
                bus: "bus".to_owned(),
                service: ":1.1".to_owned(),
                open: 1,
            }],
        };
        let lost = LostFolder {
            account: record(9).id,
            name: "Account 9".to_owned(),
            marker: "4".repeat(32),
            storage: "/home/ada/.OneDrive".to_owned(),
            at: 1,
            kept: true,
            unsure: true,
            waits: Some("said".to_owned()),
        };
        (vec![queued], vec![lost])
    }

    /// Version 1.0.0 refuses a field it does not know, sets the file aside and has nobody signed in: whatever it does not
    /// know, alone, gives the file the format that version leaves untouched. Without any it reads the file.
    #[test]
    fn each_field_version_1_0_0_does_not_know_gives_the_newer_format() {
        let ((accounts, leaving), (queued, lost)) = (filled(), filled_lists());
        let whole = [
            ("accounts", serde_json::to_value(accounts).unwrap()),
            ("leaving_folders", serde_json::to_value(leaving).unwrap()),
            (
                "pending_key_deletions",
                serde_json::to_value(queued).unwrap(),
            ),
            ("lost_folders", serde_json::to_value(lost).unwrap()),
        ];
        let with = |keep: Option<&(String, String)>| {
            let mut found = BTreeSet::new();
            let [accounts, leaving, queued, lost] = whole.clone().map(|(name, mut value)| {
                newer(&mut value, name, keep, &mut found);
                value
            });
            let stored = Stored {
                accounts: serde_json::from_value(accounts).unwrap(),
                leaving_folders: serde_json::from_value(leaving).unwrap(),
                pending_key_deletions: serde_json::from_value(queued).unwrap(),
                lost_folders: serde_json::from_value(lost).unwrap(),
                ..Stored::default()
            };
            (format_of(&stored), found)
        };
        let (format, found) = with(None);
        assert_eq!(format, WITHOUT_LIBRARIES);
        let field = |above: &str, name: &str| (above.to_owned(), name.to_owned());
        assert!(found.contains(&field("folder", "within")), "{found:?}");
        assert!(
            found.contains(&field("leaving_folders", "gives_back")),
            "{found:?}"
        );
        for field in &found {
            assert_eq!(with(Some(field)).0, VERSION, "{field:?}");
        }
        // The file itself names nothing else than it did.
        let text = render(&Stored::default());
        let file: serde_json::Value = serde_json::from_str(&text.unwrap()).unwrap();
        let names: Vec<&String> = file.as_object().unwrap().keys().collect();
        let known = [
            "version",
            "accounts",
            "pending_key_deletions",
            "pending_database_deletions",
        ];
        assert!(
            names.iter().all(|name| known.contains(&name.as_str())),
            "{names:?}"
        );
    }

    /// The libraries of an account whose sign-out was cut short go with it, and the user's files are moved back and can be
    /// written to.
    #[cfg(unix)]
    #[test]
    fn libraries_go_with_an_account_whose_sign_out_was_cut_short() {
        use crate::syncing::record::{Step, tests as folders};

        let (_dir, file) = folder();
        let leaving = AccountRecord {
            pending: Some(Pending::SigningOut),
            ..record(1)
        };
        let mut stored_away = library(1, &leaving);
        stored_away.folder = Some(folders::stored(
            folders::folder("/home/ada/OneDrive"),
            Step::There,
        ));
        let mut plain = library(2, &leaving);
        plain.folder = Some(FolderRecord {
            marker: "4".repeat(32),
            ..folders::folder("/home/ada/Plans")
        });
        let stays = library(3, &record(2));
        file.save(&Stored {
            accounts: vec![leaving.clone(), record(2)],
            libraries: vec![stored_away.clone(), plain.clone(), stays.clone()],
            ..Stored::default()
        })
        .unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.changed && !cleaned.set_aside);
        assert_eq!(stored.accounts, [record(2)]);
        assert_eq!(stored.libraries, [stays]);
        assert_eq!(
            stored.pending_database_deletions,
            [leaving.id.clone(), stored_away.id.clone(), plain.id.clone()]
        );
        // A library has no sign-in of its own.
        assert_eq!(queued_ids(&stored), [leaving.id]);
        assert_eq!(
            stored.leaving_folders,
            [(stored_away, "Team - Plans 1"), (plain, "Team - Plans 2")].map(|(library, name)| {
                LeavingFolder {
                    account: library.id,
                    name: name.to_owned(),
                    folder: library.folder.unwrap(),
                    gives_back: Some(library.drive_id),
                }
            })
        );
        // Version 1.0.0 would not know what to do for them.
        file.save(&Stored {
            libraries: Vec::new(),
            ..stored.clone()
        })
        .unwrap();
        let text = std::fs::read_to_string(file.path()).unwrap();
        assert!(text.contains("\"version\": 7,"), "{text}");
        assert_eq!(
            file.load().unwrap().0.leaving_folders,
            stored.leaving_folders
        );
    }

    /// What a library has is never deleted or moved away while it is there.
    #[test]
    fn nothing_of_a_library_that_is_there_is_queued() {
        use crate::syncing::record::{Step, tests as folders};

        let (_dir, file) = folder();
        let there = folders::stored(folders::folder("/home/ada/OneDrive"), Step::There);
        let mut one = library(1, &record(1));
        one.folder = Some(there.clone());
        file.save(&Stored {
            accounts: vec![record(1)],
            libraries: vec![one.clone()],
            pending_database_deletions: vec![one.id.clone()],
            leaving_folders: vec![LeavingFolder {
                account: record(9).id,
                name: "x".to_owned(),
                folder: there,
                gives_back: None,
            }],
            ..Stored::default()
        })
        .unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.set_aside);
        assert_eq!(stored.libraries, [one]);
        assert_eq!(stored.pending_database_deletions, Vec::<String>::new());
        assert_eq!(stored.leaving_folders, []);
    }

    /// The identity of account `n` with a new drive in the place of the old one.
    fn new_drive(n: u8) -> Identity {
        let mut parts = IdentityParts::from(onedrive_identity(n));
        parts.drive_id = "b!another".to_owned();
        Identity::OneDrive(AccountIdentity::new(parts).unwrap())
    }

    #[test]
    fn google_accounts_are_kept_beside_the_others() {
        let (_dir, file) = folder();
        let mut signed_out = google_record(3, Some("ROOT3"));
        signed_out.signed_out = Some(SignedOutRecord {
            expiry: Some(Expiry::TestingOrTimeLimit),
            ..SignedOutRecord::new(SignedOut::Expired, "Asya Drive error: sign_in_expired\n")
        });
        signed_out.storage = Some(StoredStorage {
            total: None,
            used: Some(10),
            remaining: None,
            deleted: None,
            state: None,
            used_in_drive: Some(6),
            used_in_trash: Some(1),
            checked_at: 5,
        });
        let stored = Stored {
            // One whose drive is not known yet among them.
            accounts: vec![record(1), google_record(2, None), signed_out],
            ..Stored::default()
        };
        file.save(&stored).unwrap();
        assert_eq!(file.load().unwrap(), clean_load(stored));
    }

    /// What was edited by hand never sends one provider's sign-in to another.
    #[test]
    fn an_account_of_two_providers_is_dropped() {
        let sound = google_record(1, Some("ROOT1"));
        let mixed = [
            AccountRecord {
                provider: "onedrive".to_owned(),
                ..sound.clone()
            },
            AccountRecord {
                client_id: client(1),
                ..sound.clone()
            },
            AccountRecord {
                identity: identity(1),
                ..sound.clone()
            },
            AccountRecord {
                other_client_ids: vec![client(1)],
                ..sound.clone()
            },
            AccountRecord {
                replaced_by: Some(new_drive(1)),
                ..sound
            },
        ];
        for record in mixed {
            let (_dir, file) = folder();
            file.save(&Stored {
                accounts: vec![record],
                ..Stored::default()
            })
            .unwrap();
            let (stored, cleaned) = file.load().unwrap();
            assert_eq!(stored, Stored::default());
            assert!(cleaned.set_aside);
        }
    }

    #[test]
    fn what_goes_into_an_address_or_a_code_is_checked_as_it_is_read() {
        let (_dir, file) = folder();
        let mut record = google_record(1, None);
        record.project = Some("a&b=/../c".to_owned());
        record.signed_out = Some(SignedOutRecord {
            client_problem: Some("Not a code!".to_owned()),
            ..SignedOutRecord::new(SignedOut::ClientRefused, "x")
        });
        file.save(&Stored {
            accounts: vec![record],
            ..Stored::default()
        })
        .unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.set_aside);
        assert_eq!(stored.accounts[0].project, None);
        let signed_out = stored.accounts[0].signed_out.as_ref().unwrap();
        assert_eq!(signed_out.client_problem, None);
    }

    #[test]
    fn the_time_of_a_sign_in_is_kept_to_the_second() {
        let at = UNIX_EPOCH + Duration::from_millis(1_700_000_000_900);
        let week = Duration::from_secs(7 * 24 * 60 * 60);
        let kept = SignedInAt::of(google::SignInTime {
            at,
            ends: Some(at + week),
        });
        assert_eq!((kept.at, kept.ends), (1_700_000_000, Some(1_700_604_800)));
        assert_eq!(kept.will_end(), Some(Expiry::TestingOrTimeLimit));
        assert_eq!(SignedInAt::of(kept.time()), kept);
        let open = SignedInAt { ends: None, ..kept };
        assert_eq!(open.will_end(), None);
        // One edited by hand is no panic.
        for odd in [i64::MIN, -1, i64::MAX] {
            let _ = SignedInAt {
                at: odd,
                ends: Some(odd),
            }
            .will_end();
        }
    }

    /// A folder that breaks a rule is as good as none: nothing syncs, and what the account had is
    /// kept beside the file.
    #[test]
    fn a_folder_that_breaks_a_rule_is_dropped() {
        let sound = crate::syncing::record::tests::folder("/home/ada/OneDrive");
        let mut one = record(1);
        one.folder = Some(FolderRecord {
            path: "/home/../etc".to_owned(),
            ..sound.clone()
        });
        one.replaced_by = Some(new_drive(1));
        let mut two = record(2);
        two.folder = Some(sound.clone());
        two.replaced_by = Some(identity(2));
        let text = render(&Stored {
            accounts: vec![one, two],
            ..Stored::default()
        })
        .unwrap();
        let Parsed::Read(stored, cleaned) = parse(text.as_bytes()) else {
            panic!("the file was not read");
        };
        assert!(cleaned.set_aside);
        assert_eq!(stored.accounts[0], record(1));
        assert_eq!(stored.accounts[1].folder, Some(sound));
        assert_eq!(stored.accounts[1].replaced_by, None);
    }

    #[test]
    fn a_newer_file_is_left_alone_and_an_unreadable_one_set_aside() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let newer = u64::from(VERSION) + 1;
        let text = format!("{{\"version\": {newer}, \"accounts\": []}}");
        std::fs::write(file.path(), text).unwrap();
        assert!(matches!(
            file.load(),
            Err(FileError::Newer { found, .. }) if u64::from(found) == newer
        ));
        assert!(file.path().exists());

        std::fs::write(file.path(), "{ not json").unwrap();
        assert_eq!(file.load().unwrap(), clean_load(Stored::default()));
        assert!(!file.path().exists());
        let aside: Vec<_> = std::fs::read_dir(&file.folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(aside.len(), 1);
        assert!(
            aside[0].starts_with("accounts.json.set-aside-"),
            "{aside:?}"
        );
    }

    #[test]
    fn records_that_break_a_rule_are_dropped() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let mut renamed = serde_json::to_value(record(4)).unwrap();
        renamed["name"] = "a\u{202e}b".into();
        let mut other_provider = serde_json::to_value(record(5)).unwrap();
        other_provider["provider"] = "elsewhere".into();
        let text = serde_json::json!({
            "version": VERSION,
            "accounts": [
                serde_json::to_value(record(1)).unwrap(),
                serde_json::to_value(record(1)).unwrap(),
                {"id": "../../etc", "provider": "onedrive"},
                {"id": format!("{:032x}", 3), "provider": "onedrive"},
                renamed,
                other_provider,
            ],
            "pending_key_deletions": [
                {"account": "not an id"},
                format!("{:032x}", 8),
                queued(1),
                queued(7),
                queued(7),
            ],
        });
        std::fs::write(file.path(), text.to_string()).unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.changed);
        let ids: Vec<&str> = stored.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, [format!("{:032x}", 1), format!("{:032x}", 4)]);
        assert_eq!(stored.accounts[1].name, "Example");
        // A record that cannot be read (3) or of an unknown provider (5) may be a newer
        // Asya Drive's: its sign-in is never queued for deletion.
        assert_eq!(stored.pending_key_deletions, [queued(7)]);
        // The original is kept for a person to look at.
        let aside = set_aside(&file);
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert_eq!(
            std::fs::read_to_string(file.folder.join(&aside[0])).unwrap(),
            text.to_string()
        );
    }

    /// Account `n`'s record as JSON, for files with many accounts.
    fn numbered(n: usize) -> serde_json::Value {
        let mut value = serde_json::to_value(record(1)).unwrap();
        value["id"] = format!("{n:032x}").into();
        value["name"] = format!("Account {n}").into();
        value
    }

    fn set_aside(file: &AccountFile) -> Vec<String> {
        std::fs::read_dir(&file.folder)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .filter(|name| name.starts_with("accounts.json.set-aside-"))
            .collect()
    }

    #[test]
    fn unknown_fields_are_refused_not_carried_along() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let mut extra = serde_json::to_value(record(1)).unwrap();
        extra["shared_with"] = "someone".into();
        let mut storage_extra = serde_json::to_value(record(2)).unwrap();
        storage_extra["storage"] = serde_json::json!({
            "used": 1, "total": 2, "state": "normal", "checked_at": 3, "trash": 4
        });
        let text = serde_json::json!({
            "version": VERSION,
            "accounts": [extra, storage_extra, serde_json::to_value(record(3)).unwrap()],
            "pending_key_deletions": [],
        });
        std::fs::write(file.path(), text.to_string()).unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.changed);
        let ids: Vec<&str> = stored.accounts.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, [format!("{:032x}", 3)]);
        assert_eq!(stored.pending_key_deletions, []);
        assert_eq!(set_aside(&file).len(), 1);

        // An unknown field inside a part of the record: the record is kept, the original too.
        let mut nested = serde_json::to_value(record(4)).unwrap();
        nested["identity"]["from_the_future"] = true.into();
        let text = serde_json::json!({
            "version": VERSION,
            "accounts": [nested],
            "pending_key_deletions": [],
        });
        std::fs::write(file.path(), text.to_string()).unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.changed);
        assert_eq!(stored.accounts.len(), 1);
        assert_eq!(set_aside(&file).len(), 2);

        // An unknown field at the top: the whole file is set aside.
        std::fs::write(
            file.path(),
            r#"{"version": 3, "accounts": [], "pending_key_deletions": [], "groups": []}"#,
        )
        .unwrap();
        assert_eq!(file.load().unwrap(), clean_load(Stored::default()));
        assert_eq!(set_aside(&file).len(), 3);
    }

    #[test]
    fn finishing_changes_cut_short_keeps_no_copy() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let mut adding = serde_json::to_value(record(1)).unwrap();
        adding["pending"] = "adding".into();
        let mut leaving = serde_json::to_value(record(2)).unwrap();
        leaving["pending"] = "signing_out".into();
        let text = serde_json::json!({
            "version": VERSION,
            "accounts": [adding, leaving, serde_json::to_value(record(3)).unwrap()],
            "pending_key_deletions": [queued(1)],
        });
        std::fs::write(file.path(), text.to_string()).unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.changed);
        assert_eq!(stored.accounts.len(), 1);
        assert_eq!(
            queued_ids(&stored),
            [format!("{:032x}", 1), format!("{:032x}", 2)]
        );
        assert_eq!(set_aside(&file), Vec::<String>::new());
    }

    #[test]
    fn names_fixed_on_reading_stay_unique() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let mut broken = serde_json::to_value(record(1)).unwrap();
        broken["name"] = "".into();
        // Another account already has the name the broken one would get.
        let mut taken = serde_json::to_value(record(2)).unwrap();
        taken["name"] = "Example".into();
        let text = serde_json::json!({
            "version": VERSION,
            "accounts": [broken, taken],
            "pending_key_deletions": [],
        });
        std::fs::write(file.path(), text.to_string()).unwrap();
        let (stored, _) = file.load().unwrap();
        assert_eq!(stored.accounts.len(), 2);
        assert_ne!(stored.accounts[0].name, stored.accounts[1].name);
        assert_eq!(stored.accounts[1].name, "Example");
    }

    /// Entries are never given up for new ones, and one account has one entry.
    #[test]
    fn the_queue_keeps_every_entry_once() {
        let mut queue = Vec::new();
        for n in 0..50 {
            queue_deletion(&mut queue, &format!("{n:032x}"), Vec::new());
            queue_deletion(&mut queue, &format!("{n:032x}"), vec![left(1, 1)]);
            queue_deletion(
                &mut queue,
                &format!("{n:032x}"),
                vec![left(1, 1), left(2, 1)],
            );
        }
        assert_eq!(queue.len(), 50);
        // The prompts of each are added to the entry there is.
        assert_eq!(queue[0].prompts, [left(1, 1), left(2, 1)]);
    }

    /// Finding duplicates is linear: comparing each entry with all before it takes 1.8
    /// billion comparisons here, not a fraction of a second.
    #[test]
    fn finding_duplicates_in_the_queue_is_linear() {
        const ENTRIES: usize = 60_000;
        let started = std::time::Instant::now();
        let mut queue = Queue::default();
        for n in 0..ENTRIES {
            assert!(queue.push(queued(n)));
        }
        assert!(!queue.push(queued(ENTRIES - 1)));
        assert_eq!(queue.entries.len(), ENTRIES);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(5), "{took:?}");
    }

    /// The file format 1 wrote reads as format 2, and is written back so, with nothing lost.
    #[test]
    fn a_file_of_format_1_is_converted() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let mut ended = serde_json::to_value(record(1)).unwrap();
        ended["signed_out"] = "blocked_by_policy".into();
        let mut changing = serde_json::to_value(record(2)).unwrap();
        changing["previous_client_id"] = client(1).to_string().into();
        let text = serde_json::json!({
            "version": 1,
            "accounts": [ended, changing, serde_json::to_value(record(3)).unwrap()],
            "pending_key_deletions": [format!("{:032x}", 9)],
        });
        std::fs::write(file.path(), text.to_string()).unwrap();
        let (stored, cleaned) = file.load().unwrap();
        assert!(cleaned.changed);
        let mut first = record(1);
        first.signed_out = Some(SignedOutRecord {
            reason: SignedOut::BlockedByPolicy,
            details: None,
            expiry: None,
            client_problem: None,
        });
        let mut second = record(2);
        second.other_client_ids = vec![client(1)];
        assert_eq!(stored.accounts, [first, second, record(3)]);
        assert_eq!(queued_ids(&stored), [format!("{:032x}", 9)]);
        assert_eq!(stored.pending_key_deletions, [queued(9)]);
        // A conversion is no damage: nothing is set aside.
        assert_eq!(set_aside(&file), Vec::<String>::new());
        file.save(&stored).unwrap();
        assert_eq!(file.load().unwrap(), clean_load(stored));
    }

    /// Prompts are counted per service, one by one, and what only a file edited by hand holds is
    /// set right.
    #[test]
    fn prompts_left_open_are_counted_per_service() {
        let owner = |n: u32| left(n, 1).owner().unwrap();
        let mut list = Vec::new();
        LeftPrompts::opened(&mut list, &owner(1));
        LeftPrompts::opened(&mut list, &owner(2));
        LeftPrompts::opened(&mut list, &owner(1));
        assert_eq!(list, [left(1, 2), left(2, 1)]);
        LeftPrompts::answered(&mut list, &owner(1));
        LeftPrompts::answered(&mut list, &owner(2));
        LeftPrompts::answered(&mut list, &owner(2));
        assert_eq!(list, [left(1, 1)]);

        let mut one = record(1);
        let bad_bus = LeftPrompts {
            bus: "not an id".to_owned(),
            ..left(4, 1)
        };
        let bad_service = LeftPrompts {
            service: "org.example.Name".to_owned(),
            ..left(4, 1)
        };
        one.prompts = vec![left(1, 1), bad_bus, bad_service, left(1, 5), left(2, 0)];
        let entry = QueuedDeletion {
            prompts: one.prompts.clone(),
            ..queued(2)
        };
        let text = render(&Stored {
            accounts: vec![one],
            pending_key_deletions: vec![entry],
            libraries: Vec::new(),
            pending_database_deletions: vec![],
            leaving_folders: Vec::new(),
            lost_folders: Vec::new(),
        })
        .unwrap();
        let Parsed::Read(stored, cleaned) = parse(text.as_bytes()) else {
            panic!("the file was not read");
        };
        assert!(cleaned.set_aside);
        assert_eq!(stored.accounts[0].prompts, [left(1, 1)]);
        assert_eq!(stored.pending_key_deletions[0].prompts, [left(1, 1)]);
    }

    /// A sign-out cut short keeps the prompts with the sign-in it queues; an addition has no
    /// other sign-in than the one a prompt may save.
    #[test]
    fn a_sign_out_cut_short_queues_its_prompts() {
        let mut leaving = record(1);
        leaving.prompts = vec![left(1, 1)];
        leaving.pending = Some(Pending::SigningOut);
        let mut adding = record(2);
        adding.prompts = vec![left(1, 1)];
        adding.pending = Some(Pending::Adding);
        let text = render(&Stored {
            accounts: vec![leaving, adding],
            pending_key_deletions: Vec::new(),
            libraries: Vec::new(),
            pending_database_deletions: Vec::new(),
            leaving_folders: Vec::new(),
            lost_folders: Vec::new(),
        })
        .unwrap();
        let Parsed::Read(stored, cleaned) = parse(text.as_bytes()) else {
            panic!("the file was not read");
        };
        assert!(cleaned.changed && !cleaned.set_aside);
        let first = QueuedDeletion {
            prompts: vec![left(1, 1)],
            ..queued(1)
        };
        assert_eq!(stored.pending_key_deletions, [first, queued(2)]);
    }

    /// Files set aside hold e-mail addresses: each goes after 30 days, at a start and at the
    /// daily look, whatever else there is to do.
    #[test]
    fn files_set_aside_go_after_30_days() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let now = crate::unix_now();
        let put = |at: i64| {
            let name = Aside { at, n: 1 }.name();
            std::fs::write(file.folder.join(name), "person@example.com").unwrap();
        };
        let kept = |file: &AccountFile| {
            let mut names = set_aside(file);
            names.sort();
            names
        };
        let young = now - KEPT_ASIDE_FOR + 3600;
        put(now - KEPT_ASIDE_FOR - 5);
        put(young);
        std::fs::write(file.folder.join("accounts.json.set-aside-notes"), "mine").unwrap();
        let left = [
            Aside { at: young, n: 1 }.name(),
            "accounts.json.set-aside-notes".to_owned(),
        ];
        assert_eq!(file.load().unwrap(), clean_load(Stored::default()));
        assert_eq!(kept(&file), left);
        put(now - KEPT_ASIDE_FOR - 5);
        file.remove_old_copies();
        assert_eq!(kept(&file), left);

        // Set aside while the clock was ahead: dated today, so its time comes too, and never
        // over another one.
        put(now + 400 * DAY);
        let folder = file.open_folder().unwrap();
        std::fs::write(file.folder.join(Aside { at: now, n: 1 }.name()), "another").unwrap();
        remove_old_copies(&folder, now);
        assert_eq!(aside_holding(&file, "another"), 1);
        assert_eq!(
            std::fs::read_to_string(file.folder.join(Aside { at: now, n: 2 }.name())).unwrap(),
            "person@example.com"
        );
        remove_old_copies(&folder, now + KEPT_ASIDE_FOR + 1);
        assert_eq!(kept(&file), ["accounts.json.set-aside-notes"]);
    }

    /// The files set aside that hold `content`.
    fn aside_holding(file: &AccountFile, content: &str) -> usize {
        set_aside(file)
            .iter()
            .filter(|name| std::fs::read_to_string(file.folder.join(name)).unwrap() == content)
            .count()
    }

    #[test]
    fn only_the_newest_files_set_aside_are_kept() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        // Not names of ours: never touched.
        let strangers = [
            "accounts.json.set-aside-007",
            "accounts.json.set-aside-notes",
            "accounts.json.set-aside-1-1",
        ];
        for name in strangers {
            std::fs::write(file.folder.join(name), "mine").unwrap();
        }
        for n in 0..12 {
            std::fs::write(file.path(), format!("{{ broken {n}")).unwrap();
            assert_eq!(file.load().unwrap(), clean_load(Stored::default()));
            assert!(!file.path().exists());
        }
        assert_eq!(aside_holding(&file, "mine"), strangers.len());
        assert_eq!(set_aside(&file).len(), strangers.len() + KEPT_ASIDE);
        for n in 7..12 {
            assert_eq!(aside_holding(&file, &format!("{{ broken {n}")), 1, "{n}");
        }
        // One from a clock that was ahead: the newest file is kept all the same.
        std::fs::write(
            file.folder.join("accounts.json.set-aside-99999999999"),
            "ahead",
        )
        .unwrap();
        std::fs::write(file.path(), "{ the newest").unwrap();
        file.load().unwrap();
        assert_eq!(aside_holding(&file, "{ the newest"), 1);
        assert_eq!(set_aside(&file).len(), strangers.len() + KEPT_ASIDE);
    }

    /// The daemon stops between setting the file aside and writing the cleaned one, again and
    /// again: one copy is enough, and it does not push the older ones out.
    #[test]
    fn a_file_set_aside_already_is_not_kept_twice() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        std::fs::write(file.path(), "{ older").unwrap();
        file.load().unwrap();
        let text = serde_json::json!({
            "version": VERSION,
            "accounts": [serde_json::to_value(record(1)).unwrap(), {"id": "?"}],
            "pending_key_deletions": [],
        })
        .to_string();
        std::fs::write(file.path(), &text).unwrap();
        for _ in 0..10 {
            let (stored, cleaned) = file.load().unwrap();
            assert!(cleaned.changed);
            assert_eq!(stored.accounts, [record(1)]);
        }
        assert_eq!(aside_holding(&file, &text), 1);
        assert_eq!(aside_holding(&file, "{ older"), 1);
        assert_eq!(set_aside(&file).len(), 2);
    }

    /// When the original cannot be kept, the daemon does not start, and leaves it alone.
    #[test]
    fn a_file_that_cannot_be_kept_stops_the_start() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let folder_fd = file.open_folder().unwrap();
        for text in [
            "{ not json".to_owned(),
            serde_json::json!({
                "version": VERSION, "accounts": [{"id": "?"}], "pending_key_deletions": [],
            })
            .to_string(),
        ] {
            std::fs::write(file.path(), &text).unwrap();
            // The last name of this second and the next ones is taken.
            let now = crate::unix_now();
            for at in now..now + 20 {
                let last = Aside { at, n: u32::MAX }.name();
                std::fs::write(file.folder.join(last), "").unwrap();
            }
            let refused = file.load();
            assert!(
                matches!(refused, Err(FileError::NotKept { .. })),
                "{refused:?}"
            );
            assert_eq!(std::fs::read_to_string(file.path()).unwrap(), text);
            for name in folder_fd.names().unwrap() {
                if Aside::parse(&name).is_some() {
                    std::fs::remove_file(file.folder.join(name)).unwrap();
                }
            }
        }
    }

    /// Neither way of keeping the file replaces another one.
    #[test]
    fn keeping_a_file_never_replaces_another() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let folder = file.open_folder().unwrap();
        folder.create("one", b"first").unwrap();
        assert!(holds(&folder, "one", b"first"));
        let again = folder.create("one", b"second").unwrap_err();
        assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
        assert!(holds(&folder, "one", b"first"));
        let again = keep(&folder, "one", b"second").unwrap_err();
        assert_eq!(again.kind(), io::ErrorKind::AlreadyExists);
        assert!(holds(&folder, "one", b"first"));
        assert_private(&file.folder.join("one"));
    }

    #[test]
    fn too_many_accounts_set_the_file_aside() {
        let accounts: Vec<_> = (0..=MAX_ACCOUNTS).map(numbered).collect();
        let text = serde_json::json!({
            "version": VERSION,
            "accounts": accounts,
            "pending_key_deletions": [],
        });
        assert!(matches!(
            parse(text.to_string().as_bytes()),
            Parsed::Unreadable(Unreadable::TooManyAccounts(n)) if n == MAX_ACCOUNTS + 1
        ));
    }

    /// The largest file the daemon accepts reads in bounded time, whatever it holds: here every
    /// account's name breaks the rules and falls back to the same one, and every sign-in is
    /// queued.
    #[test]
    fn the_largest_allowed_file_reads_quickly() {
        let accounts: Vec<_> = (0..MAX_ACCOUNTS)
            .map(|n| {
                let mut account = numbered(n);
                account["name"] = "".into();
                account
            })
            .collect();
        let queue: Vec<_> = (0..QUEUE_LIMIT + 5)
            .map(|n| queued(n + 1_000_000))
            .collect();
        let text = serde_json::json!({
            "version": VERSION,
            "accounts": accounts,
            "pending_key_deletions": queue,
        })
        .to_string();
        let started = std::time::Instant::now();
        let Parsed::Read(stored, cleaned) = parse(text.as_bytes()) else {
            panic!("the largest allowed file was not read");
        };
        let took = started.elapsed();
        assert_eq!(stored.accounts.len(), MAX_ACCOUNTS);
        let names: HashSet<&str> = stored.accounts.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names.len(), MAX_ACCOUNTS);
        assert!(names.contains("Example 1000"));
        assert_eq!(stored.pending_key_deletions.len(), QUEUE_LIMIT);
        assert!(cleaned.set_aside);
        assert!(
            took < std::time::Duration::from_secs(5),
            "reading took {took:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_in_place_of_the_file_does_not_hang_the_start() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        std::fs::remove_file(file.path()).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(file.path())
            .status();
        assert!(made.unwrap().success());
        let (sender, receiver) = std::sync::mpsc::channel();
        let path = file.folder.clone();
        std::thread::spawn(move || {
            let _ = sender.send(AccountFile::new(path).load().map(drop).is_err());
        });
        let refused = receiver
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("reading a FIFO hung");
        assert!(refused);
    }

    #[test]
    fn temporary_files_of_writes_cut_short_are_removed_and_others_kept() {
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        let leftover = file.folder.join(format!(".accounts.json.{:032x}.tmp", 5));
        let other = file.folder.join("window.toml");
        std::fs::write(&leftover, "{ half").unwrap();
        std::fs::write(&other, "width = 1").unwrap();
        file.load().unwrap();
        assert!(!leftover.exists());
        assert!(other.exists());
    }

    #[test]
    fn a_link_or_another_folder_in_place_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("elsewhere");
        std::fs::create_dir(&target).unwrap();
        link(&target, &dir.path().join("asya-drive"));
        let file = AccountFile::new(dir.path().join("asya-drive"));
        assert!(matches!(file.load(), Err(FileError::NotOurs { .. })));
        assert!(matches!(
            file.save(&Stored::default()),
            Err(FileError::NotOurs { .. })
        ));
        // A link where the file should be is not followed either.
        let real = AccountFile::new(dir.path().join("real"));
        real.save(&Stored::default()).unwrap();
        std::fs::remove_file(real.path()).unwrap();
        link(&target.join("x"), &real.path());
        assert!(matches!(real.load(), Err(FileError::Io { .. })));
    }

    /// Set in this test binary's environment when it runs itself as the writer that is killed.
    const WRITER: &str = "ASYA_DRIVE_CORE_TEST_WRITER";

    /// A process that writes the file over and over is killed at random moments: every load
    /// afterwards finds one whole version, never a mixture, and no temporary file survives it.
    #[test]
    fn a_write_killed_at_any_moment_leaves_a_whole_file() {
        if let Some(folder) = std::env::var_os(WRITER) {
            let file = AccountFile::new(PathBuf::from(folder));
            let mut round = 0_u32;
            loop {
                round = round.wrapping_add(1);
                let accounts = (0..=(round % 40))
                    .map(|n| record(u8::try_from(n).unwrap()))
                    .collect();
                file.save(&Stored {
                    accounts,
                    // Queued ids start with "f", which no record id of `record` does.
                    pending_key_deletions: vec![QueuedDeletion {
                        account: format!("f{round:031x}"),
                        prompts: Vec::new(),
                    }],
                    libraries: Vec::new(),
                    pending_database_deletions: Vec::new(),
                    leaving_folders: Vec::new(),
                    lost_folders: Vec::new(),
                })
                .unwrap();
            }
        }
        let (_dir, file) = folder();
        file.save(&Stored::default()).unwrap();
        for attempt in 0..20_u64 {
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "file::tests::a_write_killed_at_any_moment_leaves_a_whole_file",
                    "--test-threads=1",
                ])
                .env(WRITER, &file.folder)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20 + attempt * 7));
            child.kill().unwrap();
            child.wait().unwrap();
            let (stored, cleaned) = file.load().unwrap();
            assert_eq!(cleaned, Cleaned::default());
            // Each version is consistent: n accounts 0..n and one queued id.
            for (n, account) in stored.accounts.iter().enumerate() {
                assert_eq!(account, &record(u8::try_from(n).unwrap()));
            }
            assert!(stored.pending_key_deletions.len() <= 1);
            let names: Vec<String> = std::fs::read_dir(&file.folder)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            assert_eq!(names, [FILE], "attempt {attempt}");
        }
    }

    fn any_record() -> impl Strategy<Value = AccountRecord> {
        (
            any::<u8>(),
            any::<Option<(bool, Option<String>)>>(),
            0_u8..4,
            proptest::option::of((
                any::<Option<u64>>(),
                any::<Option<u64>>(),
                proptest::option::of("[a-z]{0,10}"),
                any::<i64>(),
            )),
            "[A-Za-z0-9 ]{1,20}",
            any::<Option<(u128, Option<i64>)>>(),
            any::<(Option<(u128, bool)>, bool)>(),
        )
            .prop_map(|(n, signed_out, others, storage, name, database, sync)| {
                let mut record = record(n);
                let (folder, paused) = sync;
                record.paused = paused;
                if let Some((marker, replaced)) = folder {
                    record.folder = Some(FolderRecord {
                        marker: format!("{marker:032x}"),
                        ..crate::syncing::record::tests::folder("/home/ada/OneDrive")
                    });
                    record.replaced_by = replaced.then(|| new_drive(n));
                }
                if let Some((id, notice)) = database {
                    record.database_id = Some(format!("{id:032x}"));
                    record.tree_notice = notice.map(|at| TreeNoticeRecord {
                        what: DatabaseEvent::Exchanged,
                        at,
                    });
                }
                record.name = name.trim().to_owned();
                if record.name.is_empty() {
                    record.name = "x".to_owned();
                }
                record.signed_out = signed_out.map(|(mismatch, details)| SignedOutRecord {
                    reason: if mismatch {
                        SignedOut::AccountMismatch
                    } else {
                        SignedOut::Ended
                    },
                    details: details.map(|details| details::tidy(&details, &Known::default())),
                    expiry: None,
                    client_problem: None,
                });
                record.other_client_ids = (0..others).map(client).collect();
                record.storage = storage.map(|(total, used, state, checked_at)| StoredStorage {
                    total,
                    used,
                    remaining: None,
                    deleted: None,
                    state,
                    used_in_drive: None,
                    used_in_trash: None,
                    checked_at,
                });
                record
            })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        #[test]
        fn any_saved_state_loads_back_the_same(
            records in proptest::collection::vec(any_record(), 0..6),
            queued in proptest::collection::vec((any::<u128>(), 0_u32..3), 0..4),
            databases in proptest::collection::vec(any::<u128>(), 0..4),
            below in proptest::collection::vec((any::<usize>(), any::<bool>()), 0..4),
        ) {
            let mut seen = HashSet::new();
            let accounts: Vec<AccountRecord> = records
                .into_iter()
                .filter(|record| seen.insert(record.id.clone()))
                .collect();
            let mut libraries = Vec::new();
            for (n, (of, paused)) in (0_u8..).zip(below) {
                if accounts.is_empty() {
                    break;
                }
                let library = LibraryRecord {
                    paused,
                    ..library(n, &accounts[of % accounts.len()])
                };
                seen.insert(library.id.clone());
                libraries.push(library);
            }
            let mut pending_key_deletions: Vec<QueuedDeletion> = Vec::new();
            for (n, open) in queued {
                let id = format!("{n:032x}");
                if seen.insert(id.clone()) {
                    pending_key_deletions.push(QueuedDeletion {
                        account: id,
                        prompts: (1..=open).map(|n| left(n, n)).collect(),
                    });
                }
            }
            let pending_database_deletions = databases
                .into_iter()
                .map(|n| format!("{n:032x}"))
                .filter(|id| seen.insert(id.clone()))
                .collect();
            let stored = Stored {
                accounts,
                libraries,
                pending_key_deletions,
                pending_database_deletions,
                leaving_folders: Vec::new(),
                lost_folders: Vec::new(),
            };
            let (_dir, file) = folder();
            file.save(&stored).unwrap();
            prop_assert_eq!(file.load().unwrap(), clean_load(stored));
        }

        #[test]
        fn any_text_in_the_file_loads_or_is_refused_without_panicking(text in ".{0,200}") {
            let (_dir, file) = folder();
            file.save(&Stored::default()).unwrap();
            std::fs::write(file.path(), &text).unwrap();
            let _ = file.load();
        }
    }
}
