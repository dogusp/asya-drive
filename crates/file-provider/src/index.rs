//! By which number the system knows each item of the storage folder, and what it has been told.
//!
//! macOS knows an item by an identifier that must stay the same as long as the item lives: through renames, edits, new
//! versions from the drive and restarts. A file's number on the disk does not (a new version is a new file), nor does
//! the drive's id (a new file has none yet). So the numbers are given here, and never given twice.
//!
//! Nothing here is needed to keep a file: it says what was shown, and the storage folder says what there is. When it is
//! lost, a new one begins under another [`epoch`](Index::epoch), the system is asked to bring in everything it has
//! anew, and each item is matched by its place and content.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use asya_drive_engine::FileKey;
use asya_drive_local::Timestamp;
use rusqlite::{Connection, OptionalExtension as _, Row, params};

/// Why the index could not be read or written.
#[derive(Debug, thiserror::Error)]
#[error("the index of what macOS was shown cannot be used")]
pub struct IndexError(#[from] rusqlite::Error);

type Result<T> = std::result::Result<T, IndexError>;

/// The folder itself.
pub(crate) const ROOT: i64 = 0;

/// Which layout this program writes. Another one is not read: it begins anew, and nothing is lost by it.
const LAYOUT: i64 = 1;

const TABLES: &str = "
    CREATE TABLE about (
        epoch TEXT NOT NULL,
        -- The number of the last change.
        last INTEGER NOT NULL,
        -- Up to which one the system has said that it knows them.
        told INTEGER NOT NULL,
        -- The system is bringing in what it has anew: until it is through, its lists are not whole.
        importing INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE item (
        -- Never used twice.
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        parent INTEGER NOT NULL,
        name TEXT NOT NULL,
        folder INTEGER NOT NULL,
        inode INTEGER NOT NULL,
        born_s INTEGER, born_n INTEGER,
        size INTEGER NOT NULL,
        modified_s INTEGER NOT NULL, modified_n INTEGER NOT NULL,
        changed_s INTEGER NOT NULL, changed_n INTEGER NOT NULL,
        version TEXT NOT NULL,
        -- Its content is only on the drive.
        online INTEGER NOT NULL,
        -- The user keeps it on this computer.
        kept INTEGER NOT NULL,
        -- The system has its content.
        copied INTEGER NOT NULL DEFAULT 0,
        -- The change that brought it to this.
        change INTEGER NOT NULL,
        -- The last change that did not come from the system.
        news INTEGER NOT NULL,
        missing INTEGER NOT NULL DEFAULT 0,
        gone INTEGER NOT NULL DEFAULT 0
    );
    CREATE INDEX item_place ON item (parent, name);
    CREATE INDEX item_change ON item (change);
    -- What programs made in the system's copy that does not sync, and so is nowhere else.
    CREATE TABLE left_out (
        parent INTEGER NOT NULL,
        name TEXT NOT NULL,
        -- Where its folder was, once that is gone from here and nothing else says it any more.
        was_in TEXT,
        PRIMARY KEY (parent, name)
    ) WITHOUT ROWID;
";

/// Something that programs made in the system's copy and that does not sync.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LeftOut {
    pub(crate) parent: i64,
    pub(crate) name: String,
    /// The folder it is in, from the top; `None` when nobody can tell.
    pub(crate) folder: Option<PathBuf>,
}

/// An item as it is in the storage folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Facts {
    pub(crate) folder: bool,
    pub(crate) key: FileKey,
    pub(crate) size: u64,
    pub(crate) modified: Timestamp,
    pub(crate) changed: Timestamp,
    /// Of its content; empty for a folder.
    pub(crate) version: String,
    pub(crate) online: bool,
    pub(crate) kept: bool,
}

/// One that was found, after the folder it is in.
#[derive(Debug, Clone)]
pub(crate) struct Found {
    pub(crate) path: PathBuf,
    pub(crate) facts: Facts,
}

/// An item as the system knows it, or will.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Known {
    pub(crate) id: i64,
    pub(crate) parent: i64,
    pub(crate) name: String,
    pub(crate) facts: Facts,
    pub(crate) copied: bool,
    pub(crate) news: i64,
}

