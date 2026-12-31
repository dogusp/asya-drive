//! What Windows has no safe way for in Rust, and more than one crate asks: which file a handle is, a
//! folder that belongs to the user alone, and a rename that replaces nothing. Each `unsafe` block is one
//! call, or the reading of what one call gave.
#![allow(
    unsafe_code,
    reason = "Windows' own calls; the standard library has none for these"
)]

use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io,
    os::windows::{
        ffi::{OsStrExt as _, OsStringExt as _},
        fs::{MetadataExt as _, OpenOptionsExt as _},
        io::{AsHandle as _, AsRawHandle as _, BorrowedHandle, FromRawHandle as _, OwnedHandle},
        process::ExitStatusExt as _,
    },
    path::{Component, Path, PathBuf, Prefix},
    process::ExitStatus,
    ptr,
    time::{Duration, Instant},
};

use windows_sys::Wdk::{
    Storage::FileSystem::{FileFsDeviceInformation, NtQueryVolumeInformationFile},
    System::SystemServices::{FILE_FS_DEVICE_INFORMATION, FILE_REMOTE_DEVICE},
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, GENERIC_READ, HANDLE, HANDLE_FLAG_INHERIT, LocalFree, SetHandleInformation,
        WAIT_OBJECT_0, WAIT_TIMEOUT,
    },
    Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL,
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            GetSecurityInfo, SDDL_REVISION_1, SE_FILE_OBJECT, SE_KERNEL_OBJECT, SetSecurityInfo,
        },
        DACL_SECURITY_INFORMATION, GetAce, GetSecurityDescriptorDacl, GetTokenInformation,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_ID_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TYPE_DISK, FILE_TYPE_UNKNOWN,
        FileIdInfo, GetFileInformationByHandleEx, GetFileType, GetFinalPathNameByHandleW,
        MOVEFILE_WRITE_THROUGH, MoveFileExW, WRITE_DAC,
    },
    System::{
        Console::{
            ATTACH_PARENT_PROCESS, AttachConsole, ENABLE_ECHO_INPUT, FlushConsoleInputBuffer,
            GetConsoleMode, SetConsoleMode,
        },
        Diagnostics::Debug::{
            GetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SetErrorMode,
        },
        ErrorReporting::{WER_FAULT_REPORTING_FLAG_NOHEAP, WerSetFlags},
        IO::IO_STATUS_BLOCK,
        Pipes::PeekNamedPipe,
        SystemInformation::GetSystemDirectoryW,
        Threading::{
            CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CreateProcessW,
            DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess,
            GetExitCodeProcess, InitializeProcThreadAttributeList, OpenProcessToken,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROCESS_INFORMATION, STARTF_USESTDHANDLES,
            STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute, WaitForSingleObject,
        },
    },
};

/// `winnt.h`: an entry of an access list that allows something, and one that forbids something.
const ALLOWED: u8 = 0;
const DENIED: u8 = 1;
/// Who may be in the access list of a folder of ours besides the user: Windows itself, the machine's
/// administrators (who can take any file anyway), and whoever makes a file in it, for that file.
const SYSTEM: &str = "S-1-5-18";
const ADMINISTRATORS: &str = "S-1-5-32-544";
const CREATOR: &str = "S-1-3-0";

/// Which file or folder it is, whatever it is called: no two that exist have the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    /// The serial number of the volume.
    pub volume: u64,
    /// The number of the file on it.
    pub file: [u8; 16],
}

/// Which file this is.
///
/// # Errors
///
/// What Windows says; a file system without such numbers is an error too.
pub fn file_id(file: &File) -> io::Result<FileId> {
    let mut info = FILE_ID_INFO::default();
    // SAFETY: the handle is open while `file` is borrowed, and the size is that of `info`.
    let done = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileIdInfo,
            ptr::from_mut(&mut info).cast(),
            size::<FILE_ID_INFO>(),
        )
    };
    check(done)?;
    Ok(FileId {
        volume: info.VolumeSerialNumber,
        file: info.FileId.Identifier,
    })
}

/// Writes no report when this program crashes, neither Windows' own nor one for Microsoft: a part of its memory would
/// be in it. Programs that this one starts write none either.
///
/// # Errors
///
/// What Windows says.
pub fn write_no_crash_reports() -> io::Result<()> {
    // SAFETY: these take numbers alone, and count for this process.
    let done = unsafe {
        SetErrorMode(GetErrorMode() | SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX);
        // Should there be a report all the same, then without what the program had in memory.
        WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP)
    };
    if done < 0 {
        return Err(io::Error::from_raw_os_error(done));
    }
    Ok(())
}

