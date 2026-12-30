//! One window for each session of a user, without a bus: the first one has a place where only the user's own programs
//! get in, and a later start asks it there to show itself (DESIGN §4.1).
//!
//! What is said there is one letter each way: the start asks, and the window answers once it shows itself. No answer
//! before the end means that it is closing.

use std::{future::Future, io, time::Duration};

use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    task::JoinHandle,
};

use super::{
    is_same_place,
    sys::{
        place::{Listener, Place, letters},
        process::{Process, let_come_forward, this_program},
    },
};

/// What a start says, and the window when it shows itself.
const SHOW: u8 = b'S';

/// How long a start may take to say what it wants: it has nothing else to do.
const QUESTION_TIMEOUT: Duration = Duration::from_secs(5);

/// The wait after a start could not be let in: a failure that stays does not keep a processor busy.
const AGAIN_AFTER: Duration = Duration::from_millis(100);

/// Why the window that is there was not asked, or did not show itself.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum NotShown {
    /// There is none.
    #[error("no window is open")]
    NoWindow,
    /// What answers in its place is another program, or another user's. Nothing was said to it.
    #[error("what answers in the window's place is not Asya Drive's window")]
    NotOurs,
    /// It is closing.
    #[error("the window is closing")]
    Closing,
    /// The place could not be used.
    #[error("the window's place cannot be reached")]
    Unreachable(#[from] io::Error),
}

/// The first window's hold on its place, until it is let go of or dropped.
#[derive(Debug)]
#[must_use = "dropping it lets another window be the first"]
pub struct FirstWindow {
    listening: Option<JoinHandle<()>>,
}

impl FirstWindow {
    /// Takes `place`; `None` when another window has it. From then on `show` is called for each later start, and says
    /// whether the window shows itself.
    ///
    /// # Errors
    ///
    /// When the place cannot be made.
    pub async fn claim<F, S>(place: &Place, show: F) -> io::Result<Option<Self>>
    where
        F: Fn() -> S + Send + Sync + 'static,
        S: Future<Output = bool> + Send,
    {
        let Some(mut listener) = Listener::claim(place).await? else {
            return Ok(None);
        };
        let listening = tokio::spawn(async move {
            loop {
                match listener.accept().await {
                    // One after the other: each is over in a moment, and they all want the same.
                    Ok((stream, _)) => {
                        let mut start = match letters(stream) {
                            Ok(start) => start,
                            Err(error) => {
                                tracing::debug!(%error, "a start could not be heard");
                                continue;
                            }
                        };
                        let asked = tokio::time::timeout(QUESTION_TIMEOUT, start.read_u8()).await;
                        if matches!(asked, Ok(Ok(SHOW))) && show().await {
                            // One that did not wait for it has nobody to tell.
                            let _ = start.write_u8(SHOW).await;
                            let _ = start.flush().await;
                        }
                    }
                    Err(error) => {
                        tracing::debug!(%error, "a start was not let in");
                        tokio::time::sleep(AGAIN_AFTER).await;
                    }
                }
            }
        });
        Ok(Some(Self {
            listening: Some(listening),
        }))
    }

    /// Lets go of the place: when this returns another window can have it.
    pub async fn release(&mut self) {
        if let Some(listening) = self.listening.take() {
            listening.abort();
            // It ends with "cancelled".
            let _ = listening.await;
        }
    }
}

impl Drop for FirstWindow {
    fn drop(&mut self) {
        if let Some(listening) = &self.listening {
            listening.abort();
        }
    }
}

/// Asks the window at `place` to show itself, once it is certain that it is this very program run by this user, and
/// waits until it does. On Windows it may take the focus then, which this start has from the user. It has no bound of
/// its own.
///
/// # Errors
///
/// [`NotShown`].
pub async fn show_first_window(place: &Place) -> Result<(), NotShown> {
    let (stream, process) = place.open().await?.ok_or(NotShown::NoWindow)?;
    let process = process?;
    if !is_this_program(&process)? {
        return Err(NotShown::NotOurs);
    }
    let_come_forward(&process);
    let mut window = letters(stream)?;
    let said = async {
        window.write_u8(SHOW).await?;
        window.flush().await?;
        window.read_u8().await
    };
    match said.await {
        Ok(SHOW) => Ok(()),
        Ok(_) | Err(_) => Err(NotShown::Closing),
    }
}

fn is_this_program(process: &Process) -> io::Result<bool> {
    Ok(process.is_ours() && is_same_place(process.program(), &this_program()?))
}

#[cfg(test)]
mod tests {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    };

    use super::*;

    #[tokio::test]
    async fn a_later_start_shows_the_first_window_and_takes_its_place_when_it_is_gone() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::for_tests(folder.path());
        let nobody = show_first_window(&place).await;
        assert!(matches!(nobody, Err(NotShown::NoWindow)), "{nobody:?}");

        let shown = Arc::new(AtomicUsize::new(0));
        let open = Arc::new(AtomicBool::new(true));
        let (count, is_open) = (Arc::clone(&shown), Arc::clone(&open));
        let mut first = FirstWindow::claim(&place, move || {
            let (count, is_open) = (Arc::clone(&count), Arc::clone(&is_open));
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                is_open.load(Ordering::SeqCst)
            }
        })
        .await
        .unwrap()
        .unwrap();
        show_first_window(&place).await.unwrap();
        show_first_window(&place).await.unwrap();
        assert_eq!(shown.load(Ordering::SeqCst), 2);
        let second = FirstWindow::claim(&place, || async { true }).await.unwrap();
        assert!(second.is_none(), "there is one already");

        open.store(false, Ordering::SeqCst);
        let closing = show_first_window(&place).await;
        assert!(matches!(closing, Err(NotShown::Closing)), "{closing:?}");

        first.release().await;
        let next = FirstWindow::claim(&place, || async { true }).await.unwrap();
        assert!(next.is_some(), "the first one let go of it");
    }

    #[tokio::test]
    async fn one_that_says_something_else_shows_nothing_and_holds_nobody_up() {
        let folder = tempfile::tempdir().unwrap();
        let place = Place::for_tests(folder.path());
        let shown = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&shown);
        let _first = FirstWindow::claim(&place, move || {
            let count = Arc::clone(&count);
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                true
            }
        })
        .await
        .unwrap()
        .unwrap();
        let (stream, _) = place.open().await.unwrap().unwrap();
        let mut other = letters(stream).unwrap();
        other.write_u8(b'?').await.unwrap();
        assert!(other.read_u8().await.is_err());
        // And one that goes without a word.
        drop(place.open().await.unwrap());
        show_first_window(&place).await.unwrap();
        assert_eq!(shown.load(Ordering::SeqCst), 1);
    }
}