/// What was new in a look at the storage folder.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct News {
    /// There is something to tell the system.
    pub(crate) any: bool,
    /// Something was not where it had been. It is only taken for gone when another look says so too.
    pub(crate) look_again: bool,
    /// Files whose content came for another reason than that the system asked.
    pub(crate) arrived: Vec<i64>,
}

/// What changed since the system asked last.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Changes {
    pub(crate) updated: Vec<Known>,
    pub(crate) deleted: Vec<i64>,
    pub(crate) upto: i64,
    pub(crate) more: bool,
}

#[derive(Debug)]
pub(crate) struct Index {
    db: Connection,
    epoch: String,
}

const COLUMNS: &str = "id, parent, name, folder, inode, born_s, born_n, size, modified_s, modified_n, \
    changed_s, changed_n, version, online, kept, copied, news";

fn stamp(seconds: i64, nanos: u32) -> Timestamp {
    Timestamp::new(seconds, nanos).unwrap_or_default()
}

/// SQLite's numbers have a sign; the bits are what counts.
fn bits(number: u64) -> i64 {
    i64::from_ne_bytes(number.to_ne_bytes())
}

fn number(bits: i64) -> u64 {
    u64::from_ne_bytes(bits.to_ne_bytes())
}

fn known(row: &Row<'_>) -> rusqlite::Result<Known> {
    let born: Option<i64> = row.get(5)?;
    let nanos: Option<u32> = row.get(6)?;
    Ok(Known {
        id: row.get(0)?,
        parent: row.get(1)?,
        name: row.get(2)?,
        facts: Facts {
            folder: row.get(3)?,
            key: FileKey {
                inode: number(row.get(4)?),
                born: born.map(|born| stamp(born, nanos.unwrap_or(0))),
            },
            size: number(row.get(7)?),
            modified: stamp(row.get(8)?, row.get(9)?),
            changed: stamp(row.get(10)?, row.get(11)?),
            version: row.get(12)?,
            online: row.get(13)?,
            kept: row.get(14)?,
        },
        copied: row.get(15)?,
        news: row.get(16)?,
    })
}

fn next(db: &Connection) -> rusqlite::Result<i64> {
    db.query_row(
        "UPDATE about SET last = last + 1 RETURNING last",
        [],
        |row| row.get(0),
    )
}

/// Writes an item that is new, or is another than before.
fn write(
    db: &Connection,
    id: Option<i64>,
    (parent, name): (i64, &str),
    facts: &Facts,
    is_news: bool,
) -> rusqlite::Result<i64> {
    let change = next(db)?;
    let born = facts.key.born;
    let values = params![
        id,
        parent,
        name,
        facts.folder,
        bits(facts.key.inode),
        born.map(Timestamp::sec),
        born.map(Timestamp::nsec),
        bits(facts.size),
        facts.modified.sec(),
        facts.modified.nsec(),
        facts.changed.sec(),
        facts.changed.nsec(),
        facts.version,
        facts.online,
        facts.kept,
        change,
        is_news,
    ];
    db.prepare_cached(
        "INSERT INTO item (id, parent, name, folder, inode, born_s, born_n, size, modified_s, modified_n,
             changed_s, changed_n, version, online, kept, change, news)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, iif(?17, ?16, 0))
         ON CONFLICT (id) DO UPDATE SET parent = ?2, name = ?3, folder = ?4, inode = ?5, born_s = ?6,
             born_n = ?7, size = ?8, modified_s = ?9, modified_n = ?10, changed_s = ?11, changed_n = ?12,
             version = ?13, online = ?14, kept = ?15, change = ?16, news = iif(?17, ?16, news),
             missing = 0, gone = 0",
    )?
    .execute(values)?;
    Ok(id.unwrap_or_else(|| db.last_insert_rowid()))
}

/// Whether the system has to be told that `now` is another than `before`.
fn is_other(before: &Facts, now: &Facts) -> bool {
    let shown = |facts: &Facts| {
        // A folder's time moves with everything in it.
        let modified = (!facts.folder).then_some(facts.modified);
        (facts.version.clone(), facts.size, modified, facts.kept)
    };
    shown(before) != shown(now)
}

impl Index {
    /// The one in `file`, or a new one there when it cannot be used: nothing in it is needed.
    pub(crate) fn open(file: &Path) -> Result<Self> {
        match Self::load(file) {
            Ok(index) => Ok(index),
            Err(error) => {
                tracing::warn!(%error, "what macOS was shown is not known any more; it is matched anew");
                for end in ["", "-wal", "-shm"] {
                    let mut name = file.as_os_str().to_owned();
                    name.push(end);
                    // One that cannot be removed is met in the next line.
                    let _ = std::fs::remove_file(name);
                }
                Self::load(file)
            }
        }
    }