/// Whether [`write_no_crash_reports`] was called.
#[must_use]
pub fn writes_no_crash_reports() -> bool {
    // SAFETY: it takes nothing.
    unsafe { GetErrorMode() & SEM_NOGPFAULTERRORBOX != 0 }
}

/// Has `terminal` show nothing of what is typed, and forgets what was typed before. Gives what
/// [`show_typing`] takes to have it as before.
///
/// # Errors
///
/// When it is no terminal.
pub fn hide_typing(terminal: BorrowedHandle<'_>) -> io::Result<u32> {
    let terminal: HANDLE = terminal.as_raw_handle();
    let mut before = 0;
    // SAFETY: the handle is open, and `before` is a number to write to.
    unsafe {
        if GetConsoleMode(terminal, &raw mut before) == 0
            || SetConsoleMode(terminal, before & !ENABLE_ECHO_INPUT) == 0
        {
            return Err(io::Error::last_os_error());
        }
        FlushConsoleInputBuffer(terminal);
    }
    Ok(before)
}

/// Has `terminal` be as it was `before` [`hide_typing`].
pub fn show_typing(terminal: BorrowedHandle<'_>, before: u32) {
    // SAFETY: the handle is open. Nothing can be done for a terminal that is gone.
    unsafe { SetConsoleMode(terminal.as_raw_handle(), before) };
}

/// Has a program that Windows gives no terminal write to the one it was started in, if any. Where the output goes
/// to a file or a pipe it still does.
pub fn use_the_callers_terminal() {
    // SAFETY: it takes a number; without a terminal it fails, and nothing changes.
    unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
}

/// Windows' own folder of programs, which no program can rename or remove.
///
/// # Errors
///
/// What Windows says.
pub fn system_folder() -> io::Result<PathBuf> {
    let mut path = vec![0_u16; 1024];
    let room = u32::try_from(path.len()).map_err(io::Error::other)?;
    // SAFETY: the room is that of `path`.
    let length = unsafe { GetSystemDirectoryW(path.as_mut_ptr(), room) };
    match length {
        0 => Err(io::Error::last_os_error()),
        // It says how much it needs.
        length if length >= room => Err(io::ErrorKind::InvalidFilename.into()),
        length => {
            path.truncate(length as usize);
            Ok(OsString::from_wide(&path).into())
        }
    }
}

/// Moves this program out of the folder it was started in. A folder that a program is in can't be renamed or removed, and
/// whatever this one starts would be in it too: a browser would keep the installer from updating Asya Drive. Call it at
/// the start, before a path without a beginning is used.
///
/// # Errors
///
/// What Windows says.
pub fn leave_this_folder() -> io::Result<()> {
    std::env::set_current_dir(system_folder()?)
}

/// Whether this is on a disk, and no pipe, console or device.
///
/// # Errors
///
/// What Windows says.
pub fn is_on_a_disk(file: &File) -> io::Result<bool> {
    // SAFETY: the handle is open for as long as it is borrowed.
    let kind = unsafe { GetFileType(file.as_raw_handle()) };
    if kind == FILE_TYPE_UNKNOWN {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(0) {
            return Err(error);
        }
    }
    Ok(kind == FILE_TYPE_DISK)
}

/// How often a pipe is asked whether something came: Windows has nothing that waits for that alone.
const LOOKS: Duration = Duration::from_millis(10);

/// Waits until there is something to read in the pipe, or nobody can write to it any more; `false` when neither
/// was so until `until`.
///
/// # Errors
///
/// What Windows says; for what is no pipe too.
pub fn wait_for_pipe(pipe: &File, until: Instant) -> io::Result<bool> {
    loop {
        let mut there = 0;
        // SAFETY: the handle is open for as long as it is borrowed; nothing but the count is asked for, and it
        // lives until the call is over.
        let asked = unsafe {
            PeekNamedPipe(
                pipe.as_raw_handle(),
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &raw mut there,
                ptr::null_mut(),
            )
        };
        if asked == 0 {
            let error = io::Error::last_os_error();
            // The other end is closed: reading says so too.
            return if error.kind() == io::ErrorKind::BrokenPipe {
                Ok(true)
            } else {
                Err(error)
            };
        }
        if there > 0 {
            return Ok(true);
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(false);
        }
        std::thread::sleep(left.min(LOOKS));
    }
}

