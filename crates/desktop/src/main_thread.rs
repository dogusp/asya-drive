//! The first thread of the program. On a Mac it belongs to the system, which draws and hears of the user there
//! alone; on Windows it hears of the end of the session; on Linux it is a thread like any other.

#[cfg(not(target_os = "linux"))]
pub use crate::sys::main_thread::on_a_thread_beside;

/// Does `work` and gives what it returns. On Windows and a Mac this keeps the program's first thread free for the
/// system, and `quit` is called when the system wants the program to end; on Linux a signal says so.
#[cfg(target_os = "linux")]
pub fn on_a_thread_beside<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
    quit: impl Fn() + 'static,
) -> T {
    drop(quit);
    work()
}
