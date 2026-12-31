//! What the user is told of the online-only files that programs open (DESIGN §20.7): which could not be opened and why,
//! and that a long download is under way.
//!
//! A program that gets an error shows only the system's own words, which look like a broken disk. So the reason is
//! kept here for the window's banner, `FilesNotOpened` and a notification, until its cause is over, at the latest for an
//! hour. A success is told nowhere, and neither is a download that somebody stopped. Programs that only look (previews,
//! search, backups) are refused before anything is fetched, and never come here.
//!
//! One program can open ten thousand files in a row: a file is kept once, of all of them only the last thousand, and a
//! notification says something new at most once a minute.
//!
//! All of it is in memory only. After a restart nobody waits for the file any more.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use asya_drive_engine::{NotOpened, Opened, StillKept};
use asya_drive_ipc::{
    DaemonError,
    types::{FilesNotOpened, NotOpenedReason as Reason},
};
use tracing::debug;

use super::{
    AccountSync, disk,
    files::{Told, news},
    shelf,
};
use crate::{
    Running,
    on_demand::Fetch,
    shared::{Entry, Live, Shared},
};

/// How long a file that could not be opened is told of.
const KEPT_FOR: Duration = Duration::from_secs(60 * 60);

/// The most files that are kept of an account.
const MOST: usize = 1000;

/// How long a file that was just changed on the drive waits before it is told of: mostly the system opens it once more by
/// itself, and then finds the new version.
const CHANGED_AFTER: Duration = Duration::from_secs(3);

/// How long an account that says something else than the drive said may take to find out by itself.
const SETTLES: Duration = Duration::from_secs(10);

/// How often a notification may say something new.
const TELL_GAP: Duration = Duration::from_secs(60);

/// How long a program waits before its download is told of.
const LONG_AFTER: Duration = Duration::from_secs(10);

/// A file that could not be opened.
#[derive(Debug, Clone)]
struct Missed {
    name: String,
    reason: Reason,
    size: Option<u64>,
    free: Option<u64>,
    /// Seconds since 1970.
    retry_at: Option<i64>,
    /// Later ones have higher numbers.
    number: u64,
    /// When, or from when on it is told of.
    from: Instant,
}

/// What the notification says, and since which file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Telling {
    pub(crate) files: FilesNotOpened,
    /// Another number is another file: it may be heard again.
    pub(crate) number: u64,
    /// For `throttled`: in how many seconds to try again, from when this began to be said.
    pub(crate) retry_in: Option<i64>,
}

/// A download that a program waits for, for long enough to say so. What it says stays: it is a notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LongDownload {
    /// The number of the download, for `StopFetch`.
    pub(crate) number: u64,
    pub(crate) name: String,
    pub(crate) program: String,
    pub(crate) left: u64,
}

/// What of an account decides whether a reason still holds.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Around {
    signed_out: bool,
    store_blocked: bool,
}

/// What of an account's online-only files the user is to know.
#[derive(Debug, Default)]
pub(crate) struct Opening {
    missed: HashMap<PathBuf, Missed>,
    /// The highest number there was.
    number: u64,
    telling: Option<Telling>,
    /// When the notification last said something new.
    told_at: Option<Instant>,
    long: Option<LongDownload>,
    /// When the last long download was told of.
    long_at: Option<Instant>,
}

/// The reasons that are over as soon as the drive gives anything.
fn is_of_the_way(reason: Reason) -> bool {
    matches!(
        reason,
        Reason::Offline
            | Reason::SignedOut
            | Reason::PasswordStore
            | Reason::Throttled
            | Reason::Failed
    )
}

fn name_of(path: &Path) -> Option<String> {
    Some(path.file_name()?.to_string_lossy().into_owned())
}

