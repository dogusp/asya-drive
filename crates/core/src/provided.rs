//! Files on demand on macOS: the account's host on one side, Apple's File Provider through `asya-drive-file-provider`
//! on the other (ARCHITECTURE §7). What [`mounted`](crate::mounted) and `on_demand::mount` are on Linux.
//!
//! macOS keeps the folder the user sees, below `~/Library/CloudStorage`, and it is there whether Asya Drive runs or not:
//! without us it shows what it has a copy of. So the end of a run only ends the link. The folder goes when
//! [`forget`](Means::forget) is called, before the files of an account move elsewhere, and then only once macOS has
//! told us everything that programs did in it.
//!
//! Beside the storage folder `X` are `X-incoming`, where contents wait until they are a file's, and `X-index`, by which
//! numbers macOS knows the files. Losing the index loses nothing: macOS offers everything it has anew. `X-going` is there
//! from before macOS removes its folder until the account file says what macOS kept: should we end in between, the user
//! is told all the same.
//!
//! What macOS knows the folder by, and what Finder calls it, comes from the storage folder: that stays where it is as long
//! as there is one, while the place the user sees is only known once macOS named it.

use std::{
    collections::HashMap,
    fs::File,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::{Duration, Instant},
};

use asya_drive_engine::{FileKey, Needed, NoContent, OnlineMark, Placeholders, Sink, Standing};
use asya_drive_file_provider::{
    Contents, Held, Storage, View,
    macos::{self, Failed, Link, System, Why},
};
use asya_drive_ipc::{
    BoxFuture,
    types::{FilesUnavailable, WhenOpened, WhenOpenedResult},
};
use asya_drive_log::chain;
use asya_drive_watch::{Options, Update, Watcher};
use sha2::{Digest as _, Sha256};
use tokio::sync::{oneshot, watch};
use tracing::{debug, info, warn};

use crate::on_demand::{Fetch, Going, Kept, Means, NotShown, Show, Shown};

/// How long macOS may take to add or remove a folder.
const ANSWERS_WITHIN: Duration = Duration::from_secs(60);
/// How long it may take to tell us what programs did, before their folder goes.
const TELLS_WITHIN: Duration = Duration::from_secs(120);
/// The storage folder is looked at this often though nothing was heard: what is always kept changes no file.
const LOOK: Duration = Duration::from_secs(60);
/// How soon it is looked at again for something that was not where it had been.
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// How often it is looked whether the user turned a folder on: they do it in Finder and look here right after.
const LOOK_FOR_THE_USER: Duration = Duration::from_secs(2);
/// How often downloads and the link are looked after.
const TICK: Duration = Duration::from_secs(5);
/// A download of which nothing came for this long ends.
const SILENT: Duration = Duration::from_secs(60);

/// How long downloads may take to end, before the folder counts as no longer shown.
const ENDS_WITHIN: Duration = Duration::from_secs(30);

/// Told which files macOS gave up its copies of, by their paths in the storage folder: the user chose "Remove Download"
/// in Finder, or the disk got full. Their space is to be given back here too, as if the user had asked for it in the
/// window.
type Freed = Box<dyn Fn(Vec<PathBuf>) + Send + Sync>;

/// Files on demand through the File Provider.
pub(crate) struct FileProvider {
    /// This computer's name, for the names of second versions.
    device: String,
    /// What was shown and is not any more, by its storage folder: macOS may still have something to tell of it.
    resting: Rested,
    /// The folders the user has yet to turn on, by their storage folder.
    waiting: Mutex<HashMap<PathBuf, Waiting>>,
}

/// Looks whether the user turned a folder on, for as long as it is kept.
struct Waiting(tokio::task::AbortHandle);

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.abort();
    }
}

type Rested = Arc<Mutex<HashMap<PathBuf, Resting>>>;

/// What was shown and is not any more.
#[derive(Clone)]
struct Resting {
    parts: Arc<Parts>,
    /// Its link did not end: something may still be written for macOS, and until that is over nobody else has the files.
    stuck: Option<Arc<Link>>,
}

impl Resting {
    /// Ends the link, if that is still to be done. **This blocks.**
    fn end(&mut self) -> Result<(), String> {
        if let Some(link) = &self.stuck {
            link.close().map_err(|error| error.to_string())?;
            if !self.parts.storage.end(ENDS_WITHIN) {
                return Err("a download into this folder does not end".to_owned());
            }
            self.stuck = None;
        }
        Ok(())
    }
}

