//! The first thread of the program. On a Mac it belongs to the system, which draws and hears of the user there
//! alone; on the other systems it is a thread like any other.

#[cfg(target_os = "macos")]
pub use crate::sys::main_thread::on_a_thread_beside;

/// Does `work` and gives what it returns. On a Mac this keeps the program's first thread free for macOS, and `quit`
/// is called when macOS wants the program to end; on this system neither is needed.
#[cfg(not(target_os = "macos"))]
pub fn on_a_thread_beside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    quit: impl Fn() + 'static,
) -> T {
    drop(quit);
    work()
}