impl Opening {
    /// `path` could not be opened.
    fn missed(&mut self, path: PathBuf, missed: Missed) {
        self.number += 1;
        let number = self.number;
        self.missed.insert(path, Missed { number, ..missed });
        if self.missed.len() > MOST {
            let oldest = self.missed.iter().min_by_key(|(_, missed)| missed.number);
            if let Some(path) = oldest.map(|(path, _)| path.clone()) {
                self.missed.remove(&path);
            }
        }
    }

    /// `path` could be opened. When something came for it, `from_the_drive`, that can be reached. Whether something is no
    /// longer told of.
    fn came(&mut self, path: &Path, from_the_drive: bool) -> bool {
        let before = self.missed.len();
        self.missed.remove(path);
        if from_the_drive {
            self.is_reached();
        }
        before != self.missed.len()
    }

    /// The drive answers again. Whether something is no longer told of.
    pub(crate) fn is_reached(&mut self) -> bool {
        let before = self.missed.len();
        self.missed
            .retain(|_, missed| !is_of_the_way(missed.reason));
        before != self.missed.len()
    }

    /// The user freed space. Whether something is no longer told of.
    pub(crate) fn has_room(&mut self) -> bool {
        let before = self.missed.len();
        self.missed
            .retain(|_, missed| missed.reason != Reason::NoSpace);
        before != self.missed.len()
    }

    /// The user has read of them, or the files are of another folder now.
    pub(crate) fn clear(&mut self) -> bool {
        let had_some = !self.missed.is_empty();
        self.missed.clear();
        self.telling = None;
        had_some
    }

    /// Forgets those whose cause is over at `now`, `unix` in seconds since 1970. Whether there were any.
    fn settle(&mut self, around: Around, now: Instant, unix: i64) -> bool {
        let before = self.missed.len();
        self.missed.retain(|_, missed| {
            let age = now.saturating_duration_since(missed.from);
            let is_over = match missed.reason {
                Reason::SignedOut => !around.signed_out && age >= SETTLES,
                Reason::PasswordStore => !around.store_blocked && age >= SETTLES,
                Reason::Throttled => missed.retry_at.is_some_and(|at| at <= unix),
                _ => false,
            };
            !is_over && age < KEPT_FOR
        });
        before != self.missed.len()
    }

    /// What `FilesNotOpened` answers at `now`, and the number of its last file.
    fn latest(&self, now: Instant) -> Option<(FilesNotOpened, u64)> {
        let visible = || self.missed.values().filter(|missed| missed.from <= now);
        let last = visible().max_by_key(|missed| missed.number)?;
        let files = FilesNotOpened {
            count: u64::try_from(visible().count()).unwrap_or(u64::MAX),
            name: Some(last.name.clone()),
            reason: Some(last.reason),
            size_bytes: last.size,
            free_bytes: last.free,
            retry_at: last.retry_at,
        };
        Some((files, last.number))
    }

    /// When what is told can change by itself, after `now`.
    fn next(&self, now: Instant, unix: i64) -> Option<Instant> {
        let of = |missed: &Missed| {
            let retry = missed.retry_at.filter(|at| *at > unix);
            let retry = retry.and_then(|at| u64::try_from(at - unix).ok());
            [
                Some(missed.from),
                Some(missed.from + SETTLES),
                Some(missed.from + KEPT_FOR),
                retry.map(|seconds| now + Duration::from_secs(seconds).min(KEPT_FOR)),
            ]
        };
        let all = self.missed.values().flat_map(of).flatten();
        all.filter(|at| *at > now).min()
    }

    /// What the notification says at `now`, and when it may say something else.
    fn telling(&mut self, now: Instant, unix: i64) -> (Option<Telling>, Option<Instant>) {
        let Some((files, number)) = self.latest(now) else {
            self.telling = None;
            return (None, None);
        };
        let is_said = |telling: &Telling| {
            let said = &telling.files;
            (said.count, &said.name, said.reason) == (files.count, &files.name, files.reason)
        };
        if self.telling.as_ref().is_some_and(is_said) {
            return (self.telling.clone(), None);
        }
        let due = self.told_at.map_or(now, |at| at + TELL_GAP);
        if due > now {
            return (self.telling.clone(), Some(due));
        }
        // Fewer files than before are no news: the words change, and nobody hears it again.
        let number = (self.telling.as_ref()).map_or(number, |before| before.number.max(number));
        self.told_at = Some(now);
        self.telling = Some(Telling {
            retry_in: files.retry_at.map(|at| at.saturating_sub(unix)),
            files,
            number,
        });
        (self.telling.clone(), None)
    }

