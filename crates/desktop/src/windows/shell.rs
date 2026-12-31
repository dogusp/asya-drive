//! Windows' shell: opening what has a program for it, and showing things in the Explorer. Each `unsafe`
//! block is one call, with what it is given alive around it.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    ptr,
    sync::{Mutex, PoisonError},
    time::{Duration, Instant},
};

use asya_drive_portable::windows::{system_folder, wide};
use tokio::sync::oneshot;
use windows::{
    Win32::{
        Foundation::VARIANT_BOOL,
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance},
            Ole::READYSTATE_COMPLETE,
            Variant::{InitVariantFromBuffer, VARIANT},
        },
        UI::Shell::{
            ILGetSize, IShellWindows, IWebBrowser2, SWC_EXPLORER, SWFO_INCLUDEPENDING,
            SWFO_NEEDDISPATCH, ShellWindowFindWindowOptions, ShellWindows,
        },
    },
    core::{HRESULT, Interface as _},
};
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

/// How long the Explorer needs at most from being told to open a folder until its window is among the shell's: for so
/// long nobody can tell that the window is on its way, but whoever opened it.
const OPENS_WITHIN: Duration = Duration::from_secs(5);
/// How long a window that is being opened is waited for: well below the time the shell has for all of it.
const LONGEST_WAIT: Duration = Duration::from_secs(8);
/// How often it is looked for.
const LOOKS_EVERY: Duration = Duration::from_millis(100);

/// `E_PENDING`: the window that was looked for is about to open
/// ([`FindWindowSW`](https://learn.microsoft.com/en-us/windows/win32/api/exdisp/nf-exdisp-ishellwindows-findwindowsw)).
const PENDING: HRESULT = HRESULT(0x8000_000A_u32.cast_signed());

/// The folder that the Explorer was last told to open a window for, and when.
static OPENED: Mutex<Option<(PathBuf, Instant)>> = Mutex::new(None);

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
    })?;
    is_opened(path);
    Ok(())
}

/// Opens the folder that holds `path`, with `path` selected.
///
/// `SHOpenFolderAndSelectItems` never comes back when it is called while the Explorer is still opening a window for
/// the same folder. So such a window is waited for first.
pub(super) fn select(path: &Path) -> io::Result<()> {
    let item = Item::at(path)?;
    if let Some(folder) = path.parent() {
        wait_for_window(folder);
        is_opened(folder);
    }
    // SAFETY: `item` is whole and alive; with no children given it is the one to select.
    check(unsafe { SHOpenFolderAndSelectItems(item.0, 0, ptr::null(), 0) })
}

/// Writes down that the Explorer was told to open `folder` just now.
fn is_opened(folder: &Path) {
    let mut opened = OPENED.lock().unwrap_or_else(PoisonError::into_inner);
    *opened = Some((folder.to_owned(), Instant::now()));
}

/// When the Explorer was told to open `folder`, if that was the last one.
fn opened_at(folder: &Path) -> Option<Instant> {
    let opened = OPENED.lock().unwrap_or_else(PoisonError::into_inner);
    let (path, at) = opened.as_ref()?;
    (path == folder).then_some(*at)
}

/// What the shell knows of a window for a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Window {
    /// It has none.
    None,
    /// It is being opened, or still reads the folder.
    Opening,
    /// It is there.
    Open,
}

impl Window {
    /// Whether to look again in a moment. The folder was opened `opened` ago, when that is known, and the window was
    /// waited for since `waited`.
    fn is_waited_for(self, opened: Option<Duration>, waited: Duration) -> bool {
        match self {
            Self::None => opened.is_some_and(|ago| ago < OPENS_WITHIN),
            Self::Opening => waited < LONGEST_WAIT,
            Self::Open => false,
        }
    }
}