    fn load(file: &Path) -> Result<Self> {
        let db = Connection::open(file)?;
        // What the system was told is on the disk itself, not in its cache, where macOS leaves it without the last two.
        db.execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;
             PRAGMA fullfsync = ON; PRAGMA checkpoint_fullfsync = ON;",
        )?;
        let layout: i64 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if layout == 0 {
            db.execute_batch(&format!(
                "BEGIN; {TABLES}
                 INSERT INTO about (epoch, last, told) VALUES (lower(hex(randomblob(8))), 0, 0);
                 PRAGMA user_version = {LAYOUT}; COMMIT;"
            ))?;
        } else if layout != LAYOUT {
            return Err(rusqlite::Error::InvalidQuery.into());
        }
        let check: String = db.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        if check != "ok" {
            return Err(rusqlite::Error::InvalidQuery.into());
        }
        let epoch = db.query_row("SELECT epoch FROM about", [], |row| row.get(0))?;
        Ok(Self { db, epoch })
    }

    /// The name of this index. What another one said means nothing here.
    pub(crate) fn epoch(&self) -> &str {
        &self.epoch
    }

    /// The number of the last change.
    pub(crate) fn last(&self) -> Result<i64> {
        let last = "SELECT last FROM about";
        Ok(self.db.query_row(last, [], |row| row.get(0))?)
    }

    /// Up to which change the system knows.
    pub(crate) fn told(&self) -> Result<i64> {
        let told = "SELECT told FROM about";
        Ok(self.db.query_row(told, [], |row| row.get(0))?)
    }

    pub(crate) fn get(&self, id: i64) -> Result<Option<Known>> {
        let sql = format!("SELECT {COLUMNS} FROM item WHERE id = ?1 AND gone = 0");
        let mut query = self.db.prepare_cached(&sql)?;
        Ok(query.query_row([id], known).optional()?)
    }

    /// The item with this number, and whether it is gone. One that is gone is known until the system knows it too.
    pub(crate) fn ever(&self, id: i64) -> Result<Option<(Known, bool)>> {
        let sql = format!("SELECT {COLUMNS}, gone FROM item WHERE id = ?1");
        let mut query = self.db.prepare_cached(&sql)?;
        let item = query.query_row([id], |row| Ok((known(row)?, row.get(17)?)));
        Ok(item.optional()?)
    }

    /// The item with this name in this folder, letter for letter.
    pub(crate) fn at(&self, parent: i64, name: &str) -> Result<Option<Known>> {
        let sql =
            format!("SELECT {COLUMNS} FROM item WHERE parent = ?1 AND name = ?2 AND gone = 0");
        let mut query = self.db.prepare_cached(&sql)?;
        Ok(query.query_row(params![parent, name], known).optional()?)
    }

    /// The item in this folder that is this very file or folder, however its name is written.
    pub(crate) fn with_key(&self, parent: i64, key: FileKey) -> Result<Option<Known>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM item WHERE parent = ?1 AND inode = ?2 AND gone = 0 ORDER BY id"
        );
        let mut query = self.db.prepare_cached(&sql)?;
        let items = query.query_map(params![parent, bits(key.inode)], known)?;
        for item in items {
            let item = item?;
            if item.facts.key == key {
                return Ok(Some(item));
            }
        }
        Ok(None)
    }

    /// The item at `path`.
    pub(crate) fn find(&self, path: &Path) -> Result<Option<Known>> {
        let mut parent = ROOT;
        let mut found = None;
        for name in path {
            let Some(item) = name
                .to_str()
                .map(|name| self.at(parent, name))
                .transpose()?
                .flatten()
            else {
                return Ok(None);
            };
            parent = item.id;
            found = Some(item);
        }
        Ok(found)
    }

    /// Where the item is; `None` when it or a folder above it is gone.
    pub(crate) fn path(&self, id: i64) -> Result<Option<PathBuf>> {
        let mut names = Vec::new();
        let mut at = id;
        while at != ROOT {
            // No folder can be in itself; this ends in any case.
            let Some(item) = (names.len() < 4096)
                .then(|| self.get(at))
                .transpose()?
                .flatten()
            else {
                return Ok(None);
            };
            names.push(item.name);
            at = item.parent;
        }
        Ok(Some(names.iter().rev().collect()))
    }

    /// What is in a folder, from the item after `after` on.
    pub(crate) fn list(&self, parent: i64, after: i64, count: usize) -> Result<Vec<Known>> {
        let sql = format!(
            "SELECT {COLUMNS} FROM item WHERE parent = ?1 AND id > ?2 AND gone = 0 ORDER BY id LIMIT ?3"
        );
        let count = i64::try_from(count).unwrap_or(i64::MAX);
        let mut query = self.db.prepare_cached(&sql)?;
        let items = query.query_map(params![parent, after, count], known)?;
        Ok(items.collect::<rusqlite::Result<_>>()?)
    }

    /// The last change of anything in a folder, at any depth, that did not come from the system.
    pub(crate) fn news_in(&self, folder: i64) -> Result<i64> {
        let mut query = self.db.prepare_cached(
            "WITH RECURSIVE below (id, news) AS (
                 SELECT id, news FROM item WHERE id = ?1
                 UNION ALL SELECT item.id, item.news FROM item JOIN below ON item.parent = below.id
                 WHERE item.gone = 0)
             SELECT coalesce(max(news), 0) FROM below",
        )?;
        Ok(query.query_row([folder], |row| row.get(0))?)
    }

    /// Every living item, by its path.
    pub(crate) fn all(&self) -> Result<HashMap<PathBuf, Known>> {
        let sql = format!("SELECT {COLUMNS} FROM item WHERE gone = 0");
        let mut query = self.db.prepare_cached(&sql)?;
        let items = query.query_map([], known)?;
        let items: HashMap<i64, Known> = items
            .map(|item| item.map(|item| (item.id, item)))
            .collect::<rusqlite::Result<_>>()?;
        let mut paths = HashMap::new();
        for item in items.values() {
            let mut names = vec![item.name.as_str()];
            let mut at = item.parent;
            while let Some(above) = items.get(&at).filter(|_| names.len() < 4096) {
                names.push(&above.name);
                at = above.parent;
            }
            if at == ROOT {
                paths.insert(names.iter().rev().collect(), item.clone());
            }
        }
        Ok(paths)
    }

    /// Takes in what a look at the whole storage folder found. A folder comes before what is in it. With
    /// `is_whole` false something may be missing in `found`, and nothing is taken for gone.
    pub(crate) fn take_in(&mut self, found: &[Found], is_whole: bool) -> Result<News> {
        let work = self.db.transaction()?;
        let mut news = News::default();
        let mut before: HashMap<i64, (Known, bool)> = {
            let sql = format!("SELECT {COLUMNS}, missing FROM item WHERE gone = 0");
            let mut query = work.prepare(&sql)?;
            let rows = query.query_map([], |row| Ok((known(row)?, row.get(17)?)))?;
            rows.map(|row| row.map(|row| (row.0.id, row)))
                .collect::<rusqlite::Result<_>>()?
        };
        let keys: HashSet<(FileKey, bool)> = found
            .iter()
            .map(|found| (found.facts.key, found.facts.folder))
            .collect();
        let mut by_key = HashMap::new();
        let mut by_place = HashMap::new();
        for (item, _) in before.values() {
            by_key.insert((item.facts.key, item.facts.folder), item.id);
            by_place.insert((item.parent, item.name.clone()), item.id);
        }
        let mut ids: HashMap<&Path, i64> = HashMap::from([(Path::new(""), ROOT)]);
        for Found { path, facts } in found {
            let (Some(above), Some(name)) = (path.parent(), path.file_name()) else {
                continue;
            };
            // The system has no name for what is no text, and neither has a drive.
            let (Some(parent), Some(name)) = (ids.get(above).copied(), name.to_str()) else {
                continue;
            };
            // The same file at the same place, of several names it may have. Else the same one: it was moved. Else
            // what has its place: a new version is another file.
            let at_place = by_place.get(&(parent, name.to_owned())).copied();
            let there = at_place.and_then(|id| before.get(&id));
            let there = there.map(|(there, _)| (there.id, there.facts.key, there.facts.folder));
            let key = (facts.key, facts.folder);
            let same = there
                .filter(|(_, was, is_folder)| (*was, *is_folder) == key)
                .map(|(id, ..)| id)
                .or_else(|| {
                    by_key
                        .get(&key)
                        .copied()
                        .filter(|id| before.contains_key(id))
                })
                .or_else(|| {
                    there
                        .filter(|(_, was, is_folder)| {
                            *is_folder == facts.folder && !keys.contains(&(*was, *is_folder))
                        })
                        .map(|(id, ..)| id)
                });
            let Some((known, was_missing)) = same.and_then(|id| before.remove(&id)) else {
                let id = write(&work, None, (parent, name), facts, true)?;
                ids.insert(path, id);
                news.any = true;
                continue;
            };
            ids.insert(path, known.id);
            let is_here_now = known.facts.online && !facts.online;
            if is_here_now && !known.copied && !facts.folder {
                news.arrived.push(known.id);
            }
            let is_moved = (known.parent, known.name.as_str()) != (parent, name);
            if is_moved || is_other(&known.facts, facts) {
                write(&work, Some(known.id), (parent, name), facts, true)?;
                news.any = true;
            } else if known.facts != *facts || was_missing {
                quietly(&work, known.id, facts)?;
            }
        }
        for (id, (_, was_missing)) in before {
            if !is_whole {
                news.look_again = true;
            } else if was_missing {
                let change = next(&work)?;
                let gone = "UPDATE item SET gone = 1, change = ?2, news = ?2 WHERE id = ?1";
                work.execute(gone, [id, change])?;
                news.any = true;
            } else {
                work.execute("UPDATE item SET missing = 1 WHERE id = ?1", [id])?;
                news.look_again = true;
            }
        }
        work.commit()?;
        Ok(news)
    }

    /// Writes what the system itself did: it knows that already.
    pub(crate) fn done(
        &mut self,
        id: Option<i64>,
        place: (i64, &str),
        facts: &Facts,
        copied: bool,
    ) -> Result<Known> {
        let work = self.db.transaction()?;
        let id = write(&work, id, place, facts, false)?;
        if copied {
            work.execute("UPDATE item SET copied = 1 WHERE id = ?1", [id])?;
        }
        let sql = format!("SELECT {COLUMNS} FROM item WHERE id = ?1");
        let item = work.query_row(&sql, [id], known)?;
        work.commit()?;
        Ok(item)
    }

    /// Something was deleted for the system, with all that was in it.
    pub(crate) fn deleted(&mut self, id: i64) -> Result<()> {
        let work = self.db.transaction()?;
        let change = next(&work)?;
        work.execute(
            "WITH RECURSIVE below (id) AS (
                 SELECT ?1 UNION ALL SELECT item.id FROM item JOIN below ON item.parent = below.id
                 WHERE item.gone = 0)
             UPDATE item SET gone = 1, change = ?2 WHERE id IN (SELECT id FROM below)",
            [id, change],
        )?;
        work.commit()?;
        Ok(())
    }

    /// The system has the content of an item, or has it no more.
    pub(crate) fn copied(&self, id: i64, is_copied: bool) -> Result<()> {
        let mut change = self
            .db
            .prepare_cached("UPDATE item SET copied = ?2 WHERE id = ?1")?;
        change.execute(params![id, is_copied])?;
        Ok(())
    }

    /// The system has no content of anything: its folder is a new one.
    pub(crate) fn nothing_copied(&self) -> Result<()> {
        self.db
            .execute("UPDATE item SET copied = 0 WHERE copied = 1", [])?;
        Ok(())
    }

    /// The system began to bring in everything it has, or is through with it.
    pub(crate) fn set_importing(&self, is_importing: bool) -> Result<()> {
        self.db.execute(
            "UPDATE about SET importing = ?1 WHERE importing != ?1",
            [is_importing],
        )?;
        Ok(())
    }

    pub(crate) fn is_importing(&self) -> Result<bool> {
        let importing = "SELECT importing FROM about";
        Ok(self.db.query_row(importing, [], |row| row.get(0))?)
    }

    /// Something was made in the system's copy that does not sync.
    pub(crate) fn leave_out(&self, parent: i64, name: &str) -> Result<()> {
        let sql = "INSERT OR IGNORE INTO left_out (parent, name) VALUES (?1, ?2)";
        self.db.execute(sql, params![parent, name])?;
        Ok(())
    }

    /// What was made there that does not sync, by its folder. Nobody says when it goes again, and it can outlive that
    /// folder in the system's copy.
    pub(crate) fn left_out(&self) -> Result<Vec<LeftOut>> {
        let mut query = self
            .db
            .prepare("SELECT parent, name, was_in FROM left_out")?;
        let items = query.query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get::<_, Option<String>>(2)?))
        })?;
        let items: Vec<(i64, String, Option<String>)> = items.collect::<rusqlite::Result<_>>()?;
        let with_place = items.into_iter().map(|(parent, name, was_in)| {
            let last = self.last_path(parent)?;
            Ok(LeftOut {
                parent,
                name,
                folder: last.or(was_in.map(PathBuf::from)),
            })
        });
        with_place.collect()
    }

    /// Where the item is, or was before it or a folder above it went; `None` when the system knows that and it was
    /// forgotten.
    fn last_path(&self, id: i64) -> Result<Option<PathBuf>> {
        let mut names = Vec::new();
        let mut at = id;
        while at != ROOT {
            // No folder can be in itself; this ends in any case.
            let item = if names.len() < 4096 {
                self.ever(at)?
            } else {
                None
            };
            let Some((item, _)) = item else {
                return Ok(None);
            };
            names.push(item.name);
            at = item.parent;
        }
        Ok(Some(names.iter().rev().collect()))
    }

    /// Writes down where the folders of what was left out were, before they are forgotten.
    fn remember_left_out(&self) -> Result<()> {
        for left in self.left_out()? {
            if self.path(left.parent)?.is_none()
                && let Some(folder) = left.folder.as_deref().and_then(Path::to_str)
            {
                let sql = "UPDATE left_out SET was_in = ?2 WHERE parent = ?1 AND was_in IS NOT ?2";
                self.db.execute(sql, params![left.parent, folder])?;
            }
        }
        Ok(())
    }

    /// It is there no more.
    pub(crate) fn left_out_gone(&self, parent: i64, name: &str) -> Result<()> {
        let sql = "DELETE FROM left_out WHERE parent = ?1 AND name = ?2";
        self.db.execute(sql, params![parent, name])?;
        Ok(())
    }

    /// The items of which the system has the content, as far as we were told.
    pub(crate) fn all_copied(&self) -> Result<Vec<Known>> {
        let sql =
            format!("SELECT {COLUMNS} FROM item WHERE copied = 1 AND gone = 0 AND folder = 0");
        let mut query = self.db.prepare(&sql)?;
        let items = query.query_map([], known)?;
        Ok(items.collect::<rusqlite::Result<_>>()?)
    }

    /// What changed after `since`, which the system says it knows.
    pub(crate) fn changes(&mut self, since: i64, count: usize) -> Result<Changes> {
        self.remember_left_out()?;
        let work = self.db.transaction()?;
        // It never asks again for what was before.
        work.execute("UPDATE about SET told = max(told, min(?1, last))", [since])?;
        work.execute(
            "DELETE FROM item WHERE gone = 1 AND change <= (SELECT told FROM about)",
            [],
        )?;
        let mut changes = Changes {
            upto: since,
            ..Changes::default()
        };
        {
            let sql = format!(
                "SELECT {COLUMNS}, gone, change FROM item WHERE change > ?1 ORDER BY change, id"
            );
            let mut query = work.prepare_cached(&sql)?;
            let mut rows = query.query([since])?;
            while let Some(row) = rows.next()? {
                let change: i64 = row.get(18)?;
                // Whole changes only: a folder goes with all that was in it.
                if changes.updated.len() + changes.deleted.len() >= count && change != changes.upto
                {
                    changes.more = true;
                    break;
                }
                changes.upto = change;
                let item = known(row)?;
                if row.get(17)? {
                    changes.deleted.push(item.id);
                } else {
                    changes.updated.push(item);
                }
            }
        }
        if !changes.more {
            changes.upto = work.query_row("SELECT last FROM about", [], |row| row.get(0))?;
        }
        work.commit()?;
        Ok(changes)
    }
}

