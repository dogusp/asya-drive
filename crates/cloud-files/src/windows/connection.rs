//! The connection to Windows: what it asks, and the answers.
//!
//! Windows calls on threads of its own, and with a number of ours that says which connection is meant. The number is looked up
//! in a table, so a call that comes late finds nothing instead of memory that is gone.
#![allow(
    unsafe_code,
    reason = "Windows calls these functions with pointers, and is answered with structures of its own"
)]

use std::{
    collections::HashMap,
    ffi::c_void,
    fmt,
    fs::File,
    io, mem,
    path::{Path, PathBuf},
    ptr, slice,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
};

use asya_drive_portable::open_folder;
use windows_sys::Win32::{
    Foundation::{NTSTATUS, STATUS_SUCCESS},
    Storage::CloudFilters::{
        CF_CALLBACK_FETCH_DATA_FLAG_EXPLICIT_HYDRATION, CF_CALLBACK_INFO, CF_CALLBACK_PARAMETERS,
        CF_CALLBACK_REGISTRATION, CF_CALLBACK_TYPE_CANCEL_FETCH_DATA, CF_CALLBACK_TYPE_FETCH_DATA,
        CF_CALLBACK_TYPE_NONE, CF_CONNECT_FLAG_BLOCK_SELF_IMPLICIT_HYDRATION,
        CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH, CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO,
        CF_CONNECTION_KEY, CF_OPERATION_INFO, CF_OPERATION_PARAMETERS, CF_OPERATION_PARAMETERS_0,
        CF_OPERATION_PARAMETERS_0_0, CF_OPERATION_TRANSFER_DATA_FLAG_NONE,
        CF_OPERATION_TYPE_TRANSFER_DATA, CF_PROCESS_INFO,
    },
};

use super::{
    api::{api, check},
    root::{Refused, Root, path_for_windows, register, room_for},
    size,
};
use crate::{
    Contents, FetchFailed, Mark, Progress, Wanted, Why, callers,
    fetches::{Door, Fetches, Question},
    why,
};

/// A folder whose online-only files are filled when a program reads them, as long as this lives.
pub struct Connection {
    number: usize,
    pub(super) fetches: Arc<Fetches>,
    /// `None` after the end.
    open: Mutex<Option<Open>>,
}

struct Open {
    key: CF_CONNECTION_KEY,
    beating: Option<JoinHandle<()>>,
}

impl fmt::Debug for Connection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        (formatter.debug_struct("Connection"))
            .field("number", &self.number)
            .finish_non_exhaustive()
    }
}

/// A folder that is connected.
#[derive(Debug)]
pub struct Start {
    /// The connection.
    pub connection: Connection,
    /// The folder was not registered: at the first time, or because that was lost.
    pub is_new: bool,
}

/// What a call of Windows' finds by its number.
struct Known {
    fetches: Arc<Fetches>,
    /// The folder of Windows, to know its own programs.
    windows: String,
}

static NEXT: AtomicUsize = AtomicUsize::new(1);
static CONNECTIONS: Mutex<Option<HashMap<usize, Arc<Known>>>> = Mutex::new(None);

fn connections<T>(look: impl FnOnce(&mut HashMap<usize, Arc<Known>>) -> T) -> T {
    let mut all = CONNECTIONS.lock().unwrap_or_else(PoisonError::into_inner);
    look(all.get_or_insert_default())
}

