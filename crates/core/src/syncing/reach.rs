//! Touching folders on disks that may not answer: a disk that hangs keeps whoever looks at it for as
//! long as it likes. In each folder one look is under way at a time, however many calls wait for it, so
//! such a disk keeps one thread for each folder and not one for each call.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use tokio::{sync::watch, task::JoinError, time::Instant};

/// The looks that have not ended.
#[derive(Debug, Clone, Default)]
pub(crate) struct Looks(Arc<Mutex<HashMap<PathBuf, watch::Receiver<()>>>>);

/// The look that is under way in a folder; it ends when this is dropped, also by a panic.
struct Look {
    all: Looks,
    path: PathBuf,
    /// Nothing is ever sent: whoever waits sees it gone.
    ends: watch::Sender<()>,
}

impl Drop for Look {
    fn drop(&mut self) {
        // Before `ends` goes: whoever waited finds the place free.
        self.all.lock().remove(&self.path);
    }
}

impl Looks {
    fn lock(&self) -> MutexGuard<'_, HashMap<PathBuf, watch::Receiver<()>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Begins a look in `path`; `Err` with one to wait for when one is under way there.
    fn begin(&self, path: PathBuf) -> Result<Look, watch::Receiver<()>> {
        let mut looks = self.lock();
        if let Some(under_way) = looks.get(&path) {
            return Err(under_way.clone());
        }
        let (ends, looked) = watch::channel(());
        looks.insert(path.clone(), looked);
        Ok(Look {
            all: self.clone(),
            path,
            ends,
        })
    }

    /// Runs `work`, which looks at what is in the folder `path`, once no other look is under way there.
    /// Whoever calls this sets a limit of time; the work goes on by itself then, and keeps the place.
    ///
    /// # Errors
    ///
    /// When `work` panicked.
    pub(crate) async fn run<T: Send + 'static>(
        &self,
        path: PathBuf,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, JoinError> {
        let look = loop {
            match self.begin(path.clone()) {
                Ok(look) => break look,
                Err(mut other) => {
                    // An error, which says that it ended.
                    let _ = other.changed().await;
                }
            }
        };
        tokio::task::spawn_blocking(move || {
            let _look = look;
            work()
        })
        .await
    }

    /// Touches each of `paths`; returns those that did not answer within `limit`. Whether anything is
    /// there is for the caller to find out.
    pub(crate) async fn silent(
        &self,
        paths: impl IntoIterator<Item = PathBuf>,
        limit: Duration,
    ) -> Vec<PathBuf> {
        let deadline = Instant::now() + limit;
        let looks: Vec<_> = paths
            .into_iter()
            .map(|path| {
                let looked = match self.begin(path.clone()) {
                    Err(under_way) => under_way,
                    Ok(look) => {
                        let looked = look.ends.subscribe();
                        tokio::task::spawn_blocking(move || {
                            let _ = std::fs::metadata(&look.path);
                            drop(look);
                        });
                        looked
                    }
                };
                (path, looked)
            })
            .collect();
        let mut silent = Vec::new();
        for (path, mut looked) in looks {
            let ended = tokio::time::timeout_at(deadline, looked.changed()).await;
            if ended.is_err() {
                silent.push(path);
            }
        }
        silent
    }
}

#[cfg(test)]
impl Looks {
    /// A look in `path` that lasts until the returned sender is gone: a disk that does not answer.
    pub(crate) fn hang(&self, path: PathBuf) -> std::sync::mpsc::Sender<()> {
        let (ends, waits) = std::sync::mpsc::channel::<()>();
        let Ok(look) = self.begin(path) else {
            panic!("a look is under way there already");
        };
        tokio::task::spawn_blocking(move || {
            let _ = waits.recv();
            drop(look);
        });
        ends
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use std::path::Path;

    use super::*;

    const SHORT: Duration = Duration::from_millis(5);
    const LONG: Duration = Duration::from_secs(60);

    #[tokio::test]
    async fn a_disk_that_does_not_answer_keeps_one_thread() {
        let looks = Looks::default();
        let path = PathBuf::from("/made/up");
        let disk = looks.hang(path.clone());
        for _ in 0..3 {
            assert_eq!(
                looks.silent([path.clone()], SHORT).await,
                std::slice::from_ref(&path)
            );
            let read = looks.run(path.clone(), || ());
            assert!(tokio::time::timeout(SHORT, read).await.is_err());
            assert_eq!(looks.lock().len(), 1);
        }
        // Another disk is not held up.
        let root = PathBuf::from("/");
        assert_eq!(
            looks.silent([root.clone()], LONG).await,
            [] as [std::path::PathBuf; 0]
        );
        let is_there = looks.run(root, || Path::new("/").is_dir()).await;
        assert!(is_there.unwrap());
        // Once it answers, the next look is a new one.
        drop(disk);
        assert_eq!(
            looks.silent([path.clone()], LONG).await,
            [] as [std::path::PathBuf; 0]
        );
        assert_eq!(looks.run(path, || 7).await.unwrap(), 7);
        assert_eq!(looks.lock().len(), 0);
    }

    /// Whoever gives up leaves its look behind, and only that one.
    #[tokio::test]
    async fn a_look_nobody_waits_for_keeps_its_place() {
        let looks = Looks::default();
        let path = PathBuf::from("/made/up");
        let (ends, waits) = std::sync::mpsc::channel::<()>();
        let slow = looks.run(path.clone(), move || {
            let _ = waits.recv();
        });
        assert!(tokio::time::timeout(SHORT, slow).await.is_err());
        assert_eq!(
            looks.silent([path.clone()], SHORT).await,
            std::slice::from_ref(&path)
        );
        drop(ends);
        assert_eq!(
            looks.silent([path.clone()], LONG).await,
            [] as [std::path::PathBuf; 0]
        );
        // One that breaks leaves the place too.
        let broken = looks.run(path.clone(), || panic!("on purpose")).await;
        assert!(broken.is_err());
        assert_eq!(looks.run(path, || 7).await.unwrap(), 7);
    }
}
