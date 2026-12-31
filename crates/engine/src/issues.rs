//! What does not sync, and why (DESIGN §10.6): grouped, and kept over restarts with the time each
//! began and is tried again.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    time::Duration,
};

use asya_drive_local::{Identity, Item, Name, NameProblem, RelPath, RootId, SyncRoot};
use asya_drive_sync::Reason;
use serde::{Deserialize, Serialize};

use crate::{
    convert,
    drive::UploadProblem,
    journal::{Journal, JournalError, KeptIdentity, maybe_path_bytes, path_bytes},
};

/// The first pause before a file that failed by itself is tried again, and the longest.
const FIRST_RETRY: Duration = Duration::from_secs(60);
const LONGEST_RETRY: Duration = Duration::from_secs(60 * 60);
/// The same for a file the drive is not ready to give.
const FIRST_LATER: Duration = Duration::from_secs(60 * 60);
const LONGEST_LATER: Duration = Duration::from_secs(24 * 60 * 60);

/// Why something does not sync, in the order in which one is chosen when several are true.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Group {
    /// The drive cannot take its name or its path, or has something with that name already.
    RenameHere,
    /// This computer cannot hold its name.
    RenameThere,
    /// Something that does not sync, or was changed here, is in its place.
    NameTakenHere,
    /// It is only here, and named like a folder the user chose not to sync.
    LikeUnsynced,
    /// It is only here, in a folder the user chose not to sync.
    OnlyHere,
    /// It stayed in a folder the user chose not to sync, and changes only come from the drive: it is only
    /// here, or was changed here, and is not uploaded.
    StaysHere,
    /// It stayed in a folder the user chose not to sync, since the drive gives nothing to compare it with:
    /// nobody can say that both are the same.
    NotCompared,
    /// It, or its folder, cannot be read or written.
    Unreadable,
    /// It is larger than the drive takes.
    TooLarge,
    /// The account may not change it on the drive.
    NoPermission,
    /// Files of its size need a permission the account does not have: other files are uploaded.
    UploadPermission,
    /// The drive does not take it.
    Refused,
    /// The drive says that it holds malware, or spam. [`Issue::way`] says whether it was to come from the
    /// drive, which does not send it, or to go there, which does not take it.
    Malware,
    /// What the drive sends is not what it lists, or it refuses to send it.
    NotAsListed,
    /// It could not be removed or replaced.
    StillHere,
    /// It went to the trash, and was changed at the last moment, or nobody could look whether it was:
    /// the user's last change may be only there. It is told until it has left the trash, or the user
    /// has read it ([`Engine::dismiss`](crate::Engine::dismiss)).
    ChangedInTrash,
    /// Somebody saved it on the drive in the very moment its new version from here arrived. The one from
    /// here is in place, the other in the file's history there. Told until the user has read it.
    Overtaken,
    /// It was put into a folder on the drive while that folder went to the trash there, and went along.
    /// Told until the user has read it.
    TookAlong,
    /// The page of a document was deleted here. The document stays until the user says what they meant
    /// ([`Engine::answer_links`](crate::Engine::answer_links)).
    LinkDeleted,
    /// It is not in the drive any more, but outside, or the drive does not show it any more and does not
    /// say why ([`Drive::hides_lost_access`](crate::Drive::hides_lost_access)); then the issue has a detail.
    /// What is here stays and does not sync. Told until the user has read it.
    LeftDrive,
    /// Of a site's library: the account may not see it any more. What is here stays and does not sync. It was not
    /// deleted, as far as anybody can know.
    NoAccess,
    /// The library takes no changes ([`Writes::Never`](crate::Writes::Never)): this is only here, or has another name
    /// or place here, and stays so.
    ReadOnlyHere,
    /// It was uploaded to a library that wants every file checked out, and could not be checked in: nobody else sees it
    /// before somebody does that. Told until the user has read it.
    CheckedOutThere,
    /// A program has it open.
    InUse,
    /// Somebody has it open on the drive, or has checked it out there.
    Locked,
    /// The drive is not ready to give it, or to take it.
    TryLater,
    /// The drive is full.
    Quota,
    /// It looks like an online-only file, and nobody knows of which: a copy of one, or its mark is gone. It has
    /// no content, is not uploaded, and nothing but the user takes it away.
    OnlineUnknown,
    /// It is online only, and the drive does not have it any more where it could be fetched from. It stays
    /// because the user wanted to keep it, or put it back here after it was deleted. With another detail when
    /// the drive was asked and did not give it back.
    OnlineGone,
    /// Of a Live Photo only the still picture is here.
    LivePhoto,
    /// The drive sends another content than it lists.
    AsServed,
    /// Shared folders and notebooks.
    NotSupported,
    /// The drive does not say where it belongs.
    NoPlace,
    /// Links are not synced.
    Links,
    /// Sockets, pipes and devices are not synced.
    Special,
    /// Another disk begins there.
    OtherDisk,
    /// As [`Overtaken`](Self::Overtaken), but the drive's history does not say whether anybody was.
    MaybeOvertaken,
    /// It is in several folders of the drive at once, and is shown in one.
    SeveralFolders,
    /// Its owner does not let this account download it.
    NotOffered,
    /// The account may not see what is in the folder.
    HiddenContents,
    /// A document that only opens in a browser: its page is here.
    Documents,
    /// The same of a file that its owner's organisation encrypts.
    Encrypted,
    /// A page that opens a document which is in the drive's trash, by whomever it was put there; the issue
    /// has the document's id. A page that came back here is tried to be followed by its document: then the
    /// issue has a time. A copy that was here all along says nothing of the document, which comes back only
    /// when the user asks for it ([`Engine::restore_documents`](crate::Engine::restore_documents)). With a
    /// detail when the drive was asked and did not give the document back: only the user can, there.
    LinkInTrash,
    /// A page that opens a document, but not the document's own: a copy of it. It is not uploaded. With a
    /// detail when there is no such document any more.
    LinkCopy,
}

impl Group {
    /// Whether it tells of something that happened, once: no cycle finds it again, and it is told until
    /// the user has read it.
    #[must_use]
    pub fn is_notice(self) -> bool {
        matches!(
            self,
            Self::ChangedInTrash
                | Self::Overtaken
                | Self::TookAlong
                | Self::MaybeOvertaken
                | Self::CheckedOutThere
        )
    }

