//! What only macOS can do: its file provider, and the connection to our extension (`link.m`).
//!
//! The daemon connects, never the extension: a sandboxed program can reach nothing by itself, and so needs no permission
//! for it. macOS makes the connection for the app the extension belongs to and for no other program, and each end
//! checks the other's signature. An extension that was started while nobody is connected says so by a notification
//! without a content, and the daemon comes.
#![allow(
    unsafe_code,
    reason = "Apple's frameworks have no safe interface; each block says why it is sound"
)]

use std::{
    ffi::{CStr, CString, c_char, c_int, c_long, c_void},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd as _},
        unix::ffi::OsStrExt as _,
    },
    path::Path,
    sync::{
        Arc, Condvar, Mutex, OnceLock, PoisonError, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use crate::{
    message::{Ask, Asked, PROTOCOL, Refusal, Tell, Told},
    storage::held,
    view::{NotEvicted, Outside, Reply, Resolved, View},
};

pub(crate) mod times;

/// How long the system may take to give up a copy.
const EVICTED_WITHIN: Duration = Duration::from_secs(30);
/// How many questions are answered at a time.
const WORKERS: usize = 8;
/// How long the end of a link waits for answers that are just being made: longer than one of them waits for a file.
const RESTS_WITHIN: Duration = Duration::from_secs(60);
/// How long after a connection that did not come about another one is tried.
const AGAIN: Duration = Duration::from_secs(60);

type Done = extern "C" fn(*mut c_void, *const c_char, c_long, *const c_char);
type Message = extern "C" fn(*mut c_void, *const u8, usize, c_int);
type Event = extern "C" fn(*mut c_void);

unsafe extern "C" {
    fn asya_fp_find(id: *const c_char, context: *mut c_void, done: Done);
    fn asya_fp_add(id: *const c_char, name: *const c_char, context: *mut c_void, done: Done);
    fn asya_fp_remove(id: *const c_char, context: *mut c_void, done: Done);
    fn asya_fp_settle(id: *const c_char, context: *mut c_void, done: Done);
    fn asya_fp_evict(id: *const c_char, item: *const c_char, context: *mut c_void, done: Done);
    fn asya_fp_trash(path: *const c_char, context: *mut c_void, done: Done);
    fn asya_fp_signal(id: *const c_char);
    fn asya_fp_resolved(id: *const c_char);
    fn asya_fp_download(id: *const c_char, item: *const c_char);
    fn asya_fp_import_again(id: *const c_char);
    fn asya_fp_when_waiting(context: *mut c_void, waiting: Event);
    fn asya_fp_connect(
        id: *const c_char,
        version: c_long,
        context: *mut c_void,
        message: Message,
        closed: Event,
    ) -> *mut c_void;
    fn asya_fp_send(connection: *mut c_void, bytes: *const u8, length: usize, file: c_int);
    fn asya_fp_close(connection: *mut c_void);
}

/// Why the system did not do something.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Why {
    /// The user has not turned the folder on in Finder yet, or turned it off in System Settings.
    TurnedOff,
    /// The system has no extension of ours: it is not in the app, or its signature is not enough for this system.
    NoExtension,
    /// Something else.
    Other,
}

/// What the system said.
#[derive(Debug, Clone, thiserror::Error)]
#[error("macOS' file provider: {said}")]
pub struct Failed {
    /// Why.
    pub why: Why,
    /// Its error by domain and number, which name no file.
    pub said: String,
    /// Where its folder is, if macOS said so all the same.
    pub place: Option<String>,
}

type Then = Box<dyn FnOnce(Result<Option<String>, Failed>) + Send>;

fn text(name: &str) -> CString {
    // Our own names have no zero byte, and one that had would be another name without it.
    CString::new(name.replace('\0', "")).unwrap_or_default()
}

