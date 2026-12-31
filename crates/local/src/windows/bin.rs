//! The Recycle Bin, through the shell's own interface, so that "Restore" knows where an item was.
//!
//! What is too large for the bin, or lies on a disk whose bin is switched off, the shell would delete for good. It
//! says before each item which of the two it will do, and we stop it there.
#![allow(unsafe_code, reason = "COM; each block says why it is sound")]
#![allow(
    clippy::inline_always,
    clippy::ref_as_ptr,
    reason = "what `implement` writes"
)]

use std::{
    io,
    os::windows::{ffi::OsStrExt as _, io::OwnedHandle},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

use asya_drive_portable::windows::{path_of, plain};
use windows::Win32::{
    Foundation::{E_ABORT, E_FAIL},
    System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
        CoInitializeEx, CoUninitialize,
    },
    UI::Shell::{
        FILEOPERATION_FLAGS, FOF_ALLOWUNDO, FOF_NO_UI, FOFX_EARLYFAILURE, FOFX_RECYCLEONDELETE,
        FileOperation, IFileOperation, IFileOperationProgressSink, IFileOperationProgressSink_Impl,
        IShellItem, SHCreateItemFromParsingName, TSF_DELETE_RECYCLE_IF_POSSIBLE,
    },
};
use windows_core::{HRESULT, PCWSTR, Ref, Result as ComResult, implement};
use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_READ, FILE_READ_ATTRIBUTES};

use super::{
    Errno, is_forbidden,
    open::{self, ALL, How, NO_WRITERS},
};
use crate::{
    error::{During as _, Error, TrashProblem, Unexpected},
    name::Name,
    stat::Stat,
};

/// How long the shell may take. An extension of it can hang, and what it then does is not known.
const LIMIT: Duration = Duration::from_secs(120);
/// The shell takes no longer path into the bin, in units of UTF-16.
const LONGEST: usize = 259;

/// Whether the disk of the folder at `root` has a bin. A sync root is only ever on one that has: that it is
/// switched off, or too small, is known when something is put into it.
#[allow(clippy::unnecessary_wraps, reason = "a Mac's disk may have none")]
pub(crate) fn trash_is_there(_root: &Path) -> Result<(), Error> {
    Ok(())
}

/// Makes the folder a test uses as its trash.
pub(crate) fn make_trash_folder(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)
}

/// Holds an item that is to go: wherever it is moved, this is open on it, and no program can begin to write to a
/// file meanwhile.
pub(crate) fn hold(dir: &OwnedHandle, name: &Name) -> Result<Option<OwnedHandle>, Error> {
    let is_file = Stat::at(dir, name.as_os_str())
        .during("look at the item to trash")?
        .is_file();
    let how = |access, share| How {
        access,
        share,
        options: 0,
    };
    let name = name.as_os_str();
    let held = if is_file {
        open::at(dir, name, &how(FILE_GENERIC_READ, NO_WRITERS))
    } else {
        Err(Errno::ACCESS)
    };
    match held {
        // The user may not read it, or it is a folder or a link.
        Err(Errno::ACCESS) => open::at(dir, name, &how(FILE_READ_ATTRIBUTES, ALL)),
        held => held,
    }
    .map(Some)
    .map_err(|errno| match errno {
        Errno::NOENT => Error::Changed(Unexpected::Gone),
        errno => Error::os("open the item to trash", errno),
    })
}

/// Moves what is at `path`, which `held` is open on, into the bin; where it is then.
pub(crate) fn take_to_the_trash(path: &Path, held: Option<&OwnedHandle>) -> Result<PathBuf, Error> {
    let none_here = || Error::Trash(TrashProblem::NoneHere);
    let held = held.ok_or_else(none_here)?;
    // The shell knows no long form, and without it a name may be another's.
    let path = plain(path).ok_or_else(none_here)?;
    let is_usual = path
        .iter()
        .skip(2)
        .all(|name| name.to_str().is_some_and(|name| !is_forbidden(name)));
    let mut text: Vec<u16> = path.as_os_str().encode_wide().collect();
    if !is_usual || text.len() > LONGEST {
        return Err(none_here());
    }
    text.push(0);
    let (answer, answered) = mpsc::channel();
    // The shell wants a thread whose COM is its own.
    std::thread::Builder::new()
        .name("recycle bin".to_owned())
        .spawn(move || {
            // Nobody may wait for it any more.
            let _ = answer.send(recycle(&text));
        })
        .during("move to the trash")?;
    let unknown = |why: &str| Error::Io {
        what: "move to the trash",
        source: io::Error::other(why.to_owned()),
    };
    match answered.recv_timeout(LIMIT) {
        Ok(result) => result?,
        Err(_) => return Err(unknown("the shell did not answer")),
    }
    // Asked of the item itself: the shell says it did it, and this says where it is.
    let now = path_of(
        &held
            .try_clone()
            .map(std::fs::File::from)
            .during("find a trashed item")?,
    )
    .during("find a trashed item")
    .map_err(Error::late)?;
    if now.iter().any(super::is_trash_at_top) {
        Ok(now)
    } else {
        Err(unknown(
            "the shell says it is done, and the item is not in the bin",
        ))
    }
}