    /// The download that is told of at `now`, of those that are under way, and when there may be one. Each is told of once,
    /// and a new one at most once a minute.
    fn long(
        &mut self,
        fetches: &[(u64, Fetch)],
        now: Instant,
    ) -> (Option<LongDownload>, Option<Instant>) {
        let is_under_way =
            |long: &LongDownload| fetches.iter().any(|(number, _)| *number == long.number);
        if self.long.as_ref().is_some_and(is_under_way) {
            return (self.long.clone(), None);
        }
        self.long = None;
        // What the engine asks for has no program.
        let of_programs = fetches.iter().filter_map(|(number, fetch)| {
            let name = fetch.path.as_deref().and_then(name_of)?;
            Some((fetch.since, *number, name, fetch.program.clone()?, fetch))
        });
        let oldest = of_programs.min_by_key(|(since, number, ..)| (*since, *number));
        let Some((since, number, name, program, fetch)) = oldest else {
            return (None, None);
        };
        let due = (self.long_at).map_or(since + LONG_AFTER, |at| {
            (at + TELL_GAP).max(since + LONG_AFTER)
        });
        if due > now {
            return (None, Some(due));
        }
        self.long_at = Some(now);
        self.long = Some(LongDownload {
            number,
            name,
            program,
            left: fetch.size.saturating_sub(fetch.written),
        });
        (self.long.clone(), None)
    }
}

/// What the notifications say of an account's files, and what comes of having looked.
#[derive(Debug, Default)]
pub(crate) struct ToTell {
    pub(crate) not_opened: Option<Telling>,
    pub(crate) long: Option<LongDownload>,
    /// When to look again at the latest.
    pub(crate) next: Option<Instant>,
    /// Something is no longer told of, which the window does not know yet.
    pub(crate) has_settled: bool,
}

impl Entry<'_> {
    pub(crate) fn around(&self) -> Around {
        let facts = self.facts();
        Around {
            signed_out: facts.signed_out.is_some(),
            store_blocked: facts.block.is_some(),
        }
    }
}

impl Live {
    /// What `FilesNotOpened` answers.
    fn files_not_opened(&mut self, around: Around) -> FilesNotOpened {
        let now = Instant::now();
        let opening = &mut self.synced.opening;
        opening.settle(around, now, crate::unix_now());
        opening
            .latest(now)
            .map_or_else(FilesNotOpened::default, |(files, _)| files)
    }

    /// What the notifications say of the files that programs opened.
    pub(crate) fn opening_to_tell(&mut self, around: Around) -> ToTell {
        let (now, unix) = (Instant::now(), crate::unix_now());
        let folder = self.record.folder.as_ref();
        // Windows and macOS show the progress of such a download by themselves.
        let fetches = folder
            .filter(|_| cfg!(target_os = "linux"))
            .map_or_else(Vec::new, |folder| self.sync.shelf.fetches(folder));
        let opening = &mut self.synced.opening;
        let has_settled = opening.settle(around, now, unix);
        let (not_opened, due) = opening.telling(now, unix);
        let (long, soon) = opening.long(&fetches, now);
        ToTell {
            not_opened,
            long,
            next: [due, soon, opening.next(now, unix)]
                .into_iter()
                .flatten()
                .min(),
            has_settled,
        }
    }
}

