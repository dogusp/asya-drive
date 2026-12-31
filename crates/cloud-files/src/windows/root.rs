//! Whether a folder can have files on demand, and its registration with Windows.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    fs::{File, Metadata, OpenOptions},
    io,
    mem::offset_of,
    os::windows::{
        fs::{MetadataExt as _, OpenOptionsExt as _},
        io::AsRawHandle as _,
    },
    path::{Path, PathBuf},
    ptr,
};

use asya_drive_portable::{open_folder, windows as portable};
use windows_sys::{
    Win32::{
        Foundation::{
            ERROR_ACCESS_DENIED, ERROR_CLOUD_FILE_ACCESS_DENIED,
            ERROR_CLOUD_FILE_NOT_UNDER_SYNC_ROOT, ERROR_INVALID_FUNCTION, ERROR_MORE_DATA,
            ERROR_NOT_A_CLOUD_FILE, ERROR_NOT_A_CLOUD_SYNC_ROOT, ERROR_NOT_A_REPARSE_POINT,
        },
        Storage::{
            CloudFilters::{
                CF_HARDLINK_POLICY_ALLOWED, CF_HYDRATION_POLICY, CF_HYDRATION_POLICY_FULL,
                CF_HYDRATION_POLICY_MODIFIER_NONE, CF_INSYNC_POLICY_TRACK_FILE_LAST_WRITE_TIME,
                CF_PLACEHOLDER_MANAGEMENT_POLICY_DEFAULT, CF_POPULATION_POLICY,
                CF_POPULATION_POLICY_ALWAYS_FULL, CF_POPULATION_POLICY_MODIFIER_NONE,
                CF_REGISTER_FLAG_MARK_IN_SYNC_ON_ROOT, CF_REGISTER_FLAG_UPDATE, CF_SYNC_POLICIES,
                CF_SYNC_REGISTRATION, CF_SYNC_ROOT_INFO_STANDARD, CF_SYNC_ROOT_STANDARD_INFO,
            },
            FileSystem::{
                FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
                FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES,
                GetDiskFreeSpaceExW, GetVolumeInformationByHandleW,
            },
        },
    },
    core::GUID,
};

use super::{
    api::{api, check},
    code, explorer,
    file::{is_ordinary_without, look},
    size,
};
use crate::{
    Marked,
    fetches::{Needs, Room, fits},
};

/// What names Asya Drive to Windows, in every version of it. Windows uses it to tell providers apart in its own records.
const PROVIDER: GUID = GUID::from_u128(0x7f1c_52a4_0b3e_4d6b_9c58_e2d1_74a6_3b90);

/// What reading fetches. `FILE_ATTRIBUTE_OFFLINE`, which Windows sets on such files too, is none of these: any program can set
/// it on any file, so it proves nothing of a content.
pub(super) const RECALLED: u32 =
    FILE_ATTRIBUTE_RECALL_ON_OPEN | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;

/// Whether reading fetches the file of `found`, or a part of it: its content is not here, or not all of it.
#[must_use]
pub fn is_recalled(found: &Metadata) -> bool {
    found.file_attributes() & RECALLED != 0
}

/// Why a folder can have no files on demand. Nothing was changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Refused {
    /// Windows before 10, version 1709.
    #[error("this Windows has no Cloud Files API")]
    TooOld,
    /// Its disk has another file system than NTFS, or is on another computer (`network`).
    #[error("the disk has {0}, not NTFS")]
    NotNtfs(String),
    /// Another program keeps this folder, or one above or below it, in sync: `OneDrive`, say.
    #[error("the folder belongs to {0}")]
    OfAnother(String),
    /// Windows' own part for such files isn't there for this disk: it was turned off, as an administrator or another
    /// program can, or this Windows came without it, as some servers do.
    #[error("Windows' own part for files that aren't downloaded isn't running for this disk")]
    NotRunning,
    /// The user may not write to the folder.
    #[error("the folder can't be written to")]
    NotAllowed,
    /// Anything else Windows says.
    #[error("Windows refuses it")]
    System(#[source] io::Error),
}