/// COM on this thread, until it is dropped.
struct Com;

impl Com {
    fn start() -> ComResult<Self> {
        // SAFETY: nothing used COM on this thread before, so the way fits.
        unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) }.ok()?;
        Ok(Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: it belongs to the `CoInitializeEx` that succeeded on this thread, and everything made since is
        // gone.
        unsafe { CoUninitialize() };
    }
}

fn recycle(path: &[u16]) -> Result<(), Error> {
    let is_refused = Arc::new(AtomicBool::new(false));
    let is_deleted = Arc::new(AtomicBool::new(false));
    let result = Com::start()
        .and_then(|_com| ask_the_shell(path, Arc::clone(&is_refused), Arc::clone(&is_deleted)));
    if is_refused.load(Ordering::Relaxed) {
        return Err(Error::Trash(TrashProblem::NoneHere));
    }
    match result {
        Ok(()) if is_deleted.load(Ordering::Relaxed) => Ok(()),
        Ok(()) => Err(Error::Trash(TrashProblem::NoneHere)),
        Err(error) => Err(refusal(error.code())),
    }
}

fn ask_the_shell(
    path: &[u16],
    is_refused: Arc<AtomicBool>,
    is_deleted: Arc<AtomicBool>,
) -> ComResult<()> {
    let sink: IFileOperationProgressSink = Sink {
        is_refused,
        is_deleted,
    }
    .into();
    let flags = FOF_ALLOWUNDO
        | FOF_NO_UI
        | FILEOPERATION_FLAGS(FOFX_RECYCLEONDELETE.0 | FOFX_EARLYFAILURE.0);
    // SAFETY: COM runs on this thread for as long as this function. The path ends with a zero and outlives the
    // call that reads it; the rest are objects that count who holds them.
    unsafe {
        let shell: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_INPROC_SERVER)?;
        shell.SetOperationFlags(flags)?;
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)?;
        shell.DeleteItem(&item, &sink)?;
        shell.PerformOperations()?;
        if shell.GetAnyOperationsAborted()?.as_bool() {
            return Err(E_ABORT.into());
        }
    }
    Ok(())
}

/// Why the shell did not take an item.
fn refusal(code: HRESULT) -> Error {
    // `sherrors.h`
    const SHARING_VIOLATION: u32 = 0x8027_0020;
    const ACCESS_DENIED_SOURCE: u32 = 0x8027_0021;
    const USER_CANCELLED: u32 = 0x8027_0000;
    let what = "move to the trash";
    match code.0.cast_unsigned() {
        SHARING_VIOLATION => Error::InUse,
        ACCESS_DENIED_SOURCE => Error::Denied { what },
        USER_CANCELLED => Error::Trash(TrashProblem::NoneHere),
        code if code >> 16 == 0x8007 => match Errno::of(code & 0xFFFF) {
            Errno::NOENT => Error::Changed(Unexpected::Gone),
            errno => Error::os(what, errno),
        },
        code => Error::Io {
            what,
            source: io::Error::other(format!("Windows answered with error {code:#010X}")),
        },
    }
}

/// Is asked by the shell before and after each step.
#[implement(IFileOperationProgressSink)]
struct Sink {
    /// It would have deleted the item for good.
    is_refused: Arc<AtomicBool>,
    is_deleted: Arc<AtomicBool>,
}

#[allow(non_snake_case, reason = "the interface's own names")]
impl IFileOperationProgressSink_Impl for Sink_Impl {
    fn PreDeleteItem(&self, flags: u32, _item: Ref<'_, IShellItem>) -> ComResult<()> {
        if flags & TSF_DELETE_RECYCLE_IF_POSSIBLE.0.cast_unsigned() == 0 {
            self.is_refused.store(true, Ordering::Relaxed);
            return Err(E_ABORT.into());
        }
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _flags: u32,
        _item: Ref<'_, IShellItem>,
        result: HRESULT,
        _now: Ref<'_, IShellItem>,
    ) -> ComResult<()> {
        self.is_deleted.store(result.is_ok(), Ordering::Relaxed);
        Ok(())
    }

    fn StartOperations(&self) -> ComResult<()> {
        Ok(())
    }
    fn FinishOperations(&self, _result: HRESULT) -> ComResult<()> {
        Ok(())
    }
    fn UpdateProgress(&self, _all: u32, _done: u32) -> ComResult<()> {
        Ok(())
    }
    fn ResetTimer(&self) -> ComResult<()> {
        Ok(())
    }
    fn PauseTimer(&self) -> ComResult<()> {
        Ok(())
    }
    fn ResumeTimer(&self) -> ComResult<()> {
        Ok(())
    }

