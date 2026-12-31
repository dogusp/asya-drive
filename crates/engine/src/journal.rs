//! What has to outlive the program besides the state database: each temporary file with what it is
//! for, the issues with the time each began, the safety stop that is shown with everything the user was asked
//! about and that is not carried out, and what was put in the trash.
//!
//! What a change of the drive needs is not here but in the state database: the step is recorded there
//! together with the drive's tree and the base, and the address of an upload is a secret that no
//! other file holds.
//!
//! It is a small SQLite database of the engine's own. A temporary file's line is written before
//! the file is made and goes after the base has what it brought, so between the two databases no
//! common transaction is needed: whatever is done twice after a crash is the same both times.
//!
//! It is a file of its own, and no part of the state database, because the two protect each other.
//! When the state database is lost and made anew, the journal still knows of a file of the user's that
//! an exchange left under a temporary name. When the journal is lost, the base knows (what is
//! forgotten or adopted before a step) that such a file is no older version of anything.
//!
//! A journal that cannot be read is set aside and a new one begun; the last one set aside is kept. A
//! line that cannot be read goes alone. That costs downloads begun before, never a file: a temporary file
//! without a line is not removed, and the user is told of it. When a question of a safety stop cannot be read,
//! or went with a whole journal, the journal says so ([`UNKNOWN`]): then every deletion is asked about until a
//! plan has shown what is left.

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use asya_drive_local::{
    FileState, Identity, Name, RelPath, RootId, Sealed, TempName, TempRecord, Timestamp,
};
use asya_drive_portable::os_name;
use asya_drive_state::ItemId;
use asya_drive_sync::{RemoteId, Side};
use rusqlite::{Connection, OpenFlags, OptionalExtension as _, types::ValueRef};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{
    issues::Issue,
    view::{Stop, StopFile, StopReason, Whose},
};

/// What the user was asked about: where it would be deleted, and its id.
pub(crate) type Asked = HashSet<(Side, RemoteId)>;

/// `PRAGMA application_id`: "mdjn".
const APPLICATION_ID: i32 = 0x6d64_6a6e;
/// The only version so far: until the first release it changes in place.
const VERSION: i32 = 1;

/// The marker the lines have that came from another journal ([`carry_over`]), until the next engine
/// takes them for its root: no root has it, for markers are random.
const CARRIED: [u8; 16] = [0; 16];

const SCHEMA: &str = "\
    CREATE TABLE temp_file (
        -- The temporary name, random.
        name TEXT NOT NULL PRIMARY KEY,
        -- The marker of the root it is in: a folder bound again has nothing to do with it.
        root BLOB NOT NULL CHECK (length(root) = 16),
        entry TEXT NOT NULL CHECK (json_valid(entry))
    ) STRICT;
    CREATE TABLE issue (
        root BLOB NOT NULL CHECK (length(root) = 16),
        key TEXT NOT NULL,
        entry TEXT NOT NULL CHECK (json_valid(entry)),
        PRIMARY KEY (root, key)
    ) STRICT, WITHOUT ROWID;";

/// The safety stop that is shown of each root, and the files it is about, in their order. No answer is in it.
/// And everything the user was asked about, in this stop or in others, that is not done with: none of that is
/// deleted without an answer.
///
/// A journal from before there were these tables gets them when it is opened.
const STOPS: &str = "\
    CREATE TABLE IF NOT EXISTS stop (
        root BLOB NOT NULL PRIMARY KEY CHECK (length(root) = 16),
        number INTEGER NOT NULL,
        deletes TEXT NOT NULL CHECK (deletes IN ('here', 'there')),
        reason TEXT NOT NULL CHECK (reason IN ('looks_empty', 'too_many')),
        synced INTEGER NOT NULL CHECK (synced >= 0)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS stop_file (
        root BLOB NOT NULL REFERENCES stop (root) ON DELETE CASCADE,
        place INTEGER NOT NULL,
        id TEXT NOT NULL,
        path BLOB NOT NULL,
        PRIMARY KEY (root, place)
    ) STRICT, WITHOUT ROWID;
    CREATE TABLE IF NOT EXISTS asked (
        root BLOB NOT NULL CHECK (length(root) = 16),
        -- Where it would be deleted.
        side TEXT NOT NULL CHECK (side IN ('here', 'there')),
        id TEXT NOT NULL,
        PRIMARY KEY (root, side, id)
    ) STRICT, WITHOUT ROWID;";

/// A line in this table says that nobody knows what the user was asked about: whatever would be deleted is asked
/// about again. Every journal begins with it, for one that is not there may have been set aside, or deleted by
/// hand. At a first start the base has no file, so nothing can have been asked about, and the line goes at
/// once: that, and not the journal, tells the two apart.
const UNKNOWN: &str = "\
    CREATE TABLE IF NOT EXISTS questions_unknown (
        one INTEGER NOT NULL PRIMARY KEY CHECK (one = 1)
    ) STRICT;";
const SET_UNKNOWN: &str = "INSERT OR IGNORE INTO questions_unknown (one) VALUES (1);";

/// What Asya Drive put in the trash and how much it holds, so that the user can be told how much of
/// the trash that is.
const TRASHED: &str = "\
    CREATE TABLE IF NOT EXISTS trashed (
        path BLOB NOT NULL PRIMARY KEY,
        bytes INTEGER NOT NULL CHECK (bytes >= 0)
    ) STRICT, WITHOUT ROWID;";

/// When the drive of each root was last to be listed in full, in seconds since 1970.
const LISTED: &str = "\
    CREATE TABLE IF NOT EXISTS listed (
        root BLOB NOT NULL PRIMARY KEY CHECK (length(root) = 16),
        at INTEGER NOT NULL
    ) STRICT, WITHOUT ROWID;";

/// The online-only files of each root that stay here though the drive has nothing of them, because the user
/// said so. The only answers that are written down: they keep something, and the question would come again
/// with every start.
const STAYING: &str = "\
    CREATE TABLE IF NOT EXISTS staying (
        root BLOB NOT NULL CHECK (length(root) = 16),
        id TEXT NOT NULL,
        PRIMARY KEY (root, id)
    ) STRICT, WITHOUT ROWID;";

/// What the library of a site did not find when it was asked for it, and when it said so first, in seconds since 1970. It
/// may only not let the account see it any more, so it counts as gone only after some hours
/// (`crate::absence`), and no start shortens these or begins them anew.
const NOT_FOUND: &str = "\
    CREATE TABLE IF NOT EXISTS not_found (
        root BLOB NOT NULL CHECK (length(root) = 16),
        id TEXT NOT NULL,
        at INTEGER NOT NULL,
        PRIMARY KEY (root, id)
    ) STRICT, WITHOUT ROWID;";

/// Which documents of each root the user was asked about because their page was deleted here, and when each had been changed
/// last by then, in milliseconds since 1970; nothing where the drive did not say. The answer is about that version alone,
/// also when it comes after a start.
const ASKED_LINK: &str = "\
    CREATE TABLE IF NOT EXISTS asked_link (
        root BLOB NOT NULL CHECK (length(root) = 16),
        id TEXT NOT NULL,
        changed INTEGER,
        PRIMARY KEY (root, id)
    ) STRICT, WITHOUT ROWID;";

/// When each root was bound to its folder, as the database had it ([`SyncRoot::created_at`]), the last time an engine ran
/// on this journal ([`Journal::runs_for`]).
///
/// [`SyncRoot::created_at`]: asya_drive_state::SyncRoot::created_at
const BOUND: &str = "\
    CREATE TABLE IF NOT EXISTS bound (
        root BLOB NOT NULL PRIMARY KEY CHECK (length(root) = 16),
        at INTEGER NOT NULL
    ) STRICT, WITHOUT ROWID;";

/// Why the journal cannot be used now.
#[derive(Debug, thiserror::Error)]
#[error("the engine's journal cannot be used: {0}")]
pub struct JournalError(String);

impl From<rusqlite::Error> for JournalError {
    fn from(error: rusqlite::Error) -> Self {
        Self(error.to_string())
    }
}