impl From<io::Error> for Refused {
    fn from(error: io::Error) -> Self {
        match code(&error) {
            ERROR_ACCESS_DENIED | ERROR_CLOUD_FILE_ACCESS_DENIED => Self::NotAllowed,
            _ if error.kind() == io::ErrorKind::Unsupported => Self::TooOld,
            _ => Self::System(error),
        }
    }
}

/// A folder with files on demand, as Windows is told of it.
#[derive(Debug, Clone, Copy)]
pub struct Root<'a> {
    /// Where it is.
    pub folder: &'a Path,
    /// What tells it from every other, for good. No secret, as every program can read it.
    pub id: &'a str,
    /// The program's name, as a person reads it. Explorer shows it with the folder's after it.
    pub name: &'a str,
    /// Asya Drive's version.
    pub version: &'a str,
    /// The program whose icon Explorer shows for it.
    pub icon: Option<&'a Path>,
}

/// Who a folder is registered for.
struct Registered {
    /// The folder's number on its disk: a folder above it may be the registered one.
    folder: u64,
    identity: Vec<u8>,
    provider: String,
}

/// The path as the calls take it: in the form every trial was made with, if that names the same folder.
pub(super) fn path_for_windows(folder: &File) -> io::Result<Vec<u16>> {
    /// Longer ones need the long form.
    const SHORT: usize = 240;

    let long = portable::path_of(folder)?;
    if let Some(plain) = portable::plain(&long)
        && plain.as_os_str().len() < SHORT
        && let Ok(there) = open_folder(&plain)
        && portable::file_id(&there)? == portable::file_id(folder)?
    {
        return portable::wide(plain.as_os_str());
    }
    portable::wide(long.as_os_str())
}