impl Connection {
    /// Registers the folder of `root`, which is there, and answers for its files from now on. Contents wait in `spool`, a
    /// folder that only the user can read, until all of one is here.
    ///
    /// `before_new` is called when the folder is not registered, before it is. Unless this is its first time the registration
    /// was lost, and then **Windows has removed every online-only file**: what is gone was not deleted by anybody. The caller
    /// writes that down there, for good: at the next start it can't be seen any more. With an error nothing is registered.
    ///
    /// # Errors
    ///
    /// [`Refused`]. The folder may be registered then.
    pub fn start(
        root: &Root<'_>,
        spool: PathBuf,
        contents: Arc<dyn Contents>,
        before_new: impl FnOnce() -> io::Result<()>,
    ) -> Result<Start, Refused> {
        let folder = open_folder(root.folder)?;
        let is_new = register(root, &folder, before_new)?;
        let path = path_for_windows(&folder)?;
        let has_room = room_for(&spool, &folder)?;
        let fetches = Fetches::new(contents, spool, has_room);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let known = Known {
            fetches: Arc::clone(&fetches),
            windows: std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned()),
        };
        // Before it is connected: the first question may come at once.
        connections(|all| all.insert(number, Arc::new(known)));
        let key = connect(&path, number).inspect_err(|_| {
            connections(|all| all.remove(&number));
        })?;
        let connection = Self {
            number,
            fetches: Arc::clone(&fetches),
            open: Mutex::new(Some(Open { key, beating: None })),
        };
        let beating = thread::Builder::new().name("downloads go on".to_owned());
        // Without it, what was just connected ends again.
        let beating = beating.spawn(move || fetches.keep_beating())?;
        if let Some(open) = connection.lock().as_mut() {
            open.beating = Some(beating);
        }
        Ok(Start { connection, is_new })
    }

    fn lock(&self) -> MutexGuard<'_, Option<Open>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The downloads that are under way.
    #[must_use]
    pub fn progress(&self) -> Vec<Progress> {
        self.fetches.progress()
    }

    /// Ends the download of the item `item`, whoever waits for it.
    pub fn stop_item(&self, item: &str) {
        self.fetches.stop_item(item);
    }

    /// Ends every download. New ones may begin.
    pub fn stop_fetches(&self) {
        self.fetches.stop_all();
    }

    /// Fetches the content of the online-only file `file`, as when a program reads it, and joins a download under way. `then`
    /// is called once, on another thread, also for a file whose content is here.
    pub fn fetch(&self, file: &File, then: impl FnOnce(Result<(), FetchFailed>) + Send + 'static) {
        super::file::fetch(&self.fetches, file, Box::new(then));
    }
}

impl Connection {
    /// Ends it: programs that wait get an error, and so does everyone who reads an online-only file from now on. The folder
    /// stays registered, and every file as it is. **This blocks** until Windows asks nothing more.
    pub fn end(&self) {
        let Some(open) = self.lock().take() else {
            return;
        };
        self.fetches.end();
        if let Ok(api) = api() {
            // SAFETY: the key is this connection's and is used for the last time.
            if let Err(error) = check(unsafe { (api.disconnect)(open.key) }) {
                tracing::warn!(%error, "a folder stays connected until the program ends");
            }
        }
        connections(|all| all.remove(&self.number));
        if let Some(beating) = open.beating {
            // It only ends early by a panic, of which nothing is left to be told here.
            let _ = beating.join();
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.end();
    }
}

fn connect(path: &[u16], number: usize) -> io::Result<CF_CONNECTION_KEY> {
    let table = [
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_FETCH_DATA,
            Callback: Some(fetch_data),
        },
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_CANCEL_FETCH_DATA,
            Callback: Some(cancel_fetch_data),
        },
        CF_CALLBACK_REGISTRATION {
            Type: CF_CALLBACK_TYPE_NONE,
            Callback: None,
        },
    ];
    let wanted = CF_CONNECT_FLAG_REQUIRE_PROCESS_INFO | CF_CONNECT_FLAG_REQUIRE_FULL_FILE_PATH;
    let connect = |flags| {
        let mut key = 0;
        // SAFETY: the path has its end and the table its last entry; Windows copies both. The number is no pointer, and is given
        // back as it is.
        let answer = unsafe {
            (api()?.connect)(
                path.as_ptr(),
                table.as_ptr(),
                ptr::without_provenance::<c_void>(number),
                flags,
                &raw mut key,
            )
        };
        check(answer).map(|()| key)
    };
    // Windows 10 before version 1803 does not know the last one. The engine reads no online-only file anyway.
    connect(wanted | CF_CONNECT_FLAG_BLOCK_SELF_IMPLICIT_HYDRATION).or_else(|_| connect(wanted))
}

/// A question of Windows', and where its answer goes.
struct Asked {
    connection: CF_CONNECTION_KEY,
    transfer: i64,
    request: i64,
    size: u64,
    /// It is a program that reads, and not a fetch of the engine's.
    is_a_program: bool,
}