    // Nothing else was asked for.
    fn PreRenameItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> ComResult<()> {
        Err(E_FAIL.into())
    }
    fn PostRenameItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> ComResult<()> {
        Ok(())
    }
    fn PreMoveItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
    ) -> ComResult<()> {
        Err(E_FAIL.into())
    }
    fn PostMoveItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> ComResult<()> {
        Ok(())
    }
    fn PreCopyItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
    ) -> ComResult<()> {
        Err(E_FAIL.into())
    }
    fn PostCopyItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> ComResult<()> {
        Ok(())
    }
    fn PreNewItem(&self, _: u32, _: Ref<'_, IShellItem>, _: &PCWSTR) -> ComResult<()> {
        Err(E_FAIL.into())
    }
    fn PostNewItem(
        &self,
        _: u32,
        _: Ref<'_, IShellItem>,
        _: &PCWSTR,
        _: &PCWSTR,
        _: u32,
        _: HRESULT,
        _: Ref<'_, IShellItem>,
    ) -> ComResult<()> {
        Ok(())
    }
}

/// What is at `now` in the bin, and whether the bin can be read, which the user always can.
pub(crate) fn look_at_trashed(
    _held: Option<&OwnedHandle>,
    now: &Path,
) -> Result<(Stat, bool), Error> {
    let stat = Stat::at_path(now).during("look at a trashed item")?;
    Ok((stat, true))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn holding(path: &Path) -> Option<OwnedHandle> {
        let dir = open::open_folder(path.parent().unwrap()).unwrap();
        let name = Name::from_disk(path.file_name().unwrap()).unwrap();
        hold(&dir, &name).unwrap()
    }

    #[test]
    fn the_bin_takes_a_file_and_a_folder_and_says_where_they_are() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("asya drive test.txt");
        std::fs::write(&file, "x").unwrap();
        let inner = folder.path().join("asya drive test");
        std::fs::create_dir(&inner).unwrap();
        std::fs::write(inner.join("b"), "y").unwrap();
        // As the paths of items in folders are: the shell itself takes no `/`.
        std::fs::create_dir(folder.path().join("in")).unwrap();
        let below = PathBuf::from(format!(
            "{}/in/asya drive test.txt",
            folder.path().display()
        ));
        std::fs::write(&below, "z").unwrap();
        for path in [&file, &inner, &below] {
            let before = Stat::at_path(path).unwrap();
            let now = take_to_the_trash(path, holding(path).as_ref()).unwrap();
            assert!(!path.exists());
            assert_eq!(Stat::at_path(&now).unwrap().identity(0), before.identity(0));
            // Takes it out again, so that the test leaves nothing in the bin.
            super::super::rename_paths(&now, &folder.path().join("back")).unwrap();
            let back = folder.path().join("back");
            assert_eq!(
                Stat::at_path(&back).unwrap().identity(0),
                before.identity(0)
            );
            std::fs::rename(&back, path).unwrap();
        }
    }

    #[test]
    fn what_the_shell_would_take_for_something_else_stays() {
        let folder = tempfile::tempdir().unwrap();
        let odd = open::long(&folder.path().join("odd."));
        std::fs::write(&odd, "x").unwrap();
        std::fs::write(folder.path().join("odd"), "another").unwrap();
        let result = take_to_the_trash(&odd, holding(&odd).as_ref());
        assert!(matches!(result, Err(Error::Trash(TrashProblem::NoneHere))));
        assert!(odd.exists() && folder.path().join("odd").exists());
        std::fs::remove_file(odd).unwrap();
    }

    #[test]
    fn a_file_that_a_program_writes_to_is_not_held() {
        let folder = tempfile::tempdir().unwrap();
        let dir = open::open_folder(folder.path()).unwrap();
        let _writer = std::fs::File::create(folder.path().join("a")).unwrap();
        let result = hold(&dir, &Name::from_disk("a").unwrap());
        assert!(matches!(result, Err(Error::InUse)));
    }

    #[test]
    fn the_shells_answers_are_read() {
        let refused = |code: u32| refusal(HRESULT(code.cast_signed()));
        assert!(matches!(refused(0x8027_0020), Error::InUse));
        assert!(matches!(refused(0x8007_0020), Error::InUse));
        assert!(matches!(
            refused(0x8007_0002),
            Error::Changed(Unexpected::Gone)
        ));
        assert!(matches!(refused(0x8007_0005), Error::Denied { .. }));
        assert!(matches!(refused(0x8000_4005), Error::Io { .. }));
    }
}