/// All the bytes of the disk that `folder` is on, and those that this user may still use.
fn space(folder: &[u16]) -> io::Result<(u64, u64)> {
    let (mut free, mut all) = (0, 0);
    // SAFETY: the path has its end, both numbers live until the call is over, and the last may be null.
    let done = unsafe {
        GetDiskFreeSpaceExW(
            folder.as_ptr(),
            &raw mut free,
            &raw mut all,
            ptr::null_mut(),
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((all, free))
}

/// Says whether contents have room, first in `spool` and then in their files in `folder` as well: for a moment each is there
/// twice.
pub(super) fn room_for(spool: &Path, folder: &File) -> io::Result<Room> {
    let waits = open_folder(spool)?;
    let is_one_disk = portable::file_id(&waits)?.volume == portable::file_id(folder)?.volume;
    let (waits, stays) = (path_for_windows(&waits)?, path_for_windows(folder)?);
    Ok(Box::new(move |needs: Needs| {
        let has_room = |place: &[u16], size| match space(place) {
            Ok((all, free)) => fits(all, free, size),
            Err(error) => {
                // The writes will tell.
                tracing::debug!(%error, "how much is free on a disk is not known");
                true
            }
        };
        if is_one_disk {
            has_room(&stays, needs.waiting.saturating_add(needs.staying))
        } else {
            has_room(&waits, needs.waiting) && has_room(&stays, needs.staying)
        }
    }))
}

/// The number of an open file or folder. NTFS has 64 bits; the rest is empty there.
pub(super) fn number(item: &File) -> io::Result<u64> {
    let id = portable::file_id(item)?.file;
    let (low, high) = id.split_at(8);
    let half = |half: &[u8]| half.try_into().map_or(0, u64::from_le_bytes);
    Ok(half(low) ^ half(high))
}

fn text(letters: &[u16]) -> String {
    let end = letters.iter().position(|letter| *letter == 0);
    String::from_utf16_lossy(&letters[..end.unwrap_or(letters.len())])
}

/// Who `folder` is registered for, itself or with a folder above. Where Windows' part for such files isn't there, an
/// ordinary folder is registered for nobody.
fn registered(folder: &File) -> io::Result<Option<Registered>> {
    match asked_of(folder) {
        Err(error) if is_ordinary_without(&error, folder)? => Ok(None),
        answer => answer,
    }
}

/// [`registered`], with an error where Windows' part for such files isn't there.
fn asked_of(folder: &File) -> io::Result<Option<Registered>> {
    const HEAD: usize = offset_of!(CF_SYNC_ROOT_STANDARD_INFO, SyncRootIdentity);
    /// Ours are short. Of a longer one the beginning is enough to see that it is none of ours.
    const ROOM: usize = 1024;

    let path = path_for_windows(folder)?;
    // Numbers of 8 bytes, so that the structure lies as it should.
    let mut buffer =
        vec![0_u64; (HEAD + ROOM).div_ceil(8) + size_of::<CF_SYNC_ROOT_STANDARD_INFO>() / 8];
    let mut length = 0;
    let room = u32::try_from(buffer.len() * 8).unwrap_or(0);
    // SAFETY: the path has its end, and the call writes at most as many bytes as `buffer` has.
    let answer = unsafe {
        (api()?.root_info)(
            path.as_ptr(),
            CF_SYNC_ROOT_INFO_STANDARD,
            buffer.as_mut_ptr().cast(),
            room,
            &raw mut length,
        )
    };
    if let Err(error) = check(answer) {
        match code(&error) {
            ERROR_CLOUD_FILE_NOT_UNDER_SYNC_ROOT
            | ERROR_NOT_A_CLOUD_SYNC_ROOT
            | ERROR_NOT_A_CLOUD_FILE
            | ERROR_NOT_A_REPARSE_POINT => return Ok(None),
            ERROR_MORE_DATA => {}
            _ => return Err(error),
        }
    }
    // SAFETY: `buffer` is larger than the structure and lies as it has to. Any bytes are a value of it.
    let info = unsafe { &*buffer.as_ptr().cast::<CF_SYNC_ROOT_STANDARD_INFO>() };
    let said = usize::try_from(info.SyncRootIdentityLength).unwrap_or(usize::MAX);
    let bytes: Vec<u8> = buffer.iter().flat_map(|part| part.to_ne_bytes()).collect();
    let identity = &bytes[HEAD..];
    Ok(Some(Registered {
        folder: info.SyncRootFileId.cast_unsigned(),
        identity: identity[..said.min(identity.len())].to_vec(),
        provider: text(&info.ProviderName),
    }))
}

/// What the root's identity begins with.
const OURS: &str = "asya-drive:";

/// Whether `folder` is registered for `id`, or with `None` for any root of ours; an error when it is for somebody else.
fn is_ours(folder: &File, id: Option<&str>) -> Result<bool, Refused> {
    let Some(found) = registered(folder)? else {
        return Ok(false);
    };
    let of = found.identity.strip_prefix(OURS.as_bytes());
    let is_named = of.is_some_and(|of| id.is_none_or(|id| of == id.as_bytes()));
    if is_named && found.folder == number(folder)? {
        Ok(true)
    } else {
        Err(Refused::OfAnother(found.provider))
    }
}

/// Whether `folder` is registered for the root `id` now. Any program of the user's can take a registration back, also while
/// it is connected, and **Windows removes the online-only files with it**: whoever misses one asks this first.
///
/// # Errors
///
/// What Windows says. Then nobody knows.
pub fn is_registered(folder: &Path, id: &str) -> io::Result<bool> {
    match is_ours(&open_folder(folder)?, Some(id)) {
        Ok(is_ours) => Ok(is_ours),
        Err(Refused::OfAnother(_)) => Ok(false),
        Err(Refused::System(error)) => Err(error),
        Err(refused) => Err(io::Error::other(refused)),
    }
}

/// The name of the file system `folder` is on.
fn file_system(folder: &File) -> io::Result<String> {
    if portable::is_remote(folder) {
        // Another computer may say that it is NTFS.
        return Ok("network".to_owned());
    }
    let mut name = [0_u16; 64];
    // SAFETY: the handle is open while `folder` is borrowed, `name` has as many letters as is said, and the rest may be null.
    let done = unsafe {
        GetVolumeInformationByHandleW(
            folder.as_raw_handle(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            name.as_mut_ptr(),
            64,
        )
    };
    if done == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(text(&name))
}

/// Whether `folder`, which need not be there yet, can have files on demand: for the root `id`, or with `None` for any that is
/// ours already or new.
///
/// # Errors
///
/// Why not. That it is free now does not mean that Windows takes it later: a folder below it that another program keeps is
/// found when it is registered.
pub fn possible(folder: &Path, id: Option<&str>) -> Result<(), Refused> {
    api()?;
    // What is to be made lies where the nearest folder above it is.
    let there = folder.ancestors().find(|folder| folder.is_dir());
    let there = there.ok_or_else(|| Refused::System(io::ErrorKind::NotFound.into()))?;
    let there = open_folder(there)?;
    let kind = file_system(&there)?;
    if kind != "NTFS" {
        return Err(Refused::NotNtfs(kind));
    }
    if let Err(error) = asked_of(&there)
        && code(&error) == ERROR_INVALID_FUNCTION
    {
        return Err(Refused::NotRunning);
    }
    is_ours(&there, id).map(drop)
}

/// Registers the folder, or brings what Windows knows of it up to date. `before_new` is called before it is registered anew.
/// `true` when that was done.
pub(super) fn register(
    root: &Root<'_>,
    folder: &File,
    before_new: impl FnOnce() -> io::Result<()>,
) -> Result<bool, Refused> {
    possible(root.folder, Some(root.id))?;
    let is_new = !is_ours(folder, Some(root.id))?;
    let identity = format!("{OURS}{}", root.id);
    let path = path_for_windows(folder)?;
    let name = portable::wide(root.name.as_ref())?;
    let version = portable::wide(root.version.as_ref())?;
    let registration = CF_SYNC_REGISTRATION {
        StructSize: size::<CF_SYNC_REGISTRATION>(),
        ProviderName: name.as_ptr(),
        ProviderVersion: version.as_ptr(),
        SyncRootIdentity: identity.as_ptr().cast(),
        SyncRootIdentityLength: u32::try_from(identity.len()).map_err(io::Error::other)?,
        FileIdentity: ptr::null(),
        FileIdentityLength: 0,
        ProviderId: PROVIDER,
    };
    let policies = CF_SYNC_POLICIES {
        StructSize: size::<CF_SYNC_POLICIES>(),
        // A program gets the whole file or an error. Not AUTO_DEHYDRATION_ALLOWED: only the engine frees (rule 5).
        Hydration: CF_HYDRATION_POLICY {
            Primary: CF_HYDRATION_POLICY_FULL,
            Modifier: CF_HYDRATION_POLICY_MODIFIER_NONE,
        },
        // Every name is there, so to list a folder asks nobody.
        Population: CF_POPULATION_POLICY {
            Primary: CF_POPULATION_POLICY_ALWAYS_FULL,
            Modifier: CF_POPULATION_POLICY_MODIFIER_NONE,
        },
        // A changed content always clears it. Attributes are not synced, so they need not.
        InSync: CF_INSYNC_POLICY_TRACK_FILE_LAST_WRITE_TIME,
        HardLink: CF_HARDLINK_POLICY_ALLOWED,
        PlaceholderManagement: CF_PLACEHOLDER_MANAGEMENT_POLICY_DEFAULT,
    };
    let mut flags = CF_REGISTER_FLAG_MARK_IN_SYNC_ON_ROOT;
    if !is_new {
        flags |= CF_REGISTER_FLAG_UPDATE;
    }
    if is_new {
        before_new()?;
    }
    // SAFETY: every text has its end, and all that is pointed to lives until the call is over.
    let answer = unsafe {
        (api()?.register)(
            path.as_ptr(),
            &raw const registration,
            &raw const policies,
            flags,
        )
    };
    check(answer)?;
    if let Some(icon) = root.icon
        && let Err(error) = explorer::show(
            root.id,
            &explorer::name_of(root.name, root.folder),
            icon,
            &path,
        )
    {
        tracing::warn!(%error, "Explorer shows a folder without our name and icon");
    }
    Ok(is_new)
}

/// What may be gone after a registration was taken back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MayLose {
    /// No file.
    Nothing,
    /// The online-only ones, which stay on the drive. The user was told.
    OnlineOnly,
}

/// Why a folder is still registered. Nothing was changed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotUnregistered {
    /// So many files are online only, and Windows would remove them.
    #[error("{0} files are only on the drive")]
    StillOnline(u64),
    /// This file is not whole, and what somebody wrote into it is nowhere else. Windows would remove it.
    #[error(
        "changes to {} are only on this computer, and the rest of the file isn't: copy what you need of it, delete it, and \
         try again",
        .0.display()
    )]
    OnlyHere(PathBuf),
    /// It is registered for another program, or another root.
    #[error("the folder is not registered for this account")]
    NotOurs,
    /// Anything else, also that not all of it can be looked at.
    #[error("the folder can't be taken out of Windows' list")]
    System(#[from] io::Error),
}