/// What rests for `storage`, if anything, once nobody writes into its files any more. An error while somebody does: it
/// rests on then.
async fn at_rest(resting: &Rested, storage: &Path) -> Result<Option<Arc<Parts>>, String> {
    let Some(mut rests) = held(resting).get(storage).cloned() else {
        return Ok(None);
    };
    if rests.stuck.is_some() {
        let ended = tokio::task::spawn_blocking(move || rests.end().map(|()| rests)).await;
        rests = ended.map_err(|error| error.to_string())??;
        held(resting).insert(storage.to_owned(), rests.clone());
    }
    Ok(Some(rests.parts))
}

/// What one folder is made of.
struct Parts {
    id: String,
    storage: Arc<Storage>,
    view: Arc<View>,
}

fn held<T>(lock: &Mutex<T>) -> MutexGuard<'_, T> {
    lock.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What macOS knows the folder by whose files are in `storage`.
fn domain(storage: &Path) -> String {
    let hash = Sha256::digest(storage.as_os_str().as_encoded_bytes());
    let mut half = [0; 16];
    half.copy_from_slice(&hash[..16]);
    format!("{:032x}", u128::from_be_bytes(half))
}

/// What Finder calls that folder. macOS puts the name of the app before it, with a hyphen between.
fn name(storage: &Path) -> String {
    let name = storage.file_name().unwrap_or_default().to_string_lossy();
    if name.is_empty() { "Asya Drive" } else { &name }.to_owned()
}

/// `storage` with `end` after its name: beside it, on the same disk.
fn beside(storage: &Path, end: &str) -> PathBuf {
    let mut name = storage.file_name().unwrap_or_default().to_owned();
    name.push(end);
    storage.with_file_name(name)
}

/// Waits for what macOS answers.
async fn answer(
    limit: Duration,
    ask: impl FnOnce(Box<dyn FnOnce(Result<Option<String>, Failed>) + Send>),
) -> Result<Option<String>, Failed> {
    let (sender, answer) = oneshot::channel();
    ask(Box::new(move |answer| {
        // Nobody may wait any more.
        let _ = sender.send(answer);
    }));
    match tokio::time::timeout(limit, answer).await {
        Ok(Ok(answer)) => answer,
        _ => Err(Failed {
            why: Why::Other,
            said: "it does not answer".to_owned(),
            place: None,
        }),
    }
}

fn not_shown(failed: &Failed) -> NotShown {
    NotShown {
        why: match failed.why {
            Why::TurnedOff => FilesUnavailable::TurnedOff,
            Why::NoExtension => FilesUnavailable::NotAllowed,
            _ => FilesUnavailable::System,
        },
        details: failed.to_string(),
        command: None,
        place: failed.place.as_ref().map(PathBuf::from),
    }
}

fn of_the_system(details: String) -> NotShown {
    NotShown {
        why: FilesUnavailable::System,
        details,
        command: None,
        place: None,
    }
}

/// What a folder has while nothing of its account runs for it: programs' changes come in, and nothing is downloaded.
struct Alone {
    /// The account is there. Its database has to hear first when a content of the user's takes the place of a file that is
    /// online only, so that waits for it.
    has_account: bool,
}

impl Contents for Alone {
    fn knows(&self, _: FileKey, _: &OnlineMark) -> bool {
        false
    }

    fn cutting(&self, _: FileKey, _: &OnlineMark) -> Result<(), NoContent> {
        if self.has_account {
            Err(NoContent::Offline)
        } else {
            // Nobody has to hear of it, and what the user wrote must not be left behind.
            Ok(())
        }
    }

    fn was_cut(&self, _: FileKey, _: bool) {}

    fn fetch(&self, _: Needed, sink: Box<dyn Sink>) {
        sink.fail(NoContent::Offline);
    }

    fn state(&self, _: &Path) -> Option<Standing> {
        None
    }
}

/// Opens what the folder with the files in `storage` is made of. With `is_new` macOS has no copy of anything yet. **This
/// blocks.**
fn open(
    storage: &Path,
    device: String,
    contents: Arc<dyn Contents>,
    freed: Freed,
    is_new: bool,
) -> Result<Parts, String> {
    let id = domain(storage);
    let incoming = beside(storage, "-incoming");
    let opened = Storage::open(storage, &incoming, contents, &macos::to_trash);
    let opened = opened.map_err(|error| format!("the folder of the files: {error}"))?;
    let view = View::open(
        Arc::clone(&opened),
        &beside(storage, "-index"),
        Arc::new(System::new(&id)),
        device,
        freed,
    );
    let view = view.map_err(|error| chain(&error))?;
    if is_new {
        view.has_a_new_folder().map_err(|error| chain(&error))?;
    }
    Ok(Parts {
        id,
        storage: opened,
        view,
    })
}

