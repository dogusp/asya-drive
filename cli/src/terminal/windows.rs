//! The terminal of Windows.

use std::{
    io::{self, Write as _},
    os::windows::io::AsHandle,
};

use asya_drive_portable::windows::{hide_typing, show_typing};

/// While this lives, the terminal shows nothing of what is typed.
pub(super) struct Hidden<Handle: AsHandle> {
    terminal: Handle,
    before: u32,
}

impl<Handle: AsHandle> Hidden<Handle> {
    pub(super) fn new(terminal: Handle) -> io::Result<Self> {
        let before = hide_typing(terminal.as_handle())?;
        Ok(Self { terminal, before })
    }
}

impl<Handle: AsHandle> Drop for Hidden<Handle> {
    fn drop(&mut self) {
        show_typing(self.terminal.as_handle(), self.before);
        // The end of the line was not shown either. Nothing can be done when nobody looks any more.
        let _ = io::stderr().lock().write_all(b"\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_is_no_terminal() {
        assert!(Hidden::new(tempfile::tempfile().unwrap()).is_err());
    }
}