/// The files of a folder that are not whole.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NotWhole {
    /// The numbers of those that are online only, empty ones too, or of which a part is still on the drive.
    pub online: Vec<u64>,
    /// Those of which something is nowhere else ([`Seen::is_only_here`](crate::Seen::is_only_here)).
    pub only_here: Vec<PathBuf>,
}

/// The files below `folder` that are not whole. Each file is asked: an empty one that is online only has no attribute that
/// says so, and goes with the registration as the others do. Nothing is fetched for it, and no link is followed.
///
/// # Errors
///
/// Not all of it can be looked at.
pub fn not_whole_in(folder: &Path) -> io::Result<NotWhole> {
    let mut found = NotWhole::default();
    let mut open = vec![portable::path_of(&open_folder(folder)?)?];
    while let Some(folder) = open.pop() {
        for item in folder.read_dir()? {
            let item = item?;
            // Neither follows a link.
            let (kind, about) = (item.file_type()?, item.metadata()?);
            if kind.is_dir() {
                open.push(item.path());
                continue;
            }
            let is_recalled = is_recalled(&about);
            if !kind.is_file() && !is_recalled {
                continue;
            }
            let file = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL)
                .open(item.path())?;
            let seen = look(&file)?;
            if seen.is_only_here() {
                found.only_here.push(item.path());
            } else if is_recalled || seen.marked() != Marked::No {
                found.online.push(number(&file)?);
            }
        }
    }
    Ok(found)
}

