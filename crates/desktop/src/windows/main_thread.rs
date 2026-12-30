//! The program's first thread on Windows: it has a window that is never shown. Windows tells only windows that the
//! user logs out, and ends the program as soon as the window has answered.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    cell::RefCell,
    panic, ptr,
    rc::Rc,
    sync::mpsc::{Receiver, Sender, channel},
    thread,
};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::LibraryLoader::GetModuleHandleW,
    UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, MSG,
        PostMessageW, PostQuitMessage, RegisterClassW, WM_APP, WM_CLOSE, WM_ENDSESSION, WNDCLASSW,
    },
};

const CLASS: &str = "AsyaDriveDaemon";
/// The work is done.
const OVER: u32 = WM_APP + 1;

thread_local! {
    /// What the window of this thread has.
    static WAITING: RefCell<Option<Rc<Waiting>>> = const { RefCell::new(None) };
}

struct Waiting {
    quit: Box<dyn Fn()>,
    over: Receiver<()>,
}

/// Does `work` on a thread of its own and gives what it returns. Meanwhile this thread hears what Windows wants:
/// `quit` is called when the user logs out or shuts the computer down, and when an installer needs the program to end.
/// `work` is then to come to its end; Windows waits for that, but not for longer than a few seconds.
///
/// # Panics
///
/// When the system gives no thread, or when `work` panics.
#[expect(
    clippy::expect_used,
    reason = "without a thread there is nothing that could go on"
)]
pub fn on_a_thread_beside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    quit: impl Fn() + 'static,
) -> T {
    let (done, over) = channel();
    let waiting = Waiting {
        quit: Box::new(quit),
        over,
    };
    WAITING.set(Some(Rc::new(waiting)));
    let window = window();
    if window.is_none() {
        tracing::warn!("no window hears of the end of the session");
    }
    let worker = thread::Builder::new()
        .name("asya-drived-main".to_owned())
        .spawn(move || {
            // Also when `work` panics: the first thread is not left waiting.
            let _over = Over { done, window };
            work()
        })
        .expect("the system gives no thread");
    if let Some(window) = window {
        let mut message = MSG::default();
        // SAFETY: `message` is one, for this thread's windows. Zero is the end, below it is an error. The window is
        // this thread's own.
        unsafe {
            while GetMessageW(&raw mut message, ptr::null_mut(), 0, 0) > 0 {
                DispatchMessageW(&raw const message);
            }
            DestroyWindow(window as HWND);
        }
    }
    let result = worker.join();
    WAITING.set(None);
    result.unwrap_or_else(|panicked| panic::resume_unwind(panicked))
}

/// Ends the first thread's waiting when it is dropped.
struct Over {
    done: Sender<()>,
    window: Option<isize>,
}

impl Drop for Over {
    fn drop(&mut self) {
        // Nobody may be waiting.
        let _ = self.done.send(());
        if let Some(window) = self.window {
            // SAFETY: the window is there until it was told this; the message holds nothing.
            unsafe { PostMessageW(window as HWND, OVER, 0, 0) };
        }
    }
}

fn named(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn window() -> Option<isize> {
    let class = named(CLASS);
    // SAFETY: the class and the window belong to this program and this thread; the names end with a zero; a class that
    // is there already is the same one.
    let window = unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let kind = WNDCLASSW {
            lpfnWndProc: Some(procedure),
            hInstance: instance,
            lpszClassName: class.as_ptr(),
            ..WNDCLASSW::default()
        };
        RegisterClassW(&raw const kind);
        // Not a window for messages alone: those do not hear of the end of the session.
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::null(),
        )
    };
    (!window.is_null()).then_some(window as isize)
}

/// Windows calls this for our window, on its thread.
unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wide: WPARAM,
    long: LPARAM,
) -> LRESULT {
    let waiting = WAITING.with_borrow(Option::clone);
    match (message, waiting) {
        // Zero: another program did not let the session end.
        (WM_ENDSESSION, Some(waiting)) if wide != 0 => {
            (waiting.quit)();
            // The program is ended once this returns.
            let _ = waiting.over.recv();
            0
        }
        // From an installer, or from the Task Manager.
        (WM_CLOSE, Some(waiting)) => {
            (waiting.quit)();
            0
        }
        (OVER, _) => {
            // SAFETY: it takes a number.
            unsafe { PostQuitMessage(0) };
            0
        }
        // SAFETY: what we do not handle is Windows' to handle.
        _ => unsafe { DefWindowProcW(window, message, wide, long) },
    }
}

#[cfg(test)]
mod tests {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        time::Duration,
    };

    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetWindowThreadProcessId, SendMessageW,
    };

    use super::*;

    /// This program's own window: an installed Asya Drive has one too.
    fn ours() -> HWND {
        let class = named(CLASS);
        let mut window = ptr::null_mut();
        loop {
            let mut process = 0;
            // SAFETY: the name ends with a zero, and `process` is a number to write to.
            unsafe {
                window = FindWindowExW(ptr::null_mut(), window, class.as_ptr(), ptr::null());
                GetWindowThreadProcessId(window, &raw mut process);
            }
            assert!(!window.is_null(), "there is no window");
            if process == std::process::id() {
                return window;
            }
        }
    }

    /// Whether `work` was told to end by `message`, and had ended when Windows got its answer.
    fn told_by(message: u32, wide: WPARAM) -> (bool, bool) {
        let (quit, told) = channel();
        let ended = Arc::new(AtomicBool::new(false));
        let theirs = Arc::clone(&ended);
        let work = move || {
            let answered = thread::spawn(move || {
                // SAFETY: the message holds nothing.
                unsafe { SendMessageW(ours(), message, wide, 0) };
                theirs.load(Ordering::SeqCst)
            });
            let told = told.recv_timeout(Duration::from_secs(2)).is_ok();
            thread::sleep(Duration::from_millis(100));
            ended.store(true, Ordering::SeqCst);
            (told, answered)
        };
        let (told, answered) = on_a_thread_beside(work, move || {
            let _ = quit.send(());
        });
        (told, answered.join().unwrap())
    }

    // One test: they would find each other's windows.
    #[test]
    fn the_work_ends_before_the_session_does() {
        assert_eq!(on_a_thread_beside(|| 7, || ()), 7);
        assert_eq!(told_by(WM_ENDSESSION, 1), (true, true));
        assert!(!told_by(WM_ENDSESSION, 0).0);
        assert!(told_by(WM_CLOSE, 0).0);
    }
}