/// Deletes what was kept beside `storage` for a folder that is gone. **This blocks.**
fn clear_beside(storage: &Path) {
    let index = beside(storage, "-index");
    // SQLite's own files are beside it.
    for end in ["", "-wal", "-shm", "-journal"] {
        let mut path = index.clone().into_os_string();
        path.push(end);
        if let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            warn!(%error, "what macOS knew the files of a folder by stays on the disk");
        }
    }
    // Only while it is empty: what is in it goes to the trash the next time.
    if let Err(error) = std::fs::remove_dir(beside(storage, "-incoming"))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        warn!(%error, "something that was deleted or replaced stays beside the files");
    }
}

/// The note that macOS is about to remove the folder of `storage`.
fn going(storage: &Path) -> PathBuf {
    beside(storage, "-going")
}

/// Writes that note, so that it is on the disk when this returns. **This blocks.**
fn note_going(storage: &Path) -> std::io::Result<()> {
    let note = going(storage);
    File::create(&note)?.sync_all()?;
    note.parent()
        .map_or(Ok(()), |above| File::open(above)?.sync_all())
}

/// Takes it away. **This blocks.**
fn forget_going(storage: &Path) {
    if let Err(error) = std::fs::remove_file(going(storage))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        warn!(%error, "the note of a folder that went stays; its user can be told of it once more");
    }
}

/// Runs work on the disk.
async fn on_disk<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| error.to_string())
}

impl FileProvider {
    pub(crate) fn new(device: String) -> Self {
        Self {
            device,
            resting: Arc::default(),
            waiting: Mutex::default(),
        }
    }

    /// Has everything here that programs did in the folder with the files in `storage`, which macOS shows, the last time at
    /// `place`. An error when that cannot be, or when something would be gone with the folder.
    async fn bring_in(
        &self,
        place: PathBuf,
        storage: &Path,
        has_account: bool,
    ) -> Result<(), String> {
        let resting = at_rest(&self.resting, storage).await?;
        // Without its account, what rests would wait for a database that is gone.
        let parts = if let Some(parts) = resting.filter(|_| has_account) {
            parts
        } else {
            // This run did not show it, as the one before was ended by force; or it is done anew.
            held(&self.resting).remove(storage);
            let (at, device) = (storage.to_owned(), self.device.clone());
            let contents = Arc::new(Alone { has_account });
            let opened = on_disk(move || open(&at, device, contents, Box::new(|_| {}), false));
            let parts = Arc::new(opened.await??);
            let resting = Resting {
                parts: Arc::clone(&parts),
                stuck: None,
            };
            held(&self.resting).insert(storage.to_owned(), resting);
            parts
        };
        let link = Link::start(&parts.id, Arc::clone(&parts.view));
        let told = answer(TELLS_WITHIN, |then| macos::settle(&parts.id, then)).await;
        let closing = Arc::clone(&link);
        let ended = tokio::task::spawn_blocking(move || closing.close()).await;
        let ended = ended.map_or_else(
            |error| Err(error.to_string()),
            |ended| ended.map_err(|error| error.to_string()),
        );
        if let Err(details) = ended {
            // Until it did, nobody else may have the files.
            if let Some(resting) = held(&self.resting).get_mut(storage) {
                resting.stuck = Some(link);
            }
            return Err(details);
        }
        match told {
            Ok(_) => {}
            // Nothing can be told while it is turned off, and leaving must stay possible: what macOS has and we do not is
            // kept by it, and the user is told where.
            Err(failed) if matches!(failed.why, Why::TurnedOff | Why::NoExtension) => {
                info!(
                    "macOS does not tell what programs did in a folder that goes, as Asya Drive is turned off"
                );
            }
            Err(failed) => return Err(failed.to_string()),
        }
        // Asked for again, it only says where the folder is.
        let name = name(storage);
        let shown = answer(ANSWERS_WITHIN, |then| macos::add(&parts.id, &name, then)).await;
        let (shown, is_named) = match shown {
            Ok(Some(shown)) => (PathBuf::from(shown), true),
            Ok(None) => (place, false),
            Err(failed) if matches!(failed.why, Why::TurnedOff | Why::NoExtension) => {
                if !place.is_dir() {
                    let view = Arc::clone(&parts.view);
                    let may_have_more = on_disk(move || view.may_have_more()).await?;
                    if may_have_more.map_err(|error| chain(&error))? {
                        // They would go with the folder, unseen.
                        return Err(TURN_ON.to_owned());
                    }
                    return Ok(());
                }
                (place, false)
            }
            Err(failed) => return Err(failed.to_string()),
        };
        let view = Arc::clone(&parts.view);
        let counted =
            tokio::task::spawn_blocking(move || view.only_in_the_copy(&shown, is_named)).await;
        let count = counted
            .map_err(|error| error.to_string())?
            .map_err(|error| chain(&error))?;
        if count > 0 {
            return Err(format!(
                "{count} links or special files are in this folder and nowhere else, as Asya Drive doesn't sync them. \
                 Move them out of the folder in Finder, and it goes on by itself"
            ));
        }
        Ok(())
    }
}

