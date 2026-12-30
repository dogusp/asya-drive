//! What is done with one file: a look, the making of an online-only one, and what the engine does while it holds one.
//!
//! Files come open, not as paths: whoever opened them walked the way to them without following a link, also where it is longer
//! than 260 letters, and nobody can put another in their place meanwhile. That one handle, for looking alone, is opened once
//! more with what is needed.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    ffi::OsStr,
    fmt,
    fs::{File, OpenOptions},
    io,
    mem::offset_of,
    os::windows::{
        fs::{FileExt as _, OpenOptionsExt as _},
        io::{AsRawHandle as _, FromRawHandle as _},
    },
    ptr,
    sync::Arc,
    thread,
};

use asya_drive_portable::windows as portable;
use windows_sys::Win32::{
    Foundation::{
        ERROR_ALREADY_EXISTS, ERROR_CLOUD_FILE_IN_USE, ERROR_CLOUD_FILE_NOT_UNDER_SYNC_ROOT,
        ERROR_FILE_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_INVALID_FUNCTION, ERROR_LOCK_VIOLATION,
        ERROR_NOT_A_CLOUD_FILE, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION,
        ERROR_USER_MAPPED_FILE, INVALID_HANDLE_VALUE,
    },
    Storage::{
        CloudFilters::{
            CF_CONVERT_FLAG_MARK_IN_SYNC, CF_CONVERT_FLAG_NONE, CF_CREATE_FLAG_STOP_ON_ERROR,
            CF_DEHYDRATE_FLAG_NONE, CF_FS_METADATA, CF_HYDRATE_FLAG_NONE, CF_IN_SYNC_STATE_IN_SYNC,
            CF_PIN_STATE_PINNED, CF_PIN_STATE_UNPINNED, CF_PIN_STATE_UNSPECIFIED,
            CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC, CF_PLACEHOLDER_CREATE_INFO,
            CF_PLACEHOLDER_INFO_STANDARD, CF_PLACEHOLDER_STANDARD_INFO, CF_REVERT_FLAG_NONE,
            CF_SET_IN_SYNC_FLAG_NONE, CF_SET_PIN_FLAG_NONE, CF_SET_PIN_FLAG_RECURSE,
            CF_UPDATE_FLAG_CLEAR_IN_SYNC, CF_UPDATE_FLAG_DEHYDRATE, CF_UPDATE_FLAG_MARK_IN_SYNC,
            CF_UPDATE_FLAG_PASSTHROUGH_FS_METADATA, CF_UPDATE_FLAGS,
        },
        FileSystem::{
            DELETE, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO,
            FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
            FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO_EX,
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_INFO_BY_HANDLE_CLASS,
            FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE,
            FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_STANDARD_INFO, FILE_WRITE_ATTRIBUTES,
            FileBasicInfo, FileDispositionInfoEx, FileStandardInfo, GetFileInformationByHandleEx,
            ReOpenFile, SYNCHRONIZE, SetFileInformationByHandle, WRITE_DAC,
        },
    },
};

use super::{
    Connection,
    api::{api, check},
    code,
    root::{RECALLED, number, path_for_windows},
    size,
};
use crate::{
    FetchFailed, Mark, Marked, Moment, Pin, Seen, Wanted,
    fetches::{Door, Fetches},
    mark::LONGEST,
};

/// To the end of the file (`CF_EOF`).
const TO_THE_END: i64 = -1;

/// Opens what `file` is open on once more. No way is walked, so it is the same file.
fn again(file: &File, access: u32, share: u32, flags: u32) -> io::Result<File> {
    // SAFETY: the handle is open while `file` is borrowed.
    let opened = unsafe { ReOpenFile(file.as_raw_handle(), access, share, flags) };
    if opened == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the call succeeded, so this is a handle of ours that nobody else closes.
    Ok(unsafe { File::from_raw_handle(opened) })
}

/// Opens the open file or folder once more, with other rights. Windows gives no folder a second handle by the first
/// ("access is denied", whatever the rights), so one is opened where it is now, and has to be the same.
fn again_item(item: &File, access: u32, share: u32) -> io::Result<File> {
    if !item.metadata()?.is_dir() {
        return again(item, access, share, FILE_FLAG_BACKUP_SEMANTICS);
    }
    let opened = OpenOptions::new()
        .access_mode(access)
        .share_mode(share)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(portable::path_of(item)?)?;
    if portable::file_id(&opened)? != portable::file_id(item)? {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "another folder has its place by now",
        ));
    }
    Ok(opened)
}

