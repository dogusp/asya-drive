//! Conflicts whose two versions were both kept: which two files of this computer they are, and what the
//! user wants to become of them (ARCHITECTURE §6, "Conflicts").
//!
//! A record says nothing of what the files hold, and nothing is done to a file here. It names each file by
//! its place and its identity, so it is found again after it was moved, or saved anew under its name; the
//! engine follows both, and ends the record once one of them is gone.

use std::path::{Component, PathBuf};

use asya_drive_portable::os_name;
use rusqlite::{Connection, OptionalExtension as _, Row, Transaction, params};

use crate::{
    base::{
        BaseFacts, LocalIdentity, MAX_PATH, RootKey, SyncRoot, bad, birth, bits, check_timestamp,
        fs_id_from, roots_of, unbits,
    },
    error::{Error, from_sqlite},
    ids::ItemId,
    steps::step,
    store::{DriveKey, Reader, Store},
    tree::Tree,
};

/// A conflict in a database. A later one has a greater key, and none is given twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConflictKey(i64);

impl ConflictKey {
    /// The key with this number, as [`get`](Self::get) gave it. No conflict may have it.
    #[must_use]
    pub fn new(number: i64) -> Self {
        Self(number)
    }

    /// Its number, for somebody outside of the program to name the conflict by.
    #[must_use]
    pub fn get(self) -> i64 {
        self.0
    }
}

/// One of the two files.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConflictFile {
    /// Where it is, relative to the sync folder.
    pub path: PathBuf,
    /// Who it is.
    pub identity: LocalIdentity,
}

/// Which of the two versions is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Keep {
    /// The drive's. The other goes to the trash, and to the drive's if it was uploaded.
    Drive,
    /// This computer's. The drive's goes to the trash here, and the other becomes a new version of it there.
    Here,
}

impl Keep {
    fn as_sql(self) -> &'static str {
        match self {
            Self::Drive => "drive",
            Self::Here => "here",
        }
    }
}

/// How far keeping one version is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConflictStage {
    /// The user asked for it, and nothing was done.
    Asked,
    /// A file here is about to go to the trash, or went.
    Begun,
    /// It is done here; the uploaded copy has still to go from the drive.
    Here,
}

/// What the user wants of a conflict.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConflictOrder {
    /// The version to keep.
    pub keep: Keep,
    /// What both versions were when the user said so. Nothing is done to others.
    pub generation: String,
    /// How far it is.
    pub stage: ConflictStage,
}

impl ConflictOrder {
    /// The word of the user it is: another one takes its place until something was begun, and what is done
    /// for this one must not touch that.
    #[must_use]
    pub fn word(&self) -> (Keep, &str) {
        (self.keep, &self.generation)
    }
}

/// Why both files are still there although the user wanted one. It stays until they say again what they
/// want.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConflictNote {
    /// One of them changed since they said so.
    Changed,
    /// The file that was to go could not be put into the trash.
    TrashRefused,
}

impl ConflictNote {
    fn as_sql(self) -> &'static str {
        match self {
            Self::Changed => "changed",
            Self::TrashRefused => "trash_refused",
        }
    }
}

/// A conflict to be written down ([`Store::record_conflict`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewConflict {
    /// The item both are versions of.
    pub item: ItemId,
    /// The file that has the drive's version.
    pub original: ConflictFile,
    /// The one that has this computer's.
    pub copy: ConflictFile,
    /// When it happened, in seconds since 1970.
    pub happened: i64,
}

/// A conflict whose two versions are both here.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConflictRecord {
    /// Its key.
    pub key: ConflictKey,
    /// The item both are versions of.
    pub item: ItemId,
    /// What the drive has of this computer's version, once it was uploaded.
    pub twin: Option<ItemId>,
    /// The file that has the drive's version.
    pub original: ConflictFile,
    /// The one that has this computer's.
    pub copy: ConflictFile,
    /// When it happened, in seconds since 1970.
    pub happened: i64,
    /// The user has looked at it, and leaves both.
    pub reviewed: bool,
    /// What the user wants, until it is done or cannot be.
    pub order: Option<ConflictOrder>,
    /// Why what they wanted before was not done.
    pub note: Option<ConflictNote>,
}