    /// Whether what it tells of is synced all the same.
    #[must_use]
    pub fn is_synced(self) -> bool {
        matches!(
            self,
            Self::SeveralFolders | Self::Documents | Self::Encrypted
        )
    }

    /// The group of what the planner reports; `None` for what only matters when something is
    /// uploaded, unless changes go `both_ways`.
    pub(crate) fn of(reason: Reason, both_ways: bool) -> Option<Self> {
        Some(match reason {
            Reason::LocalName | Reason::OnlyCase | Reason::TakenThere if both_ways => {
                Self::RenameHere
            }
            Reason::LikeExcluded if both_ways => Self::LikeUnsynced,
            Reason::InExcluded if both_ways => Self::OnlyHere,
            Reason::InExcluded => Self::StaysHere,
            Reason::NoHash => Self::NotCompared,
            Reason::Link if both_ways => Self::Links,
            Reason::Special if both_ways => Self::Special,
            Reason::RemoteName | Reason::SameName | Reason::PathTooLong => Self::RenameThere,
            Reason::TakenHere | Reason::Blocked => Self::NameTakenHere,
            Reason::Unreadable => Self::Unreadable,
            Reason::HoldsUnsynced => Self::StillHere,
            Reason::NotEntered => Self::OtherDisk,
            Reason::LinkDeleted => Self::LinkDeleted,
            Reason::LinkCopy if both_ways => Self::LinkCopy,
            Reason::Lost => Self::LeftDrive,
            Reason::ReadOnly => Self::ReadOnlyHere,
            Reason::OnlineUnknown => Self::OnlineUnknown,
            Reason::OnlineGone => Self::OnlineGone,
            Reason::Unseen => Self::TryLater,
            _ => return None,
        })
    }
}

/// What is wrong with a name the drive has, of [`Group::RenameThere`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum NameReason {
    /// It has a `/`.
    Slash,
    /// It is empty.
    Empty,
    /// It is `.` or `..`.
    Dots,
    /// It has a character of the number 0.
    Nul,
    /// It is longer than a name can be here.
    TooLong,
    /// The system takes no such name (on Windows one with a `?`, or `NUL`), or Asya Drive has it for its own files.
    Refused,
    /// Several items of the folder have it, or one that is the same name on this disk.
    SameName {
        /// How many, this one included.
        count: usize,
        /// One is a document and another a file: the document's page is called this here.
        with_document: bool,
    },
}

impl NameReason {
    /// Why `name` can be no name here, wherever it is.
    pub(crate) fn of(name: &str) -> Option<Self> {
        Some(match Name::from_remote(name).err()? {
            NameProblem::Empty => Self::Empty,
            NameProblem::Dots => Self::Dots,
            // On Windows other characters separate the parts of a path too.
            NameProblem::Slash if name.contains('/') => Self::Slash,
            NameProblem::Nul => Self::Nul,
            NameProblem::TooLong => Self::TooLong,
            _ => Self::Refused,
        })
    }
}

/// Which way something was to go when the drive refused it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Way {
    /// From the drive to this computer: it is only on the drive, or what is here is an older version.
    Down,
    /// From this computer to the drive: it, or its last change, is only here.
    Up,
}

/// Something that does not sync.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    /// Why.
    pub group: Group,
    /// Where it is, or would be, relative to the sync folder.
    #[serde(with = "path_bytes")]
    pub path: PathBuf,
    /// The item's id on the drive, when it is there and that is known.
    #[serde(default)]
    pub id: Option<String>,
    /// What exactly is wrong, when more is known: a plain sentence.
    pub detail: Option<String>,
    /// What is wrong with its name on the drive, when that is the matter.
    #[serde(default)]
    pub name: Option<NameReason>,
    /// Which way it was to go, of [`Group::Malware`].
    #[serde(default)]
    pub way: Option<Way>,
    /// What is in the way of the permission it needs, of [`Group::UploadPermission`]; `None` when an earlier version of
    /// the program met it.
    #[serde(default)]
    pub uploads: Option<UploadProblem>,
    /// Since when, seconds since 1970.
    pub since: i64,
    /// When it is tried again by itself, seconds since 1970.
    pub retry_at: Option<i64>,
    /// For [`Group::ChangedInTrash`]: where the changed version is in the trash, an absolute path;
    /// `None` when nobody could look at it there.
    #[serde(default, with = "maybe_path_bytes")]
    pub trashed: Option<PathBuf>,
    /// How often it was tried.
    tries: u32,
    /// The version of the file it is about: another one is tried at once.
    version: Option<String>,
    /// For [`Group::ChangedInTrash`]: who it is, and where it was before.
    #[serde(default)]
    leaving: Option<Leaving>,
    /// For [`Group::LeftDrive`]: the user has read it, and is told no more while it stays so.
    #[serde(default)]
    is_read: bool,
}

/// What goes to the trash, or went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Leaving {
    #[serde(with = "path_bytes")]
    from: PathBuf,
    identity: KeptIdentity,
}

/// What became of something that was to go to the trash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Left {
    /// It is there as it was expected, or it certainly never went.
    Well,
    /// It is there, at this path, and is not what was expected.
    Changed(PathBuf),
    /// It is there, or may be, and nobody has seen it there.
    Unseen,
}

const UNSEEN: &str = "Asya Drive could not check it after it went to the trash. If you changed it at \
                      that moment, your change is in the trash.";

/// When something that failed is tried again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Retry {
    /// It is found again by every cycle, which costs nothing.
    Seen,
    /// In a minute, then ever more rarely.
    Soon,
    /// In an hour, then ever more rarely.
    Later,
    /// Every hour: only somebody else can change it, and nobody tells when they did.
    Hourly,
    /// When the file changes.
    WhenChanged,
}

/// Whether the time `retry_at` has come. One further away than any pause was written while the clock
/// was ahead.
fn is_due(retry_at: i64, now: i64) -> bool {
    let longest = i64::try_from(LONGEST_LATER.as_secs()).unwrap_or(i64::MAX);
    retry_at <= now || retry_at.saturating_sub(now) > longest
}