/// What Windows can fill with bytes of its own: any bits it writes are a value of it.
///
/// # Safety
///
/// Only for structures of numbers.
unsafe trait Plain: Default {
    const CLASS: FILE_INFO_BY_HANDLE_CLASS;
}

// SAFETY: numbers.
unsafe impl Plain for FILE_BASIC_INFO {
    const CLASS: FILE_INFO_BY_HANDLE_CLASS = FileBasicInfo;
}
// SAFETY: numbers, and `bool`s that Windows writes as 0 or 1.
unsafe impl Plain for FILE_STANDARD_INFO {
    const CLASS: FILE_INFO_BY_HANDLE_CLASS = FileStandardInfo;
}

fn ask<T: Plain>(file: &File) -> io::Result<T> {
    let mut info = T::default();
    // SAFETY: the handle is open while `file` is borrowed, the size is that of `info`, and what is written is a value of it.
    let done = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            T::CLASS,
            ptr::from_mut(&mut info).cast(),
            size::<T>(),
        )
    };
    if done == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(info)
    }
}

/// Whether `error`, the answer about `item`, only says that its disk has no part of Windows for files on demand: other
/// file systems, some servers, and a disk it was taken off. A file of ours can still lie there, and shows itself: it is a
/// reparse point, which nobody hides then. Of such a one the error stays.
pub(super) fn is_ordinary_without(error: &io::Error, item: &File) -> io::Result<bool> {
    if code(error) != ERROR_INVALID_FUNCTION {
        return Ok(false);
    }
    let attributes = ask::<FILE_BASIC_INFO>(item)?.FileAttributes;
    Ok(attributes & (FILE_ATTRIBUTE_REPARSE_POINT | RECALLED) == 0)
}

/// What a file shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    /// Its number on its disk.
    pub file: u64,
    /// Its size.
    pub size: u64,
    /// When its content was changed last, as programs may set it.
    pub modified: Moment,
    /// When anything of it was. No program sets it.
    pub changed: Moment,
    /// How many names it has.
    pub names: u32,
}

/// What the open `file` shows. Nothing is fetched.
///
/// # Errors
///
/// What Windows says.
pub fn facts(file: &File) -> io::Result<Facts> {
    let (basic, standard) = (
        ask::<FILE_BASIC_INFO>(file)?,
        ask::<FILE_STANDARD_INFO>(file)?,
    );
    Ok(Facts {
        file: number(file)?,
        size: u64::try_from(standard.EndOfFile).unwrap_or(0),
        modified: Moment::from_windows(basic.LastWriteTime),
        changed: Moment::from_windows(basic.ChangeTime),
        names: standard.NumberOfLinks,
    })
}