/// Whether the file is on another machine, or cannot be told from one that is.
#[must_use]
pub fn is_remote(file: &File) -> bool {
    let mut answer = IO_STATUS_BLOCK::default();
    let mut device = FILE_FS_DEVICE_INFORMATION::default();
    // SAFETY: the handle is open while `file` is borrowed, both take what the call gives, and the size is
    // that of `device`.
    let status = unsafe {
        NtQueryVolumeInformationFile(
            file.as_raw_handle(),
            &raw mut answer,
            ptr::from_mut(&mut device).cast(),
            size::<FILE_FS_DEVICE_INFORMATION>(),
            FileFsDeviceInformation,
        )
    };
    status != 0 || device.Characteristics & FILE_REMOTE_DEVICE != 0
}

/// Renames without ever replacing: `false` when something has the name `to`. It returns when the disk
/// has it.
///
/// # Errors
///
/// What Windows says.
pub fn rename_new(from: &Path, to: &Path) -> io::Result<bool> {
    let (from, to) = (wide(from.as_os_str())?, wide(to.as_os_str())?);
    // SAFETY: both are texts with a zero at their end, which live until the call is over.
    let done = unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) };
    match check(done) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        done => done.map(|()| true),
    }
}

/// Opens a folder of ours, and makes sure that only the user can enter it: its access list is written
/// anew when it lets in anybody else. As long as it is open neither the folder nor one above it can be
/// renamed or removed, so its path goes on leading to it. `None` when it is no folder, or a link or
/// another point that leads elsewhere, or not the user's.
///
/// # Errors
///
/// What Windows says; [`io::ErrorKind::NotFound`] when there is none.
pub fn open_private_folder(path: &Path) -> io::Result<Option<File>> {
    let folder = OpenOptions::new()
        .access_mode(GENERIC_READ | WRITE_DAC)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let about = folder.metadata()?;
    if !about.is_dir() || leads_elsewhere(&about) {
        return Ok(None);
    }
    let user = user()?;
    let (owner, closed) = security(&folder, &user)?;
    // What a program with an administrator's rights makes belongs to the administrators.
    if owner != user && owner != ADMINISTRATORS {
        return Ok(None);
    }
    if !closed {
        close(&folder, &user)?;
    }
    Ok(Some(folder))
}

pub(crate) fn open_folder(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

/// Whether this is a link, a junction, a mount point or a file that a cloud's program keeps away:
/// anything that is not simply there.
#[must_use]
pub fn leads_elsewhere(about: &std::fs::Metadata) -> bool {
    about.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Where the file is now, in the long form (`\\\\?\\C:\\…`), whatever it was called when it was opened.
///
/// # Errors
///
/// What Windows says; [`io::ErrorKind::NotFound`] when it is on no drive with a letter or name.
pub fn path_of(file: &File) -> io::Result<PathBuf> {
    let mut text = vec![0_u16; 512];
    loop {
        let room = u32::try_from(text.len()).map_err(io::Error::other)?;
        // SAFETY: the handle is open while `file` is borrowed, and `text` has as much room as is said.
        let length =
            unsafe { GetFinalPathNameByHandleW(file.as_raw_handle(), text.as_mut_ptr(), room, 0) };
        let length = usize::try_from(length).map_err(io::Error::other)?;
        if length == 0 {
            return Err(io::Error::last_os_error());
        }
        // With too little room it says how much is needed.
        if length < text.len() {
            return Ok(OsString::from_wide(&text[..length]).into());
        }
        text.resize(length + 1, 0);
    }
}

/// The path without the mark of the long form (`\\\\?\\`), for the parts of Windows that do not know it.
/// `None` for one that is on no drive with a letter. **It may name something else:** without the mark a dot
/// or a space at the end of a name is dropped, so what is there has to be compared.
#[must_use]
pub fn plain(path: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return None;
    };
    match prefix.kind() {
        // Put together anew, as below: the shell takes no `/` between names.
        Prefix::Disk(_) => Some(path.components().collect()),
        Prefix::VerbatimDisk(letter) => {
            let mut plain = PathBuf::from(format!("{}:\\", char::from(letter)));
            plain.extend(parts.filter(|part| *part != Component::RootDir));
            Some(plain)
        }
        _ => None,
    }
}

/// The text as Windows' calls take it.
///
/// # Errors
///
/// [`io::ErrorKind::InvalidInput`] for one with a zero in it, which would end there.
pub fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    let mut text: Vec<u16> = text.encode_wide().collect();
    if text.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    text.push(0);
    Ok(text)
}