/// Who an issue is about.
pub(crate) fn key(id: Option<&str>, path: &Path) -> String {
    id.map_or_else(
        || format!("p{}", path.as_os_str().as_encoded_bytes().escape_ascii()),
        |id| format!("i{id}"),
    )
}

/// The id in an issue's name.
fn id_in(key: &str) -> Option<String> {
    let id = key.strip_prefix('i')?;
    Some(id.strip_suffix('+').unwrap_or(id).to_owned())
}

/// Until when the user has read the issues of each group.
pub(crate) type Read = HashMap<Group, i64>;

/// The issues of one root.
#[derive(Debug, Default)]
pub(crate) struct Issues {
    kept: BTreeMap<String, Issue>,
    /// Those the cycle under way has met.
    met: BTreeMap<String, Issue>,
    /// Those that are over before their cycle ends, whatever that cycle comes to.
    over: BTreeSet<String>,
    /// Those of the groups that are notices ([`Group::is_notice`]). No cycle meets them again, so none
    /// ends them.
    notices: BTreeMap<String, Issue>,
    /// The user asked to try everything again: nothing waits until a whole cycle has.
    all_now: bool,
    /// Every notice that began until then was read.
    read: i64,
}

impl Issues {
    pub(crate) fn load(journal: &Journal, root: RootId) -> Result<Self, JournalError> {
        journal.take_carried(root)?;
        let mut issues = Self::default();
        for (key, issue) in journal.issues::<(String, Issue)>(root)? {
            if issue.group.is_notice() {
                issues.notices.insert(key, issue);
            } else {
                issues.kept.insert(key, issue);
            }
        }
        Ok(issues)
    }

    /// Writes down that the item `identity` is about to go to the trash from `from`, as a notice that
    /// nobody saw it there: that is what is true if the program ends before
    /// [`left`](Self::left). `path` is where the user knows it. Returns the notice's name.
    pub(crate) fn leaves(
        &mut self,
        (journal, root): (&mut Journal, RootId),
        path: &Path,
        from: &Path,
        identity: Identity,
        now: i64,
    ) -> Result<String, JournalError> {
        let key = format!("t{}-{}", crate::now_nanos(), identity.inode);
        let issue = Issue {
            leaving: Some(Leaving {
                from: from.to_owned(),
                identity: identity.into(),
            }),
            detail: Some(UNSEEN.to_owned()),
            ..self.new_notice(Group::ChangedInTrash, path, now)
        };
        self.write_notice(journal, root, &key, issue)?;
        Ok(key)
    }

    fn new_notice(&self, group: Group, path: &Path, now: i64) -> Issue {
        // What the user has read is said by its time, in seconds: a notice later than all they were
        // shown has a later one, whatever the clock says.
        let shown = self.notices.values().map(|notice| notice.since);
        Issue {
            group,
            path: path.to_owned(),
            id: None,
            detail: None,
            name: None,
            way: None,
            uploads: None,
            since: now.max(shown.fold(self.read, i64::max).saturating_add(1)),
            retry_at: None,
            trashed: None,
            tries: 0,
            version: None,
            leaving: None,
            is_read: false,
        }
    }

    /// Tells that `group`, which is a notice's, happened to the drive's item `id`, which the user knows
    /// at `path`. The same again is the same notice, told anew.
    pub(crate) fn happened(
        &mut self,
        (journal, root): (&mut Journal, RootId),
        group: Group,
        id: &str,
        path: &Path,
        now: i64,
    ) -> Result<(), JournalError> {
        self.happened_as((journal, root), group, id, path, (None, now))
    }

    /// [`happened`](Self::happened), with what the drive said of it.
    pub(crate) fn happened_as(
        &mut self,
        (journal, root): (&mut Journal, RootId),
        group: Group,
        id: &str,
        path: &Path,
        (detail, now): (Option<String>, i64),
    ) -> Result<(), JournalError> {
        let issue = Issue {
            id: Some(id.to_owned()),
            detail,
            ..self.new_notice(group, path, now)
        };
        self.write_notice(journal, root, &format!("n{group:?} {id}"), issue)
    }

    /// What became of the item the notice `key` is about.
    pub(crate) fn left(
        &mut self,
        (journal, root): (&mut Journal, RootId),
        key: &str,
        end: Left,
    ) -> Result<(), JournalError> {
        match end {
            Left::Unseen => Ok(()),
            Left::Well => self.end_notices(journal, root, vec![key.to_owned()]),
            Left::Changed(trashed) => {
                let Some(mut issue) = self.notices.get(key).cloned() else {
                    return Ok(());
                };
                let name = trashed.file_name().unwrap_or_default().to_string_lossy();
                issue.detail = Some(format!(
                    "It was changed at the last moment, just as it went to the trash. The changed \
                     version is in the trash as \u{201c}{name}\u{201d}."
                ));
                issue.trashed = Some(trashed);
                self.write_notice(journal, root, key, issue)
            }
        }
    }

    fn write_notice(
        &mut self,
        journal: &mut Journal,
        root: RootId,
        key: &str,
        issue: Issue,
    ) -> Result<(), JournalError> {
        let line = (key.to_owned(), (key.to_owned(), issue.clone()));
        journal.change_issues(root, &[line], &[])?;
        self.notices.insert(key.to_owned(), issue);
        Ok(())
    }

    fn end_notices(
        &mut self,
        journal: &mut Journal,
        root: RootId,
        keys: Vec<String>,
    ) -> Result<(), JournalError> {
        journal.change_issues::<(String, Issue)>(root, &[], &keys)?;
        for key in keys {
            self.notices.remove(&key);
        }
        Ok(())
    }