/// What the user reads when a folder can't go because nobody can look into it.
const TURN_ON: &str = "Links or special files were made in this folder and are nowhere else, as Asya Drive doesn't sync \
                       them, and macOS doesn't show the folder while Asya Drive is turned off. Turn Asya Drive on in \
                       System Settings, under Login Items & Extensions, and move them out of the folder in Finder. It \
                       goes on by itself then";

impl Means for FileProvider {
    fn possible(&self, _: &Path) -> WhenOpened {
        let result = if macos::is_in_this_app() {
            WhenOpenedResult::Possible
        } else {
            WhenOpenedResult::MacBuild
        };
        WhenOpened {
            folder_by_system: Some(true),
            ..WhenOpened::new(result)
        }
    }

    fn show(&self, what: Show) -> BoxFuture<'_, Result<Arc<dyn Shown>, NotShown>> {
        Box::pin(async move {
            let Show {
                storage,
                supply,
                ended,
                freed,
                ..
            } = what;
            // Two of them would answer macOS and write into the same files.
            at_rest(&self.resting, &storage)
                .await
                .map_err(of_the_system)?;
            held(&self.resting).remove(&storage);
            held(&self.waiting).remove(&storage);
            let id = domain(&storage);
            let known = answer(ANSWERS_WITHIN, |then| macos::find(&id, then)).await;
            let is_new = known.map_err(|failed| not_shown(&failed))?.is_none();
            let (at, device) = (storage.clone(), self.device.clone());
            let opened = tokio::task::spawn_blocking(move || {
                open(&at, device, Arc::new(supply), freed, is_new)
            });
            let parts = opened
                .await
                .map_err(|error| of_the_system(error.to_string()))?;
            let parts = Arc::new(parts.map_err(of_the_system)?);
            // Only now: from here on macOS asks, and there has to be an answer.
            let shown_at = answer(ANSWERS_WITHIN, |then| {
                macos::add(&id, &name(&storage), then);
            })
            .await;
            let place = match shown_at {
                Ok(place) => place,
                Err(failed) => {
                    if failed.why == Why::TurnedOff {
                        let waiting = tokio::spawn(turned_on(id, ended)).abort_handle();
                        held(&self.waiting).insert(storage, Waiting(waiting));
                    }
                    return Err(not_shown(&failed));
                }
            };
            let link = Link::start(&id, Arc::clone(&parts.view));
            let (stop, stopping) = watch::channel(false);
            tokio::spawn(follow(
                Arc::clone(&parts),
                Arc::clone(&link),
                storage.clone(),
                stopping,
            ));
            info!("a folder shows its files on demand");
            Ok(Arc::new(Provided {
                parts,
                link,
                stop,
                place: place.map(PathBuf::from),
                storage,
                resting: Arc::clone(&self.resting),
                ended: Mutex::new(Some(ended)),
            }) as Arc<dyn Shown>)
        })
    }

    /// Takes the folder out of Finder for good. What programs did in it is brought here first; when that cannot be done
    /// the folder stays, and so do the files.
    fn forget(&self, what: Going) -> BoxFuture<'_, Result<Option<Kept>, String>> {
        Box::pin(async move {
            let Going {
                place,
                storage,
                has_account,
            } = what;
            held(&self.waiting).remove(&storage);
            let id = domain(&storage);
            let (is_there, has_extension) =
                match answer(ANSWERS_WITHIN, |then| macos::find(&id, then)).await {
                    Ok(found) => (found.is_some(), true),
                    // Without an extension there is no folder of ours.
                    Err(failed) if failed.why == Why::NoExtension => (false, false),
                    Err(failed) => return Err(failed.to_string()),
                };
            // What is still written for macOS comes first.
            at_rest(&self.resting, &storage).await?;
            let of = storage.clone();
            let kept = if is_there {
                // Without the storage folder nothing can be brought in; what macOS has of it, it keeps.
                if storage.is_dir() {
                    self.bring_in(place, &storage, has_account).await?;
                }
                let noted = on_disk(move || note_going(&of)).await?;
                noted.map_err(|error| format!("cannot note that the folder goes: {error}"))?;
                let removed = answer(ANSWERS_WITHIN, |then| macos::remove(&id, then)).await;
                let kept = removed.map_err(|failed| failed.to_string())?;
                kept.map(|kept| Kept {
                    place: PathBuf::from(kept),
                    is_certain: true,
                })
            } else {
                // It went, and nobody wrote down what macOS had said of it; or it went with the extension, which nobody
                // could ask.
                let may_be = on_disk(move || {
                    let went_with_it = !has_extension && beside(&of, "-index").exists();
                    let is_noted = going(&of).exists();
                    if went_with_it && !is_noted {
                        note_going(&of).map(|()| true)
                    } else {
                        Ok(is_noted)
                    }
                });
                let may_be = may_be.await?;
                let may_be =
                    may_be.map_err(|error| format!("cannot note that the folder went: {error}"))?;
                may_be.then_some(Kept {
                    place,
                    is_certain: false,
                })
            };
            if kept.is_some() {
                warn!(
                    "macOS kept files that were changed and not synced, or may have; the user is told where"
                );
            }
            // The files of the index are closed with it.
            held(&self.resting).remove(&storage);
            let has_kept = kept.is_some();
            // It is only to tidy up.
            let _ = on_disk(move || {
                clear_beside(&storage);
                if !has_kept {
                    forget_going(&storage);
                }
            })
            .await;
            Ok(kept)
        })
    }

    fn forgotten(&self, storage: PathBuf) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let _ = on_disk(move || forget_going(&storage)).await;
        })
    }

    fn chooses_folder(&self) -> bool {
        true
    }
}