/// Writes what the system does not see: another file with the same content, or one that is here now.
fn quietly(db: &Connection, id: i64, facts: &Facts) -> rusqlite::Result<()> {
    let born = facts.key.born;
    db.prepare_cached(
        "UPDATE item SET inode = ?2, born_s = ?3, born_n = ?4, modified_s = ?5, modified_n = ?6, changed_s = ?7,
             changed_n = ?8, online = ?9, missing = 0 WHERE id = ?1",
    )?
    .execute(params![
        id,
        bits(facts.key.inode),
        born.map(Timestamp::sec),
        born.map(Timestamp::nsec),
        facts.modified.sec(),
        facts.modified.nsec(),
        facts.changed.sec(),
        facts.changed.nsec(),
        facts.online,
    ])?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "a panic is how a test fails")]
mod tests {
    use super::*;

    fn facts(inode: u64, version: &str) -> Facts {
        Facts {
            folder: version.is_empty(),
            key: FileKey { inode, born: None },
            size: 3,
            modified: Timestamp::default(),
            changed: Timestamp::default(),
            version: version.to_owned(),
            online: false,
            kept: false,
        }
    }

    fn found(path: &str, inode: u64, version: &str) -> Found {
        Found {
            path: path.into(),
            facts: facts(inode, version),
        }
    }

