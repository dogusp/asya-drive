//! Windows and macOS have no journal.

/// Whether standard error is connected to the journal.
pub(crate) fn stderr_is_journal() -> bool {
    false
}