/// Waits until macOS has the folder `id` no longer turned off, and calls `then`, which has it shown again.
async fn turned_on(id: String, then: Box<dyn FnOnce() + Send>) {
    loop {
        tokio::time::sleep(LOOK_FOR_THE_USER).await;
        match answer(ANSWERS_WITHIN, |then| macos::find(&id, then)).await {
            Ok(Some(now)) if now == "off" => {}
            // It does not say; asked again.
            Err(_) => {}
            Ok(_) => break,
        }
    }
    info!("the user turned a folder on in Finder");
    then();
}

/// Looks at the storage folder after every change, for as long as it is shown.
async fn follow(
    parts: Arc<Parts>,
    link: Arc<Link>,
    storage: PathBuf,
    mut stopping: watch::Receiver<bool>,
) {
    let started = tokio::task::spawn_blocking(move || {
        let folder = File::open(&storage)?;
        Watcher::start(Options::new(storage), &folder).map_err(std::io::Error::other)
    });
    let mut updates = match started.await {
        Ok(Ok((watcher, updates))) => Some((watcher, updates)),
        Ok(Err(error)) => {
            warn!(%error, "a folder with files on demand is looked at now and then, not when it changes");
            None
        }
        Err(_) => None,
    };
    let mut next = Instant::now() + LOOK;
    let mut tick = tokio::time::interval(TICK);
    loop {
        let is_changed = tokio::select! {
            _ = stopping.changed() => return,
            _ = tick.tick() => {
                link.check();
                parts.storage.stop_silent(SILENT);
                // The extension gives up a question of which it hears nothing.
                parts.storage.say_it_goes_on();
                Instant::now() >= next
            }
            () = tokio::time::sleep_until(next.into()) => true,
            update = async {
                match &mut updates {
                    Some((_, updates)) => updates.next().await,
                    None => std::future::pending().await,
                }
            } => {
                if matches!(update, None | Some(Update::Stopped(_))) {
                    debug!("a folder with files on demand is not watched any more");
                    updates = None;
                }
                true
            }
        };
        if !is_changed {
            continue;
        }
        let view = Arc::clone(&parts.view);
        let looked = tokio::task::spawn_blocking(move || view.look()).await;
        next = Instant::now()
            + match looked {
                Ok(Ok(true)) => LOOK_AGAIN,
                Ok(Ok(false)) | Err(_) => LOOK,
                Ok(Err(error)) => {
                    warn!(error = %chain(&error), "macOS is not told of changes for a while");
                    LOOK
                }
            };
    }
}