/// Takes the registration for the root `id` back. **Windows removes every online-only file then**; what is here stays, edited
/// or not. It must not be connected. A folder that is not registered is left alone.
///
/// # Errors
///
/// [`NotUnregistered`]. With [`OnlyHere`](NotUnregistered::OnlyHere) it is refused whatever may be lost.
pub fn unregister(folder: &Path, id: &str, may_lose: MayLose) -> Result<(), NotUnregistered> {
    let opened = open_folder(folder)?;
    match is_ours(&opened, Some(id)) {
        Ok(true) => {}
        Ok(false) => {
            // Somebody else may have taken the registration back, and left this.
            forget_in_explorer(id);
            return Ok(());
        }
        Err(Refused::OfAnother(_)) => return Err(NotUnregistered::NotOurs),
        Err(Refused::System(error)) => return Err(error.into()),
        Err(refused) => return Err(io::Error::other(refused).into()),
    }
    let not_whole = not_whole_in(folder)?;
    if let Some(path) = not_whole.only_here.into_iter().next() {
        return Err(NotUnregistered::OnlyHere(path));
    }
    if may_lose == MayLose::Nothing && !not_whole.online.is_empty() {
        return Err(NotUnregistered::StillOnline(not_whole.online.len() as u64));
    }
    let path = path_for_windows(&opened)?;
    // SAFETY: the path has its end.
    check(unsafe { (api()?.unregister)(path.as_ptr()) })?;
    forget_in_explorer(id);
    Ok(())
}

/// What stays of it is a name in a list, for a folder that is an ordinary one by then.
fn forget_in_explorer(id: &str) {
    if let Err(error) = explorer::forget(id) {
        tracing::warn!(%error, "our name for a folder stays in Explorer's list");
    }
}
