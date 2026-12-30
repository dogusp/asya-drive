//! The system's own choosers, on Windows and a Mac, which Qt opens on its thread (`cpp/file_chooser.cpp`).

use tracing::info;
use zbus::Connection;

use super::{Asked, CLIENT_FILES, PATIENCE, Question};
use crate::bridge::file_chooser::{self, Kind, Shown};

/// Opens the system's chooser and waits for the user. It is closed when it was open too long, and at `stop`.
pub(super) async fn ask(
    _: &Connection,
    question: Question,
    stop: impl Future<Output = ()>,
) -> Asked {
    let filters: Vec<String> = match question {
        Question::ClientFile => CLIENT_FILES
            .iter()
            .map(|(name, pattern)| format!("{name} ({pattern})"))
            .collect(),
        Question::Folder(_) | Question::Several { .. } | Question::NewFile(_) => Vec::new(),
    };
    let (kind, start) = match &question {
        Question::Folder(from)
        | Question::Several {
            folders: true,
            from,
        } => (Kind::Folder, from.as_deref()),
        Question::Several {
            folders: false,
            from,
        } => (Kind::Files, from.as_deref()),
        Question::ClientFile => (Kind::File, None),
        Question::NewFile(name) => (Kind::NewFile, Some(name.as_str())),
    };
    let shown = file_chooser::show(
        kind,
        question.title(),
        question.accept(),
        start.unwrap_or_default(),
        &filters,
    );
    // Dropped, it closes.
    tokio::select! {
        biased;
        shown = shown => match shown {
            Shown::Chosen(addresses) => Asked::Chosen(addresses),
            Shown::Closed => Asked::Closed,
            Shown::Failed => {
                info!("the system's file chooser did not open");
                Asked::Failed
            }
        },
        // Whichever comes first.
        _ = tokio::time::timeout(PATIENCE, stop) => Asked::Closed,
    }
}