/// What Windows says of the open `file`, from which [`Seen::marked`] tells what it is. A handle for looking is enough, and nothing
/// is fetched.
///
/// # Errors
///
/// What Windows says. A file that is no placeholder is none.
pub fn look(file: &File) -> io::Result<Seen> {
    const HEAD: usize = offset_of!(CF_PLACEHOLDER_STANDARD_INFO, FileIdentity);

    let attributes = ask::<FILE_BASIC_INFO>(file)?.FileAttributes;
    let shows = u64::try_from(ask::<FILE_STANDARD_INFO>(file)?.EndOfFile).unwrap_or(0);
    // Numbers of 8 bytes, so that the structure lies as it should; with room for the longest identity.
    let mut buffer = vec![
        0_u64;
        (HEAD + LONGEST)
            .max(size_of::<CF_PLACEHOLDER_STANDARD_INFO>())
            .div_ceil(8)
    ];
    let room = u32::try_from(buffer.len() * 8).unwrap_or(0);
    let mut length = 0;
    // SAFETY: the handle is open while `file` is borrowed, and the call writes at most as many bytes as `buffer` has.
    let answer = unsafe {
        (api()?.info)(
            file.as_raw_handle(),
            CF_PLACEHOLDER_INFO_STANDARD,
            buffer.as_mut_ptr().cast(),
            room,
            &raw mut length,
        )
    };
    let is_recalled = attributes & RECALLED != 0;
    if let Err(error) = check(answer) {
        let is_none = matches!(
            code(&error),
            ERROR_NOT_A_CLOUD_FILE | ERROR_CLOUD_FILE_NOT_UNDER_SYNC_ROOT
        );
        if !is_none && !is_ordinary_without(&error, file)? {
            return Err(error);
        }
        return Ok(Seen {
            is_placeholder: false,
            identity: Vec::new(),
            size: shows,
            on_disk: 0,
            edited: 0,
            is_in_sync: false,
            is_recalled,
        });
    }
    // SAFETY: `buffer` is at least as large as the structure and lies as it has to. Any bytes are a value of it.
    let info = unsafe { &*buffer.as_ptr().cast::<CF_PLACEHOLDER_STANDARD_INFO>() };
    let said = usize::try_from(info.FileIdentityLength).unwrap_or(usize::MAX);
    let bytes: Vec<u8> = buffer.iter().flat_map(|part| part.to_ne_bytes()).collect();
    let identity = &bytes[HEAD..];
    Ok(Seen {
        is_placeholder: true,
        identity: identity[..said.min(identity.len())].to_vec(),
        size: shows,
        on_disk: u64::try_from(info.OnDiskDataSize).unwrap_or(0),
        edited: u64::try_from(info.ModifiedDataSize).unwrap_or(0),
        // Windows leaves the word as it was when a program only wrote after the end of the file.
        is_in_sync: info.InSyncState == CF_IN_SYNC_STATE_IN_SYNC && info.ModifiedDataSize == 0,
        is_recalled,
    })
}

/// What the user wants of the open file or folder, as Explorer's menu wrote it.
///
/// # Errors
///
/// What Windows says.
pub fn pin(item: &File) -> io::Result<Pin> {
    let attributes = ask::<FILE_BASIC_INFO>(item)?.FileAttributes;
    Ok(Pin::from_attributes(attributes))
}

/// Has Explorer show `pin` for the open file or folder, and with `below` for everything in it as well. It fetches and frees
/// nothing.
///
/// # Errors
///
/// What Windows says. Below a sync folder it takes a pin for an ordinary file or folder as well.
pub fn set_pin(item: &File, pin: Pin, below: bool) -> io::Result<()> {
    let access = FILE_READ_ATTRIBUTES | WRITE_DAC | SYNCHRONIZE;
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    write_pin(&again_item(item, access, share)?, pin, below)
}

/// The same with a handle that has the right to it.
fn write_pin(opened: &File, pin: Pin, below: bool) -> io::Result<()> {
    let state = match pin {
        Pin::None => CF_PIN_STATE_UNSPECIFIED,
        Pin::Keep => CF_PIN_STATE_PINNED,
        Pin::Free => CF_PIN_STATE_UNPINNED,
    };
    let how = if below {
        CF_SET_PIN_FLAG_RECURSE
    } else {
        CF_SET_PIN_FLAG_NONE
    };
    // SAFETY: the handle is open until the call is over, which waits, as it gets no `OVERLAPPED`.
    check(unsafe { (api()?.set_pin)(opened.as_raw_handle(), state, how, ptr::null_mut()) })
}

/// What the identity of a folder begins with. No file's does.
const FOLDER: &str = "asya-drive folder:";

/// Tells Windows that the open `folder` is the drive's folder `item`, and as there: Explorer has its menu for what it knows,
/// and only that can have a [`Pin`]. Everything in it stays as it is. For a folder it knows already nothing is done.
///
/// # Errors
///
/// What Windows says.
pub fn settle_folder(folder: &File, item: &str) -> io::Result<()> {
    let seen = look(folder)?;
    if seen.is_placeholder && seen.is_in_sync {
        return Ok(());
    }
    let access = FILE_READ_ATTRIBUTES | WRITE_DAC | SYNCHRONIZE;
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let folder = again_item(folder, access, share)?;
    if seen.is_placeholder {
        return say_in_sync(&folder);
    }
    let identity = format!("{FOLDER}{item}");
    let length = u32::try_from(identity.len()).map_err(io::Error::other)?;
    // SAFETY: the handle is open until the call is over, which waits, as it gets no `OVERLAPPED`; the identity lives as
    // long, and what may be null is.
    check(unsafe {
        (api()?.convert)(
            folder.as_raw_handle(),
            identity.as_ptr().cast(),
            length,
            CF_CONVERT_FLAG_MARK_IN_SYNC,
            ptr::null_mut(),
            ptr::null_mut(),
        )
    })
}