impl From<serde_json::Error> for JournalError {
    fn from(error: serde_json::Error) -> Self {
        Self(error.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct KeptIdentity {
    fs_id: u64,
    inode: u64,
    birth: Option<(i64, u32)>,
}

impl From<Identity> for KeptIdentity {
    fn from(identity: Identity) -> Self {
        Self {
            fs_id: identity.fs_id,
            inode: identity.inode,
            birth: identity.birth.map(|birth| (birth.sec(), birth.nsec())),
        }
    }
}

impl From<KeptIdentity> for Identity {
    fn from(identity: KeptIdentity) -> Self {
        Self {
            fs_id: identity.fs_id,
            inode: identity.inode,
            birth: identity
                .birth
                .and_then(|(sec, nsec)| Timestamp::new(sec, nsec)),
        }
    }
}

/// A file as it was when it was to be replaced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct KeptFile {
    identity: KeptIdentity,
    size: u64,
    mtime: (i64, u32),
    ctime: (i64, u32),
    mode: u32,
    links: u32,
}

impl From<&FileState> for KeptFile {
    fn from(file: &FileState) -> Self {
        Self {
            identity: file.identity.into(),
            size: file.size,
            mtime: (file.mtime.sec(), file.mtime.nsec()),
            ctime: (file.ctime.sec(), file.ctime.nsec()),
            mode: file.mode,
            links: file.links,
        }
    }
}

impl KeptFile {
    pub(crate) fn state(&self) -> Option<FileState> {
        Some(FileState {
            identity: self.identity.into(),
            size: self.size,
            mtime: Timestamp::new(self.mtime.0, self.mtime.1)?,
            ctime: Timestamp::new(self.ctime.0, self.ctime.1)?,
            mode: self.mode,
            links: self.links,
        })
    }
}

/// What becomes of the file that has the name a download is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Purpose {
    /// There is none.
    New,
    /// It is the older version: to the trash with it, or under the name `copy` when that cannot
    /// be.
    Replace { expected: KeptFile, copy: String },
    /// It is the user's own version: it gets the name `copy`.
    KeepBoth { expected: KeptFile, copy: String },
}

impl Purpose {
    pub(crate) fn expected(&self) -> Option<FileState> {
        match self {
            Self::New => None,
            Self::Replace { expected, .. } | Self::KeepBoth { expected, .. } => expected.state(),
        }
    }
}

/// What the base gets once the file has its name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Coming {
    pub(crate) id: String,
    pub(crate) forget: Option<String>,
    pub(crate) replaces: Option<String>,
    pub(crate) place: Option<(String, String)>,
    pub(crate) size: Option<u64>,
    pub(crate) hash: Option<String>,
    pub(crate) etag: Option<String>,
    pub(crate) ctag: Option<String>,
    pub(crate) modified_ms: Option<i64>,
    pub(crate) local_hash: String,
}

/// A temporary file and what it is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    name: String,
    folder: Vec<u8>,
    folder_identity: Option<KeptIdentity>,
    identity: Option<KeptIdentity>,
    sealed: Option<(u64, i64, u32)>,
    /// The remote file.
    pub(crate) item: String,
    /// The version of it, as [`version_key`] writes it.
    pub(crate) version: String,
    /// The name it is for.
    target: Vec<u8>,
    pub(crate) purpose: Purpose,
    /// Written with the seal.
    pub(crate) coming: Option<Coming>,
    /// How often this version was started again from nothing.
    pub(crate) restarts: u32,
}

/// What tells one version of a file's content from another.
pub(crate) fn version_key(item: &asya_drive_state::RemoteItem) -> String {
    let tag = item.ctag.as_ref().or(item.etag.as_ref());
    match (&item.hash, tag) {
        (Some(hash), _) => format!("{:?} {hash}", item.size),
        (None, tag) => format!("{:?} tag {tag:?}", item.size),
    }
}

impl Entry {
    pub(crate) fn new(
        name: &TempName,
        folder: &RelPath,
        target: &Name,
        purpose: Purpose,
        item: &asya_drive_state::RemoteItem,
    ) -> Self {
        Self {
            name: name.as_name().as_os_str().to_string_lossy().into_owned(),
            folder: folder.as_path().as_os_str().as_encoded_bytes().to_vec(),
            folder_identity: None,
            identity: None,
            sealed: None,
            item: item.id.as_str().to_owned(),
            version: version_key(item),
            target: target.as_os_str().as_encoded_bytes().to_vec(),
            purpose,
            coming: None,
            restarts: 0,
        }
    }

    /// Takes in what `record` says: who the file is, where, and whether it is sealed.
    pub(crate) fn take(&mut self, record: &TempRecord) {
        self.folder = record
            .folder
            .as_path()
            .as_os_str()
            .as_encoded_bytes()
            .to_vec();
        self.folder_identity = Some(record.folder_identity.into());
        self.identity = Some(record.identity.into());
        self.sealed = record
            .sealed
            .map(|sealed| (sealed.size, sealed.mtime.sec(), sealed.mtime.nsec()));
    }

    pub(crate) fn temp_name(&self) -> Option<TempName> {
        TempName::from_name(&Name::from_disk(&self.name).ok()?)
    }

    pub(crate) fn folder(&self) -> Option<RelPath> {
        crate::convert::rel_path(Path::new(&os_name(&self.folder)))
    }

    pub(crate) fn move_to(&mut self, folder: &RelPath) {
        self.folder = folder.as_path().as_os_str().as_encoded_bytes().to_vec();
    }

    pub(crate) fn target(&self) -> Option<Name> {
        Name::from_disk(os_name(&self.target)).ok()
    }

    pub(crate) fn is_in(&self, folder: &RelPath) -> bool {
        self.folder == folder.as_path().as_os_str().as_encoded_bytes()
    }

    /// The same content for another plan's step.
    pub(crate) fn is_now_for(&mut self, target: &Name, purpose: Purpose) {
        self.target = target.as_os_str().as_encoded_bytes().to_vec();
        self.purpose = purpose;
        self.coming = None;
    }

    /// The record; `None` while only the name is known.
    pub(crate) fn record(&self) -> Option<TempRecord> {
        Some(TempRecord {
            folder: self.folder()?,
            folder_identity: self.folder_identity?.into(),
            name: self.temp_name()?,
            identity: self.identity?.into(),
            sealed: match self.sealed {
                Some((size, sec, nsec)) => Some(Sealed {
                    size,
                    mtime: Timestamp::new(sec, nsec)?,
                }),
                None => None,
            },
        })
    }
}

/// What `SQLite` keeps beside a database.
const SIDECARS: [&str; 2] = ["-wal", "-shm"];

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

fn remove(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The journals set aside from `path`.
fn set_aside(path: &Path) -> io::Result<Vec<PathBuf>> {
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return Ok(Vec::new());
    };
    let folder = if folder.as_os_str().is_empty() {
        Path::new(".")
    } else {
        folder
    };
    let mut start = name.to_owned();
    start.push(".unreadable-");
    let mut found = Vec::new();
    for entry in fs::read_dir(folder)? {
        let name = entry?.file_name();
        let number = name
            .as_encoded_bytes()
            .strip_prefix(start.as_encoded_bytes());
        if number.is_some_and(|number| number.iter().all(u8::is_ascii_digit)) {
            found.push(folder.join(name));
        }
    }
    Ok(found)
}

/// Deletes the journal `path` ([`Settings::journal`](crate::Settings::journal)) of a root that is
/// synced no more, with everything that belongs to it: it holds names of the user's files. The root's
/// engine was stopped before. A journal that is not there is no error.
///
/// # Errors
///
/// What the system says; what is left then goes with the next call.
pub fn remove_journal(path: &Path) -> io::Result<()> {
    let aside = match set_aside(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        aside => aside?,
    };
    remove(path)?;
    for sidecar in SIDECARS {
        remove(&beside(path, sidecar))?;
    }
    aside.iter().try_for_each(|aside| remove(aside))
}