impl ConflictRecord {
    /// Whether what the user wants has begun: then they can neither change nor withdraw it.
    #[must_use]
    pub fn has_begun(&self) -> bool {
        let order = self.order.as_ref();
        order.is_some_and(|order| order.stage != ConflictStage::Asked)
    }
}

/// What became of the user's word about a conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Decided {
    /// It holds.
    Done,
    /// What they wanted before has begun, and goes on. Nothing was written.
    UnderWay,
    /// There is no such conflict, or it is not as they saw it. Nothing was written.
    NotThere,
}

/// How many conflicts a root has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ConflictCount {
    /// All of them.
    pub all: u64,
    /// Those the user has not marked as reviewed.
    pub unreviewed: u64,
}

const COLUMNS: &str = "conflict_key, item_id, twin_id, original_path, original_fs_id, original_inode, \
     original_birth_sec, original_birth_nsec, copy_path, copy_fs_id, copy_inode, copy_birth_sec, \
     copy_birth_nsec, happened_at, reviewed, keep, generation, stage, note";

fn file_from(row: &Row<'_>, first: usize) -> rusqlite::Result<ConflictFile> {
    let path: Vec<u8> = row.get(first)?;
    let fs_id: Vec<u8> = row.get(first + 1)?;
    Ok(ConflictFile {
        path: PathBuf::from(os_name(&path).into_owned()),
        identity: LocalIdentity {
            fs_id: fs_id_from(first + 1, &fs_id)?,
            inode: unbits(row.get(first + 2)?),
            birth: birth(first + 3, row.get(first + 3)?, row.get(first + 4)?)?,
        },
    })
}

fn from_row(row: &Row<'_>) -> rusqlite::Result<ConflictRecord> {
    let text = |column| row.get::<_, Option<String>>(column);
    let keep = match text(15)?.as_deref() {
        None => None,
        Some("drive") => Some(Keep::Drive),
        Some("here") => Some(Keep::Here),
        Some(_) => return Err(bad(15, "an unknown version to keep")),
    };
    let stage = match text(17)?.as_deref() {
        None => None,
        Some("asked") => Some(ConflictStage::Asked),
        Some("begun") => Some(ConflictStage::Begun),
        Some("here") => Some(ConflictStage::Here),
        Some(_) => return Err(bad(17, "an unknown stage")),
    };
    Ok(ConflictRecord {
        key: ConflictKey(row.get(0)?),
        item: row.get(1)?,
        twin: row.get(2)?,
        original: file_from(row, 3)?,
        copy: file_from(row, 8)?,
        happened: row.get(13)?,
        reviewed: row.get(14)?,
        order: match (keep, text(16)?, stage) {
            (Some(keep), Some(generation), Some(stage)) => Some(ConflictOrder {
                keep,
                generation,
                stage,
            }),
            (None, None, None) => None,
            _ => return Err(bad(15, "half of what the user wants")),
        },
        note: match text(18)?.as_deref() {
            None => None,
            Some("changed") => Some(ConflictNote::Changed),
            Some("trash_refused") => Some(ConflictNote::TrashRefused),
            Some(_) => return Err(bad(18, "an unknown note")),
        },
    })
}

/// The path, the file system, the inode and the birth time of `file` as the table has them.
type Kept<'a> = (&'a [u8], [u8; 8], i64, Option<i64>, Option<u32>);

fn kept(file: &ConflictFile) -> Result<Kept<'_>, Error> {
    let path = file.path.as_os_str().as_encoded_bytes();
    // Only names, from the first on: no root, and on Windows no disk either.
    let is_below = matches!(file.path.components().next(), Some(Component::Normal(_)));
    if !is_below || path.len() > MAX_PATH {
        return Err(Error::InvalidBase(
            "a file of a conflict is in the sync folder, at a path of at most 4096 bytes"
                .to_owned(),
        ));
    }
    let birth = file.identity.birth;
    if let Some(birth) = birth {
        check_timestamp(birth)?;
    }
    Ok((
        path,
        file.identity.fs_id.to_be_bytes(),
        bits(file.identity.inode),
        birth.map(|birth| birth.sec),
        birth.map(|birth| birth.nsec),
    ))
}