impl Entry<'_> {
    /// Why a file could not be opened, in the user's terms; `None` when that is not worth a word.
    fn reason(&self, why: NotOpened, online: Option<bool>) -> Option<Reason> {
        let around = self.around();
        let no_session = || {
            if around.store_blocked {
                Reason::PasswordStore
            } else {
                Reason::SignedOut
            }
        };
        Some(match why {
            NotOpened::Stopped => return None,
            NotOpened::Offline => Reason::Offline,
            NotOpened::Throttled(_) => Reason::Throttled,
            NotOpened::SignedOut => no_session(),
            NotOpened::NotServed if around.store_blocked || around.signed_out => no_session(),
            NotOpened::NotServed if online == Some(false) => Reason::Offline,
            NotOpened::NoRoom => Reason::NoSpace,
            NotOpened::Gone => Reason::Gone,
            NotOpened::Changed => Reason::Changed,
            NotOpened::NoPermission => Reason::NoPermission,
            NotOpened::Malware => Reason::Malware,
            NotOpened::Incomplete => Reason::Incomplete,
            NotOpened::Disk => Reason::Disk,
            _ => Reason::Failed,
        })
    }
}

/// Hears of every online-only file of account `id` that a program opened, from now on. Called on the runtime, before the
/// folder is shown.
pub(super) fn listen(shared: &Arc<Shared>, id: &str, sync: &Arc<AccountSync>) {
    let runtime = tokio::runtime::Handle::current();
    // What brings the files belongs to the account: it must not keep the account.
    let (of, handles, id) = (Arc::downgrade(shared), Arc::downgrade(sync), id.to_owned());
    let (of_room, account, entered) = (Weak::clone(&of), id.clone(), runtime.clone());
    sync.shelf.tell_no_room(move |room| {
        if let Some(shared) = of_room.upgrade() {
            let _entered = entered.enter();
            let what = Told::NoRoom {
                needed: Some(room.needed),
                free: room.free,
            };
            news(&shared, &account, what);
        }
    });
    let (of_kept, account, entered) = (Weak::clone(&of), id.clone(), runtime.clone());
    sync.shelf.tell_still_kept(move |kept| {
        if let Some(shared) = of_kept.upgrade() {
            let _entered = entered.enter();
            news(&shared, &account, Told::Failed(still_kept(&kept)));
        }
    });
    sync.shelf.tell_opened(move |file, came| {
        let (Some(shared), Some(sync)) = (of.upgrade(), handles.upgrade()) else {
            return;
        };
        // It is called on a thread of the mount's or of the system's.
        let _entered = runtime.enter();
        ended(&shared, &id, &sync, file, came);
    });
}

/// Why something stays always kept though the user said otherwise in the system's own file manager, as our window says it
/// (DESIGN §20.5).
fn still_kept(kept: &StillKept) -> String {
    let name = |path: &Path| name_of(path).unwrap_or_else(|| "This folder".to_owned());
    match &kept.by {
        None => format!(
            "{} is always kept on this computer. Stop always keeping it first.",
            name(&kept.path)
        ),
        Some(by) => {
            let by = name_of(by).unwrap_or_else(|| "the account's folder".to_owned());
            format!(
                "{} is in {by}, which is always kept. Stop always keeping it first.",
                name(&kept.path)
            )
        }
    }
}