/// Waits until no window for `folder` is being opened any more, but not for ever. When the shell does not say, the time
/// since the folder was opened from here decides alone.
fn wait_for_window(folder: &Path) {
    let since = Instant::now();
    let opened = opened_at(folder);
    let windows = Windows::of(folder);
    if let Err(error) = &windows {
        tracing::debug!(%error, "the shell does not list its windows");
    }
    loop {
        let window = windows.as_ref().map_or(Window::None, Windows::look);
        let opened = opened.map(|at| at.elapsed());
        if !window.is_waited_for(opened, since.elapsed()) {
            return;
        }
        std::thread::sleep(LOOKS_EVERY);
    }
}

/// The shell's list of its windows, and the folder looked for in it.
struct Windows {
    list: IShellWindows,
    folder: VARIANT,
}

impl Windows {
    fn of(folder: &Path) -> io::Result<Self> {
        let item = Item::at(folder)?;
        // SAFETY: COM runs on this thread, and the class is one of Windows' own.
        let list = unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL) };
        // SAFETY: the shell made `item`, which is whole and alive.
        let size = unsafe { ILGetSize(Some(item.0.cast())) };
        // SAFETY: `item` has `size` bytes, which the call copies.
        let folder = unsafe { InitVariantFromBuffer(item.0.cast(), size) };
        Ok(Self {
            list: list.map_err(io::Error::other)?,
            folder: folder.map_err(io::Error::other)?,
        })
    }

    fn look(&self) -> Window {
        let (root, mut handle) = (VARIANT::default(), 0);
        // SAFETY: all of it is alive until the call is over; the second has to be empty.
        let found = unsafe {
            self.list.FindWindowSW(
                &raw const self.folder,
                &raw const root,
                SWC_EXPLORER,
                &raw mut handle,
                ShellWindowFindWindowOptions(SWFO_NEEDDISPATCH.0 | SWFO_INCLUDEPENDING.0),
            )
        };
        let window = match found {
            Ok(window) => window,
            Err(error) if error.code() == PENDING => return Window::Opening,
            // There is none: the call succeeds with nothing then.
            Err(_) => return Window::None,
        };
        let Ok(window) = window.cast::<IWebBrowser2>() else {
            return Window::Open;
        };
        // SAFETY: calls without parameters on a window that is held.
        let (is_busy, state) = unsafe { (window.Busy(), window.ReadyState()) };
        let is_busy = is_busy.is_ok_and(VARIANT_BOOL::as_bool);
        if is_busy || state.is_ok_and(|state| state != READYSTATE_COMPLETE) {
            Window::Opening
        } else {
            Window::Open
        }
    }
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

    #[test]
    fn a_window_that_is_being_opened_is_waited_for_and_not_for_ever() {
        let [zero, second] = [0, 1].map(Duration::from_secs);
        assert!(!Window::None.is_waited_for(None, zero));
        // Opened from here a moment ago, so it is on its way though nobody lists it.
        assert!(Window::None.is_waited_for(Some(second), zero));
        assert!(!Window::None.is_waited_for(Some(OPENS_WITHIN), zero));
        assert!(Window::Opening.is_waited_for(None, second));
        assert!(!Window::Opening.is_waited_for(Some(second), LONGEST_WAIT));
        assert!(!Window::Open.is_waited_for(Some(zero), zero));
        assert!(OPENS_WITHIN < LONGEST_WAIT);
    }

    #[test]
    fn only_the_last_folder_that_was_opened_is_remembered() {
        let (one, other) = (Path::new(r"C:\one"), Path::new(r"C:\other"));
        is_opened(one);
        assert!(opened_at(one).is_some() && opened_at(other).is_none());
        is_opened(other);
        assert!(opened_at(one).is_none() && opened_at(other).is_some());
    }

    /// Nothing is opened for this: no window shows a folder that was made just now.
    #[tokio::test]
    async fn a_folder_without_a_window_is_not_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().to_owned();
        let answer = ask(Duration::from_secs(60), move || {
            let windows = Windows::of(&folder)?;
            assert_eq!(windows.look(), Window::None);
            Ok(())
        });
        answer.await.unwrap();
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