    fn index() -> (tempfile::TempDir, Index) {
        let dir = tempfile::tempdir().unwrap();
        let index = Index::open(&dir.path().join("index")).unwrap();
        (dir, index)
    }

    fn id(index: &Index, path: &str) -> i64 {
        index.find(Path::new(path)).unwrap().unwrap().id
    }

    #[test]
    fn an_item_keeps_its_number_through_a_move_a_new_version_and_a_restart() {
        let (dir, mut index) = index();
        let first = [found("a", 1, ""), found("a/x", 2, "v1"), found("b", 3, "")];
        assert!(index.take_in(&first, true).unwrap().any);
        let x = id(&index, "a/x");
        assert!(!index.take_in(&first, true).unwrap().any);
        // Moved, then replaced by a new version, then both at once with what is above it renamed.
        let moved = [found("a", 1, ""), found("b", 3, ""), found("b/y", 2, "v1")];
        index.take_in(&moved, true).unwrap();
        assert_eq!(id(&index, "b/y"), x);
        let newer = [found("a", 1, ""), found("b", 3, ""), found("b/y", 9, "v2")];
        index.take_in(&newer, true).unwrap();
        assert_eq!(id(&index, "b/y"), x);
        let epoch = index.epoch().to_owned();
        drop(index);
        let mut index = Index::open(&dir.path().join("index")).unwrap();
        assert_eq!(index.epoch(), epoch);
        index
            .take_in(
                &[found("a", 1, ""), found("c", 3, ""), found("c/y", 9, "v2")],
                true,
            )
            .unwrap();
        assert_eq!(id(&index, "c/y"), x);
        assert_eq!(index.path(x).unwrap(), Some("c/y".into()));
    }