/// Lets the open file be no placeholder any more. Its content stays; Windows refuses for one whose content is not here.
fn make_ordinary(file: &File) -> io::Result<()> {
    // SAFETY: the handle is open while `file` is borrowed, and the call waits, as it gets no `OVERLAPPED`.
    check(unsafe { (api()?.revert)(file.as_raw_handle(), CF_REVERT_FLAG_NONE, ptr::null_mut()) })
}

/// Says of an open file or folder that it is as on the drive.
fn say_in_sync(item: &File) -> io::Result<()> {
    // SAFETY: the handle is open while `item` is borrowed. Null means that it is said whatever was written to the disk's
    // journal.
    check(unsafe {
        (api()?.set_in_sync)(
            item.as_raw_handle(),
            CF_IN_SYNC_STATE_IN_SYNC,
            CF_SET_IN_SYNC_FLAG_NONE,
            ptr::null_mut(),
        )
    })
}

/// Why an online-only file was not made. Nothing is there that was not before.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotMade {
    /// Something has the name.
    #[error("the name is taken")]
    Occupied,
    /// A program is moving or deleting the folder.
    #[error("the folder is in use")]
    InUse,
    /// What Windows says.
    #[error("Windows does not make the file")]
    System(#[from] io::Error),
}

/// What an online-only file shows.
fn metadata(mark: &Mark, attributes: u32) -> io::Result<CF_FS_METADATA> {
    let time = mark.modified().to_windows();
    Ok(CF_FS_METADATA {
        BasicInfo: FILE_BASIC_INFO {
            LastWriteTime: time,
            FileAttributes: attributes,
            ..FILE_BASIC_INFO::default()
        },
        FileSize: i64::try_from(mark.size()).map_err(io::Error::other)?,
    })
}

/// Makes the online-only file `name` in the open `folder`, never over anything. It is one step of Windows': the file is there
/// with its mark, or not at all.
///
/// # Errors
///
/// [`NotMade`].
pub fn create(folder: &File, name: &OsStr, mark: &Mark) -> Result<(), NotMade> {
    // The call takes a path. As long as this is open, nobody moves the folder, nor one above it.
    let access = FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
    let stays = again_item(folder, access, share).map_err(|error| {
        if code(&error) == ERROR_SHARING_VIOLATION {
            NotMade::InUse
        } else {
            error.into()
        }
    })?;
    let path = path_for_windows(&stays)?;
    let name = portable::wide(name)?;
    let identity = mark.identity();
    let mut metadata = metadata(mark, FILE_ATTRIBUTE_NORMAL)?;
    // A new file has them all.
    let time = metadata.BasicInfo.LastWriteTime;
    metadata.BasicInfo.CreationTime = time;
    metadata.BasicInfo.LastAccessTime = time;
    metadata.BasicInfo.ChangeTime = time;
    let mut new = CF_PLACEHOLDER_CREATE_INFO {
        RelativeFileName: name.as_ptr(),
        FsMetadata: metadata,
        FileIdentity: identity.as_ptr().cast(),
        FileIdentityLength: u32::try_from(identity.len()).map_err(io::Error::other)?,
        // Without `SUPERSEDE`, which would replace what is there.
        Flags: CF_PLACEHOLDER_CREATE_FLAG_MARK_IN_SYNC,
        Result: 0,
        CreateUsn: 0,
    };
    let mut made = 0;
    // SAFETY: the texts have their ends, and all that is pointed to lives until the call is over. There is one entry, as is said.
    let answer = unsafe {
        (api()?.create)(
            path.as_ptr(),
            &raw mut new,
            1,
            CF_CREATE_FLAG_STOP_ON_ERROR,
            &raw mut made,
        )
    };
    check(answer)
        .and_then(|()| check(new.Result))
        .map_err(|error| match code(&error) {
            ERROR_ALREADY_EXISTS | ERROR_FILE_EXISTS => NotMade::Occupied,
            _ => error.into(),
        })
}

/// What a file is held for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Its space is to be given back, or Windows is to be told that it is as on the drive. A download under way is a use of it.
    Free,
    /// It is to stand for another version. A download under way ends.
    Renew,
    /// It is to go. A download under way ends.
    Remove,
}