fn check(done: i32) -> io::Result<()> {
    if done == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// The same for the calls that return their error.
fn check_code(code: u32) -> io::Result<()> {
    match i32::try_from(code) {
        Ok(0) => Ok(()),
        Ok(code) => Err(io::Error::from_raw_os_error(code)),
        Err(_) => Err(io::ErrorKind::Other.into()),
    }
}

fn size<T>() -> u32 {
    // The structures here have a few dozen bytes.
    u32::try_from(size_of::<T>()).unwrap_or(0)
}

/// Memory that Windows gave, and wants back through `LocalFree`.
struct Given(*mut core::ffi::c_void);

impl Drop for Given {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a call that says so, and is given back once.
        unsafe { LocalFree(self.0) };
    }
}

/// The user this program runs as, written `S-1-5-…`.
///
/// # Errors
///
/// What Windows says.
pub fn user() -> io::Result<String> {
    // SAFETY: this names the program's own process and is always open; nobody has to close it.
    user_of(unsafe { BorrowedHandle::borrow_raw(GetCurrentProcess()) })
}

/// The user a process runs as, written the same way. The handle must allow asking about it
/// (`PROCESS_QUERY_LIMITED_INFORMATION`).
///
/// # Errors
///
/// What Windows says.
pub fn user_of(process: BorrowedHandle<'_>) -> io::Result<String> {
    /// A handle that `CloseHandle` closes.
    struct Token(HANDLE);
    impl Drop for Token {
        fn drop(&mut self) {
            // SAFETY: `OpenProcessToken` opened it, and it is closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    let mut token = Token(ptr::null_mut());
    // SAFETY: the process' handle is open, and `token` takes the new one.
    check(unsafe { OpenProcessToken(process.as_raw_handle(), TOKEN_QUERY, &raw mut token.0) })?;
    // A name of the longest kind (68 bytes) and the structure before it; in numbers of 64 bits, so
    // that the structure lies as it has to.
    let mut buffer = [0_u64; 16];
    let mut length = 0;
    // SAFETY: the size is that of `buffer`; a name that is longer makes the call fail.
    check(unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            buffer.as_mut_ptr().cast(),
            size::<[u64; 16]>(),
            &raw mut length,
        )
    })?;
    // SAFETY: the call filled the buffer with this structure, which points into the same buffer.
    let user = unsafe { buffer.as_ptr().cast::<TOKEN_USER>().read() };
    // SAFETY: the name lies in `buffer`, which is still there.
    unsafe { name(user.User.Sid) }
}

/// Somebody's name as text.
///
/// # Safety
///
/// `sid` must point to a whole name.
unsafe fn name(sid: PSID) -> io::Result<String> {
    let mut text: *mut u16 = ptr::null_mut();
    // SAFETY: `sid` is whole, as the caller promises.
    check(unsafe { ConvertSidToStringSidW(sid, &raw mut text) })?;
    let given = Given(text.cast());
    let mut letters = Vec::new();
    // SAFETY: the text ends with a zero, and nothing after it is read.
    unsafe {
        while *text.add(letters.len()) != 0 {
            letters.push(*text.add(letters.len()));
        }
    }
    drop(given);
    Ok(String::from_utf16_lossy(&letters))
}

/// Who owns an object of the kernel's, such as a pipe; the handle must allow reading that.
///
/// # Errors
///
/// What Windows says.
pub fn owner_of(object: BorrowedHandle<'_>) -> io::Result<String> {
    let mut owner: PSID = ptr::null_mut();
    let mut whole: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: the handle is open, and the two take what the call gives; the first points into the
    // second, which is freed at the end.
    check_code(unsafe {
        GetSecurityInfo(
            object.as_raw_handle(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &raw mut owner,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &raw mut whole,
        )
    })?;
    let _given = Given(whole);
    if owner.is_null() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    // SAFETY: Windows wrote the owner's name, and it is still there.
    unsafe { name(owner) }
}

/// What makes a thing the user's alone. An object of the kernel's ([`new`](Self::new)) nobody else may open, nor
/// a program of the user's that is kept in a sandbox, whether by an app container or by a low level of trust. A
/// file or folder is also open to Windows itself and the administrators, for backups and virus scanners.
pub struct OnlyTheUser {
    attributes: SECURITY_ATTRIBUTES,
    _descriptor: Given,
}

impl std::fmt::Debug for OnlyTheUser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OnlyTheUser")
    }
}