impl Asked {
    fn of(info: &CF_CALLBACK_INFO) -> Self {
        Self {
            connection: info.ConnectionKey,
            transfer: info.TransferKey,
            request: info.RequestKey,
            size: u64::try_from(info.FileSize).unwrap_or(0),
            is_a_program: true,
        }
    }

    fn question(&self) -> Question {
        (self.transfer, self.request)
    }

    /// Gives Windows `length` bytes from `at` on, or says with a `status` that they will not come.
    fn answer(
        &self,
        status: NTSTATUS,
        bytes: *const c_void,
        (at, length): (u64, u64),
    ) -> io::Result<()> {
        let info = CF_OPERATION_INFO {
            StructSize: size::<CF_OPERATION_INFO>(),
            Type: CF_OPERATION_TYPE_TRANSFER_DATA,
            ConnectionKey: self.connection,
            TransferKey: self.transfer,
            CorrelationVector: ptr::null(),
            SyncStatus: ptr::null(),
            RequestKey: self.request,
        };
        let mut data = CF_OPERATION_PARAMETERS {
            // `CF_SIZE_OF_OP_PARAM` of `cfapi.h`: up to the end of the part that is used.
            ParamSize: u32::try_from(
                mem::offset_of!(CF_OPERATION_PARAMETERS, Anonymous)
                    + size_of::<CF_OPERATION_PARAMETERS_0_0>(),
            )
            .unwrap_or(0),
            Anonymous: CF_OPERATION_PARAMETERS_0 {
                TransferData: CF_OPERATION_PARAMETERS_0_0 {
                    Flags: CF_OPERATION_TRANSFER_DATA_FLAG_NONE,
                    CompletionStatus: status,
                    Buffer: bytes,
                    Offset: i64::try_from(at).map_err(io::Error::other)?,
                    Length: i64::try_from(length).map_err(io::Error::other)?,
                },
            },
        };
        // SAFETY: both structures live until the call is over, and so do the bytes, of which there are as many as is said, or
        // none are read. A key that is no longer good is an error.
        check(unsafe { (api()?.execute)(&raw const info, &raw mut data) })
    }

    fn refuse(&self, why: FetchFailed) {
        // Of an empty file nobody asks; a length of 0 would be no length.
        let whole = (0, self.size.max(1));
        if let Err(error) = self.answer(why.status().cast_signed(), ptr::null(), whole) {
            // He has gone, or Windows has given up already.
            tracing::debug!(%error, "nobody took the answer that a content will not come");
        }
    }
}

impl Door for Asked {
    fn give(&self, at: u64, piece: &[u8]) -> Result<(), FetchFailed> {
        self.answer(
            STATUS_SUCCESS,
            piece.as_ptr().cast(),
            (at, piece.len() as u64),
        )
        .map_err(|error| {
            tracing::info!(%error, "Windows does not take a content");
            FetchFailed::from_code(error.raw_os_error().unwrap_or(0))
        })
    }

    fn came(&self) {}

    fn is_a_program(&self) -> bool {
        self.is_a_program
    }

    fn refuse(&self, why: FetchFailed) {
        Self::refuse(self, why);
    }

    fn goes_on(&self, written: u64) {
        let Ok(api) = api() else { return };
        let number = |bytes| i64::try_from(bytes).unwrap_or(i64::MAX);
        // SAFETY: only numbers; a key that is no longer good is an error.
        let answer = unsafe {
            (api.progress)(
                self.connection,
                self.transfer,
                number(self.size),
                number(written),
            )
        };
        if let Err(error) = check(answer) {
            tracing::debug!(%error, "Windows does not hear that a download goes on");
        }
    }
}

/// The text at `text`; empty for none.
///
/// # Safety
///
/// Null, or letters that end with a zero and stay as they are for the call.
unsafe fn text(text: *const u16) -> String {
    /// A command line has no more.
    const LONGEST: usize = 32 * 1024;

    if text.is_null() {
        return String::new();
    }
    let mut length = 0;
    // SAFETY: up to the zero every letter is there.
    while length < LONGEST && unsafe { *text.add(length) } != 0 {
        length += 1;
    }
    // SAFETY: so many were just read.
    String::from_utf16_lossy(unsafe { slice::from_raw_parts(text, length) })
}