/// Why a file is not held. Nothing was changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotHeld {
    /// A program has it open, or it is being fetched. That passes.
    #[error("the file is in use")]
    InUse,
    /// There is no such file any more.
    #[error("there is no such file")]
    NotThere,
    /// What Windows says.
    #[error("Windows does not let the file be held")]
    System(#[source] io::Error),
}

/// Why nothing was done with a held file.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotDone {
    /// It is not what the caller says any more, or the user wants it kept here ([`Pin::Keep`]).
    #[error("the file has changed")]
    Changed,
    /// A program is at it all the same.
    #[error("the file is in use")]
    InUse,
    /// It has several names, and they would all lose the content.
    #[error("the file has several names")]
    SeveralNames,
    /// What Windows says. What was done of it by then loses nothing, and the next look finds it.
    #[error("Windows does not change the file")]
    System(#[source] io::Error),
}

/// Whether a program is at the file.
fn is_in_use(error: &io::Error) -> bool {
    matches!(
        code(error),
        ERROR_SHARING_VIOLATION
            | ERROR_LOCK_VIOLATION
            | ERROR_CLOUD_FILE_IN_USE
            | ERROR_USER_MAPPED_FILE
    )
}

impl From<io::Error> for NotDone {
    fn from(error: io::Error) -> Self {
        if is_in_use(&error) {
            Self::InUse
        } else {
            Self::System(error)
        }
    }
}

/// A file that no program reads, writes, renames or deletes while this lives. Who tries is told that it is in use.
///
/// Its times and attributes can still be changed; [`facts`](Self::facts) tells.
pub struct Held<'a> {
    file: File,
    number: u64,
    fetches: &'a Fetches,
}

impl fmt::Debug for Held<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        (formatter.debug_struct("Held"))
            .field("number", &self.number)
            .finish_non_exhaustive()
    }
}

impl Connection {
    /// Holds the open `file`. It waits for no program.
    ///
    /// # Errors
    ///
    /// [`NotHeld`]. After [`InUse`](NotHeld::InUse) a download that was in the way has ended, unless it is to be freed.
    pub fn hold(&self, file: &File, purpose: Purpose) -> Result<Held<'_>, NotHeld> {
        let number = number(file).map_err(NotHeld::System)?;
        if purpose == Purpose::Free && self.fetches.is_under_way(number) {
            return Err(NotHeld::InUse);
        }
        if !self.fetches.hold(number) {
            return Err(NotHeld::InUse);
        }
        // Not to write to it: the calls take the right to change its access list for that, and a file its user made read-only is
        // never open for writing.
        let access = FILE_READ_DATA
            | FILE_READ_ATTRIBUTES
            | FILE_WRITE_ATTRIBUTES
            | WRITE_DAC
            | DELETE
            | SYNCHRONIZE;
        match again(file, access, 0, 0) {
            Ok(file) => Ok(Held {
                file,
                number,
                fetches: &self.fetches,
            }),
            Err(error) => {
                self.fetches.let_go(number);
                Err(match code(&error) {
                    _ if is_in_use(&error) => NotHeld::InUse,
                    ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => NotHeld::NotThere,
                    _ => NotHeld::System(error),
                })
            }
        }
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        // The handle goes right after this. A question in between finds what the file is now.
        self.fetches.let_go(self.number);
    }
}