fn page(
    conn: &Connection,
    root: RootKey,
    before: Option<ConflictKey>,
    limit: usize,
) -> rusqlite::Result<Vec<ConflictRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM conflict_pair WHERE root_key = ?1 AND conflict_key < ?2 \
         ORDER BY conflict_key DESC LIMIT ?3"
    ))?
    .query_map(
        (
            root.0,
            before.map_or(i64::MAX, ConflictKey::get),
            i64::try_from(limit).unwrap_or(i64::MAX),
        ),
        from_row,
    )?
    .collect()
}

fn one(
    conn: &Connection,
    root: RootKey,
    key: ConflictKey,
) -> rusqlite::Result<Option<ConflictRecord>> {
    conn.prepare_cached(&format!(
        "SELECT {COLUMNS} FROM conflict_pair WHERE root_key = ?1 AND conflict_key = ?2"
    ))?
    .query_row((root.0, key.0), from_row)
    .optional()
}

/// Writes down what the user wants, unless something was begun already.
fn order(
    conn: &Connection,
    root: RootKey,
    key: ConflictKey,
    (keep, generation): (Keep, &str),
) -> rusqlite::Result<bool> {
    conn.execute(
        "UPDATE conflict_pair SET keep = ?3, generation = ?4, stage = 'asked', note = NULL, \
                reviewed = 0 \
         WHERE root_key = ?1 AND conflict_key = ?2 AND (stage IS NULL OR stage = 'asked')",
        (root.0, key.0, keep.as_sql(), generation),
    )
    .map(|changed| changed > 0)
}