/// # Safety
///
/// `text` is null or a text that lives as long as this call.
unsafe fn owned(text: *const c_char) -> Option<String> {
    // SAFETY: what the caller promises.
    (!text.is_null()).then(|| {
        unsafe { CStr::from_ptr(text) }
            .to_string_lossy()
            .into_owned()
    })
}

extern "C" fn done(context: *mut c_void, text: *const c_char, code: c_long, error: *const c_char) {
    // SAFETY: the context is the box `call` made, and `link.m` calls back once.
    let then = unsafe { Box::from_raw(context.cast::<Then>()) };
    // SAFETY: both live as long as this call.
    let (text, error) = unsafe { (owned(text), owned(error)) };
    then(match error {
        None => Ok(text),
        Some(said) => Err(Failed {
            why: match code {
                1 => Why::TurnedOff,
                2 => Why::NoExtension,
                _ => Why::Other,
            },
            said,
            place: text,
        }),
    });
}

fn call(then: Then, start: impl FnOnce(*mut c_void, Done)) {
    start(Box::into_raw(Box::new(then)).cast(), done);
}

/// Whether macOS has the domain `id`: `then` is given a text if so, which is `"off"` while the user has not turned it on.
pub fn find(id: &str, then: Then) {
    let id = text(id);
    call(then, |context, done| {
        // SAFETY: as in `add`.
        unsafe { asya_fp_find(id.as_ptr(), context, done) };
    });
}

/// Puts what is at `path` into the user's trash. **This blocks.**
///
/// # Errors
///
/// What the system says, without the name.
pub fn to_trash(path: &Path) -> io::Result<()> {
    let path = CString::new(path.as_os_str().as_bytes())?;
    let (sender, answer) = mpsc::channel();
    let then: Then = Box::new(move |done| {
        // It is waited for right here.
        let _ = sender.send(done);
    });
    call(then, |context, done| {
        // SAFETY: `asya_fp_trash` calls `done` before it returns, and copies the path.
        unsafe { asya_fp_trash(path.as_ptr(), context, done) };
    });
    match answer.recv() {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(failed)) => Err(io::Error::other(failed.said)),
        Err(_) => Err(io::ErrorKind::BrokenPipe.into()),
    }
}

/// Shows the domain `id` in Finder as `name`. `then` is given the folder.
pub fn add(id: &str, name: &str, then: Then) {
    let (id, name) = (text(id), text(name));
    call(then, |context, done| {
        // SAFETY: both texts are copied before the call returns, and `done` takes the context once.
        unsafe { asya_fp_add(id.as_ptr(), name.as_ptr(), context, done) };
    });
}

/// Takes the domain `id` away. What programs changed and we were not told of yet is kept, and `then` is given where.
pub fn remove(id: &str, then: Then) {
    let id = text(id);
    call(then, |context, done| {
        // SAFETY: as in `add`.
        unsafe { asya_fp_remove(id.as_ptr(), context, done) };
    });
}

/// Waits until we were told of everything that programs did in the folder of `id`. An error when something of it cannot
/// come: then the folder must not go.
pub fn settle(id: &str, then: Then) {
    let id = text(id);
    call(then, |context, done| {
        // SAFETY: as in `add`.
        unsafe { asya_fp_settle(id.as_ptr(), context, done) };
    });
}

/// The system's side of one domain.
#[derive(Debug)]
pub struct System(CString);

impl System {
    /// The domain `id`.
    #[must_use]
    pub fn new(id: &str) -> Self {
        Self(text(id))
    }
}

impl Outside for System {
    fn signal(&self) {
        // SAFETY: the text lives as long as the call, which copies it.
        unsafe { asya_fp_signal(self.0.as_ptr()) };
    }

    fn resolved(&self, Resolved::Offline: Resolved) {
        // SAFETY: as above.
        unsafe { asya_fp_resolved(self.0.as_ptr()) };
    }