    #[test]
    fn two_that_change_places_keep_their_numbers() {
        let (_dir, mut index) = index();
        index
            .take_in(&[found("a", 1, "v1"), found("b", 2, "v2")], true)
            .unwrap();
        let (a, b) = (id(&index, "a"), id(&index, "b"));
        index
            .take_in(&[found("a", 2, "v2"), found("b", 1, "v1")], true)
            .unwrap();
        assert_eq!((id(&index, "a"), id(&index, "b")), (b, a));
    }

    #[test]
    fn two_names_of_one_file_are_two_items_that_stay() {
        let (_dir, mut index) = index();
        let links = [found("a", 1, "v"), found("b", 1, "v")];
        index.take_in(&links, true).unwrap();
        let (a, b) = (id(&index, "a"), id(&index, "b"));
        assert_ne!(a, b);
        let news = index.take_in(&links, true).unwrap();
        assert!(!news.any && !news.look_again);
        assert_eq!((id(&index, "a"), id(&index, "b")), (a, b));
    }

    #[test]
    fn nothing_is_gone_after_one_look_or_one_that_did_not_see_all() {
        let (_dir, mut index) = index();
        index.take_in(&[found("a", 1, "v1")], true).unwrap();
        let told = index.last().unwrap();
        for _ in 0..3 {
            let news = index.take_in(&[], false).unwrap();
            assert!(news.look_again && !news.any);
        }
        let news = index.take_in(&[], true).unwrap();
        assert!(news.look_again && !news.any);
        // It was only on its way.
        index.take_in(&[found("a", 1, "v1")], true).unwrap();
        assert!(!index.take_in(&[], true).unwrap().any);
        let gone = index.take_in(&[], true).unwrap();
        assert!(gone.any && !gone.look_again);
        let changes = index.changes(told, 10).unwrap();
        assert_eq!((changes.updated.len(), changes.deleted.len()), (0, 1));
    }