fn count(conn: &Connection, root: RootKey) -> rusqlite::Result<ConflictCount> {
    let (all, unreviewed): (i64, i64) = conn
        .prepare_cached(
            "SELECT count(*), count(*) FILTER (WHERE reviewed = 0) FROM conflict_pair WHERE root_key = ?1",
        )?
        .query_row([root.0], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(ConflictCount {
        all: u64::try_from(all).unwrap_or(0),
        unreviewed: u64::try_from(unreviewed).unwrap_or(0),
    })
}

/// The base has the item `old` as `new` from now on.
pub(crate) fn renamed(
    conn: &Connection,
    root: RootKey,
    old: &ItemId,
    new: &ItemId,
) -> rusqlite::Result<()> {
    for (column, other) in [("item_id", "twin_id"), ("twin_id", "item_id")] {
        conn.prepare_cached(&format!(
            "UPDATE conflict_pair SET {column} = ?3 WHERE root_key = ?1 AND {column} = ?2 \
                AND ({other} IS NULL OR {other} <> ?3)"
        ))?
        .execute((root.0, old, new))?;
    }
    Ok(())
}

/// The drive has the file of `facts` as the item `id`: if that is a conflict's copy, it was uploaded. Once
/// a version was kept that file is at the original's place, and says nothing of the copy. A further name of
/// the file (a hard link) is an item of its own, and not the copy's while the base has that.
pub(crate) fn uploaded(
    conn: &Connection,
    root: RootKey,
    id: &ItemId,
    facts: &BaseFacts,
) -> rusqlite::Result<()> {
    let identity = &facts.local.identity;
    conn.prepare_cached(
        "UPDATE conflict_pair SET twin_id = ?2 WHERE root_key = ?1 AND copy_fs_id = ?3 \
            AND copy_inode = ?4 AND copy_birth_sec IS ?5 AND copy_birth_nsec IS ?6 \
            AND item_id <> ?2 AND stage IS NOT 'here' \
            AND NOT EXISTS (SELECT 1 FROM base_item WHERE base_item.root_key = conflict_pair.root_key \
               AND base_item.item_id = conflict_pair.twin_id AND base_item.local_fs_id = ?3 \
               AND base_item.local_inode = ?4 AND base_item.local_birth_sec IS ?5 \
               AND base_item.local_birth_nsec IS ?6)",
    )?
    .execute((
        root.0,
        id,
        identity.fs_id.to_be_bytes(),
        bits(identity.inode),
        identity.birth.map(|birth| birth.sec),
        identity.birth.map(|birth| birth.nsec),
    ))
    .map(|_| ())
}

/// The folder of `root` is another one now: what was asked for was about files of the one before.
pub(crate) fn rebound(conn: &Connection, root: RootKey) -> rusqlite::Result<()> {
    conn.execute(
        "UPDATE conflict_pair SET keep = NULL, generation = NULL, stage = NULL, note = 'changed' \
         WHERE root_key = ?1 AND keep IS NOT NULL",
        [root.0],
    )
    .map(|_| ())
}

impl Store {
    /// Writes down that both versions of an item are about to be here, each in a file of its own. When the
    /// same copy of the same item is known already, only the places are new: but not of a conflict whose copy
    /// was kept in the original's place, for then the item changed there once more, and this is another one.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidBase`] for a path that is absolute, empty or too long, and for no time;
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn record_conflict(
        &mut self,
        root: RootKey,
        conflict: &NewConflict,
    ) -> Result<ConflictKey, Error> {
        let (original, copy) = (kept(&conflict.original)?, kept(&conflict.copy)?);
        self.with_root(root, |transaction, path| {
            step("record a conflict")?;
            let fail = |error| from_sqlite(path, error);
            let known: Option<i64> = transaction
                .prepare_cached(
                    "SELECT conflict_key FROM conflict_pair WHERE root_key = ?1 AND item_id = ?2 \
                        AND copy_fs_id = ?3 AND copy_inode = ?4 AND copy_birth_sec IS ?5 \
                        AND copy_birth_nsec IS ?6 AND stage IS NOT 'here' \
                        ORDER BY conflict_key DESC LIMIT 1",
                )
                .and_then(|mut statement| {
                    statement
                        .query_row(
                            (root.0, &conflict.item, copy.1, copy.2, copy.3, copy.4),
                            |row| row.get(0),
                        )
                        .optional()
                })
                .map_err(fail)?;
            if let Some(key) = known {
                let key = ConflictKey(key);
                place(transaction, root, key, original, copy).map_err(fail)?;
                return Ok(key);
            }
            transaction
                .prepare_cached(
                    "INSERT INTO conflict_pair (root_key, item_id, original_path, original_fs_id, \
                            original_inode, original_birth_sec, original_birth_nsec, copy_path, \
                            copy_fs_id, copy_inode, copy_birth_sec, copy_birth_nsec, happened_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13) \
                     RETURNING conflict_key",
                )
                .and_then(|mut statement| {
                    statement.query_row(
                        params![
                            root.0,
                            &conflict.item,
                            original.0,
                            original.1,
                            original.2,
                            original.3,
                            original.4,
                            copy.0,
                            copy.1,
                            copy.2,
                            copy.3,
                            copy.4,
                            conflict.happened,
                        ],
                        |row| row.get(0),
                    )
                })
                .map(ConflictKey)
                .map_err(fail)
        })
    }

    /// The two files of the conflict `key` are at these places now, and are these.
    ///
    /// # Errors
    ///
    /// As [`record_conflict`](Self::record_conflict).
    pub fn follow_conflict(
        &mut self,
        root: RootKey,
        key: ConflictKey,
        original: &ConflictFile,
        copy: &ConflictFile,
    ) -> Result<(), Error> {
        let (original, copy) = (kept(original)?, kept(copy)?);
        self.with_root(root, |transaction, path| {
            step("follow a conflict")?;
            place(transaction, root, key, original, copy).map_err(|error| from_sqlite(path, error))
        })
    }

    /// The conflict `key` of `root`, if there is one.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn conflict(
        &self,
        root: RootKey,
        key: ConflictKey,
    ) -> Result<Option<ConflictRecord>, Error> {
        one(&self.conn, root, key).map_err(|error| from_sqlite(&self.path, error))
    }

    /// Up to `limit` conflicts of `root`, the newest first, that are older than `before`.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn conflicts(
        &self,
        root: RootKey,
        before: Option<ConflictKey>,
        limit: usize,
    ) -> Result<Vec<ConflictRecord>, Error> {
        page(&self.conn, root, before, limit).map_err(|error| from_sqlite(&self.path, error))
    }

    /// How many conflicts `root` has.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn count_conflicts(&self, root: RootKey) -> Result<ConflictCount, Error> {
        count(&self.conn, root).map_err(|error| from_sqlite(&self.path, error))
    }

    /// The user has looked at the conflict `key` and leaves both files, unless what they wanted of it has
    /// begun. No file is touched.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn review_conflict(&mut self, root: RootKey, key: ConflictKey) -> Result<Decided, Error> {
        let sql = "UPDATE conflict_pair SET reviewed = 1 \
                   WHERE root_key = ?1 AND conflict_key = ?2 AND (stage IS NULL OR stage = 'asked')";
        self.decide(root, key, sql)
    }

    /// The same for `until` and every older conflict of `root`, and none that came later; how many were
    /// not marked so before.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn review_conflicts(&mut self, root: RootKey, until: ConflictKey) -> Result<usize, Error> {
        self.conn
            .execute(
                "UPDATE conflict_pair SET reviewed = 1 \
                 WHERE root_key = ?1 AND conflict_key <= ?2 AND reviewed = 0",
                (root.0, until.0),
            )
            .map_err(|error| from_sqlite(&self.path, error))
    }

    /// The user wants `keep` of the conflict `key`, whose files were `generation`. In place of what they
    /// wanted before, unless that was begun; whether it is written down. It is not reviewed any more:
    /// whoever wants one version has not settled for both, and is to see it when that cannot be done.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn order_conflict(
        &mut self,
        root: RootKey,
        key: ConflictKey,
        keep: Keep,
        generation: &str,
    ) -> Result<bool, Error> {
        order(&self.conn, root, key, (keep, generation))
            .map_err(|error| from_sqlite(&self.path, error))
    }

    /// As [`order_conflict`](Self::order_conflict), when `is_still_so` says yes to the root, the conflict and
    /// the drive's tree as they are in the transaction of the writing: for a caller that looked at them, and
    /// at the disk, without holding the database.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`], and what `is_still_so` gives.
    pub fn order_conflict_if(
        &mut self,
        (drive, root): (DriveKey, RootKey),
        key: ConflictKey,
        (keep, generation): (Keep, &str),
        is_still_so: impl FnOnce(&SyncRoot, &ConflictRecord, Tree<'_>) -> Result<bool, Error>,
    ) -> Result<Decided, Error> {
        self.with_root(root, |transaction, path| {
            let fail = |error| from_sqlite(path, error);
            let roots = roots_of(transaction, drive).map_err(fail)?;
            let bound = roots.into_iter().find(|bound| bound.key == root);
            let bound = bound.ok_or(Error::UnknownRoot)?;
            let Some(record) = one(transaction, root, key).map_err(fail)? else {
                return Ok(Decided::NotThere);
            };
            if record.has_begun() {
                return Ok(Decided::UnderWay);
            }
            let tree = Tree {
                conn: transaction,
                path,
                drive,
            };
            if !is_still_so(&bound, &record, tree)? {
                return Ok(Decided::NotThere);
            }
            order(transaction, root, key, (keep, generation)).map_err(fail)?;
            Ok(Decided::Done)
        })
    }

    /// The user does not want that any more, and nothing was begun; also when they wanted nothing.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn withdraw_conflict(&mut self, root: RootKey, key: ConflictKey) -> Result<Decided, Error> {
        let sql = "UPDATE conflict_pair SET keep = NULL, generation = NULL, stage = NULL \
                   WHERE root_key = ?1 AND conflict_key = ?2 AND (stage IS NULL OR stage = 'asked')";
        self.decide(root, key, sql)
    }

    /// Writes `sql` for the conflict `key`, unless what the user wanted of it has begun.
    fn decide(&mut self, root: RootKey, key: ConflictKey, sql: &str) -> Result<Decided, Error> {
        self.with_root(root, |transaction, path| {
            let fail = |error| from_sqlite(path, error);
            match one(transaction, root, key).map_err(fail)? {
                None => return Ok(Decided::NotThere),
                Some(record) if record.has_begun() => return Ok(Decided::UnderWay),
                Some(_) => {}
            }
            transaction.execute(sql, (root.0, key.0)).map_err(fail)?;
            Ok(Decided::Done)
        })
    }

    /// `keep` of the conflict `key`, whose files were `generation`, is about to be done to a file here; whether
    /// just that is still asked for. From a yes on the user can neither change nor withdraw it.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn begin_conflict(
        &mut self,
        root: RootKey,
        key: ConflictKey,
        keep: Keep,
        generation: &str,
    ) -> Result<bool, Error> {
        self.conn
            .execute(
                "UPDATE conflict_pair SET stage = 'begun' \
                 WHERE root_key = ?1 AND conflict_key = ?2 AND keep = ?3 AND generation = ?4 \
                    AND stage IN ('asked', 'begun')",
                (root.0, key.0, keep.as_sql(), generation),
            )
            .map(|changed| changed > 0)
            .map_err(|error| from_sqlite(&self.path, error))
    }

    /// What was asked for of the conflict `key`, and begun, is done here. When this computer's version was kept, the
    /// file of the copy has the original's place now, and the base is told in the same transaction: the
    /// uploaded copy is given the original's file, which is gone, so the next plan finds the original
    /// edited and the copy deleted, and not the copy moved. When no upload of the copy is known, the original
    /// is given the copy's file, with a time that is not the file's: an upload nobody has heard of cannot
    /// claim that file any more, and the original counts as edited.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn conflict_is_here(&mut self, root: RootKey, key: ConflictKey) -> Result<(), Error> {
        self.with_root(root, |transaction, path| {
            let fail = |error| from_sqlite(path, error);
            step("record that a version was kept")?;
            // Who the base has at the original's place; the record's own when it has nobody.
            transaction
                .execute(
                    "UPDATE conflict_pair SET (original_fs_id, original_inode, original_birth_sec, \
                            original_birth_nsec) = \
                        (SELECT local_fs_id, local_inode, local_birth_sec, local_birth_nsec \
                         FROM base_item WHERE base_item.root_key = conflict_pair.root_key \
                            AND base_item.item_id = conflict_pair.item_id) \
                     WHERE root_key = ?1 AND conflict_key = ?2 AND keep = 'here' \
                        AND stage IN ('begun', 'here') AND EXISTS (SELECT 1 FROM base_item \
                            WHERE base_item.root_key = conflict_pair.root_key \
                               AND base_item.item_id = conflict_pair.item_id)",
                    (root.0, key.0),
                )
                .map_err(fail)?;
            transaction
                .execute(
                    "UPDATE base_item SET (local_fs_id, local_inode, local_birth_sec, \
                            local_birth_nsec) = \
                        (SELECT original_fs_id, original_inode, original_birth_sec, \
                            original_birth_nsec FROM conflict_pair WHERE conflict_key = ?2) \
                     WHERE root_key = ?1 AND item_id = (SELECT twin_id FROM conflict_pair \
                        WHERE root_key = ?1 AND conflict_key = ?2 AND keep = 'here' \
                           AND stage IN ('begun', 'here'))",
                    (root.0, key.0),
                )
                .map_err(fail)?;
            transaction
                .execute(
                    "UPDATE base_item SET (local_fs_id, local_inode, local_birth_sec, \
                            local_birth_nsec) = \
                        (SELECT copy_fs_id, copy_inode, copy_birth_sec, copy_birth_nsec \
                         FROM conflict_pair WHERE conflict_key = ?2), \
                        local_mtime_sec = local_mtime_sec - 1 \
                     WHERE root_key = ?1 AND item_id = (SELECT item_id FROM conflict_pair \
                        WHERE root_key = ?1 AND conflict_key = ?2 AND keep = 'here' \
                           AND twin_id IS NULL AND stage = 'begun')",
                    (root.0, key.0),
                )
                .map_err(fail)?;
            step("record that a version was kept: the base")?;
            transaction
                .execute(
                    "UPDATE conflict_pair SET stage = 'here' \
                     WHERE root_key = ?1 AND conflict_key = ?2 AND stage = 'begun'",
                    (root.0, key.0),
                )
                .map(|_| ())
                .map_err(fail)
        })
    }

    /// What was asked for of the conflict `key`, the `word`, is not done, for the reason `note`. Both files
    /// stay. False, and nothing is written, when the user wants something else by now, or nothing.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn give_up_conflict(
        &mut self,
        root: RootKey,
        key: ConflictKey,
        word: (Keep, &str),
        note: ConflictNote,
    ) -> Result<bool, Error> {
        self.conn
            .execute(
                "UPDATE conflict_pair SET keep = NULL, generation = NULL, stage = NULL, note = ?3 \
                 WHERE root_key = ?1 AND conflict_key = ?2 AND keep = ?4 AND generation = ?5",
                (root.0, key.0, note.as_sql(), word.0.as_sql(), word.1),
            )
            .map(|changed| changed > 0)
            .map_err(|error| from_sqlite(&self.path, error))
    }

    /// The conflict `key` is over: one of the two files is gone. `word` is what the user wanted of it when
    /// that was found. False, and it stays, when they want something else by now: they saw both files, so it
    /// has to be looked at once more.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn end_conflict(
        &mut self,
        root: RootKey,
        key: ConflictKey,
        word: Option<(Keep, &str)>,
    ) -> Result<bool, Error> {
        self.conn
            .execute(
                "DELETE FROM conflict_pair WHERE root_key = ?1 AND conflict_key = ?2 \
                    AND keep IS ?3 AND generation IS ?4",
                (
                    root.0,
                    key.0,
                    word.map(|word| word.0.as_sql()),
                    word.map(|word| word.1),
                ),
            )
            .map(|changed| changed > 0)
            .map_err(|error| from_sqlite(&self.path, error))
    }
}