impl Held<'_> {
    /// What it shows now.
    ///
    /// # Errors
    ///
    /// What Windows says.
    pub fn facts(&self) -> io::Result<Facts> {
        facts(&self.file)
    }

    /// What Windows says of it now.
    ///
    /// # Errors
    ///
    /// What Windows says.
    pub fn look(&self) -> io::Result<Seen> {
        look(&self.file)
    }

    /// Reads its content from `at` on; 0 at its end. For a file whose content is not here it is an error, and nothing is
    /// fetched.
    ///
    /// # Errors
    ///
    /// What Windows says.
    pub fn read_at(&self, buffer: &mut [u8], at: u64) -> io::Result<usize> {
        if self.look()?.marked() != Marked::No {
            return Err(io::Error::other("the content is not on this computer"));
        }
        self.file.seek_read(buffer, at)
    }

    /// Changes what Windows has of the placeholder, in one step. A size of 0 is only taken with
    /// `CF_UPDATE_FLAG_PASSTHROUGH_FS_METADATA`: without it Windows leaves out what is 0, and says that all is done.
    fn update(
        &self,
        metadata: &CF_FS_METADATA,
        identity: &[u8],
        flags: CF_UPDATE_FLAGS,
    ) -> io::Result<()> {
        let length = u32::try_from(identity.len()).map_err(io::Error::other)?;
        // SAFETY: the handle is this file's, all that is pointed to lives until the call is over, which waits, as it gets no
        // `OVERLAPPED`, and what may be null is.
        check(unsafe {
            (api()?.update)(
                self.file.as_raw_handle(),
                &raw const *metadata,
                identity.as_ptr().cast(),
                length,
                ptr::null(),
                0,
                flags,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        })
    }

    /// Makes a placeholder of an ordinary file, whose content stays. Windows does not take it for in sync.
    fn convert(&self, identity: &[u8]) -> io::Result<()> {
        let length = u32::try_from(identity.len()).map_err(io::Error::other)?;
        // SAFETY: as in `update`.
        check(unsafe {
            (api()?.convert)(
                self.file.as_raw_handle(),
                identity.as_ptr().cast(),
                length,
                CF_CONVERT_FLAG_NONE,
                ptr::null_mut(),
                ptr::null_mut(),
            )
        })
    }

    /// Lets Windows drop what is in it. It refuses for a file that is not in sync, or that is to be kept.
    fn empty(&self) -> io::Result<()> {
        // SAFETY: the handle is this file's and shares nothing, and the call waits, as it gets no `OVERLAPPED`.
        check(unsafe {
            (api()?.dehydrate)(
                self.file.as_raw_handle(),
                0,
                TO_THE_END,
                CF_DEHYDRATE_FLAG_NONE,
                ptr::null_mut(),
            )
        })
    }

    /// Says that what is in it is the drive's. Only for bytes of which that is proven; nobody can have written to it since.
    fn is_as_on_the_drive(&self) -> io::Result<()> {
        say_in_sync(&self.file)
    }

    /// Whether it is online only with this mark, and holds nothing anybody wrote.
    fn expect(&self, old: &Mark) -> Result<Seen, NotDone> {
        let seen = self.look()?;
        if seen.marked() == Marked::OnlineOnly(old.clone()) {
            Ok(seen)
        } else {
            Err(NotDone::Changed)
        }
    }

    /// Lets the online-only file `old` stand for `new`.
    ///
    /// What an interrupted download left in it is dropped first, while it still stands for `old`: with the new mark and the old
    /// bytes a crash would leave a mixture of the two.
    ///
    /// # Errors
    ///
    /// [`NotDone`].
    pub fn renew(&self, old: &Mark, new: &Mark) -> Result<(), NotDone> {
        let seen = self.expect(old)?;
        let wish = pin(&self.file)?;
        if wish == Pin::Keep {
            // Windows drops nothing of a file that is kept, not even what it has not. Should this end in between, the wish is
            // gone from Explorer, and the caller has to set it again from what it has written down.
            write_pin(&self.file, Pin::None, false)?;
        }
        let done = self.renew_unpinned(&seen, new);
        if wish == Pin::Keep {
            write_pin(&self.file, Pin::Keep, false)?;
        }
        done
    }

    fn renew_unpinned(&self, seen: &Seen, new: &Mark) -> Result<(), NotDone> {
        if seen.on_disk > 0 {
            // A program that only touched the file took this away; of its bytes none are a program's.
            self.is_as_on_the_drive()?;
            self.empty()?;
        }
        self.stand_for(new)
    }

    /// Marks the empty file that has lost its mark, and is this one as the caller knows it.
    ///
    /// # Errors
    ///
    /// [`NotDone`]; [`Changed`](NotDone::Changed) when there is a content in it, or another mark.
    pub fn mark(&self, new: &Mark) -> Result<(), NotDone> {
        let seen = self.look()?;
        if seen.size != 0 || seen.marked() != Marked::No {
            return Err(NotDone::Changed);
        }
        if !seen.is_placeholder {
            self.convert(&new.identity())?;
        }
        self.stand_for(new)
    }

    /// Gives a file without a content its mark, its size and its time.
    fn stand_for(&self, new: &Mark) -> Result<(), NotDone> {
        let shows = metadata(new, 0)?;
        if new.size() == 0 {
            let flags = CF_UPDATE_FLAG_MARK_IN_SYNC | CF_UPDATE_FLAG_PASSTHROUGH_FS_METADATA;
            self.update(&shows, &new.identity(), flags)?;
            return Ok(());
        }
        // Where a file grows, Windows may take what is new in it, zeros, for a content. So it is first said that what is in it
        // is of nobody, then it is emptied, and only an empty one gets the mark: whatever ends this in between, no zeros are ever
        // taken for the user's.
        let flags = CF_UPDATE_FLAG_MARK_IN_SYNC | CF_UPDATE_FLAG_DEHYDRATE;
        self.update(&shows, &new.unsettled(), flags)?;
        if self.look()?.on_disk > 0 {
            self.empty()?;
        }
        let now = self.look()?;
        if now.on_disk == 0 && now.is_recalled {
            self.update(&shows, &new.identity(), CF_UPDATE_FLAG_MARK_IN_SYNC)?;
            if self.look()?.marked() == Marked::OnlineOnly(new.clone()) {
                return Ok(());
            }
        }
        let nothing = CF_FS_METADATA {
            FileSize: 0,
            ..shows
        };
        // It has nothing of anybody's, and is left as an empty file that is no placeholder, for `mark`.
        let flags = CF_UPDATE_FLAG_CLEAR_IN_SYNC | CF_UPDATE_FLAG_PASSTHROUGH_FS_METADATA;
        self.update(&nothing, &new.unsettled(), flags)?;
        make_ordinary(&self.file)?;
        Err(NotDone::System(io::Error::other(
            "Windows did not take the file for online only",
        )))
    }

    /// Takes the content away of the file that shows `then`, and lets it stand for `mark`, whose size is the content's. The
    /// caller has read the content while it held the file, and the drive has it or had it.
    ///
    /// The mark comes first: until the content goes, it is an ordinary file with it.
    ///
    /// # Errors
    ///
    /// [`NotDone`]. Then it has its content, or is online only already.
    pub fn free(&self, mark: &Mark, then: &Facts) -> Result<(), NotDone> {
        if mark.size() != then.size {
            return Err(NotDone::Changed);
        }
        if pin(&self.file)? == Pin::Keep {
            return Err(NotDone::Changed);
        }
        self.say(mark, then)?;
        if mark.size() > 0 {
            self.empty()?;
        }
        if self.look()?.marked() == Marked::OnlineOnly(mark.clone()) {
            Ok(())
        } else {
            Err(NotDone::System(io::Error::other(
                "Windows kept the content",
            )))
        }
    }

    /// Tells Windows that the file, which shows `then` and has its content, is as `mark` says and as on the drive: Explorer shows
    /// that, and has its menu for it. The caller has read the content while it held the file and compared it with the drive's.
    ///
    /// # Errors
    ///
    /// [`NotDone`]. The content is not touched.
    pub fn settle(&self, mark: &Mark, then: &Facts) -> Result<(), NotDone> {
        if mark.size() != then.size || mark.size() == 0 {
            // An empty one would be taken for online only.
            return Err(NotDone::Changed);
        }
        self.say(mark, then)
    }

    fn say(&self, mark: &Mark, then: &Facts) -> Result<(), NotDone> {
        let now = self.facts()?;
        let is_same = |now: &Facts| {
            (now.file, now.size, now.modified) == (then.file, then.size, then.modified)
        };
        if !is_same(&now) || now.changed != then.changed {
            return Err(NotDone::Changed);
        }
        if now.names > 1 {
            return Err(NotDone::SeveralNames);
        }
        let seen = self.look()?;
        if seen.marked() != Marked::No {
            return Err(NotDone::Changed);
        }
        if !seen.is_placeholder {
            self.convert(&mark.identity())?;
        }
        self.update(
            &metadata(mark, 0)?,
            &mark.identity(),
            CF_UPDATE_FLAG_MARK_IN_SYNC,
        )?;
        Ok(())
    }

    /// Takes the online-only file `old` away, into no recycle bin.
    ///
    /// # Errors
    ///
    /// [`NotDone`].
    pub fn remove(&self, old: &Mark) -> Result<(), NotDone> {
        self.expect(old)?;
        let how = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
        };
        // SAFETY: the handle is this file's, and the size is that of `how`.
        let done = unsafe {
            SetFileInformationByHandle(
                self.file.as_raw_handle(),
                FileDispositionInfoEx,
                ptr::from_ref(&how).cast(),
                size::<FILE_DISPOSITION_INFO_EX>(),
            )
        };
        if done == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
}