    /// Ends the notices that are out of date: what they are about has left the trash, never went
    /// there, or was put back; and those the user has `read`, which began until then. What is no notice
    /// and was read is told no more.
    pub(crate) fn review(
        &mut self,
        journal: &mut Journal,
        root: &SyncRoot,
        read: &Read,
    ) -> Result<(), JournalError> {
        // Nobody has read what is not told yet, whatever time they say.
        let told = self.kept.values().chain(self.notices.values());
        let newest = told.map(|issue| issue.since).max().unwrap_or(self.read);
        let read: Read = read
            .iter()
            .map(|(group, until)| (*group, newest.min(*until)))
            .collect();
        self.read = read.values().copied().fold(self.read, i64::max);
        let is_read =
            |issue: &Issue| (read.get(&issue.group)).is_some_and(|read| issue.since <= *read);
        let left = self.kept.iter().filter(|(_, issue)| {
            issue.group == Group::LeftDrive && !issue.is_read && is_read(issue)
        });
        let left: Vec<(String, (String, Issue))> = left
            .map(|(key, issue)| {
                let issue = Issue {
                    is_read: true,
                    ..issue.clone()
                };
                (key.clone(), (key.clone(), issue))
            })
            .collect();
        if !left.is_empty() {
            journal.change_issues(root.record().id, &left, &[])?;
        }
        self.kept.extend(left.into_iter().map(|(_, line)| line));
        let over = self.notices.iter().filter(|(_, issue)| {
            is_read(issue)
                || match &issue.trashed {
                    Some(trashed) => std::fs::symlink_metadata(trashed)
                        .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound),
                    None => is_back(root, issue),
                }
        });
        let over: Vec<String> = over.map(|(key, _)| key.clone()).collect();
        self.end_notices(journal, root.record().id, over)
    }

    /// A cycle begins.
    pub(crate) fn begin(&mut self) {
        self.met.clear();
    }

    /// `key` has the problem `group`.
    #[allow(clippy::too_many_arguments, reason = "one row of a table")]
    pub(crate) fn meet(
        &mut self,
        key: String,
        group: Group,
        path: &Path,
        detail: Option<String>,
        version: Option<String>,
        retry: Retry,
        now: i64,
    ) {
        if self.met.get(&key).is_some_and(|met| met.group < group) {
            return;
        }
        let before = self
            .kept
            .get(&key)
            .filter(|kept| kept.group == group && kept.version == version);
        let tries = before.map_or(0, |kept| kept.tries).saturating_add(1);
        let pause = |first: Duration, longest: Duration| {
            let pause = first
                .saturating_mul(1_u32.checked_shl(tries - 1).unwrap_or(u32::MAX))
                .min(longest);
            Some(now.saturating_add(i64::try_from(pause.as_secs()).unwrap_or(i64::MAX)))
        };
        let issue = Issue {
            group,
            path: path.to_owned(),
            id: id_in(&key),
            detail,
            name: None,
            way: None,
            uploads: None,
            since: before.map_or(now, |kept| kept.since),
            retry_at: match retry {
                Retry::Seen | Retry::WhenChanged => None,
                Retry::Soon => pause(FIRST_RETRY, LONGEST_RETRY),
                Retry::Later => pause(FIRST_LATER, LONGEST_LATER),
                Retry::Hourly => pause(FIRST_LATER, FIRST_LATER),
            },
            trashed: None,
            tries: if retry == Retry::Seen { 0 } else { tries },
            version,
            leaving: None,
            is_read: before.is_some_and(|kept| kept.is_read),
        };
        self.over.remove(&key);
        self.met.insert(key, issue);
    }

    /// `key` is a problem no more, though this cycle or the last one told of it.
    pub(crate) fn is_over(&mut self, key: &str) {
        self.met.remove(key);
        if self.kept.remove(key).is_some() {
            self.over.insert(key.to_owned());
        }
    }

    /// The problem `key` of the last cycle is not tried in this one for a reason of its own, and in `pause` seconds at the
    /// earliest: else its time would have come over and over. False when nobody was told of it.
    pub(crate) fn is_put_off(&mut self, key: &str, now: i64, pause: i64) -> bool {
        let Some(kept) = self.kept.get(key).filter(|kept| !kept.group.is_synced()) else {
            return false;
        };
        let issue = Issue {
            retry_at: Some(now.saturating_add(pause)),
            ..kept.clone()
        };
        self.met.insert(key.to_owned(), issue);
        true
    }

    /// Whether `key` waits for its time, or for another version.
    pub(crate) fn is_waiting(&self, key: &str, now: i64) -> bool {
        let kept = self.kept.get(key).filter(|_| !self.all_now);
        kept.is_some_and(|kept| kept.retry_at.is_none_or(|retry_at| !is_due(retry_at, now)))
    }

    /// Says of the problem `key`, which was met just now, what is wrong with the name.
    pub(crate) fn name_is(&mut self, key: &str, reason: NameReason) {
        if let Some(issue) = self.met.get_mut(key)
            && issue.group == Group::RenameThere
        {
            issue.name = Some(reason);
        }
    }

    /// Says of the problem `key`, which was met just now, which way it was to go.
    pub(crate) fn was_going(&mut self, key: &str, way: Way) {
        if let Some(issue) = self.met.get_mut(key)
            && issue.group == Group::Malware
        {
            issue.way = Some(way);
        }
    }

    /// Says of the problem `key`, which was met just now, what is in the way of the permission it needs.
    pub(crate) fn uploads_need(&mut self, key: &str, problem: UploadProblem) {
        if let Some(issue) = self.met.get_mut(key)
            && issue.group == Group::UploadPermission
        {
            issue.uploads = Some(problem);
        }
    }

    /// Says of the problem `key`, which was met just now, that it is about the drive's item `id`.
    pub(crate) fn is_about(&mut self, key: &str, id: &str) {
        if let Some(issue) = self.met.get_mut(key) {
            issue.id = Some(id.to_owned());
        }
    }

    /// Whether the last cycle told of the page `key` that it is only a copy of the page of the document
    /// `id`, and not one that came back.
    pub(crate) fn is_copy(&self, key: &str, id: &str) -> bool {
        self.kept.get(key).is_some_and(|kept| match kept.group {
            Group::LinkCopy => true,
            Group::LinkInTrash => kept.id.as_deref() == Some(id) && kept.retry_at.is_none(),
            _ => false,
        })
    }

    /// Of the problem `key`, which this cycle met: how often it was tried, and when it is tried again.
    pub(crate) fn tried(&self, key: &str) -> Option<(u32, i64)> {
        let met = self.met.get(key)?;
        Some((met.tries, met.retry_at?))
    }

    /// What the last cycle told of the document `id`, which the page `key` opens: that the drive did not
    /// take it out of its trash.
    pub(crate) fn not_restored(&self, key: &str, id: &str) -> Option<String> {
        let kept = self.kept.get(key)?;
        let is_it = kept.group == Group::LinkInTrash && kept.id.as_deref() == Some(id);
        kept.detail.clone().filter(|_| is_it)
    }

    /// The drive's items the user has to answer for: those whose page was deleted here.
    pub(crate) fn deleted_links(&self) -> impl Iterator<Item = &str> {
        let kept = self.kept.values();
        kept.filter(|issue| issue.group == Group::LinkDeleted)
            .filter_map(|issue| issue.id.as_deref())
    }

    /// Whether what `key` is about failed before and is not to be tried yet, in this `version`. It
    /// is an issue still.
    pub(crate) fn defers(&mut self, key: &str, version: &str, now: i64) -> bool {
        let Some(kept) = self.kept.get(key) else {
            return false;
        };
        // What stays in a folder that is no longer synced is kept from going up by the plan. When it is to go
        // up nevertheless, the folder was chosen again, and it is a new file as any other.
        let waits = !self.all_now
            && kept.group != Group::OnlyHere
            && kept.version.as_deref() == Some(version)
            && kept.retry_at.is_none_or(|retry_at| !is_due(retry_at, now));
        if waits {
            self.met.insert(key.to_owned(), kept.clone());
        }
        waits
    }

    /// What the drive will not take as it is, whatever is tried, as far as the last cycle knew: the
    /// issues' names, each with the version that is meant. Of a file in a folder that is no longer synced
    /// that is told as [`Group::OnlyHere`] from then on. Nothing while the user asked to try all again.
    pub(crate) fn refused(&self) -> HashMap<&str, &str> {
        if self.all_now {
            return HashMap::new();
        }
        let kept = self.kept.iter().filter(|(_, issue)| match issue.group {
            Group::OnlyHere
            | Group::TooLarge
            | Group::NoPermission
            | Group::UploadPermission
            | Group::Refused => true,
            Group::Malware => issue.way == Some(Way::Up),
            // A name that is taken gets another one, or becomes free.
            Group::RenameHere => issue.retry_at.is_none(),
            _ => false,
        });
        kept.filter_map(|(key, issue)| Some((key.as_str(), issue.version.as_deref()?)))
            .collect()
    }

    /// Whether this cycle told of `key` already.
    pub(crate) fn is_met(&self, key: &str) -> bool {
        self.met.contains_key(key)
    }

    /// Whether this cycle told of `key` as one of `group` already.
    pub(crate) fn is_met_as(&self, key: &str, group: Group) -> bool {
        self.met.get(key).is_some_and(|met| met.group == group)
    }

    /// Whether `key` was told as one of `group` by the last cycle.
    pub(crate) fn is(&self, key: &str, group: Group) -> bool {
        self.kept.get(key).is_some_and(|kept| kept.group == group)
    }

    /// Whether `key` is a problem already, and not only a remark of something that syncs. It goes on
    /// then.
    pub(crate) fn goes_on(&mut self, key: &str) -> bool {
        let Some(kept) = self.kept.get(key).filter(|kept| !kept.group.is_synced()) else {
            return false;
        };
        self.met.insert(key.to_owned(), kept.clone());
        true
    }

    /// The cycle ends before it could meet them all again: they go on.
    pub(crate) fn all_go_on(&mut self) {
        for (key, issue) in &self.kept {
            self.met.entry(key.clone()).or_insert_with(|| issue.clone());
        }
    }

    /// The cycle ends: when it was `whole`, what it did not meet is over.
    pub(crate) fn end(
        &mut self,
        whole: bool,
        journal: &mut Journal,
        root: RootId,
    ) -> Result<(), JournalError> {
        let met = std::mem::take(&mut self.met);
        let not_met = self
            .kept
            .keys()
            .filter(|key| whole && !met.contains_key(*key));
        let gone: Vec<String> = not_met.chain(&self.over).cloned().collect();
        let changed: Vec<(String, (String, Issue))> = met
            .into_iter()
            .filter(|(key, issue)| self.kept.get(key) != Some(issue))
            .map(|(key, issue)| (key.clone(), (key, issue)))
            .collect();
        journal.change_issues(root, &changed, &gone)?;
        self.all_now &= !whole;
        self.over.clear();
        for key in gone {
            self.kept.remove(&key);
        }
        for (key, (_, issue)) in changed {
            self.kept.insert(key, issue);
        }
        Ok(())
    }

    /// The user asks to try everything again now.
    pub(crate) fn retry_now(&mut self) {
        self.all_now = true;
    }

    /// Something changed in the sync folder: a file that was open may be closed.
    pub(crate) fn maybe_closed(&mut self) {
        for issue in self.kept.values_mut() {
            if issue.group == Group::InUse {
                issue.retry_at = Some(0);
            }
        }
    }

    /// When the next one is to be tried again, `now` at the earliest.
    pub(crate) fn next_retry(&self, now: i64) -> Option<i64> {
        let times = self.kept.values().filter_map(|issue| issue.retry_at);
        times.map(|at| if is_due(at, now) { now } else { at }).min()
    }

    #[cfg(test)]
    pub(crate) fn has(&self, id: &str) -> bool {
        let is_one = |key: &str| {
            let kept = self.kept.get(key);
            kept.is_some_and(|kept| !kept.group.is_synced())
        };
        is_one(&format!("i{id}")) || is_one(&format!("i{id}+"))
    }

    /// All of them that the user is to see, by group and path.
    pub(crate) fn list(&self) -> Vec<Issue> {
        let all = self.kept.values().chain(self.notices.values());
        let mut list: Vec<Issue> = all.filter(|issue| !issue.is_read).cloned().collect();
        list.sort_by(|a, b| (a.group, &a.path).cmp(&(b.group, &b.path)));
        list
    }
}