/// Removes the lines of `table` that are no `T`, though the database is in order: one line must not
/// keep the engine from its work, nor cost what the others know.
fn remove_unreadable<T: DeserializeOwned>(
    connection: &Connection,
    table: &'static str,
) -> rusqlite::Result<()> {
    // Of a table without row ids each line is found by what is in it: its bytes, for SQLite does not
    // see to it that text is text.
    let lines: Vec<Vec<u8>> = connection
        .prepare(&format!("SELECT entry FROM {table}"))?
        .query_map([], |row| {
            Ok(match row.get_ref(0)? {
                ValueRef::Text(line) | ValueRef::Blob(line) => line.to_vec(),
                _ => Vec::new(),
            })
        })?
        .collect::<Result<_, _>>()?;
    for line in lines {
        let read = std::str::from_utf8(&line)
            .map_err(|error| error.to_string())
            .and_then(|text| serde_json::from_str::<T>(text).map_err(|error| error.to_string()));
        if let Err(error) = read {
            tracing::warn!(
                error,
                table,
                "a line of the engine's journal cannot be read"
            );
            connection.execute(
                &format!("DELETE FROM {table} WHERE CAST(entry AS BLOB) = ?1"),
                [&line],
            )?;
        }
    }
    Ok(())
}

/// The open journal.
#[derive(Debug)]
pub(crate) struct Journal {
    connection: Connection,
}

impl Journal {
    /// Opens the journal at `path`, or begins one.
    pub(crate) fn open(path: &Path) -> Result<Self, JournalError> {
        match Self::try_open(path) {
            Err(Attempt::Unreadable(reason)) => {
                let mut aside = path.as_os_str().to_owned();
                aside.push(format!(".unreadable-{}", crate::now_nanos()));
                tracing::warn!(
                    reason,
                    "the engine's journal cannot be read; a new one begins"
                );
                let aside = PathBuf::from(aside);
                let failed = |error: io::Error| JournalError(error.to_string());
                fs::rename(path, &aside).map_err(failed)?;
                for sidecar in SIDECARS {
                    remove(&beside(path, sidecar)).map_err(failed)?;
                }
                // Each holds names of the user's files, and a disk that fails often makes many.
                for older in set_aside(path).map_err(failed)? {
                    if older != aside
                        && let Err(error) = remove(&older)
                    {
                        tracing::debug!(%error, "an old journal set aside is left");
                    }
                }
                Self::try_open(path).map_err(Attempt::into_error)
            }
            result => result.map_err(Attempt::into_error),
        }
    }