    #[test]
    fn changes_come_in_parts_and_each_once() {
        let (_dir, mut index) = index();
        let all: Vec<_> = (0..7).map(|at| found(&format!("f{at}"), at, "v")).collect();
        index.take_in(&all, true).unwrap();
        let (mut since, mut names, mut rounds) = (0, Vec::new(), 0);
        loop {
            let changes = index.changes(since, 3).unwrap();
            names.extend(changes.updated.into_iter().map(|item| item.name));
            since = changes.upto;
            rounds += 1;
            if !changes.more {
                break;
            }
        }
        assert_eq!((names.len(), rounds), (7, 3));
        assert_eq!(index.changes(since, 3).unwrap().updated, []);
        assert_eq!(index.told().unwrap(), since);
        // A number from another time tells nothing of ours.
        index.changes(since + 1000, 3).unwrap();
        assert_eq!(index.told().unwrap(), since);
    }

    #[test]
    fn a_folder_goes_whole_and_its_news_are_those_of_all_in_it() {
        let (_dir, mut index) = index();
        index
            .take_in(
                &[
                    found("a", 1, ""),
                    found("a/b", 2, ""),
                    found("a/b/x", 3, "v"),
                ],
                true,
            )
            .unwrap();
        let a = id(&index, "a");
        let news = index.news_in(a).unwrap();
        assert_eq!(news, index.last().unwrap());
        index
            .done(None, (id(&index, "a/b"), "mine"), &facts(4, "v"), true)
            .unwrap();
        assert_eq!(index.news_in(a).unwrap(), news);
        let since = index.last().unwrap();
        index.deleted(a).unwrap();
        let changes = index.changes(since, 1).unwrap();
        assert_eq!((changes.deleted.len(), changes.more), (4, false));
        assert_eq!(index.get(a).unwrap(), None);
    }