type Then = Box<dyn FnOnce(Result<(), FetchFailed>) + Send>;

/// Whoever waits for an empty content, of which Windows asks nothing.
struct Empty {
    file: File,
    then: std::sync::Mutex<Option<Then>>,
}

impl Empty {
    fn tell(&self, came: Result<(), FetchFailed>) {
        let then = self
            .then
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(then) = then {
            then(came);
        }
    }
}

impl Door for Empty {
    /// Takes the mark away, by which an empty file is online only.
    fn give(&self, _: u64, _: &[u8]) -> Result<(), FetchFailed> {
        make_ordinary(&self.file).map_err(|error| failed(&error))
    }

    fn came(&self) {
        self.tell(Ok(()));
    }

    fn refuse(&self, why: FetchFailed) {
        self.tell(Err(why));
    }

    fn goes_on(&self, _: u64) {}

    /// Whoever reads an empty file waits for nothing: only the engine asks for one.
    fn is_a_program(&self) -> bool {
        false
    }
}

fn failed(error: &io::Error) -> FetchFailed {
    FetchFailed::from_code(error.raw_os_error().unwrap_or(0))
}

/// See [`Connection::fetch`].
pub(super) fn fetch(fetches: &Arc<Fetches>, file: &File, then: Then) {
    let access = FILE_READ_ATTRIBUTES | WRITE_DAC | SYNCHRONIZE;
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let opened = again(file, access, share, 0)
        .and_then(|file| Ok((number(&file)?, look(&file)?.marked(), file)));
    let (number, marked, file) = match opened {
        Ok(opened) => opened,
        Err(error) => return then(Err(failed(&error))),
    };
    let mark = match marked {
        Marked::No => return then(Ok(())),
        Marked::Damaged => return then(Err(FetchFailed::Changed)),
        Marked::OnlineOnly(mark) => mark,
    };
    if mark.size() == 0 {
        let wanted = Wanted {
            file: number,
            mark,
            path: None,
            program: None,
        };
        let door = Empty {
            file,
            then: std::sync::Mutex::new(Some(then)),
        };
        return fetches.ask(wanted, (0, 0), Arc::new(door));
    }
    let fetches = Arc::clone(fetches);
    let then = Arc::new(std::sync::Mutex::new(Some(then)));
    let told = Arc::clone(&then);
    let tell = move |then: &std::sync::Mutex<Option<Then>>, came| {
        let then = then
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(then) = then {
            then(came);
        }
    };
    // The call waits until all of it is here, or will not come. The question comes on a thread of Windows'.
    let fetching = move || {
        // What an earlier one failed for says nothing of this one.
        fetches.why_failed(number);
        // SAFETY: the handle is open until the call is over, which waits, as it gets no `OVERLAPPED`.
        let answer = api().and_then(|api| {
            check(unsafe {
                (api.hydrate)(
                    file.as_raw_handle(),
                    0,
                    TO_THE_END,
                    CF_HYDRATE_FLAG_NONE,
                    ptr::null_mut(),
                )
            })
        });
        // Windows only gives a number; the reason is known here.
        let came = answer.map_err(|error| fetches.why_failed(number).unwrap_or(failed(&error)));
        tell(&told, came);
    };
    let started = thread::Builder::new()
        .name("fetch a file".to_owned())
        .spawn(fetching);
    if started.is_err() {
        // The thread that never was has dropped what it was given but for this.
        tell(&then, Err(FetchFailed::Failed));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    /// As on a disk of another file system, or of a server: "Incorrect function." is no answer about the file itself.
    #[test]
    fn a_disk_without_files_on_demand_has_ordinary_files() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("a");
        std::fs::write(&path, "one").unwrap();
        let file = File::open(&path).unwrap();
        let says = |code: u32| io::Error::from_raw_os_error(code.cast_signed());
        assert!(is_ordinary_without(&says(ERROR_INVALID_FUNCTION), &file).unwrap());
        assert!(!is_ordinary_without(&says(ERROR_SHARING_VIOLATION), &file).unwrap());
    }
}