/// A program waited for `file`, and that is over. It may wait for the disk.
fn ended(
    shared: &Arc<Shared>,
    id: &str,
    sync: &Arc<AccountSync>,
    file: Opened,
    came: Result<(), NotOpened>,
) {
    let why = match came {
        Ok(()) => {
            // An empty file needs no drive.
            let from_the_drive = file.size.is_none_or(|size| size > 0);
            let came = |live: &mut Live| live.synced.opening.came(&file.path, from_the_drive);
            if shared.update(id, came) == Some(true) {
                shelf::changed(shared, id, sync);
            }
            return;
        }
        Err(why) => why,
    };
    let Some(name) = name_of(&file.path) else {
        return;
    };
    debug!(account = %id, ?why, "a program could not open an online-only file");
    let storage = || {
        let folder = shared.with(|state| state.live(id)?.record.folder.clone())?;
        Some(folder.files().to_owned())
    };
    let free = (why == NotOpened::NoRoom)
        .then(storage)
        .flatten()
        .and_then(|storage| disk::Room::of(&storage))
        .map(|room| room.free);
    let (online, now, unix) = (shared.life.online(), Instant::now(), crate::unix_now());
    let retry_at = match why {
        NotOpened::Throttled(Some(time)) => {
            Some(unix.saturating_add(i64::try_from(time.as_secs()).unwrap_or(i64::MAX)))
        }
        _ => None,
    };
    let waits = (why == NotOpened::Changed).then_some(CHANGED_AFTER);
    let is_told = shared.change(id, |state| {
        let Some(reason) = state.live(id)?.reason(why, online) else {
            return Some(false);
        };
        let live = state.live_mut(id)?;
        let missed = Missed {
            name,
            reason,
            size: file.size.filter(|_| reason == Reason::NoSpace),
            free,
            retry_at,
            number: 0,
            from: now + waits.unwrap_or_default(),
        };
        live.synced.opening.missed(file.path, missed);
        Some(true)
    });
    if is_told != Some(true) {
        return;
    }
    let Some(wait) = waits else {
        return shelf::changed(shared, id, sync);
    };
    let (task, id, sync) = (Arc::clone(shared), id.to_owned(), Arc::clone(sync));
    shared.spawn(async move {
        tokio::select! {
            () = tokio::time::sleep(wait) => shelf::changed(&task, &id, &sync),
            () = task.stop.cancelled() => {}
        }
    });
}