// SAFETY: the memory behind the pointer is this value's own, and is only read until it is freed.
unsafe impl Send for OnlyTheUser {}

impl OnlyTheUser {
    /// For this program's user.
    ///
    /// # Errors
    ///
    /// What Windows says.
    pub fn new() -> io::Result<Self> {
        let user = user()?;
        // The owner is named, as an administrator's program would else make the administrators it. The
        // last part keeps programs of a lower level from reading, writing and running it.
        Self::of(&format!("O:{user}D:P(A;;GA;;;{user})S:(ML;;NRNWNX;;;ME)"))
    }

    /// For a new file.
    ///
    /// # Errors
    ///
    /// What Windows says.
    pub fn for_a_file() -> io::Result<Self> {
        let user = user()?;
        Self::of(&format!("D:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;{user})"))
    }

    /// For a new folder, and what will be made in it.
    ///
    /// # Errors
    ///
    /// What Windows says.
    pub fn for_a_folder() -> io::Result<Self> {
        Self::of(&closed_folder(&user()?))
    }

    fn of(text: &str) -> io::Result<Self> {
        let descriptor = descriptor(text)?;
        Ok(Self {
            attributes: SECURITY_ATTRIBUTES {
                nLength: size::<SECURITY_ATTRIBUTES>(),
                lpSecurityDescriptor: descriptor.0,
                bInheritHandle: 0,
            },
            _descriptor: descriptor,
        })
    }

    /// For the calls that want a `SECURITY_DESCRIPTOR`; good for as long as this value.
    #[must_use]
    pub fn descriptor(&self) -> *const core::ffi::c_void {
        self.attributes.lpSecurityDescriptor
    }

    /// For the call that makes the object, a `SECURITY_ATTRIBUTES`; good for as long as this value.
    pub fn attributes(&mut self) -> *mut core::ffi::c_void {
        (&raw mut self.attributes).cast()
    }
}

/// Who may do what in a folder that is `user`'s alone.
fn closed_folder(user: &str) -> String {
    format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{user})")
}

/// Reads the text form of who may do what.
fn descriptor(text: &str) -> io::Result<Given> {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut whole: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: the text ends with a zero; `whole` takes what the call gives.
    check(unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            text.as_ptr(),
            SDDL_REVISION_1,
            &raw mut whole,
            ptr::null_mut(),
        )
    })?;
    Ok(Given(whole))
}

/// A program that [`start_on_its_own`] started. It goes on when this is dropped.
#[derive(Debug)]
pub struct Program {
    process: OwnedHandle,
    number: u32,
}

impl Program {
    /// Its number, which no other process has while this is held.
    #[must_use]
    pub fn id(&self) -> u32 {
        self.number
    }

    /// With what status it ended, once it has. It does not wait.
    ///
    /// # Errors
    ///
    /// What Windows says.
    // `&mut` as the standard library has it, for what is done with either.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        // SAFETY: the process is held open.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => {}
            WAIT_TIMEOUT => return Ok(None),
            _ => return Err(io::Error::last_os_error()),
        }
        let mut code = 0;
        // SAFETY: the process is held open, and `code` takes the answer.
        check(unsafe { GetExitCodeProcess(self.process.as_raw_handle(), &raw mut code) })?;
        Ok(Some(ExitStatus::from_raw(code)))
    }
}

/// What a program that is started may get of this one: these handles and nothing else.
struct OnlyThese<'a> {
    /// Windows' own list, as large as it said. It points to the handles.
    list: Vec<usize>,
    _handles: &'a [HANDLE],
}