    #[test]
    fn where_something_was_left_out_outlives_its_folder() {
        let (_dir, mut index) = index();
        index
            .take_in(&[found("a", 1, ""), found("a/b", 2, "")], true)
            .unwrap();
        index.leave_out(id(&index, "a/b"), "link").unwrap();
        index.leave_out(ROOT, "other").unwrap();
        let places = |index: &Index| {
            let mut places: Vec<_> = index
                .left_out()
                .unwrap()
                .into_iter()
                .map(|left| (left.name, left.folder))
                .collect();
            places.sort_unstable();
            places
        };
        let expected = [
            ("link".to_owned(), Some(PathBuf::from("a/b"))),
            ("other".to_owned(), Some(PathBuf::new())),
        ];
        assert_eq!(places(&index), expected);
        index.deleted(id(&index, "a")).unwrap();
        assert_eq!(places(&index), expected);
        // The system says that it knows, and the folders are forgotten.
        let last = index.last().unwrap();
        index.changes(last, 10).unwrap();
        assert_eq!(places(&index), expected);
        index.changes(last, 10).unwrap();
        assert_eq!(places(&index), expected);
    }

    #[test]
    fn a_damaged_index_begins_anew_under_another_name() {
        let (dir, index) = index();
        let epoch = index.epoch().to_owned();
        drop(index);
        let file = dir.path().join("index");
        std::fs::remove_file(dir.path().join("index-wal")).ok();
        std::fs::write(&file, b"this is no database, and never was one").unwrap();
        assert_ne!(Index::open(&file).unwrap().epoch(), epoch);
    }

    #[test]
    fn what_arrived_by_itself_is_told_and_what_the_system_fetched_is_not() {
        let (_dir, mut index) = index();
        let online = |path: &str, inode| {
            let mut found = found(path, inode, "v");
            found.facts.online = true;
            found
        };
        index
            .take_in(&[online("a", 1), online("b", 2)], true)
            .unwrap();
        index.copied(id(&index, "a"), true).unwrap();
        let news = index
            .take_in(&[found("a", 1, "v"), found("b", 2, "v")], true)
            .unwrap();
        assert_eq!(news.arrived, [id(&index, "b")]);
        assert!(!news.any);
    }
}