/// A folder that is shown.
struct Provided {
    parts: Arc<Parts>,
    link: Arc<Link>,
    stop: watch::Sender<bool>,
    /// Where macOS shows it.
    place: Option<PathBuf>,
    storage: PathBuf,
    resting: Rested,
    ended: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Shown for Provided {
    fn place(&self) -> Option<PathBuf> {
        self.place.clone()
    }

    fn placeholders(&self) -> Arc<dyn Placeholders> {
        Arc::new(Held(Arc::clone(&self.parts.storage)))
    }

    fn fetches(&self) -> Vec<Fetch> {
        let under_way = self.parts.storage.fetches().into_iter();
        under_way
            .map(|fetch| Fetch {
                item: fetch.item,
                path: Some(fetch.path),
                // macOS does not say who opened it.
                program: None,
                size: fetch.size,
                written: fetch.written,
                since: fetch.since,
            })
            .collect()
    }

    fn stop_item(&self, item: &str) {
        self.placeholders().stop_item(item);
    }

    fn stop_fetches(&self) {
        self.parts.storage.stop_fetches();
    }

    fn end(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            // The receiver may be gone with its task.
            let _ = self.stop.send(true);
            self.parts.storage.stop_fetches();
            // Whoever opens the files next must be the only one who writes them. So it rests as one that did not end, until
            // it did.
            held(&self.resting).insert(
                self.storage.clone(),
                Resting {
                    parts: Arc::clone(&self.parts),
                    stuck: Some(Arc::clone(&self.link)),
                },
            );
            let done = at_rest(&self.resting, &self.storage).await.map(drop);
            // Whether it worked or not: macOS gets no answer from here any more, so nothing is shown. The host shows it anew
            // if it is to be, once what is still written has come to its end.
            if let Some(ended) = held(&self.ended).take() {
                ended();
            }
            done
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_is_known_by_its_storage_and_called_by_its_name() {
        let storage = Path::new("/Users/a/Library/Application Support/Asya Drive/Files/Work");
        assert_eq!(name(storage), "Work");
        assert_eq!(name(Path::new("/")), "Asya Drive");
        assert_eq!(domain(storage), domain(storage));
        assert_ne!(domain(storage), domain(Path::new("/Users/a/Work")));
        assert_eq!(domain(storage).len(), 32);
    }

    #[test]
    fn what_belongs_to_a_storage_folder_is_beside_it() {
        let storage = Path::new("/a/b.c");
        assert_eq!(beside(storage, "-index"), Path::new("/a/b.c-index"));
    }

    #[test]
    #[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
    fn only_what_is_ours_beside_a_folder_goes_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("Work");
        let at = |name: &str| dir.path().join(name);
        std::fs::create_dir(&storage).unwrap();
        std::fs::create_dir(at("Work-incoming")).unwrap();
        for name in [
            "Work-index",
            "Work-index-wal",
            "Work-index-shm",
            "Work-indexed",
        ] {
            std::fs::write(at(name), "x").unwrap();
        }
        // Something waits there for the trash.
        std::fs::write(at("Work-incoming/went"), "x").unwrap();
        clear_beside(&storage);
        assert!(storage.is_dir() && at("Work-indexed").is_file());
        assert!(!at("Work-index").exists() && !at("Work-index-wal").exists());
        assert!(at("Work-incoming/went").is_file());
        std::fs::remove_file(at("Work-incoming/went")).unwrap();
        // The note of a folder that goes outlives the rest: it has its own end.
        note_going(&storage).unwrap();
        note_going(&storage).unwrap();
        clear_beside(&storage);
        assert!(!at("Work-incoming").exists());
        assert!(at("Work-going").is_file());
        forget_going(&storage);
        forget_going(&storage);
        assert!(!at("Work-going").exists());
    }

    #[test]
    fn only_a_folder_with_an_account_waits_for_a_database() {
        let file = FileKey {
            inode: 2,
            born: None,
        };
        let mark = OnlineMark {
            id: asya_drive_engine::RemoteId::new("item"),
            version: asya_drive_engine::Version::new("v1"),
        };
        let cuts = |has_account| Alone { has_account }.cutting(file, &mark);
        assert_eq!(cuts(true), Err(NoContent::Offline));
        assert_eq!(cuts(false), Ok(()));
    }
}