impl<'a> OnlyThese<'a> {
    fn new(handles: &'a [HANDLE]) -> io::Result<Self> {
        let mut room = 0;
        // SAFETY: without a list the call only says how large one is, and calls that an error.
        let _ = unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &raw mut room) };
        let mut list = vec![0_usize; room.div_ceil(size_of::<usize>())];
        // SAFETY: the list has the room that was asked for.
        check(unsafe {
            InitializeProcThreadAttributeList(list.as_mut_ptr().cast(), 1, 0, &raw mut room)
        })?;
        let mut only = Self {
            list,
            _handles: handles,
        };
        // SAFETY: the list was made for one entry; the handles are borrowed for as long as it is there.
        check(unsafe {
            UpdateProcThreadAttribute(
                only.pointer(),
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            )
        })?;
        Ok(only)
    }

    fn pointer(&mut self) -> *mut core::ffi::c_void {
        self.list.as_mut_ptr().cast()
    }
}

impl Drop for OnlyThese<'_> {
    fn drop(&mut self) {
        // SAFETY: the list was made, and nobody has it any more.
        unsafe { DeleteProcThreadAttributeList(self.pointer()) };
    }
}

/// Starts `program` (an absolute path), which goes on when this one ends: without a console window, in Windows'
/// own folder, and with nothing of this program's.
///
/// The standard library's `Command` hands over every handle that can be inherited, whatever the three standard ones are
/// set to, and those this program got from its own caller can. So a script that reads this program's output would wait
/// for the end of the program that is started here, as that holds the pipe open too.
///
/// # Errors
///
/// What Windows says.
pub fn start_on_its_own(program: &Path) -> io::Result<Program> {
    let name = wide(program.as_os_str())?;
    if name.contains(&u16::from(b'"')) {
        // No file has one in its name, and it would end the name in the command line.
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut command = OsString::from("\"");
    command.push(program);
    command.push("\"");
    let mut command = wide(&command)?;
    // It must keep neither the folder this program happens to be in nor its own from being renamed.
    let folder = wide(system_folder()?.as_os_str())?;

    let nowhere = OpenOptions::new().read(true).write(true).open(r"\\.\NUL")?;
    let nothing: HANDLE = nowhere.as_raw_handle();
    // SAFETY: the handle is open. What is in the list has to be one that can be inherited.
    check(unsafe { SetHandleInformation(nothing, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) })?;
    let handles = [nothing];
    let mut only = OnlyThese::new(&handles)?;
    let about = STARTUPINFOEXW {
        StartupInfo: STARTUPINFOW {
            cb: size::<STARTUPINFOEXW>(),
            dwFlags: STARTF_USESTDHANDLES,
            hStdInput: nothing,
            hStdOutput: nothing,
            hStdError: nothing,
            ..STARTUPINFOW::default()
        },
        lpAttributeList: only.pointer(),
    };

    let mut start = |how| -> io::Result<Program> {
        let mut started = PROCESS_INFORMATION::default();
        // SAFETY: the texts end with a zero, the command line is ours to be written into, `about` has the size it says,
        // and its list is there until the end of this function.
        check(unsafe {
            CreateProcessW(
                name.as_ptr(),
                command.as_mut_ptr(),
                ptr::null(),
                ptr::null(),
                1,
                how,
                ptr::null(),
                folder.as_ptr(),
                (&raw const about).cast(),
                &raw mut started,
            )
        })?;
        // SAFETY: both are open, and nobody else has them.
        let (process, _thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(started.hProcess),
                OwnedHandle::from_raw_handle(started.hThread),
            )
        };
        Ok(Program {
            process,
            number: started.dwProcessId,
        })
    };
    let alone = CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP | EXTENDED_STARTUPINFO_PRESENT;
    // Out of the job this program may be in, which ends all that is in it together; some do not allow it.
    match start(alone | CREATE_BREAKAWAY_FROM_JOB) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => start(alone),
        started => started,
    }
}

/// One entry of an access list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// What it does, as `winnt.h` numbers it: 0 allows, 1 forbids, others do either under some condition.
    pub kind: u8,
    /// Whether and how what is made in the folder gets it, and whether this one was got that way.
    pub flags: u8,
    /// What it is about.
    pub mask: u32,
    /// Whom, written `S-1-5-…`; empty for a kind that names them in another way.
    pub who: String,
}

/// Who may do what with a file or folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Access {
    /// Whose it is.
    pub owner: String,
    /// The list. `None` when there is none, and everybody may do everything.
    pub entries: Option<Vec<Entry>>,
}

