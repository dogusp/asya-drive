//! What became of the online-only files that programs opened, for whoever tells the user (DESIGN §20.7): a program that
//! gets an error shows only the system's own words, which look like a broken disk.
//!
//! Whoever shows the folder says each end with [`Supply::opened`]: only it knows which program waited, and where the file
//! is. The [`Supply`] adds what it knows better than the few reasons a system can be told.

use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use crate::{
    drive::{DriveError, FetchError},
    supply::{Supply, Trouble, held},
    system::NoContent,
};

/// An online-only file that a program opened, and waited for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opened {
    /// The item's id on the drive, where the file's mark was read.
    pub item: Option<String>,
    /// Where the file is, from the sync folder on.
    pub path: PathBuf,
    /// The program that opened it first, when that can be told. Not to be trusted: any program can have any name.
    pub program: Option<String>,
    /// How large the file is, where its mark was read.
    pub size: Option<u64>,
}

/// Why a program did not get a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NotOpened {
    /// The drive cannot be reached.
    Offline,
    /// It asks to wait, for this long where it said so.
    Throttled(Option<Duration>),
    /// The account has to sign in again.
    SignedOut,
    /// Nothing brings contents now: neither an engine runs nor a [`Serving`](crate::Serving).
    NotServed,
    /// There is no room on this disk.
    NoRoom,
    /// It is not on the drive any more.
    Gone,
    /// The drive has another version by now.
    Changed,
    /// The account may not download it.
    NoPermission,
    /// The drive takes it for malware.
    Malware,
    /// What came is not the whole file.
    Incomplete,
    /// It could not be written to this disk.
    Disk,
    /// Somebody stopped it. That is no news to anybody.
    Stopped,
    /// Anything else.
    Failed,
}

impl From<NoContent> for NotOpened {
    fn from(why: NoContent) -> Self {
        match why {
            NoContent::Offline => Self::Offline,
            NoContent::NoRoom => Self::NoRoom,
            NoContent::NotAllowed => Self::NoPermission,
            NoContent::Changed => Self::Changed,
            NoContent::NotTheFile => Self::Incomplete,
            NoContent::Disk => Self::Disk,
            NoContent::Stopped => Self::Stopped,
            NoContent::Failed => Self::Failed,
        }
    }
}

impl From<&Trouble> for NotOpened {
    fn from(trouble: &Trouble) -> Self {
        match trouble {
            Trouble::Here(why) => (*why).into(),
            Trouble::Gone => Self::Gone,
            Trouble::OtherSize(_) => Self::Incomplete,
            Trouble::Drive(error) => match error {
                FetchError::Drive(DriveError::Offline) | FetchError::Interrupted => Self::Offline,
                FetchError::Drive(DriveError::Throttled(time)) => Self::Throttled(*time),
                FetchError::TooOften => Self::Throttled(None),
                FetchError::Drive(DriveError::SignInAgain) => Self::SignedOut,
                FetchError::Refused
                | FetchError::NotOffered
                | FetchError::Drive(DriveError::NoAccess(_) | DriveError::LibraryClosed) => {
                    Self::NoPermission
                }
                FetchError::Malware => Self::Malware,
                FetchError::Changed => Self::Changed,
                FetchError::Differs { .. } => Self::Incomplete,
                FetchError::Write => Self::Disk,
                FetchError::Cancelled => Self::Stopped,
                FetchError::Drive(
                    DriveError::Closed(_) | DriveError::LibraryNotFound | DriveError::Failed(_),
                )
                | FetchError::StartAgain => Self::Failed,
            },
        }
    }
}

/// Who is told.
pub(crate) type Tell = Arc<dyn Fn(Opened, Result<(), NotOpened>) + Send + Sync>;

/// What the user wanted always kept in the system's own file manager has no room on the disk, so it is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoRoom {
    /// How many bytes it would take.
    pub needed: u64,
    /// How many are free.
    pub free: Option<u64>,
}

/// Who is told of a [`NoRoom`].
pub(crate) type TellNoRoom = Arc<dyn Fn(NoRoom) + Send + Sync>;

/// The user said in the system's own file manager that something is to be freed, or not to be kept any more, and it stays
/// always kept: the file manager shows that again at once, and nobody but us can say why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StillKept {
    /// What it was said of, from the sync folder on. Of several things the first.
    pub path: PathBuf,
    /// The folder that keeps it, empty for the sync folder; `None` when it is kept itself.
    pub by: Option<PathBuf>,
}

/// Who is told of a [`StillKept`].
pub(crate) type TellStillKept = Arc<dyn Fn(StillKept) + Send + Sync>;

impl Supply {
    /// Has `tell` called for each [`NoRoom`]. It takes the place of an earlier one, and is called on the engine's thread.
    pub fn tell_no_room(&self, tell: impl Fn(NoRoom) + Send + Sync + 'static) {
        *held(&self.no_room) = Some(Arc::new(tell));
    }

    pub(crate) fn has_no_room(&self, what: NoRoom) {
        let tell = held(&self.no_room).clone();
        if let Some(tell) = tell {
            tell(what);
        }
    }

