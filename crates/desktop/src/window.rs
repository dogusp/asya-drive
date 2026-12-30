//! Asya Drive's own window, for a click in the tray or on a notification: an open one comes to the front, and
//! without one it is started.
//!
//! Linux asks the open window over the bus. On Windows and macOS the program is started either way: a second one
//! finds the first, hands over to it and ends (`single_instance` in the app).

pub use crate::sys::window::*;
