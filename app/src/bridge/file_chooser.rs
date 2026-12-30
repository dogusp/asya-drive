//! The system's own dialogs for files and folders on Windows and a Mac, in C++ (`app/cpp/file_chooser.*`), asked from any
//! thread and opened on Qt's.

use std::{
    collections::HashMap,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
};

use tokio::sync::oneshot;

#[cxx::bridge(namespace = "asya_drive")]
mod ffi {
    /// What is chosen.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ChooserKind {
        /// A folder.
        Folder,
        /// A file that is there.
        File,
        /// Several of them.
        Files,
        /// The place of a new file.
        NewFile,
    }

    /// How a chooser ended.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum ChooserEnd {
        /// With an address.
        Chosen,
        /// By the user.
        Closed,
        /// It did not open, or named nothing.
        Failed,
    }

    /// What a chooser is opened with.
    #[derive(Debug)]
    struct ChooserQuestion {
        /// Its number, told again at its end.
        id: u32,
        kind: ChooserKind,
        title: String,
        /// What its button says.
        accept: String,
        /// The folder it starts in, or the name that is proposed for a new file; empty for none.
        start: String,
        /// The kinds of file, as Qt writes them: `Name (*.pattern)`.
        filters: Vec<String>,
    }

    extern "Rust" {
        /// On the Qt thread: the chooser `id` ended, with the `file:` addresses that were chosen, one in each line.
        fn chooser_ended(id: u32, how: ChooserEnd, addresses: &str);
    }

    unsafe extern "C++" {
        include!("asya-drive/cpp/file_chooser.h");

        /// See `file_chooser.h`.
        fn post_chooser(question: ChooserQuestion) -> bool;
        /// See `file_chooser.h`.
        fn post_close_chooser(id: u32);
    }
}

pub(crate) use ffi::ChooserKind as Kind;

/// How a chooser ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shown {
    /// With these `file:` addresses.
    Chosen(Vec<String>),
    /// By the user.
    Closed,
    /// It did not open, or named nothing.
    Failed,
}

/// Those who wait for a chooser's end, by its number.
type Waiting = HashMap<u32, oneshot::Sender<Shown>>;

static WAITING: Mutex<Option<Waiting>> = Mutex::new(None);

static LAST: AtomicU32 = AtomicU32::new(0);

fn waiting() -> MutexGuard<'static, Option<Waiting>> {
    WAITING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Opens a chooser and waits for its end. It is closed when this is dropped before.
pub(crate) async fn show(
    kind: Kind,
    title: &str,
    accept: &str,
    start: &str,
    filters: &[String],
) -> Shown {
    let id = LAST.fetch_add(1, Ordering::Relaxed);
    let (told, ended) = oneshot::channel();
    waiting().get_or_insert_default().insert(id, told);
    let open = Open(id);
    let posted = ffi::post_chooser(ffi::ChooserQuestion {
        id,
        kind,
        title: title.to_owned(),
        accept: accept.to_owned(),
        start: start.to_owned(),
        filters: filters.to_vec(),
    });
    let shown = if posted {
        ended.await.unwrap_or(Shown::Failed)
    } else {
        Shown::Failed
    };
    drop(open);
    shown
}

/// A chooser that somebody waits for.
struct Open(u32);

impl Drop for Open {
    fn drop(&mut self) {
        // One that has ended is no longer there.
        if waiting()
            .as_mut()
            .and_then(|all| all.remove(&self.0))
            .is_some()
        {
            ffi::post_close_chooser(self.0);
        }
    }
}

fn chooser_ended(id: u32, how: ffi::ChooserEnd, addresses: &str) {
    let told = waiting().as_mut().and_then(|all| all.remove(&id));
    if let Some(told) = told {
        let shown = match how {
            ffi::ChooserEnd::Chosen => {
                // An encoded address has no line end in it.
                Shown::Chosen(addresses.lines().map(ToOwned::to_owned).collect())
            }
            ffi::ChooserEnd::Closed => Shown::Closed,
            _ => Shown::Failed,
        };
        // Nobody may wait any more.
        let _ = told.send(shown);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn without_a_window_nothing_is_opened_and_nobody_waits() {
        let shown = show(Kind::Folder, "Choose a folder", "Choose", "", &[]).await;
        assert_eq!(shown, Shown::Failed);
        assert!(waiting().as_ref().is_none_or(HashMap::is_empty));
        // One that nobody asked for.
        chooser_ended(u32::MAX, ffi::ChooserEnd::Closed, "");
    }
}