/// Who asks: its path, its command line and its number.
///
/// # Safety
///
/// `info` is as Windows gives it to a call.
unsafe fn program(info: &CF_CALLBACK_INFO) -> Option<(String, String, u32)> {
    // SAFETY: null, or what Windows says of the program for as long as the call lasts.
    let process: &CF_PROCESS_INFO = unsafe { info.ProcessInfo.as_ref() }?;
    let has_command = process.StructSize as usize > mem::offset_of!(CF_PROCESS_INFO, CommandLine);
    // SAFETY: texts with their ends; the last is there since Windows 10, version 1803, as the size says.
    let (path, command) = unsafe {
        (
            text(process.ImagePath),
            if has_command {
                text(process.CommandLine)
            } else {
                String::new()
            },
        )
    };
    Some((path, command, process.ProcessId))
}

fn known(info: &CF_CALLBACK_INFO) -> Option<Arc<Known>> {
    connections(|all| all.get(&info.CallbackContext.addr()).cloned())
}

/// A program reads an online-only file, or the engine has it fetched.
unsafe extern "system" fn fetch_data(
    info: *const CF_CALLBACK_INFO,
    parameters: *const CF_CALLBACK_PARAMETERS,
) {
    // SAFETY: Windows gives both, whole, for as long as the call lasts.
    let (Some(info), Some(parameters)) = (unsafe { (info.as_ref(), parameters.as_ref()) }) else {
        return;
    };
    let mut asked = Asked::of(info);
    let Some(known) = known(info) else {
        return asked.refuse(FetchFailed::Stopped);
    };
    let length = usize::try_from(info.FileIdentityLength).unwrap_or(0);
    let mark = if info.FileIdentity.is_null() {
        None
    } else {
        // SAFETY: so many bytes are there, for as long as the call lasts.
        Mark::from_identity(unsafe {
            slice::from_raw_parts(info.FileIdentity.cast::<u8>(), length)
        })
    };
    // Whose file it is nobody can say, or it was made longer without its content.
    let Some(mark) = mark.filter(|mark| mark.size() == asked.size) else {
        tracing::warn!("a file is asked for whose mark can't be read");
        return asked.refuse(FetchFailed::Failed);
    };
    // SAFETY: this is the call for a content, for which this part of the parameters is filled.
    let flags = unsafe { parameters.Anonymous.FetchData.Flags };
    let is_ours = flags & CF_CALLBACK_FETCH_DATA_FLAG_EXPLICIT_HYDRATION != 0;
    asked.is_a_program = !is_ours;
    // SAFETY: `info` is as Windows gave it.
    let program = unsafe { program(info) };
    let name = if let (false, Some((path, command, number))) = (is_ours, &program) {
        let reason = why(path, Some(command), &known.windows);
        if reason != Why::Opened {
            tracing::debug!(?reason, "a file is only looked at and stays online only");
            return asked.refuse(FetchFailed::NotAllowed);
        }
        callers::name(path).filter(|_| *number != std::process::id())
    } else {
        None
    };
    // SAFETY: a text with its end, or null.
    let path = unsafe { text(info.NormalizedPath) };
    let wanted = Wanted {
        file: info.FileId.cast_unsigned(),
        mark,
        path: (!path.is_empty()).then(|| Path::new(&path).to_owned()),
        program: name,
    };
    let question = asked.question();
    known.fetches.ask(wanted, question, Arc::new(asked));
}

/// Whoever asked has gone, or waited too long.
unsafe extern "system" fn cancel_fetch_data(
    info: *const CF_CALLBACK_INFO,
    parameters: *const CF_CALLBACK_PARAMETERS,
) {
    // SAFETY: Windows gives both, whole, for as long as the call lasts.
    let (Some(info), Some(parameters)) = (unsafe { (info.as_ref(), parameters.as_ref()) }) else {
        return;
    };
    let Some(known) = known(info) else { return };
    // SAFETY: this is the call for it, for which this part of the parameters is filled.
    let range = unsafe { parameters.Anonymous.Cancel.Anonymous.FetchData };
    let end = range.FileOffset.saturating_add(range.Length);
    // Somebody else still waits for the rest, and so for all of it. -1 is "to the end".
    if range.FileOffset > 0 || range.Length >= 0 && end < info.FileSize {
        return;
    }
    let question = Asked::of(info).question();
    known
        .fetches
        .take_back(info.FileId.cast_unsigned(), question);
}