/// Whether what `issue` is about is where it was, or where the user knows it.
fn is_back(root: &SyncRoot, issue: &Issue) -> bool {
    let Some(leaving) = &issue.leaving else {
        return false;
    };
    let identity = Identity::from(leaving.identity);
    let is_at = |path: &Path| {
        let path: Option<RelPath> = convert::rel_path(path);
        let found = path.map(|path| root.look(&path));
        matches!(found, Some(Ok(Some(item))) if Item::identity(&item) == identity)
    };
    // Or stopped on its way.
    let is_beside = || {
        let path: Option<RelPath> = convert::rel_path(&issue.path);
        path.is_some_and(|path| root.is_on_its_way(&path, identity).unwrap_or(false))
    };
    is_at(&leaving.from) || is_at(&issue.path) || is_beside()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn journal(dir: &tempfile::TempDir) -> Journal {
        Journal::open(&dir.path().join("journal.db")).unwrap()
    }

    fn sync_root(dir: &Path) -> SyncRoot {
        let home = dir.join("home");
        crate::by_system::private_folder(&home).unwrap();
        let none = std::ffi::OsStr::new("");
        let mut places = asya_drive_local::Places::new(&home, |_| None, none);
        places.temporary = vec![dir.join("temporary")];
        places.refuse_memory = false;
        let checked = asya_drive_local::check(&home.join("Drive"), &places, &[]).unwrap();
        asya_drive_local::bind(&checked.token, &checked.found, &places, &[]).unwrap()
    }

    fn meet(issues: &mut Issues, group: Group, version: &str, retry: Retry, now: i64) {
        issues.meet(
            "ix".to_owned(),
            group,
            Path::new("d/x"),
            None,
            Some(version.to_owned()),
            retry,
            now,
        );
    }

    #[test]
    fn an_issue_keeps_its_beginning_over_restarts_and_waits_longer_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let root = RootId::from_bytes([7; 16]);
        let mut file = journal(&dir);
        let mut issues = Issues::default();
        meet(&mut issues, Group::TryLater, "v1", Retry::Later, 1_000);
        issues.end(true, &mut file, root).unwrap();
        assert!(issues.defers("ix", "v1", 1_000 + 3_599));
        assert!(!issues.defers("ix", "v2", 1_001), "another version");

        drop(file);
        let mut file = journal(&dir);
        let mut issues = Issues::load(&file, root).unwrap();
        assert!(
            !issues.defers("ix", "v1", 1_000 + 3_600),
            "its time has come"
        );
        issues.begin();
        meet(&mut issues, Group::TryLater, "v1", Retry::Later, 5_000);
        issues.end(true, &mut file, root).unwrap();
        let listed = issues.list();
        assert_eq!(
            (listed[0].since, listed[0].retry_at),
            (1_000, Some(5_000 + 7_200))
        );
        for _ in 0..40 {
            meet(&mut issues, Group::TryLater, "v1", Retry::Later, 5_000);
            issues.end(true, &mut file, root).unwrap();
        }
        assert_eq!(issues.next_retry(5_000), Some(5_000 + 24 * 3_600));
        assert_eq!(issues.next_retry(1_000_000), Some(1_000_000), "at once");
    }

    /// What the user has read is said in seconds. Two notices of one second are told apart all the
    /// same, so none goes that was not shown.
    #[test]
    fn a_notice_of_the_second_in_which_others_were_read_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let root = RootId::from_bytes([7; 16]);
        let mut file = journal(&dir);
        let mut issues = Issues::default();
        let identity = Identity {
            fs_id: 1,
            inode: 2,
            birth: None,
        };
        let mut told = |issues: &mut Issues, now| {
            let path = Path::new("a");
            let key = issues
                .leaves((&mut file, root), path, path, identity, now)
                .unwrap();
            issues.notices[&key].since
        };
        let first = told(&mut issues, 100);
        let second = told(&mut issues, 100);
        // The clock was put back.
        let third = told(&mut issues, 50);
        assert!(first < second && second < third);
        issues.notices.retain(|_, notice| notice.since > second);
        assert_eq!(issues.list().len(), 1);
        issues.read = 500;
        assert!(told(&mut issues, 400) > 500);
    }

    /// Whoever says that all is read, for ever, has still read only what there is.
    #[test]
    fn nobody_has_read_what_is_told_later() {
        let dir = tempfile::tempdir().unwrap();
        let bound = sync_root(dir.path());
        let root = bound.record().id;
        let mut file = journal(&dir);
        let mut issues = Issues::default();
        let happened = |issues: &mut Issues, file: &mut Journal, id: &str, now| {
            let path = Path::new("a");
            issues
                .happened((file, root), Group::Overtaken, id, path, now)
                .unwrap();
        };
        let all = Read::from([(Group::Overtaken, i64::MAX)]);
        // Also when there is nothing yet.
        issues.review(&mut file, &bound, &all).unwrap();
        happened(&mut issues, &mut file, "a", 100);
        assert_eq!(issues.list()[0].since, 100);
        issues.review(&mut file, &bound, &all).unwrap();
        assert_eq!(issues.list(), [] as [crate::issues::Issue; 0]);
        // In the same second, and with a clock that was put back.
        for (id, now) in [("b", 100), ("c", 50)] {
            happened(&mut issues, &mut file, id, now);
        }
        let first = issues.list()[0].since;
        assert!(first > 100 && first < 1_000);
        let one = Read::from([(Group::Overtaken, first)]);
        issues.review(&mut file, &bound, &one).unwrap();
        assert_eq!(issues.list().len(), 1);
    }

    /// What the drive refused for good, and what only waits.
    #[test]
    fn what_the_drive_will_not_take_is_known_by_its_version() {
        let dir = tempfile::tempdir().unwrap();
        let root = RootId::from_bytes([7; 16]);
        let mut file = journal(&dir);
        for (group, retry, way, is_refused) in [
            (Group::OnlyHere, Retry::Seen, None, true),
            (Group::TooLarge, Retry::WhenChanged, None, true),
            (Group::NoPermission, Retry::Later, None, true),
            (Group::UploadPermission, Retry::Hourly, None, true),
            (Group::Refused, Retry::Later, None, true),
            (Group::RenameHere, Retry::WhenChanged, None, true),
            (Group::Malware, Retry::WhenChanged, Some(Way::Up), true),
            (Group::Malware, Retry::WhenChanged, Some(Way::Down), false),
            (Group::RenameHere, Retry::Soon, None, false),
            (Group::Quota, Retry::Soon, None, false),
            (Group::Locked, Retry::Soon, None, false),
            (Group::TryLater, Retry::Soon, None, false),
            (Group::InUse, Retry::Soon, None, false),
        ] {
            let mut issues = Issues::default();
            meet(&mut issues, group, "v1", retry, 1_000);
            if let Some(way) = way {
                issues.was_going("ix", way);
            }
            issues.end(true, &mut file, root).unwrap();
            let expected: HashMap<&str, &str> =
                is_refused.then_some(("ix", "v1")).into_iter().collect();
            assert_eq!(issues.refused(), expected, "{group:?} {way:?}");
            // After a restart too.
            let mut issues = Issues::load(&file, root).unwrap();
            assert_eq!(issues.refused(), expected, "{group:?} {way:?}");
            assert_eq!(issues.list()[0].way, way);
            issues.retry_now();
            assert!(issues.refused().is_empty(), "all is tried again");
        }
    }

    #[test]
    fn what_is_over_is_so_though_its_cycle_ends_early() {
        let dir = tempfile::tempdir().unwrap();
        let root = RootId::from_bytes([7; 16]);
        let mut file = journal(&dir);
        let mut issues = Issues::default();
        meet(&mut issues, Group::NoPermission, "v1", Retry::Later, 1_000);
        issues.end(true, &mut file, root).unwrap();
        issues.begin();
        issues.is_over("ix");
        issues.end(false, &mut file, root).unwrap();
        assert_eq!(issues.list(), [] as [Issue; 0]);
        assert_eq!(Issues::load(&file, root).unwrap().list(), [] as [Issue; 0]);
        // Met again after that, it is one again.
        meet(&mut issues, Group::NoPermission, "v1", Retry::Later, 2_000);
        issues.end(true, &mut file, root).unwrap();
        issues.begin();
        issues.is_over("ix");
        meet(&mut issues, Group::NoPermission, "v1", Retry::Later, 3_000);
        issues.end(false, &mut file, root).unwrap();
        assert_eq!(Issues::load(&file, root).unwrap().list().len(), 1);
    }

    #[test]
    fn what_is_put_off_stays_told_and_waits_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = RootId::from_bytes([7; 16]);
        let mut file = journal(&dir);
        let mut issues = Issues::default();
        assert!(!issues.is_put_off("ix", 1_000, 60), "nobody was told of it");
        meet(&mut issues, Group::TryLater, "v1", Retry::Later, 1_000);
        issues.end(true, &mut file, root).unwrap();
        let due = 1_000 + 3_600;
        assert!(issues.is_waiting("ix", due - 1));
        assert!(!issues.is_waiting("ix", due));
        issues.begin();
        assert!(issues.is_put_off("ix", due, 60));
        issues.end(true, &mut file, root).unwrap();
        assert!(issues.is_waiting("ix", due + 59));
        assert!(!issues.is_waiting("ix", due + 60));
        assert_eq!(issues.list().len(), 1);
    }

    /// It is there after a restart too, and while it waits for its next try.
    #[test]
    fn what_is_in_the_way_of_a_permission_stays_with_the_issue() {
        let dir = tempfile::tempdir().unwrap();
        let root = RootId::from_bytes([7; 16]);
        let mut file = journal(&dir);
        for problem in [
            UploadProblem::NotAgreed,
            UploadProblem::AdminApproval,
            UploadProblem::NotRegistered,
            UploadProblem::Blocked,
            UploadProblem::NotKnown,
        ] {
            let mut issues = Issues::default();
            meet(
                &mut issues,
                Group::UploadPermission,
                "v1",
                Retry::Hourly,
                1_000,
            );
            issues.uploads_need("ix", problem);
            issues.end(true, &mut file, root).unwrap();
            let mut issues = Issues::load(&file, root).unwrap();
            assert_eq!(issues.list()[0].uploads, Some(problem));
            issues.begin();
            assert!(issues.defers("ix", "v1", 1_001));
            issues.end(true, &mut file, root).unwrap();
            assert_eq!(issues.list()[0].uploads, Some(problem));
        }
        // Of anything else it says nothing.
        let mut issues = Issues::default();
        meet(&mut issues, Group::NoPermission, "v1", Retry::Later, 1);
        issues.uploads_need("ix", UploadProblem::Blocked);
        assert_eq!(issues.met["ix"].uploads, None);
        // One that was written down before anybody knew more.
        let known = serde_json::to_value(&issues.met["ix"]).unwrap();
        let mut known = known.as_object().unwrap().clone();
        assert!(known.remove("uploads").is_some());
        let old: Issue = serde_json::from_value(known.into()).unwrap();
        assert_eq!(old.uploads, None);
    }

    #[test]
    fn a_way_is_told_only_of_malware() {
        let mut issues = Issues::default();
        meet(&mut issues, Group::Refused, "v1", Retry::Later, 1);
        issues.was_going("ix", Way::Up);
        issues.was_going("inobody", Way::Up);
        assert_eq!(issues.met["ix"].way, None);
    }

    #[test]
    fn what_only_an_upload_needs_is_told_only_when_there_are_uploads() {
        for (reason, group) in [
            (Reason::LocalName, Group::RenameHere),
            (Reason::OnlyCase, Group::RenameHere),
            (Reason::TakenThere, Group::RenameHere),
            (Reason::LikeExcluded, Group::LikeUnsynced),
            (Reason::Link, Group::Links),
            (Reason::Special, Group::Special),
            (Reason::LinkCopy, Group::LinkCopy),
        ] {
            assert_eq!(Group::of(reason, false), None);
            assert_eq!(Group::of(reason, true), Some(group));
        }
        // What stays in a folder that left is told either way, each with its own reason.
        let stays = [false, true].map(|both_ways| Group::of(Reason::InExcluded, both_ways));
        assert_eq!(stays, [Some(Group::StaysHere), Some(Group::OnlyHere)]);
        let both = [false, true].map(|both_ways| Group::of(Reason::NoHash, both_ways));
        assert_eq!(both, [Some(Group::NotCompared); 2]);
        let both = [false, true].map(|both_ways| Group::of(Reason::Unreadable, both_ways));
        assert_eq!(both, [Some(Group::Unreadable); 2]);
        for (reason, group) in [
            (Reason::OnlineUnknown, Group::OnlineUnknown),
            (Reason::OnlineGone, Group::OnlineGone),
        ] {
            let both = [false, true].map(|both_ways| Group::of(reason, both_ways));
            assert_eq!(both, [Some(group); 2]);
            assert!(!group.is_synced() && !group.is_notice());
        }
    }

    #[test]
    fn what_happened_is_told_once_for_each_item_until_its_group_is_read() {
        let dir = tempfile::tempdir().unwrap();
        let root = RootId::from_bytes([7; 16]);
        let mut file = journal(&dir);
        let mut issues = Issues::default();
        for (group, id) in [
            (Group::Overtaken, "a"),
            (Group::Overtaken, "a"),
            (Group::TookAlong, "a"),
            (Group::MaybeOvertaken, "b"),
        ] {
            let path = Path::new("a.txt");
            issues
                .happened((&mut file, root), group, id, path, 100)
                .unwrap();
        }
        let listed = Issues::load(&file, root).unwrap().list();
        let told: Vec<_> = listed
            .iter()
            .map(|issue| (issue.group, issue.id.as_deref().unwrap()))
            .collect();
        assert_eq!(
            told,
            [
                (Group::Overtaken, "a"),
                (Group::TookAlong, "a"),
                (Group::MaybeOvertaken, "b"),
            ]
        );
        assert!(listed.iter().all(|issue| issue.group.is_notice()));
        // No cycle ends them.
        issues.end(true, &mut file, root).unwrap();
        assert_eq!(issues.list().len(), 3);
    }

    #[test]
    fn a_remark_on_what_syncs_is_no_problem_that_goes_on() {
        let mut issues = Issues::default();
        let dir = tempfile::tempdir().unwrap();
        let mut file = journal(&dir);
        for (id, group) in [("a", Group::Documents), ("b", Group::StillHere)] {
            let key = key(Some(id), Path::new(id));
            let path = Path::new(id);
            issues.meet(key, group, path, None, None, Retry::Seen, 1);
        }
        let root = RootId::from_bytes([7; 16]);
        issues.end(true, &mut file, root).unwrap();
        assert!(!issues.goes_on("ia") && issues.goes_on("ib"));
        assert!(!issues.has("a") && issues.has("b"));
        assert_eq!(issues.list().len(), 2);
    }

    #[test]
    fn what_is_wrong_with_a_name_is_said() {
        let long = "x".repeat(asya_drive_local::NAME_MAX + 1);
        for (name, reason) in [
            ("", Some(NameReason::Empty)),
            (".", Some(NameReason::Dots)),
            ("..", Some(NameReason::Dots)),
            ("a/b", Some(NameReason::Slash)),
            ("a\0b", Some(NameReason::Nul)),
            (&long, Some(NameReason::TooLong)),
            (".asya-drive-root", Some(NameReason::Refused)),
            ("a?b", cfg!(windows).then_some(NameReason::Refused)),
            ("a:b", cfg!(windows).then_some(NameReason::Refused)),
            ("...", cfg!(windows).then_some(NameReason::Refused)),
            ("Plan", None),
        ] {
            assert_eq!(NameReason::of(name), reason, "{name:?}");
        }
    }

    #[test]
    fn a_clock_that_was_ahead_does_not_freeze_what_is_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = journal(&dir);
        let root = RootId::from_bytes([7; 16]);
        let year = 365 * 24 * 3_600;
        let mut issues = Issues::default();
        meet(
            &mut issues,
            Group::TryLater,
            "v",
            Retry::Later,
            1_000 + year,
        );
        issues.end(true, &mut file, root).unwrap();
        assert!(issues.defers("ix", "v", 1_000 + year));
        // The clock was set right, also before a restart.
        let mut issues = Issues::load(&file, root).unwrap();
        assert!(!issues.defers("ix", "v", 1_000));
        assert_eq!(issues.next_retry(1_000), Some(1_000));
        // The longest pause there is counts.
        for _ in 0..40 {
            meet(&mut issues, Group::TryLater, "v", Retry::Later, 1_000);
            issues.end(true, &mut file, root).unwrap();
        }
        assert!(issues.defers("ix", "v", 1_000));
        assert!(!issues.defers("ix", "v", 1_000 + 24 * 3_600));
    }

    #[test]
    fn only_a_whole_cycle_ends_an_issue_and_the_first_group_wins() {
        let dir = tempfile::tempdir().unwrap();
        let root = RootId::from_bytes([7; 16]);
        let mut file = journal(&dir);
        let mut issues = Issues::default();
        meet(&mut issues, Group::InUse, "v", Retry::Soon, 1);
        meet(&mut issues, Group::Unreadable, "v", Retry::Soon, 1);
        meet(&mut issues, Group::AsServed, "v", Retry::Seen, 1);
        issues.end(true, &mut file, root).unwrap();
        assert_eq!(issues.list()[0].group, Group::Unreadable);
        issues.end(false, &mut file, root).unwrap();
        assert_eq!(issues.list().len(), 1);
        issues.end(true, &mut file, root).unwrap();
        assert_eq!(issues.list(), Vec::new());
        assert_eq!(Issues::load(&file, root).unwrap().list(), Vec::new());
    }

    /// Such a file does not sync, and that its drive sends another content than it lists says nothing of it.
    #[test]
    fn a_file_nobody_knows_is_told_before_what_is_only_worth_knowing() {
        for lesser in [Group::AsServed, Group::LivePhoto] {
            for online in [Group::OnlineUnknown, Group::OnlineGone] {
                let mut issues = Issues::default();
                meet(&mut issues, lesser, "v", Retry::Seen, 1);
                meet(&mut issues, online, "v", Retry::Soon, 1);
                meet(&mut issues, lesser, "v", Retry::Seen, 1);
                assert_eq!(issues.met["ix"].group, online);
            }
        }
    }

    #[test]
    fn until_changed_waits_for_ever_and_a_request_ends_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut file = journal(&dir);
        let mut issues = Issues::default();
        meet(&mut issues, Group::NotAsListed, "v", Retry::WhenChanged, 1);
        issues
            .end(true, &mut file, RootId::from_bytes([1; 16]))
            .unwrap();
        assert!(issues.defers("ix", "v", i64::MAX));
        issues.retry_now();
        assert!(!issues.defers("ix", "v", 2));
    }
}