    fn try_open(path: &Path) -> Result<Self, Attempt> {
        let connection = Connection::open(path)?;
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "journal_mode", "wal")?;
        // On the disk when a call returns: the order of the writes is what makes a crash harmless.
        connection.pragma_update(None, "synchronous", "full")?;
        // macOS' own call for that (`F_FULLFSYNC`); elsewhere these do nothing.
        connection.pragma_update(None, "fullfsync", true)?;
        connection.pragma_update(None, "checkpoint_fullfsync", true)?;
        let read = |name| connection.pragma_query_value(None, name, |row| row.get::<_, i32>(0));
        match (read("application_id")?, read("user_version")?) {
            (0, 0) => {
                let tables: i64 =
                    connection
                        .query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
                if tables != 0 {
                    return Err(Attempt::Unreadable("it is another program's".to_owned()));
                }
                connection.execute_batch(&format!(
                    "BEGIN IMMEDIATE; {SCHEMA} {STOPS} {STAYING} {TRASHED} {LISTED} {NOT_FOUND} {ASKED_LINK} {BOUND} \
                     {UNKNOWN} {SET_UNKNOWN} PRAGMA application_id = {APPLICATION_ID}; PRAGMA user_version = {VERSION}; COMMIT;"
                ))?;
            }
            (APPLICATION_ID, VERSION) => {
                // Without the tables' own CHECKs: one line that is no JSON would count as a damaged
                // database, and cost all the others.
                connection.pragma_update(None, "ignore_check_constraints", true)?;
                let check: String =
                    connection.pragma_query_value(None, "quick_check", |row| row.get(0))?;
                connection.pragma_update(None, "ignore_check_constraints", false)?;
                if check != "ok" {
                    return Err(Attempt::Unreadable(check));
                }
                let knew_questions: bool = connection.query_row(
                    "SELECT EXISTS (SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'asked')",
                    [],
                    |row| row.get(0),
                )?;
                let unknown = if knew_questions { "" } else { SET_UNKNOWN };
                connection.execute_batch(&format!(
                    "BEGIN IMMEDIATE; {STOPS} {STAYING} {TRASHED} {LISTED} {NOT_FOUND} {ASKED_LINK} {BOUND} {UNKNOWN} \
                     {unknown} COMMIT;"
                ))?;
                remove_unreadable::<Entry>(&connection, "temp_file")?;
                remove_unreadable::<(String, Issue)>(&connection, "issue")?;
            }
            (APPLICATION_ID, newer) => {
                return Err(Attempt::Failed(JournalError(format!(
                    "it was written by a newer Asya Drive (version {newer})"
                ))));
            }
            _ => return Err(Attempt::Unreadable("it is another program's".to_owned())),
        }
        let journal = Self { connection };
        if !journal.can_read_questions()? {
            tracing::warn!("a question in the engine's journal cannot be read; all are asked anew");
            // The good lines too: every deletion is asked about now, and half a stop is none.
            journal.connection.execute_batch(&format!(
                "BEGIN IMMEDIATE; {SET_UNKNOWN} DELETE FROM stop_file; DELETE FROM stop; \
                 DELETE FROM asked; COMMIT;"
            ))?;
        }
        Ok(journal)
    }

    /// Whether every safety stop, and everything the user was asked about, can be read.
    fn can_read_questions(&self) -> rusqlite::Result<bool> {
        let roots: Vec<Option<RootId>> = self
            .connection
            .prepare(
                "SELECT root FROM stop UNION SELECT root FROM stop_file UNION SELECT root FROM asked",
            )?
            .query_map([], |row| {
                let root = row.get_ref(0)?.as_blob().ok();
                let root = root.and_then(|root| <[u8; 16]>::try_from(root).ok());
                Ok(root.map(RootId::from_bytes))
            })?
            .collect::<Result<_, _>>()?;
        let can_read = |root: RootId| self.stop(root).is_ok() && self.asked(root).is_ok();
        Ok(roots.into_iter().all(|root| root.is_some_and(can_read)))
    }

    /// Whether [`stop`](Self::stop) and [`asked`](Self::asked) are all that the user was asked about
    /// ([`UNKNOWN`]).
    pub(crate) fn are_questions_known(&self) -> Result<bool, JournalError> {
        let sql = "SELECT NOT EXISTS (SELECT 1 FROM questions_unknown)";
        let mut statement = self.connection.prepare_cached(sql)?;
        Ok(statement.query_row([], |row| row.get(0))?)
    }

    /// Nothing was synced yet, so nothing can have been asked about.
    pub(crate) fn has_no_questions(&self) -> Result<(), JournalError> {
        self.connection
            .execute("DELETE FROM questions_unknown", [])?;
        Ok(())
    }

    /// The temporary files of `root`.
    pub(crate) fn temp_files(&self, root: RootId) -> Result<Vec<Entry>, JournalError> {
        self.list(
            "SELECT entry FROM temp_file WHERE root = ?1 ORDER BY name",
            root,
        )
    }

    fn list<T: DeserializeOwned>(&self, sql: &str, root: RootId) -> Result<Vec<T>, JournalError> {
        let texts: Vec<String> = self
            .connection
            .prepare_cached(sql)?
            .query_map([root.to_bytes()], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        texts
            .iter()
            .map(|text| serde_json::from_str(text).map_err(JournalError::from))
            .collect()
    }

    /// Writes down `entry`, new or again.
    pub(crate) fn write(&self, root: RootId, entry: &Entry) -> Result<(), JournalError> {
        crate::step("write the journal").map_err(JournalError)?;
        self.connection
            .prepare_cached(
                "INSERT INTO temp_file (name, root, entry) VALUES (?1, ?2, ?3) \
                 ON CONFLICT (name) DO UPDATE SET entry = excluded.entry",
            )?
            .execute((&entry.name, root.to_bytes(), serde_json::to_string(entry)?))?;
        Ok(())
    }

    /// Writes down several entries, all or none.
    pub(crate) fn write_all<'a>(
        &mut self,
        root: RootId,
        entries: impl IntoIterator<Item = &'a Entry>,
    ) -> Result<(), JournalError> {
        crate::step("write the journal").map_err(JournalError)?;
        let transaction = self.connection.transaction()?;
        for entry in entries {
            transaction
                .prepare_cached(
                    "INSERT INTO temp_file (name, root, entry) VALUES (?1, ?2, ?3) \
                     ON CONFLICT (name) DO UPDATE SET entry = excluded.entry",
                )?
                .execute((&entry.name, root.to_bytes(), serde_json::to_string(entry)?))?;
        }
        Ok(transaction.commit()?)
    }

    /// An engine is about to run for `root`, whose folder was bound `at` that time. Bound at another time than when the
    /// last one ran, the folder was let go in between and is synced anew, with a base that was emptied: this journal is one
    /// that could not be taken over then ([`carry_over`]). What a download is to become is still finished in the folder, and
    /// the user is still told what they have to know, but nothing of that time says what both sides had.
    pub(crate) fn runs_for(&mut self, root: RootId, at: i64) -> Result<(), JournalError> {
        let known: Option<i64> = self
            .connection
            .prepare_cached("SELECT at FROM bound WHERE root = ?1")?
            .query_row([root.to_bytes()], |row| row.get(0))
            .optional()?;
        if known == Some(at) {
            return Ok(());
        }
        let mut entries = if known.is_some() {
            self.temp_files(root)?
        } else {
            // It is new, or from before this was written down.
            Vec::new()
        };
        entries.retain(|entry| entry.coming.is_some());
        crate::step("write down when the folder was bound").map_err(JournalError)?;
        let transaction = self.connection.transaction()?;
        for mut entry in entries {
            entry.coming = None;
            transaction
                .prepare_cached("UPDATE temp_file SET entry = ?2 WHERE name = ?1")?
                .execute((&entry.name, serde_json::to_string(&entry)?))?;
        }
        if known.is_some() {
            transaction.execute("DELETE FROM staying WHERE root = ?1", [root.to_bytes()])?;
            transaction.execute("DELETE FROM asked_link WHERE root = ?1", [root.to_bytes()])?;
        }
        transaction.execute(
            "INSERT OR REPLACE INTO bound (root, at) VALUES (?1, ?2)",
            (root.to_bytes(), at),
        )?;
        Ok(transaction.commit()?)
    }

    /// Closes the lines of `entries`, all or none.
    pub(crate) fn close_all<'a>(
        &mut self,
        entries: impl IntoIterator<Item = &'a Entry>,
    ) -> Result<(), JournalError> {
        crate::step("close a line of the journal").map_err(JournalError)?;
        let transaction = self.connection.transaction()?;
        for entry in entries {
            transaction
                .prepare_cached("DELETE FROM temp_file WHERE name = ?1")?
                .execute([&entry.name])?;
        }
        Ok(transaction.commit()?)
    }

    /// Closes the line of `entry`.
    pub(crate) fn close(&self, entry: &Entry) -> Result<(), JournalError> {
        crate::step("close a line of the journal").map_err(JournalError)?;
        self.connection
            .prepare_cached("DELETE FROM temp_file WHERE name = ?1")?
            .execute([&entry.name])?;
        Ok(())
    }

    /// The issues of `root`.
    pub(crate) fn issues<T: DeserializeOwned>(&self, root: RootId) -> Result<Vec<T>, JournalError> {
        self.list("SELECT entry FROM issue WHERE root = ?1 ORDER BY key", root)
    }

    /// Writes the issues that changed and removes those that are gone, all or none.
    pub(crate) fn change_issues<T: Serialize>(
        &mut self,
        root: RootId,
        changed: &[(String, T)],
        gone: &[String],
    ) -> Result<(), JournalError> {
        if changed.is_empty() && gone.is_empty() {
            return Ok(());
        }
        let transaction = self.connection.transaction()?;
        for (key, issue) in changed {
            transaction
                .prepare_cached(
                    "INSERT INTO issue (root, key, entry) VALUES (?1, ?2, ?3) \
                     ON CONFLICT (root, key) DO UPDATE SET entry = excluded.entry",
                )?
                .execute((root.to_bytes(), key, serde_json::to_string(issue)?))?;
        }
        for key in gone {
            transaction
                .prepare_cached("DELETE FROM issue WHERE root = ?1 AND key = ?2")?
                .execute((root.to_bytes(), key))?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// The safety stop that was shown of `root` when it was last written down.
    pub(crate) fn stop(&self, root: RootId) -> Result<Option<Stop>, JournalError> {
        let root = root.to_bytes();
        let line: Option<(i64, String, String, i64)> = self
            .connection
            .prepare_cached("SELECT number, deletes, reason, synced FROM stop WHERE root = ?1")?
            .query_row([root], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
            })
            .optional()?;
        let Some((number, deletes, reason, synced)) = line else {
            return Ok(None);
        };
        let unknown = |what: &str| JournalError(format!("a safety stop has an unknown {what}"));
        let files: Vec<(String, Vec<u8>)> = self
            .connection
            .prepare_cached("SELECT id, path FROM stop_file WHERE root = ?1 ORDER BY place")?
            .query_map([root], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let files = files.into_iter().map(|(id, path)| {
            let path = os_name(&path).into_owned().into();
            ItemId::new(&id)
                .map(|id| StopFile {
                    id,
                    path,
                    online: None,
                })
                .map_err(|_| unknown("file"))
        });
        Ok(Some(Stop {
            id: u64::try_from(number).map_err(|_| unknown("number"))?,
            deletes: match deletes.as_str() {
                "here" => Whose::Here,
                "there" => Whose::There,
                _ => return Err(unknown("side")),
            },
            reason: match reason.as_str() {
                "looks_empty" => StopReason::LooksEmpty,
                "too_many" => StopReason::TooMany,
                _ => return Err(unknown("reason")),
            },
            files: Arc::new(files.collect::<Result<_, JournalError>>()?),
            synced: usize::try_from(synced).map_err(|_| unknown("size"))?,
            answered: false,
            may_be_hidden: false,
        }))
    }

    /// Where and what the user was asked about of `root`, and what is not done with.
    pub(crate) fn asked(&self, root: RootId) -> Result<Asked, JournalError> {
        let lines: Vec<(String, String)> = self
            .connection
            .prepare_cached("SELECT side, id FROM asked WHERE root = ?1")?
            .query_map([root.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        let asked = lines.into_iter().map(|(side, id)| {
            let side = match side.as_str() {
                "here" => Side::Local,
                "there" => Side::Remote,
                _ => return Err(JournalError("a question has an unknown side".to_owned())),
            };
            Ok((side, RemoteId::new(&id)))
        });
        asked.collect()
    }

    /// Writes down which safety stop is shown of `root`, and everything the user was asked about there: all
    /// of it or nothing. A stop keeps its number only while nothing of it changes, so what has the same number
    /// and the same `asked` is not written again.
    ///
    /// Without `asked` only the stop is written: what the user was asked about is still not known. With it, it
    /// is from then on.
    pub(crate) fn keep_stop(
        &mut self,
        root: RootId,
        stop: Option<&Stop>,
        asked: Option<&Asked>,
    ) -> Result<(), JournalError> {
        let is_asked = match asked {
            // One that was damaged since it was written is written again.
            Some(asked) => {
                self.are_questions_known()? && self.asked(root).is_ok_and(|known| known == *asked)
            }
            None => true,
        };
        let root = root.to_bytes();
        let known: Option<i64> = self
            .connection
            .prepare_cached("SELECT number FROM stop WHERE root = ?1")?
            .query_row([root], |row| row.get(0))
            .optional()?;
        let number = stop.map(|stop| i64::try_from(stop.id).unwrap_or(i64::MAX));
        if known == number && is_asked {
            return Ok(());
        }
        crate::step("write down a safety stop").map_err(JournalError)?;
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM stop_file WHERE root = ?1", [root])?;
        transaction.execute("DELETE FROM stop WHERE root = ?1", [root])?;
        if let Some(asked) = asked {
            transaction.execute("DELETE FROM questions_unknown", [])?;
            transaction.execute("DELETE FROM asked WHERE root = ?1", [root])?;
            let mut line = transaction
                .prepare_cached("INSERT INTO asked (root, side, id) VALUES (?1, ?2, ?3)")?;
            for (side, id) in asked {
                let side = match side {
                    Side::Local => "here",
                    Side::Remote => "there",
                };
                line.execute((root, side, id.as_str()))?;
            }
        }
        if let (Some(stop), Some(number)) = (stop, number) {
            let deletes = match stop.deletes {
                Whose::Here => "here",
                Whose::There => "there",
            };
            let reason = match stop.reason {
                StopReason::LooksEmpty => "looks_empty",
                StopReason::TooMany => "too_many",
            };
            let synced = i64::try_from(stop.synced).unwrap_or(i64::MAX);
            transaction.execute(
                "INSERT INTO stop (root, number, deletes, reason, synced) \
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                (root, number, deletes, reason, synced),
            )?;
            let mut line = transaction.prepare_cached(
                "INSERT INTO stop_file (root, place, id, path) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (place, file) in (0_i64..).zip(stop.files.iter()) {
                let path = file.path.as_os_str().as_encoded_bytes();
                line.execute((root, place, file.id.as_str(), path))?;
            }
        }
        transaction.commit()?;
        Ok(())
    }

    /// The online-only files of `root` that stay here because the user said so.
    pub(crate) fn staying(&self, root: RootId) -> Result<Asked, JournalError> {
        let ids: Vec<String> = self
            .connection
            .prepare_cached("SELECT id FROM staying WHERE root = ?1")?
            .query_map([root.to_bytes()], |row| row.get(0))?
            .collect::<Result<_, _>>()?;
        let files = ids.iter().map(|id| (Side::Local, RemoteId::new(id)));
        Ok(files.collect())
    }

    /// Writes down which those are, all of them or nothing. The same `files` are not written again.
    pub(crate) fn keep_staying(&mut self, root: RootId, files: &Asked) -> Result<(), JournalError> {
        if self.staying(root)? == *files {
            return Ok(());
        }
        crate::step("write down what stays").map_err(JournalError)?;
        let root = root.to_bytes();
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM staying WHERE root = ?1", [root])?;
        for (_, id) in files {
            transaction
                .prepare_cached("INSERT INTO staying (root, id) VALUES (?1, ?2)")?
                .execute((root, id.as_str()))?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// Takes the lines that came from another journal for `root`.
    pub(crate) fn take_carried(&self, root: RootId) -> Result<(), JournalError> {
        self.connection.execute(
            "UPDATE OR REPLACE issue SET root = ?1 WHERE root = ?2",
            (root.to_bytes(), CARRIED),
        )?;
        Ok(())
    }

    /// Notes that `path`, in the trash, holds `bytes`.
    pub(crate) fn note_trashed(&self, path: &Path, bytes: u64) -> Result<(), JournalError> {
        self.connection
            .prepare_cached("INSERT OR REPLACE INTO trashed (path, bytes) VALUES (?1, ?2)")?
            .execute((
                path.as_os_str().as_encoded_bytes(),
                i64::try_from(bytes).unwrap_or(i64::MAX),
            ))?;
        Ok(())
    }

    /// When the drive of `root` was last to be listed in full; `None` when nobody knows.
    pub(crate) fn listed_at(&self, root: RootId) -> Result<Option<i64>, JournalError> {
        let mut statement = self
            .connection
            .prepare_cached("SELECT at FROM listed WHERE root = ?1")?;
        Ok(statement
            .query_row([root.to_bytes()], |row| row.get(0))
            .optional()?)
    }

    /// The drive of `root` is to be listed in full, `at` that time.
    pub(crate) fn set_listed_at(&mut self, root: RootId, at: i64) -> Result<(), JournalError> {
        self.connection
            .prepare_cached("INSERT OR REPLACE INTO listed (root, at) VALUES (?1, ?2)")?
            .execute((root.to_bytes(), at))?;
        Ok(())
    }

    /// What the drive of `root` did not find, by id, and when it said so first.
    pub(crate) fn not_found(&self, root: RootId) -> Result<HashMap<String, i64>, JournalError> {
        let rows: HashMap<String, i64> = self
            .connection
            .prepare_cached("SELECT id, at FROM not_found WHERE root = ?1")?
            .query_map([root.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// Writes down that the drive of `root` did not find each of `found_not` at that time, and forgets it of those
    /// without one. All of it or nothing.
    pub(crate) fn note_not_found(
        &mut self,
        root: RootId,
        found_not: &[(String, Option<i64>)],
    ) -> Result<(), JournalError> {
        if found_not.is_empty() {
            return Ok(());
        }
        let root = root.to_bytes();
        let transaction = self.connection.transaction()?;
        for (id, at) in found_not {
            match at {
                Some(at) => transaction
                    .prepare_cached(
                        "INSERT OR REPLACE INTO not_found (root, id, at) VALUES (?1, ?2, ?3)",
                    )?
                    .execute((root, id, at))?,
                None => transaction
                    .prepare_cached("DELETE FROM not_found WHERE root = ?1 AND id = ?2")?
                    .execute((root, id))?,
            };
        }
        transaction.commit()?;
        Ok(())
    }

    /// The documents of `root` the user was asked about, and when each had been changed last by then.
    pub(crate) fn asked_links(
        &self,
        root: RootId,
    ) -> Result<HashMap<String, Option<i64>>, JournalError> {
        let rows: HashMap<String, Option<i64>> = self
            .connection
            .prepare_cached("SELECT id, changed FROM asked_link WHERE root = ?1")?
            .query_map([root.to_bytes()], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        Ok(rows)
    }

    /// Writes down that the user of `root` is asked about each document of `asked`, and when that was changed last; those
    /// that are `over` are forgotten. All of it or nothing.
    pub(crate) fn note_asked_links(
        &mut self,
        root: RootId,
        asked: &[(&str, Option<i64>)],
        over: &[&str],
    ) -> Result<(), JournalError> {
        let root = root.to_bytes();
        let transaction = self.connection.transaction()?;
        for (id, changed) in asked {
            transaction
                .prepare_cached(
                    "INSERT OR REPLACE INTO asked_link (root, id, changed) VALUES (?1, ?2, ?3)",
                )?
                .execute((root, id, changed))?;
        }
        for id in over {
            transaction
                .prepare_cached("DELETE FROM asked_link WHERE root = ?1 AND id = ?2")?
                .execute((root, id))?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// How much of what was put in the trash is still there, in bytes. What is not is forgotten.
    pub(crate) fn trashed(&mut self) -> Result<u64, JournalError> {
        let (sum, gone) = still_there(&self.connection)?;
        if !gone.is_empty() {
            let transaction = self.connection.transaction()?;
            for path in gone {
                transaction
                    .prepare_cached("DELETE FROM trashed WHERE path = ?1")?
                    .execute([path])?;
            }
            transaction.commit()?;
        }
        Ok(sum)
    }
}

/// How much of what `connection` knows to be put in the trash is still there, in bytes, and what is not.
fn still_there(connection: &Connection) -> rusqlite::Result<(u64, Vec<Vec<u8>>)> {
    let lines: Vec<(Vec<u8>, i64)> = connection
        .prepare_cached("SELECT path, bytes FROM trashed")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut sum = 0_u64;
    let mut gone = Vec::new();
    for (path, bytes) in lines {
        let there = fs::symlink_metadata(&*os_name(&path));
        if there.is_err_and(|error| error.kind() == io::ErrorKind::NotFound) {
            gone.push(path);
        } else {
            sum = sum.saturating_add(u64::try_from(bytes).unwrap_or(0));
        }
    }
    Ok((sum, gone))
}

/// How much of what Asya Drive put in the trash for the root of the journal `path`
/// ([`Settings::journal`](crate::Settings::journal)) is still there, in bytes: what
/// [`View::trashed_bytes`](crate::View::trashed_bytes) says while an engine runs, for when none does.
/// Without a journal it is nothing. The journal is only read: none is begun, brought to another version
/// or set aside. An engine may run on it. **This blocks** on the disk.
///
/// # Errors
///
/// [`JournalError`]: it cannot be read, or is no journal of this version.
pub fn trashed_bytes(path: &Path) -> Result<u64, JournalError> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(JournalError(error.to_string())),
        Ok(_) => {}
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = Connection::open_with_flags(path, flags)?;
    connection.busy_timeout(Duration::from_secs(5))?;
    let read = |name| connection.pragma_query_value(None, name, |row| row.get::<_, i32>(0));
    match (read("application_id")?, read("user_version")?) {
        // An engine is about to begin it, in one transaction with its tables.
        (0, 0) => Ok(0),
        (APPLICATION_ID, VERSION) => Ok(still_there(&connection)?.0),
        (APPLICATION_ID, other) => Err(JournalError(format!("it is of version {other}"))),
        _ => Err(JournalError("it is another program's".to_owned())),
    }
}

/// Takes what the user has still to be told, and what is known of the trash, from the journal
/// `from` of a folder that is synced no more into the journal `to` of the one that is, or will be: the
/// notices, which are told until the user has read them
/// ([`Group::is_notice`](crate::Group::is_notice)). To be called before
/// [`remove_journal`] of `from`, and while no engine runs on either. Called again it does nothing
/// twice. Returns how many notices were taken over; without a journal at `from` there are none.
///
/// # Errors
///
/// [`JournalError`]: `from` is as it was, and must not be removed yet.
pub fn carry_over(from: &Path, to: &Path) -> Result<usize, JournalError> {
    match fs::symlink_metadata(from) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(JournalError(error.to_string())),
        Ok(_) => {}
    }
    let old = Journal::open(from)?;
    let mut lines: Vec<(String, String)> = Vec::new();
    {
        let mut statement = old
            .connection
            .prepare("SELECT key, entry FROM issue ORDER BY root, key")?;
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            let (key, entry): (String, String) = (row.get(0)?, row.get(1)?);
            let (_, issue): (String, Issue) = serde_json::from_str(&entry)?;
            if issue.group.is_notice() {
                lines.push((key, entry));
            }
        }
    }
    let trashed: Vec<(Vec<u8>, i64)> = old
        .connection
        .prepare("SELECT path, bytes FROM trashed")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    if lines.is_empty() && trashed.is_empty() {
        return Ok(0);
    }
    let mut new = Journal::open(to)?;
    let transaction = new.connection.transaction()?;
    for (key, entry) in &lines {
        // One that an engine has taken for its root already is there under that.
        transaction.execute(
            "INSERT INTO issue (root, key, entry) SELECT ?1, ?2, ?3 \
             WHERE NOT EXISTS (SELECT 1 FROM issue WHERE key = ?2)",
            (CARRIED, key, entry),
        )?;
    }
    for line in &trashed {
        transaction.execute(
            "INSERT OR IGNORE INTO trashed (path, bytes) VALUES (?1, ?2)",
            (&line.0, line.1),
        )?;
    }
    transaction.commit()?;
    Ok(lines.len())
}

/// How an attempt to open the journal ended badly.
enum Attempt {
    Unreadable(String),
    Failed(JournalError),
}

impl Attempt {
    fn into_error(self) -> JournalError {
        match self {
            Self::Unreadable(reason) => JournalError(reason),
            Self::Failed(error) => error,
        }
    }
}

impl From<rusqlite::Error> for Attempt {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt) => {
                Self::Unreadable(error.to_string())
            }
            _ => Self::Failed(error.into()),
        }
    }
}

/// A path as JSON keeps it: its bytes, for it need not be text.
pub(crate) mod path_bytes {
    use std::path::{Path, PathBuf};

    use asya_drive_portable::os_name;
    use serde::{Deserialize as _, Deserializer, Serializer};

    pub(crate) fn serialize<S: Serializer>(path: &Path, to: S) -> Result<S::Ok, S::Error> {
        to.collect_seq(path.as_os_str().as_encoded_bytes())
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(from: D) -> Result<PathBuf, D::Error> {
        Vec::<u8>::deserialize(from).map(|bytes| os_name(&bytes).into_owned().into())
    }
}

/// The same for a path that need not be there.
pub(crate) mod maybe_path_bytes {
    use std::path::PathBuf;

    use asya_drive_portable::os_name;
    use serde::{Deserialize as _, Deserializer, Serialize as _, Serializer};

    #[allow(clippy::ref_option, reason = "the shape serde calls")]
    pub(crate) fn serialize<S: Serializer>(
        path: &Option<PathBuf>,
        to: S,
    ) -> Result<S::Ok, S::Error> {
        let bytes = path
            .as_ref()
            .map(|path| path.as_os_str().as_encoded_bytes());
        bytes.serialize(to)
    }

    pub(crate) fn deserialize<'de, D: Deserializer<'de>>(
        from: D,
    ) -> Result<Option<PathBuf>, D::Error> {
        let bytes = Option::<Vec<u8>>::deserialize(from)?;
        Ok(bytes.map(|bytes| os_name(&bytes).into_owned().into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::issues::{Group, Issues, Left, Retry};

    fn root() -> RootId {
        RootId::from_bytes([3; 16])
    }

    fn entry(id: &str) -> Entry {
        let item = asya_drive_state::RemoteItem {
            id: asya_drive_state::ItemId::new(id).unwrap(),
            parent: None,
            name: None,
            kind: Some(asya_drive_state::ItemKind::File),
            size: Some(1),
            hash: None,
            etag: None,
            ctag: None,
            modified_ms: None,
            state: asya_drive_state::ItemState::Present,
            held: false,
            also_in: Vec::new(),
        };
        let target = Name::from_disk("a").unwrap();
        let name = TempName::new().unwrap();
        Entry::new(&name, &RelPath::root(), &target, Purpose::New, &item)
    }

    #[test]
    fn a_line_that_cannot_be_read_goes_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.db");
        let mut journal = Journal::open(&path).unwrap();
        let mut good = entry("good");
        good.restarts = 2;
        journal.write(root(), &good).unwrap();
        let mut issues = Issues::default();
        let told = Path::new("told");
        issues.meet(
            "itold".to_owned(),
            Group::InUse,
            told,
            None,
            None,
            Retry::Soon,
            1,
        );
        issues.end(true, &mut journal, root()).unwrap();
        for sql in [
            "INSERT INTO temp_file (name, root, entry) \
             SELECT 'bad', root, '{\"name\": 7}' FROM temp_file",
            "INSERT INTO issue (root, key, entry) SELECT root, 'bad', '[1]' FROM issue",
            // Damaged on the disk: no text at all, and good JSON with a byte in it that is no text.
            "PRAGMA ignore_check_constraints = ON",
            "INSERT INTO temp_file (name, root, entry) \
             SELECT 'worse', root, CAST(x'fffe00' AS TEXT) FROM temp_file LIMIT 1",
            "INSERT INTO issue (root, key, entry) \
             SELECT root, 'worse', CAST(x'5b22ff225d' AS TEXT) FROM issue LIMIT 1",
        ] {
            journal.connection.execute(sql, []).unwrap();
        }
        assert!(journal.temp_files(root()).is_err());
        drop(journal);

        let journal = Journal::open(&path).unwrap();
        assert_eq!(journal.temp_files(root()).unwrap(), [good]);
        let issues = Issues::load(&journal, root()).unwrap().list();
        assert_eq!(issues.len(), 1);
        assert_eq!(issues[0].path, told);
        assert_eq!(set_aside(&path).unwrap(), [] as [std::path::PathBuf; 0]);
    }

    #[test]
    fn a_journal_used_again_after_its_folder_was_let_go_says_nothing_of_what_was_synced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.db");
        let another = RootId::from_bytes([4; 16]);
        let mut placed = entry("placed");
        placed.coming = Some(Coming {
            id: "placed".to_owned(),
            forget: None,
            replaces: None,
            place: None,
            size: Some(1),
            hash: None,
            etag: None,
            ctag: None,
            modified_ms: None,
            local_hash: "h".to_owned(),
        });
        let mut elsewhere = placed.clone();
        elsewhere.name = "elsewhere".to_owned();
        let staying: Asked = HashSet::from([(Side::Local, RemoteId::new("a"))]);
        let mut journal = Journal::open(&path).unwrap();
        journal.write(root(), &placed).unwrap();
        journal.write(another, &elsewhere).unwrap();
        journal.keep_staying(root(), &staying).unwrap();
        // The first engine, and every start of the same binding, find it as it is.
        for _ in 0..2 {
            journal.runs_for(root(), 5).unwrap();
            assert_eq!(journal.temp_files(root()).unwrap(), [placed.clone()]);
            assert_eq!(journal.staying(root()).unwrap(), staying);
            drop(journal);
            journal = Journal::open(&path).unwrap();
        }

        journal.runs_for(root(), 6).unwrap();
        let left = Entry {
            coming: None,
            ..placed
        };
        assert_eq!(journal.temp_files(root()).unwrap(), [left]);
        assert_eq!(journal.staying(root()).unwrap(), Asked::new());
        assert_eq!(journal.temp_files(another).unwrap(), [elsewhere]);
    }

    #[test]
    fn what_stays_because_the_user_said_so_is_known_after_a_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.db");
        let mut journal = Journal::open(&path).unwrap();
        let of = |ids: &[&str]| -> Asked {
            let ids = ids.iter().map(|id| (Side::Local, RemoteId::new(id)));
            ids.collect()
        };
        assert_eq!(journal.staying(root()).unwrap(), of(&[]));
        let another_root = RootId::from_bytes([4; 16]);
        journal.keep_staying(root(), &of(&["a", "b"])).unwrap();
        journal.keep_staying(another_root, &of(&["c"])).unwrap();
        journal.keep_staying(root(), &of(&["b"])).unwrap();
        drop(journal);
        let mut journal = Journal::open(&path).unwrap();
        assert_eq!(journal.staying(root()).unwrap(), of(&["b"]));
        assert_eq!(journal.staying(another_root).unwrap(), of(&["c"]));
        journal.keep_staying(root(), &of(&[])).unwrap();
        assert_eq!(journal.staying(root()).unwrap(), of(&[]));
        // One from before there was this table gets it.
        journal
            .connection
            .execute("DROP TABLE staying", [])
            .unwrap();
        drop(journal);
        let journal = Journal::open(&path).unwrap();
        assert_eq!(journal.staying(another_root).unwrap(), of(&[]));
    }

    #[test]
    fn a_safety_stop_is_kept_whole_and_goes_when_it_is_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.db");
        let mut journal = Journal::open(&path).unwrap();
        let none = Asked::new();
        assert_eq!(journal.stop(root()).unwrap(), None);
        assert_eq!(journal.asked(root()).unwrap(), none);
        journal.keep_stop(root(), None, Some(&none)).unwrap();
        let file = |id: &str, path: &[u8]| StopFile {
            id: ItemId::new(id).unwrap(),
            path: os_name(path).into_owned().into(),
            online: None,
        };
        let first = Stop {
            id: 7,
            deletes: Whose::There,
            reason: StopReason::TooMany,
            // Not in the order of their names, and one that is no text.
            files: Arc::new(vec![file("z", b"d/z"), file("a", b"\xff\n")]),
            synced: 10,
            may_be_hidden: false,
            answered: false,
        };
        let other = Stop {
            id: 8,
            deletes: Whose::Here,
            reason: StopReason::LooksEmpty,
            files: Arc::new(vec![file("b", b"b")]),
            synced: 1,
            may_be_hidden: false,
            answered: false,
        };
        let mut asked = Asked::from([
            (Side::Remote, RemoteId::new("z")),
            (Side::Remote, RemoteId::new("a")),
        ]);
        let another_root = RootId::from_bytes([4; 16]);
        journal
            .keep_stop(another_root, Some(&other), Some(&asked))
            .unwrap();
        // Of an answer nothing is written down.
        let answered = Stop {
            answered: true,
            ..first.clone()
        };
        journal
            .keep_stop(root(), Some(&answered), Some(&asked))
            .unwrap();
        drop(journal);
        let mut journal = Journal::open(&path).unwrap();
        assert_eq!(journal.stop(root()).unwrap(), Some(first.clone()));
        assert_eq!(journal.asked(root()).unwrap(), asked);
        // The same stop while something was asked about on the other side.
        let before = asked.clone();
        asked.insert((Side::Local, RemoteId::new("a")));
        journal
            .keep_stop(root(), Some(&first), Some(&asked))
            .unwrap();
        assert_eq!(journal.asked(root()).unwrap(), asked);
        journal
            .keep_stop(root(), Some(&other), Some(&asked))
            .unwrap();
        assert_eq!(journal.stop(root()).unwrap(), Some(other.clone()));
        assert_eq!(journal.asked(root()).unwrap(), asked);
        // No stop is shown now, and the question is not over.
        journal.keep_stop(root(), None, Some(&asked)).unwrap();
        assert_eq!(journal.stop(root()).unwrap(), None);
        assert_eq!(journal.asked(root()).unwrap(), asked);
        journal.keep_stop(root(), None, Some(&none)).unwrap();
        assert_eq!(journal.asked(root()).unwrap(), none);
        assert_eq!(journal.asked(another_root).unwrap(), before);
        assert_eq!(journal.stop(another_root).unwrap(), Some(other));
        let sql = "SELECT count(*) FROM stop_file";
        let left = journal.connection.query_row(sql, [], |row| row.get(0));
        let left: i64 = left.unwrap();
        assert_eq!(left, 1, "no file of one that is over");
    }

    /// As one of an earlier build, which had none of the three tables, or only the first two.
    #[test]
    fn an_older_journal_gets_the_tables_it_does_not_have() {
        for older in [
            "DROP TABLE stop_file; DROP TABLE stop; DROP TABLE asked; DROP TABLE trashed;",
            "DROP TABLE asked;",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("journal.db");
            let line = entry("a");
            {
                let journal = Journal::open(&path).unwrap();
                journal.write(root(), &line).unwrap();
                journal.connection.execute_batch(older).unwrap();
                assert!(journal.asked(root()).is_err());
            }
            let mut journal = Journal::open(&path).unwrap();
            assert_eq!(set_aside(&path).unwrap(), [] as [std::path::PathBuf; 0]);
            assert_eq!(journal.temp_files(root()).unwrap(), [line]);
            assert_eq!(journal.stop(root()).unwrap(), None);
            assert!(!journal.are_questions_known().unwrap());
            assert_eq!(journal.trashed().unwrap(), 0);
            let asked = Asked::from([(Side::Local, RemoteId::new("a"))]);
            journal.keep_stop(root(), None, Some(&asked)).unwrap();
            drop(journal);
            let journal = Journal::open(&path).unwrap();
            assert_eq!(journal.asked(root()).unwrap(), asked);
        }
    }

    #[test]
    fn what_was_not_found_first_outlives_a_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.db");
        let another = RootId::from_bytes([9; 16]);
        {
            let mut journal = Journal::open(&path).unwrap();
            let both = [("a".to_owned(), Some(3)), ("b".to_owned(), Some(4))];
            journal.note_not_found(root(), &both).unwrap();
            journal.note_not_found(another, &both[..1]).unwrap();
        }
        let mut journal = Journal::open(&path).unwrap();
        let known = journal.not_found(root()).unwrap();
        assert_eq!(
            known,
            HashMap::from([("a".to_owned(), 3), ("b".to_owned(), 4)])
        );
        let change = [("a".to_owned(), None), ("b".to_owned(), Some(7))];
        journal.note_not_found(root(), &change).unwrap();
        let known = journal.not_found(root()).unwrap();
        assert_eq!(known, HashMap::from([("b".to_owned(), 7)]));
        let other = journal.not_found(another).unwrap();
        assert_eq!(other, HashMap::from([("a".to_owned(), 3)]));
        journal
            .connection
            .execute_batch("DROP TABLE not_found;")
            .unwrap();
        drop(journal);
        let journal = Journal::open(&path).unwrap();
        assert!(journal.not_found(root()).unwrap().is_empty());
    }

    #[test]
    fn what_a_document_was_when_the_user_was_asked_outlives_a_start() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.db");
        let another = RootId::from_bytes([9; 16]);
        let known = |journal: &Journal, root: RootId| {
            let known: std::collections::BTreeMap<_, _> =
                journal.asked_links(root).unwrap().into_iter().collect();
            known.into_iter().collect::<Vec<_>>()
        };
        {
            let mut journal = Journal::open(&path).unwrap();
            let asked = [("a", Some(3)), ("b", None)];
            journal.note_asked_links(root(), &asked, &[]).unwrap();
            journal.note_asked_links(another, &asked[..1], &[]).unwrap();
        }
        let mut journal = Journal::open(&path).unwrap();
        let expected = [("a".to_owned(), Some(3)), ("b".to_owned(), None)];
        assert_eq!(known(&journal, root()), expected);
        journal
            .note_asked_links(root(), &[("b", Some(7))], &["a"])
            .unwrap();
        assert_eq!(known(&journal, root()), [("b".to_owned(), Some(7))]);
        assert_eq!(known(&journal, another), expected[..1]);
        // A journal from before this was written down.
        journal
            .connection
            .execute_batch("DROP TABLE asked_link;")
            .unwrap();
        drop(journal);
        let journal = Journal::open(&path).unwrap();
        assert_eq!(known(&journal, root()), [] as [(String, Option<i64>); 0]);
    }

    #[test]
    fn a_question_that_cannot_be_read_makes_all_of_them_unknown() {
        let good = Stop {
            id: 7,
            deletes: Whose::Here,
            reason: StopReason::TooMany,
            files: Arc::new(vec![StopFile {
                id: ItemId::new("a").unwrap(),
                path: "a".into(),
                online: None,
            }]),
            synced: 10,
            may_be_hidden: false,
            answered: false,
        };
        let asked = Asked::from([(Side::Local, RemoteId::new("a"))]);
        for damage in [
            "",
            "UPDATE asked SET side = 'elsewhere'",
            "UPDATE asked SET id = CAST(x'fffe' AS TEXT)",
            "UPDATE asked SET root = x'01'",
            "UPDATE stop SET reason = 'whim'",
            "UPDATE stop SET number = -1",
            "UPDATE stop_file SET id = CAST(x'fffe' AS TEXT)",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("journal.db");
            let line = entry("a");
            {
                let mut journal = Journal::open(&path).unwrap();
                assert!(!journal.are_questions_known().unwrap(), "a new one");
                journal.write(root(), &line).unwrap();
                // While they are not known only the stop is written.
                journal.keep_stop(root(), Some(&good), None).unwrap();
                assert!(!journal.are_questions_known().unwrap());
                assert!(journal.asked(root()).unwrap().is_empty());
                let all = Some(&asked);
                journal.keep_stop(root(), Some(&good), all).unwrap();
                assert!(journal.are_questions_known().unwrap());
                let sql = format!("PRAGMA ignore_check_constraints = ON; {damage}");
                journal.connection.execute_batch(&sql).unwrap();
            }
            let is_known = damage.is_empty();
            for _ in 0..2 {
                let journal = Journal::open(&path).unwrap();
                assert_eq!(set_aside(&path).unwrap(), [] as [std::path::PathBuf; 0]);
                assert_eq!(
                    journal.temp_files(root()).unwrap(),
                    std::slice::from_ref(&line)
                );
                assert_eq!(journal.are_questions_known().unwrap(), is_known, "{damage}");
                let stop = is_known.then(|| good.clone());
                assert_eq!(journal.stop(root()).unwrap(), stop, "{damage}");
                assert_eq!(journal.asked(root()).unwrap().len(), usize::from(is_known));
            }
        }
    }

    #[test]
    fn what_the_user_has_to_be_told_goes_over_into_the_next_journal() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("old.db"), dir.path().join("new.db"));
        assert_eq!(carry_over(&from, &to).unwrap(), 0);
        assert!(!to.exists());
        let identity = Identity {
            fs_id: 1,
            inode: 2,
            birth: None,
        };
        let (kept, emptied) = (dir.path().join("kept"), dir.path().join("emptied"));
        fs::write(&kept, "1234").unwrap();
        {
            let mut journal = Journal::open(&from).unwrap();
            let mut issues = Issues::default();
            let here = Path::new("a/b");
            let key = issues
                .leaves((&mut journal, root()), here, here, identity, 5)
                .unwrap();
            let left = Left::Changed(kept.clone());
            issues.left((&mut journal, root()), &key, left).unwrap();
            issues.meet(
                "iother".to_owned(),
                Group::InUse,
                here,
                None,
                None,
                Retry::Soon,
                1,
            );
            issues.end(true, &mut journal, root()).unwrap();
            journal.note_trashed(&kept, 4).unwrap();
            journal.note_trashed(&emptied, 100).unwrap();
        }
        assert_eq!(carry_over(&from, &to).unwrap(), 1);
        assert_eq!(carry_over(&from, &to).unwrap(), 1);
        remove_journal(&from).unwrap();
        let other = RootId::from_bytes([4; 16]);
        let mut journal = Journal::open(&to).unwrap();
        for _ in 0..2 {
            let issues = Issues::load(&journal, other).unwrap().list();
            assert_eq!(issues.len(), 1);
            assert_eq!(issues[0].trashed.as_deref(), Some(kept.as_path()));
        }
        assert_eq!(journal.trashed().unwrap(), 4);
        fs::remove_file(&kept).unwrap();
        assert_eq!(journal.trashed().unwrap(), 0);
    }

    #[test]
    fn what_is_in_the_trash_is_known_without_an_engine() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.db");
        assert_eq!(trashed_bytes(&path).unwrap(), 0);
        assert!(!path.exists(), "none is begun by asking");
        let (kept, emptied) = (dir.path().join("kept"), dir.path().join("emptied"));
        fs::write(&kept, "1234").unwrap();
        let journal = Journal::open(&path).unwrap();
        journal.note_trashed(&kept, 4).unwrap();
        journal.note_trashed(&emptied, 100).unwrap();
        // Beside an engine, and after it.
        assert_eq!(trashed_bytes(&path).unwrap(), 4);
        journal.note_trashed(&kept, 5).unwrap();
        assert_eq!(trashed_bytes(&path).unwrap(), 5);
        drop(journal);
        assert_eq!(trashed_bytes(&path).unwrap(), 5);
        let lines = |journal: &Journal| -> i64 {
            let sql = "SELECT count(*) FROM trashed";
            let count = journal.connection.query_row(sql, [], |row| row.get(0));
            count.unwrap()
        };
        let mut journal = Journal::open(&path).unwrap();
        assert_eq!(lines(&journal), 2, "it was only read");
        assert_eq!(journal.trashed().unwrap(), 5);
        assert_eq!(lines(&journal), 1);

        // Of another version, and none at all: told, and left as it is.
        let sql = "PRAGMA user_version = 9";
        journal.connection.execute_batch(sql).unwrap();
        drop(journal);
        assert!(trashed_bytes(&path).is_err());
        let other = dir.path().join("other.db");
        fs::write(&other, "no database at all, but a text").unwrap();
        assert!(trashed_bytes(&other).is_err());
        assert!(other.exists() && set_aside(&other).unwrap().is_empty());
    }

    #[test]
    fn only_the_last_journal_set_aside_is_kept_and_all_go_with_the_root() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("journal.db");
        let others = ["journal.db.unreadable-mine", "other.db.unreadable-1"];
        for other in others {
            fs::write(dir.path().join(other), "").unwrap();
        }
        for round in 0..3 {
            let text = format!("no database, {round}");
            fs::write(&path, &text).unwrap();
            drop(Journal::open(&path).unwrap());
            let aside = set_aside(&path).unwrap();
            assert_eq!(aside.len(), 1);
            assert_eq!(fs::read_to_string(&aside[0]).unwrap(), text);
        }
        for sidecar in SIDECARS {
            fs::write(beside(&path, sidecar), "").unwrap();
        }
        remove_journal(&path).unwrap();
        remove_journal(&path).unwrap();
        let mut left: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, others, "nothing of another's");
        remove_journal(&dir.path().join("nowhere/journal.db")).unwrap();
    }
}