impl Running {
    #[expect(
        clippy::redundant_closure_for_method_calls,
        reason = "the path to a method of an entry is not general enough over its lifetime"
    )]
    pub(crate) fn files_not_opened(&self, account: &str) -> Result<FilesNotOpened, DaemonError> {
        let around = self.visible(account, |live| live.around())?;
        let files = (self.shared).update(account, |live| live.files_not_opened(around));
        files.ok_or_else(crate::unknown_account)
    }

    pub(crate) fn dismiss_files_not_opened(&self, account: &str) -> Result<(), DaemonError> {
        let sync = self.visible(account, |live| Arc::clone(&live.sync))?;
        let had_some = self
            .shared
            .update(account, |live| live.synced.opening.clear());
        if had_some == Some(true) {
            shelf::changed(&self.shared, account, &sync);
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;
    use crate::shared::Account;

    const HERE: Around = Around {
        signed_out: false,
        store_blocked: false,
    };
    const MINUTE: Duration = Duration::from_secs(60);

    fn miss(opening: &mut Opening, path: &str, reason: Reason, from: Instant) {
        let missed = Missed {
            name: name_of(Path::new(path)).unwrap(),
            reason,
            size: None,
            free: None,
            retry_at: None,
            number: 0,
            from,
        };
        opening.missed(path.into(), missed);
    }

    fn count(opening: &Opening, now: Instant) -> u64 {
        opening.latest(now).map_or(0, |(files, _)| files.count)
    }

    #[test]
    fn a_file_counts_once_and_the_last_one_is_named() {
        let (mut opening, now) = (Opening::default(), Instant::now());
        for path in ["Work/a.txt", "Work/b.txt", "Work/a.txt"] {
            miss(&mut opening, path, Reason::Offline, now);
        }
        let (files, _) = opening.latest(now).unwrap();
        assert_eq!((files.count, files.name.as_deref()), (2, Some("a.txt")));
        assert_eq!(files.reason, Some(Reason::Offline));
        assert!(opening.came(Path::new("Work/a.txt"), false));
        assert_eq!(
            opening.latest(now).unwrap().0.name.as_deref(),
            Some("b.txt")
        );
        assert!(!opening.came(Path::new("elsewhere"), false));
        assert!(opening.clear());
        assert_eq!(count(&opening, now), 0);
    }

    #[test]
    fn a_program_that_opens_everything_takes_no_more_room() {
        let (mut opening, now) = (Opening::default(), Instant::now());
        for number in 0..MOST + 100 {
            miss(&mut opening, &format!("{number}"), Reason::Offline, now);
        }
        assert_eq!(opening.missed.len(), MOST);
        assert!(!opening.missed.contains_key(Path::new("99")));
        assert!(opening.missed.contains_key(Path::new("100")));
    }

    #[test]
    fn it_goes_when_its_cause_is_over() {
        let begin = Instant::now();
        let all = |reason| {
            let mut opening = Opening::default();
            miss(&mut opening, "a", reason, begin);
            opening
        };
        // At the latest after an hour.
        let mut failed = all(Reason::Malware);
        assert!(!failed.settle(HERE, begin + KEPT_FOR.checked_sub(MINUTE).unwrap(), 0));
        assert!(failed.settle(HERE, begin + KEPT_FOR, 0));
        // What the drive gives says that it can be reached; that there is malware in another file it does not say.
        for (reason, is_over) in [
            (Reason::Offline, true),
            (Reason::SignedOut, true),
            (Reason::Failed, true),
            (Reason::Malware, false),
            (Reason::NoSpace, false),
        ] {
            assert_eq!(
                all(reason).came(Path::new("b"), true),
                is_over,
                "{reason:?}"
            );
            assert!(!all(reason).came(Path::new("b"), false));
            assert_eq!(all(reason).has_room(), reason == Reason::NoSpace);
        }
        // The account learns of it a moment after the program.
        let out = Around {
            signed_out: true,
            store_blocked: true,
        };
        for reason in [Reason::SignedOut, Reason::PasswordStore] {
            assert!(!all(reason).settle(HERE, begin, 0));
            assert!(all(reason).settle(HERE, begin + SETTLES, 0));
            assert!(!all(reason).settle(out, begin + SETTLES, 0));
        }
        let mut throttled = all(Reason::Throttled);
        throttled.missed.get_mut(Path::new("a")).unwrap().retry_at = Some(50);
        assert!(!throttled.settle(HERE, begin, 49));
        assert_eq!(
            throttled.next(begin, 45),
            Some(begin + Duration::from_secs(5))
        );
        assert!(throttled.settle(HERE, begin, 50));
    }

    #[test]
    fn what_stays_kept_is_told_with_what_keeps_it() {
        let told = |path: &str, by: Option<&str>| {
            still_kept(&StillKept {
                path: path.into(),
                by: by.map(PathBuf::from),
            })
        };
        assert_eq!(
            told("Work/a.txt", Some("Work")),
            "a.txt is in Work, which is always kept. Stop always keeping it first."
        );
        assert_eq!(
            told("a.txt", None),
            "a.txt is always kept on this computer. Stop always keeping it first."
        );
        let of_all = told("a.txt", Some(""));
        assert!(of_all.contains("the account's folder"), "{of_all}");
    }

    #[test]
    fn a_change_on_the_drive_is_told_only_when_the_next_try_fails_too() {
        let (mut opening, now) = (Opening::default(), Instant::now());
        miss(&mut opening, "a", Reason::Changed, now + CHANGED_AFTER);
        assert_eq!(count(&opening, now), 0);
        assert_eq!(opening.next(now, 0), Some(now + CHANGED_AFTER));
        assert_eq!(count(&opening, now + CHANGED_AFTER), 1);
        assert!(opening.came(Path::new("a"), true));
        assert_eq!(count(&opening, now + CHANGED_AFTER), 0);
    }

    #[test]
    fn a_notification_says_something_new_once_a_minute() {
        let (mut opening, begin) = (Opening::default(), Instant::now());
        assert_eq!(opening.telling(begin, 0), (None, None));
        miss(&mut opening, "a", Reason::Offline, begin);
        let (first, next) = opening.telling(begin, 0);
        let first = first.unwrap();
        assert_eq!((first.files.count, next), (1, None));
        for number in 0..50 {
            miss(&mut opening, &format!("{number}"), Reason::Offline, begin);
        }
        let soon = begin + Duration::from_secs(1);
        let (same, next) = opening.telling(soon, 0);
        assert_eq!(
            (same.as_ref(), next),
            (Some(&first), Some(begin + TELL_GAP))
        );
        let (then, _) = opening.telling(begin + TELL_GAP, 0);
        let then = then.unwrap();
        assert_eq!(then.files.count, 51);
        assert!(then.number > first.number);
        // Fewer: said, and not heard.
        assert!(opening.came(Path::new("49"), false));
        let (fewer, _) = opening.telling(begin + TELL_GAP * 2, 0);
        let fewer = fewer.unwrap();
        assert_eq!((fewer.files.count, fewer.number), (50, then.number));
        // Over: it goes at once, and the next one waits for its minute.
        assert!(opening.is_reached());
        let now = begin + TELL_GAP * 2 + Duration::from_secs(1);
        assert_eq!(opening.telling(now, 0), (None, None));
        miss(&mut opening, "a", Reason::Offline, now);
        assert_eq!(opening.telling(now, 0), (None, Some(begin + TELL_GAP * 3)));
    }

    fn fetch(name: &str, program: Option<&str>, since: Instant) -> Fetch {
        Fetch {
            item: name.to_owned(),
            path: Some(Path::new("Work").join(name)),
            program: program.map(str::to_owned),
            size: 100,
            written: 40,
            since,
        }
    }

    #[test]
    fn a_long_download_is_told_of_once_and_the_next_one_a_minute_later() {
        let (mut opening, begin) = (Opening::default(), Instant::now());
        let mut all = vec![
            (1, fetch("kept.bin", None, begin)),
            (2, fetch("film.mp4", Some("player"), begin)),
            (
                3,
                fetch("other.mp4", Some("player"), begin + LONG_AFTER / 2),
            ),
        ];
        let due = begin + LONG_AFTER;
        assert_eq!(opening.long(&all, begin), (None, Some(due)));
        let (long, _) = opening.long(&all, due);
        let film = LongDownload {
            number: 2,
            name: "film.mp4".to_owned(),
            program: "player".to_owned(),
            left: 60,
        };
        assert_eq!(long.as_ref(), Some(&film));
        // What it says stays while more comes.
        all[1].1.written = 90;
        assert_eq!(opening.long(&all, due + MINUTE * 5).0, Some(film));
        all.remove(1);
        let soon = due + LONG_AFTER;
        assert_eq!(opening.long(&all, soon), (None, Some(due + TELL_GAP)));
        let (next, _) = opening.long(&all, due + TELL_GAP);
        assert_eq!(next.unwrap().number, 3);
        // The engine's own has no program that waits.
        all.pop();
        assert_eq!(opening.long(&all, due + MINUTE * 9), (None, None));
    }

    #[test]
    fn the_account_knows_better_why_nothing_came() {
        let mut live = Account::new(crate::file::tests::record(1));
        let reason = |live: &Account, why, online| live.entry().reason(why, online);
        assert_eq!(reason(&live, NotOpened::Stopped, None), None);
        for (online, wanted) in [(Some(false), Reason::Offline), (None, Reason::Failed)] {
            let why = reason(&live, NotOpened::NotServed, online);
            assert_eq!(why, Some(wanted));
        }
        live.token_missing = true;
        for why in [NotOpened::NotServed, NotOpened::SignedOut] {
            assert_eq!(reason(&live, why, Some(false)), Some(Reason::SignedOut));
        }
        live.block = Some(crate::status::StoreBlock::Locked);
        for why in [NotOpened::NotServed, NotOpened::SignedOut] {
            assert_eq!(reason(&live, why, None), Some(Reason::PasswordStore));
        }
        assert_eq!(reason(&live, NotOpened::Gone, None), Some(Reason::Gone));
    }
}