/// Who may do what with a file or folder; the handle must allow reading that.
///
/// # Errors
///
/// What Windows says.
pub fn access(item: BorrowedHandle<'_>) -> io::Result<Access> {
    let mut owner: PSID = ptr::null_mut();
    let mut list: *mut ACL = ptr::null_mut();
    let mut whole: PSECURITY_DESCRIPTOR = ptr::null_mut();
    // SAFETY: the handle is open, and the three take what the call gives; the first two point into the
    // third, which is freed at the end.
    check_code(unsafe {
        GetSecurityInfo(
            item.as_raw_handle(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &raw mut owner,
            ptr::null_mut(),
            &raw mut list,
            ptr::null_mut(),
            &raw mut whole,
        )
    })?;
    let _given = Given(whole);
    if owner.is_null() {
        return Err(io::ErrorKind::Unsupported.into());
    }
    // SAFETY: Windows wrote the owner's name, and it is still there.
    let owner = unsafe { name(owner) }?;
    if list.is_null() {
        return Ok(Access {
            owner,
            entries: None,
        });
    }
    // SAFETY: Windows wrote the list, and it is still there.
    let count = unsafe { (*list).AceCount };
    let mut entries = Vec::with_capacity(count.into());
    for at in 0..u32::from(count) {
        let mut entry: *mut core::ffi::c_void = ptr::null_mut();
        // SAFETY: the list has more than `at` entries.
        check(unsafe { GetAce(list, at, &raw mut entry) })?;
        // SAFETY: every entry begins with this.
        let head = unsafe { entry.cast::<ACE_HEADER>().read() };
        // SAFETY: after that every kind has what it is about.
        let mask = unsafe { (*entry.cast::<ACCESS_ALLOWED_ACE>()).Mask };
        let who = if [ALLOWED, DENIED].contains(&head.AceType) {
            // SAFETY: an entry of these kinds is this structure, whose last member is where the name
            // begins.
            unsafe { name((&raw mut (*entry.cast::<ACCESS_ALLOWED_ACE>()).SidStart).cast()) }?
        } else {
            String::new()
        };
        entries.push(Entry {
            kind: head.AceType,
            flags: head.AceFlags,
            mask,
            who,
        });
    }
    Ok(Access {
        owner,
        entries: Some(entries),
    })
}

/// Whose the folder is, and whether nobody but `user` can enter it.
fn security(folder: &File, user: &str) -> io::Result<(String, bool)> {
    let Access { owner, entries } = access(folder.as_handle())?;
    let closed = entries.is_some_and(|entries| {
        entries.iter().all(|entry| {
            entry.kind == DENIED
                || (entry.kind == ALLOWED
                    && (entry.who == user
                        || [SYSTEM, ADMINISTRATORS, CREATOR].contains(&entry.who.as_str())))
        })
    });
    Ok((owner, closed))
}

/// Lets only the user, Windows and the administrators into the folder and what is in it, and takes
/// nothing over from the folder above.
fn close(folder: &File, user: &str) -> io::Result<()> {
    let given = descriptor(&closed_folder(user))?;
    let whole = given.0;
    let (mut there, mut by_default) = (0, 0);
    let mut list: *mut ACL = ptr::null_mut();
    // SAFETY: `whole` was made by the call before; `list` points into it.
    check(unsafe {
        GetSecurityDescriptorDacl(whole, &raw mut there, &raw mut list, &raw mut by_default)
    })?;
    // SAFETY: the handle is open and may change the list (`WRITE_DAC`); the list is still there.
    check_code(unsafe {
        SetSecurityInfo(
            folder.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            ptr::null_mut(),
            ptr::null_mut(),
            list,
            ptr::null(),
        )
    })
}

#[cfg(test)]
mod tests {
    use windows_sys::Win32::System::Threading::CreateEventW;

    use std::fs;

    use super::*;

    #[test]
    fn a_file_keeps_its_id_under_another_name() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        fs::write(&a, "a").unwrap();
        let id = file_id(&File::open(&a).unwrap()).unwrap();
        assert!(rename_new(&a, &b).unwrap());
        fs::write(&a, "another").unwrap();
        assert_eq!(file_id(&File::open(&b).unwrap()).unwrap(), id);
        assert_ne!(file_id(&File::open(&a).unwrap()).unwrap(), id);
        // Nothing is replaced, and nothing is renamed that is not there.
        assert!(!rename_new(&a, &b).unwrap());
        assert_eq!(fs::read(&b).unwrap(), b"a");
        assert!(rename_new(&dir.path().join("c"), &dir.path().join("d")).is_err());
    }

    #[test]
    fn a_file_says_where_it_is_now() {
        let dir = tempfile::tempdir().unwrap();
        let folder = fs::canonicalize(dir.path()).unwrap();
        // Longer than the first room for it.
        let deep = (0..4).fold(folder.clone(), |path, _| path.join("d".repeat(200)));
        fs::create_dir_all(&deep).unwrap();
        for folder in [folder, deep] {
            fs::write(folder.join("a"), "a").unwrap();
            let file = File::open(folder.join("a")).unwrap();
            assert!(rename_new(&folder.join("a"), &folder.join("b")).unwrap());
            assert_eq!(path_of(&file).unwrap(), folder.join("b"));
        }
    }

    #[test]
    fn a_plain_path_has_no_mark() {
        for (path, expected) in [
            (r"\\?\C:\a b\c", Some(r"C:\a b\c")),
            (r"\\?\C:\", Some(r"C:\")),
            (r"C:\a", Some(r"C:\a")),
            (r"\\?\UNC\server\share\a", None),
            (r"\\server\share\a", None),
            (r"\\?\Volume{0}\a", None),
            (r"a\b", None),
        ] {
            assert_eq!(
                plain(Path::new(path)),
                expected.map(PathBuf::from),
                "{path}"
            );
        }
        // Paths alike are equal, however they are written; the shell reads the text.
        let text = plain(Path::new(r"C:\Users/ada/a.txt")).unwrap();
        assert_eq!(text.as_os_str(), r"C:\Users\ada\a.txt");
    }

    /// That it gets nothing of this program's is tested where the daemon is started (`crates/ipc`, `direct_start`).
    #[test]
    fn a_program_is_started_and_its_end_is_told() {
        let mut program = start_on_its_own(Path::new(r"C:\windows\system32\whoami.exe")).unwrap();
        assert_ne!(program.id(), 0);
        let until = Instant::now() + Duration::from_secs(20);
        let status = loop {
            if let Some(status) = program.try_wait().unwrap() {
                break status;
            }
            assert!(Instant::now() < until, "it does not end");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(status.success(), "{status}");

        let dir = tempfile::tempdir().unwrap();
        for missing in [
            dir.path().join("a b.exe"),
            dir.path().join("none").join("a.exe"),
        ] {
            let error = start_on_its_own(&missing).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
        }
        for odd in ["C:\\a\".exe", "C:\\a\0.exe"] {
            let error = start_on_its_own(Path::new(odd)).unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidInput, "{odd:?}");
        }
    }

    #[test]
    fn a_disk_of_this_machine_is_not_remote() {
        let file = tempfile::tempfile().unwrap();
        assert!(!is_remote(&file));
    }

    #[test]
    fn what_is_only_the_users_is_owned_by_the_user() {
        let me = user().unwrap();
        let mut access = OnlyTheUser::new().unwrap();
        // SAFETY: the attributes are there for longer than the call, and the name is none.
        let event = unsafe {
            OwnedHandle::from_raw_handle(CreateEventW(
                access.attributes().cast(),
                1,
                0,
                ptr::null(),
            ))
        };
        assert_eq!(owner_of(event.as_handle()).unwrap(), me);
    }

    #[test]
    fn a_folder_of_ours_lets_nobody_else_in() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ours");
        let missing = open_private_folder(&path).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
        fs::create_dir(&path).unwrap();
        let folder = open_private_folder(&path).unwrap().unwrap();
        let user = user().unwrap();
        assert!(user.starts_with("S-1-5-"), "{user}");
        assert!(security(&folder, &user).unwrap().1);
        // Somebody else than the user would be somebody else.
        assert!(!security(&folder, "S-1-5-21-1-2-3-4").unwrap().1);
        close(&folder, &user).unwrap();
        assert!(security(&folder, &user).unwrap().1);
        fs::write(path.join("file"), "x").unwrap();
        assert_eq!(fs::read(path.join("file")).unwrap(), b"x");
        // While it is open its name leads to it.
        assert!(fs::rename(&path, dir.path().join("moved")).is_err());
        drop(folder);
        fs::rename(&path, dir.path().join("moved")).unwrap();

        fs::write(&path, "a file").unwrap();
        assert!(open_private_folder(&path).unwrap().is_none());
    }
}