    /// Has `tell` called for each [`StillKept`], once for all the user says of such things within a minute. Otherwise
    /// as [`tell_no_room`](Self::tell_no_room).
    pub fn tell_still_kept(&self, tell: impl Fn(StillKept) + Send + Sync + 'static) {
        *held(&self.still_kept) = Some(Arc::new(tell));
    }

    pub(crate) fn is_still_kept(&self, what: StillKept) {
        let tell = held(&self.still_kept).clone();
        if let Some(tell) = tell {
            tell(what);
        }
    }

    /// With `refuse` nothing is fetched until this is called without: whoever asks gets
    /// [`NoContent::Stopped`]. What is under way goes on; whoever shows the folder ends that.
    pub fn refuse(&self, refuse: bool) {
        self.refuses.store(refuse, Ordering::SeqCst);
    }

    /// Whether nothing is fetched for now.
    #[must_use]
    pub fn refuses(&self) -> bool {
        self.refuses.load(Ordering::SeqCst)
    }

    /// Has `tell` called whenever a program waited for an online-only file and that is over, with why it did not get
    /// it if so. Programs that only look, such as thumbnailers, wait for nothing and are never told of. It takes the
    /// place of an earlier one, and is called on whichever thread the file came or failed on: it may wait for the
    /// disk, but not for the network.
    pub fn tell_opened(
        &self,
        tell: impl Fn(Opened, Result<(), NotOpened>) + Send + Sync + 'static,
    ) {
        *held(&self.tell) = Some(Arc::new(tell));
    }

    /// Whoever shows the folder says that a program waited for `file`, and what it got. Said once for each fetch,
    /// however many programs waited, and never for one that nobody waited for.
    pub fn opened(&self, file: Opened, came: Result<(), NoContent>) {
        let known = file
            .item
            .as_deref()
            .and_then(|item| held(&self.reasons).remove(item));
        let came = came.map_err(|why| match why {
            NoContent::Failed if self.source().is_none() => NotOpened::NotServed,
            why => known.unwrap_or_else(|| why.into()),
        });
        let tell = held(&self.tell).clone();
        if let Some(tell) = tell {
            tell(file, came);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::sync::Mutex;

    use super::*;

    fn file(item: Option<&str>) -> Opened {
        Opened {
            item: item.map(str::to_owned),
            path: "Work/a.txt".into(),
            program: Some("writer".to_owned()),
            size: Some(3),
        }
    }

    #[test]
    fn who_listens_is_told_of_want_of_room() {
        let supply = Supply::new();
        let what = NoRoom {
            needed: 7,
            free: Some(3),
        };
        // Nobody listens.
        supply.has_no_room(what);
        let all: Arc<Mutex<Vec<_>>> = Arc::default();
        let to = Arc::clone(&all);
        supply.tell_no_room(move |what| to.lock().unwrap().push(what));
        supply.has_no_room(what);
        assert_eq!(*all.lock().unwrap(), [what]);
    }

    #[test]
    fn who_listens_is_told_of_each_end() {
        let supply = Supply::new();
        // Nobody listens.
        supply.opened(file(None), Ok(()));
        let all: Arc<Mutex<Vec<_>>> = Arc::default();
        let to = Arc::clone(&all);
        supply.tell_opened(move |file, came| to.lock().unwrap().push((file.item, came)));
        supply.opened(file(Some("a")), Ok(()));
        supply.opened(file(Some("a")), Err(NoContent::NoRoom));
        // No engine runs, which is why the mark was not known.
        supply.opened(file(None), Err(NoContent::Failed));
        let a = || Some("a".to_owned());
        assert_eq!(
            *all.lock().unwrap(),
            [
                (a(), Ok(())),
                (a(), Err(NotOpened::NoRoom)),
                (None, Err(NotOpened::NotServed)),
            ]
        );
    }

    #[test]
    fn what_the_drive_said_is_not_lost() {
        let minute = Some(Duration::from_secs(60));
        let all = [
            (FetchError::Drive(DriveError::Offline), NotOpened::Offline),
            (FetchError::Interrupted, NotOpened::Offline),
            (
                FetchError::Drive(DriveError::Throttled(minute)),
                NotOpened::Throttled(minute),
            ),
            (FetchError::TooOften, NotOpened::Throttled(None)),
            (
                FetchError::Drive(DriveError::SignInAgain),
                NotOpened::SignedOut,
            ),
            (FetchError::NotOffered, NotOpened::NoPermission),
            (FetchError::Malware, NotOpened::Malware),
            (
                FetchError::Differs { try_later: true },
                NotOpened::Incomplete,
            ),
            (FetchError::Cancelled, NotOpened::Stopped),
        ];
        for (error, why) in all {
            let trouble = Trouble::Drive(error);
            assert_eq!(NotOpened::from(&trouble), why, "{trouble:?}");
        }
        assert_eq!(NotOpened::from(&Trouble::Gone), NotOpened::Gone);
    }
}
