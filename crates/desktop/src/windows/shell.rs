//! Windows' shell: opening what has a program for it, and showing things in the Explorer. Each `unsafe`
//! block is one call, with what it is given alive around it.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{ffi::OsStr, io, path::Path, ptr, time::Duration};

use asya_drive_portable::windows::{system_folder, wide};
use tokio::sync::oneshot;
use windows_sys::Win32::{
    System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoTaskMemFree,
        CoUninitialize,
    },
    UI::{
        Shell::{
            Common::ITEMIDLIST, SEE_MASK_FLAG_NO_UI, SEE_MASK_IDLIST, SEE_MASK_NOASYNC,
            SHELLEXECUTEINFOW, SHOpenFolderAndSelectItems, SHParseDisplayName, ShellExecuteExW,
        },
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

/// How a question to the shell ended without an answer of its own.
#[derive(Debug)]
pub(super) enum Unasked {
    /// It did not answer in time; it may still do it.
    TimedOut,
    /// It could not, and why.
    Failed(io::Error),
}

/// Has `work` done on a thread of its own, as the shell wants it: with COM for one thread, which ends with
/// it. An extension of the shell that hangs keeps that thread, and nothing of ours.
pub(super) async fn ask(
    limit: Duration,
    work: impl FnOnce() -> io::Result<()> + Send + 'static,
) -> Result<(), Unasked> {
    let (answer, answered) = oneshot::channel();
    std::thread::Builder::new()
        .name("shell".to_owned())
        .spawn(move || {
            // Nobody may wait for it any more.
            let _ = answer.send(Com::start().and_then(|_com| work()));
        })
        .map_err(Unasked::Failed)?;
    match tokio::time::timeout(limit, answered).await {
        Ok(Ok(done)) => done.map_err(Unasked::Failed),
        // The thread panicked.
        Ok(Err(gone)) => Err(Unasked::Failed(io::Error::other(gone))),
        Err(_) => Err(Unasked::TimedOut),
    }
}

/// COM on this thread, until it is dropped.
struct Com;

impl Com {
    fn start() -> io::Result<Self> {
        let how = COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE;
        // SAFETY: the first parameter has to be null, and `how` fits a thread that nothing used before.
        let result = unsafe { CoInitializeEx(ptr::null(), how.cast_unsigned()) };
        check(result).map(|()| Self)
    }
}

impl Drop for Com {
    fn drop(&mut self) {
        // SAFETY: it belongs to the `CoInitializeEx` that succeeded on this thread.
        unsafe { CoUninitialize() };
    }
}

/// Opens an `https` address with the user's program for it.
pub(super) fn open_address(address: &str) -> io::Result<()> {
    let address = wide(OsStr::new(address))?;
    execute(&mut SHELLEXECUTEINFOW {
        lpFile: address.as_ptr(),
        ..SHELLEXECUTEINFOW::default()
    })
}

/// Opens the folder `path` in the Explorer. It is given as what the shell found there and with the verb for
/// folders, never as text: Windows would try `path.exe` too.
pub(super) fn open_folder(path: &Path) -> io::Result<()> {
    let item = Item::at(path)?;
    let verb = wide(OsStr::new("explore"))?;
    execute(&mut SHELLEXECUTEINFOW {
        fMask: SEE_MASK_IDLIST,
        lpVerb: verb.as_ptr(),
        lpIDList: item.0.cast(),
        ..SHELLEXECUTEINFOW::default()
    })
}

/// Opens the folder that holds `path`, with `path` selected.
pub(super) fn select(path: &Path) -> io::Result<()> {
    let item = Item::at(path)?;
    // SAFETY: `item` is whole and alive; with no children given it is the one to select.
    check(unsafe { SHOpenFolderAndSelectItems(item.0, 0, ptr::null(), 0) })
}

fn execute(what: &mut SHELLEXECUTEINFOW) -> io::Result<()> {
    what.cbSize = u32::try_from(size_of::<SHELLEXECUTEINFOW>()).map_err(io::Error::other)?;
    // This thread ends right after, so it has to be done by then; and the daemon shows no message of Windows'.
    what.fMask |= SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI;
    what.nShow = SW_SHOWNORMAL;
    // What it starts would otherwise be in this program's folder, and keep it from being updated.
    let folder = wide(system_folder()?.as_os_str())?;
    what.lpDirectory = folder.as_ptr();
    // SAFETY: the size is that of the structure, and what its fields point to outlives the call.
    if unsafe { ShellExecuteExW(what) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Something as the shell knows it.
struct Item(*mut ITEMIDLIST);

impl Item {
    fn at(path: &Path) -> io::Result<Self> {
        let path = wide(path.as_os_str())?;
        let mut item = ptr::null_mut();
        // SAFETY: `path` ends with a zero, `item` takes what the call makes, and the rest may be null.
        let result = unsafe {
            SHParseDisplayName(
                path.as_ptr(),
                ptr::null_mut(),
                &raw mut item,
                0,
                ptr::null_mut(),
            )
        };
        check(result)?;
        Ok(Self(item))
    }
}

impl Drop for Item {
    fn drop(&mut self) {
        // SAFETY: the shell made it with COM's memory, and gave it to us.
        unsafe { CoTaskMemFree(self.0.cast()) };
    }
}

/// What COM's result says: below zero it failed, and `0x8007…` holds one of Windows' own errors.
fn check(result: i32) -> io::Result<()> {
    if result >= 0 {
        return Ok(());
    }
    let bits = result.cast_unsigned();
    if bits >> 16 == 0x8007 {
        Err(io::Error::from_raw_os_error((bits & 0xFFFF).cast_signed()))
    } else {
        Err(io::Error::other(format!("the shell's error {bits:#010X}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_result_of_com_is_read() {
        assert!(check(0).is_ok() && check(1).is_ok());
        let missing = check(0x8007_0002_u32.cast_signed()).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        let other = check(0x8000_4005_u32.cast_signed()).unwrap_err();
        assert_eq!(other.to_string(), "the shell's error 0x80004005");
    }

    #[tokio::test]
    async fn the_shell_finds_what_is_there_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let there = dir.path().to_owned();
        let missing = dir.path().join("missing");
        let limit = Duration::from_secs(60);
        ask(limit, move || Item::at(&there).map(drop))
            .await
            .unwrap();
        let answer = ask(limit, move || Item::at(&missing).map(drop)).await;
        assert!(matches!(answer, Err(Unasked::Failed(_))), "{answer:?}");
    }

    #[tokio::test]
    async fn a_shell_that_hangs_is_not_waited_for() {
        let (_hold, held) = std::sync::mpsc::channel::<()>();
        let answer = ask(Duration::from_millis(50), move || {
            // Until the test is over.
            let _ = held.recv();
            Ok(())
        })
        .await;
        assert!(matches!(answer, Err(Unasked::TimedOut)), "{answer:?}");
    }
}