fn place(
    transaction: &Transaction<'_>,
    root: RootKey,
    key: ConflictKey,
    original: Kept<'_>,
    copy: Kept<'_>,
) -> rusqlite::Result<()> {
    transaction
        .prepare_cached(
            "UPDATE conflict_pair SET original_path = ?3, original_fs_id = ?4, original_inode = ?5, \
                original_birth_sec = ?6, original_birth_nsec = ?7, copy_path = ?8, copy_fs_id = ?9, \
                copy_inode = ?10, copy_birth_sec = ?11, copy_birth_nsec = ?12 \
             WHERE root_key = ?1 AND conflict_key = ?2",
        )?
        .execute(params![
            root.0, key.0, original.0, original.1, original.2, original.3, original.4, copy.0, copy.1,
            copy.2, copy.3, copy.4,
        ])
        .map(|_| ())
}

impl Reader {
    /// As [`Store::conflict`].
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn conflict(
        &self,
        root: RootKey,
        key: ConflictKey,
    ) -> Result<Option<ConflictRecord>, Error> {
        one(&self.conn, root, key).map_err(|error| from_sqlite(&self.path, error))
    }

    /// As [`Store::conflicts`].
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn conflicts(
        &self,
        root: RootKey,
        before: Option<ConflictKey>,
        limit: usize,
    ) -> Result<Vec<ConflictRecord>, Error> {
        page(&self.conn, root, before, limit).map_err(|error| from_sqlite(&self.path, error))
    }

    /// As [`Store::count_conflicts`].
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn count_conflicts(&self, root: RootKey) -> Result<ConflictCount, Error> {
        count(&self.conn, root).map_err(|error| from_sqlite(&self.path, error))
    }
}