    fn evict(&self, id: &str) -> Result<(), NotEvicted> {
        let (sender, answer) = mpsc::channel();
        let id = text(id);
        let then: Then = Box::new(move |done| {
            // Nobody may wait any more.
            let _ = sender.send(done);
        });
        call(then, |context, done| {
            // SAFETY: as in `add`.
            unsafe { asya_fp_evict(self.0.as_ptr(), id.as_ptr(), context, done) };
        });
        match answer.recv_timeout(EVICTED_WITHIN) {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(error)) => {
                tracing::info!(%error, "macOS keeps its copy of a file");
                Err(NotEvicted)
            }
            Err(_) => Err(NotEvicted),
        }
    }

    fn download(&self, ids: Vec<String>) {
        for id in ids {
            let id = text(&id);
            // SAFETY: as in `signal`.
            unsafe { asya_fp_download(self.0.as_ptr(), id.as_ptr()) };
        }
    }

    fn import_again(&self) {
        // SAFETY: as in `signal`.
        unsafe { asya_fp_import_again(self.0.as_ptr()) };
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// The answers that are being made.
#[derive(Debug, Default)]
struct Work {
    running: usize,
    /// None is begun any more.
    is_over: bool,
}

/// Answers were still being made when the end of a link was waited for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("macOS' questions are still being answered")]
pub struct StillAtWork;

/// An open connection. Only given to `link.m`.
struct Open(*mut c_void);

// SAFETY: it is an object of `link.m`, whose functions can be called from every thread.
unsafe impl Send for Open {}

#[derive(Default)]
struct State {
    /// The connection there is, and its number.
    open: Option<(u64, Open)>,
    /// The last one that has ended.
    ended: u64,
    is_connecting: bool,
    /// The number of the last one that was begun.
    connecting: u64,
    tried: Option<Instant>,
    is_closed: bool,
}

/// The link to the extension of one domain.
pub struct Link {
    id: CString,
    view: Arc<View>,
    state: Mutex<State>,
    /// `connect` is over.
    is_connected: Condvar,
    work: Mutex<Work>,
    /// One of them ended.
    rests: Condvar,
    /// The extension has asked something since it was last connected.
    was_heard: AtomicBool,
    jobs: mpsc::Sender<Job>,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

/// What `link.m` is given for one connection.
struct Context {
    link: Arc<Link>,
    number: u64,
}

/// All that there are, for the notification of an extension that waits: it does not say whose.
static LINKS: Mutex<Vec<Weak<Link>>> = Mutex::new(Vec::new());
static LISTENS: OnceLock<()> = OnceLock::new();
/// The number of the last connection of all links. A view can have several links, one after the other, and tells what was
/// asked on each by it. None has 0.
static LAST: AtomicU64 = AtomicU64::new(0);

extern "C" fn waiting(_: *mut c_void) {
    let links: Vec<_> = held(&LINKS).iter().filter_map(Weak::upgrade).collect();
    for link in links {
        link.connect();
    }
}

extern "C" fn message(context: *mut c_void, bytes: *const u8, length: usize, file: c_int) {
    // SAFETY: `link.m` uses the context only before `closed`, which frees it.
    let context = unsafe { &*context.cast::<Context>() };
    // SAFETY: the number is a copy made for us; -1 when there is none.
    let file = (file >= 0).then(|| unsafe { File::from_raw_fd(file) });
    if bytes.is_null() {
        return;
    }
    // SAFETY: there are `length` bytes as long as this call lasts.
    let bytes = unsafe { std::slice::from_raw_parts(bytes, length) };
    context.link.hear(context.number, bytes, file);
}

extern "C" fn closed(context: *mut c_void) {
    // SAFETY: the box `connect` made; this comes once, and last.
    let context = unsafe { Box::from_raw(context.cast::<Context>()) };
    context.link.ended(context.number);
}

impl Link {
    /// Links `view` to the extension of the domain `id`, and keeps it linked.
    #[must_use]
    pub fn start(id: &str, view: Arc<View>) -> Arc<Self> {
        let (jobs, todo) = mpsc::channel::<Job>();
        let todo = Arc::new(Mutex::new(todo));
        for _ in 0..WORKERS {
            let todo = Arc::clone(&todo);
            std::thread::spawn(move || {
                loop {
                    let job = held(&todo).recv();
                    // The link is gone.
                    let Ok(job) = job else { return };
                    job();
                }
            });
        }
        let link = Arc::new(Self {
            id: text(id),
            view,
            state: Mutex::default(),
            is_connected: Condvar::new(),
            work: Mutex::default(),
            rests: Condvar::new(),
            was_heard: AtomicBool::new(false),
            jobs,
        });
        {
            let mut links = held(&LINKS);
            links.retain(|link| link.strong_count() > 0);
            links.push(Arc::downgrade(&link));
        }
        LISTENS.get_or_init(|| {
            // SAFETY: `waiting` needs no context and is there as long as the program.
            unsafe { asya_fp_when_waiting(std::ptr::null_mut(), waiting) };
        });
        link.connect();
        link
    }

    /// Connects, unless it is.
    fn connect(self: &Arc<Self>) {
        let number = {
            let mut state = held(&self.state);
            if state.is_closed || state.is_connecting || state.open.is_some() {
                return;
            }
            state.is_connecting = true;
            state.tried = Some(Instant::now());
            let number = LAST.fetch_add(1, Ordering::SeqCst) + 1;
            state.connecting = number;
            number
        };
        self.was_heard.store(false, Ordering::SeqCst);
        // Before anything can come through it.
        self.view.begins(number);
        let context = Box::into_raw(Box::new(Context {
            link: Arc::clone(self),
            number,
        }));
        let version = c_long::from(i32::try_from(PROTOCOL).unwrap_or(i32::MAX));
        // SAFETY: the text is copied. The context is used until `closed`, which comes once and frees it.
        let open = Open(unsafe {
            asya_fp_connect(self.id.as_ptr(), version, context.cast(), message, closed)
        });
        let unused = {
            let mut state = held(&self.state);
            state.is_connecting = false;
            self.is_connected.notify_all();
            if state.ended >= number || state.is_closed {
                Some(open)
            } else {
                state.open = Some((number, open));
                None
            }
        };
        match unused {
            // SAFETY: it is ours, and nobody else has it.
            Some(Open(open)) => unsafe { asya_fp_close(open) },
            None => self.view.connected(),
        }
    }

    /// To be called every few seconds: tries again when no connection came about.
    pub fn check(self: &Arc<Self>) {
        let is_due = {
            let state = held(&self.state);
            state.open.is_none() && state.tried.is_none_or(|tried| tried.elapsed() >= AGAIN)
        };
        // One that worked and ended is the system's doing: it starts the extension when it needs it, and that calls.
        if is_due && !self.was_heard.load(Ordering::SeqCst) {
            self.connect();
        }
    }

    /// Ends the connection for good. What was asked and not begun is dropped, and what was begun is waited for: once this
    /// returns nothing is written for the system any more. **This blocks.**
    ///
    /// # Errors
    ///
    /// [`StillAtWork`] when one does not end. Until it does, nobody else may have the files.
    pub fn close(&self) -> Result<(), StillAtWork> {
        held(&self.work).is_over = true;
        let open = {
            let mut state = held(&self.state);
            state.is_closed = true;
            state.open.take()
        };
        if let Some((_, Open(open))) = open {
            // SAFETY: it was taken out, so nobody else has it.
            unsafe { asya_fp_close(open) };
        }
        let rests = self
            .rests
            .wait_timeout_while(held(&self.work), RESTS_WITHIN, |work| work.running > 0);
        let (work, _) = rests.unwrap_or_else(PoisonError::into_inner);
        let is_at_rest = work.running == 0;
        drop(work);
        let last = held(&self.state).connecting;
        self.view.ends(last);
        if is_at_rest { Ok(()) } else { Err(StillAtWork) }
    }

    /// Makes one answer, unless the link is closed. Whatever happens in it, something is answered.
    fn work(&self, job: impl FnOnce(), fails: impl FnOnce()) {
        {
            let mut work = held(&self.work);
            if work.is_over {
                return;
            }
            work.running += 1;
        }
        if std::panic::catch_unwind(std::panic::AssertUnwindSafe(job)).is_err() {
            tracing::error!("a question of macOS' file provider ended by a fault");
            let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(fails));
            if failed.is_err() {
                tracing::error!(
                    "and could not even be refused; the extension stops waiting by itself"
                );
            }
        }
        held(&self.work).running -= 1;
        self.rests.notify_all();
    }

    fn ended(&self, number: u64) {
        self.view.ends(number);
        let open = {
            let mut state = held(&self.state);
            state.ended = state.ended.max(number);
            state.open.take_if(|(open, _)| *open == number)
        };
        if let Some((_, Open(open))) = open {
            // SAFETY: as in `close`.
            unsafe { asya_fp_close(open) };
        }
    }

    fn hear(self: &Arc<Self>, number: u64, bytes: &[u8], file: Option<File>) {
        let asked: Asked = match serde_json::from_slice(bytes) {
            Ok(asked) => asked,
            Err(error) => {
                tracing::error!(%error, "macOS' file provider asks something that is not understood");
                return;
            }
        };
        self.was_heard.store(true, Ordering::SeqCst);
        let link = Arc::clone(self);
        let n = asked.n;
        let reply: Reply =
            Arc::new(move |tell, file| link.send(number, &Told { n, tell }, file.as_ref()));
        if matches!(asked.ask, Ask::Finished { .. }) {
            // At once and never behind others: they may wait for just this.
            self.view.ask(number, asked, file, &reply);
            return;
        }
        let link = Arc::clone(self);
        let job = move || {
            let later = Tell::Refused {
                why: Refusal::Later,
                item: None,
            };
            let refuse = Arc::clone(&reply);
            link.work(
                || link.view.ask(number, asked, file, &reply),
                || refuse(later, None),
            );
        };
        // The workers are there as long as this is.
        let _ = self.jobs.send(Box::new(job));
    }

    fn send(&self, number: u64, told: &Told, file: Option<&File>) {
        let is_content = matches!(told.tell, Tell::Content { .. });
        let Ok(bytes) = serde_json::to_vec(told) else {
            tracing::error!("an answer to macOS' file provider cannot be written");
            return;
        };
        debug_assert_eq!(is_content, file.is_some());
        let state = held(&self.state);
        // The first question can be answered before `connect` has put the connection where it is found.
        let waited = self
            .is_connected
            .wait_timeout_while(state, Duration::from_secs(5), |state| {
                state.is_connecting && state.connecting == number
            });
        let (state, _) = waited.unwrap_or_else(PoisonError::into_inner);
        let Some((_, Open(open))) = state.open.as_ref().filter(|(open, _)| *open == number) else {
            // Whoever asked is gone; the system asks the next one again.
            return;
        };
        let file = file.map_or(-1, AsRawFd::as_raw_fd);
        // SAFETY: the connection is open as long as it is in the state, which is locked. The bytes and the file live as
        // long as the call, which copies both.
        unsafe { asya_fp_send(*open, bytes.as_ptr(), bytes.len(), file) };
    }
}

/// Whether this program is in an app that has the extension. Whether macOS takes it only shows when a domain is added.
#[must_use]
pub fn is_in_this_app() -> bool {
    let Ok(program) = std::env::current_exe().and_then(std::fs::canonicalize) else {
        return false;
    };
    // `Contents/MacOS/asya-drived` beside `Contents/PlugIns/`.
    let contents = program.parent().and_then(std::path::Path::parent);
    contents.is_some_and(|contents| {
        contents
            .join("PlugIns/AsyaDriveFileProvider.appex")
            .is_dir()
    })
}
