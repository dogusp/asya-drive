//! What the user wants of the content of files on demand (ARCHITECTURE §7): always here, or once
//! fetched or freed.

use std::path::Path;

use rusqlite::{Connection, types::Type};

use crate::{
    base::{RootKey, SPELLED},
    error::{Error, from_sqlite},
    ids::ItemId,
    pins,
    steps::step,
    store::{Reader, Store},
};

/// What the user wants of the content of a file, or of all files in a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Wish {
    /// It is always kept on this device, until they say otherwise.
    Keep,
    /// It is fetched once.
    Fetch,
    /// Its space is freed once.
    Free,
}

impl Wish {
    fn as_sql(self) -> &'static str {
        match self {
            Self::Keep => "keep",
            Self::Fetch => "fetch",
            Self::Free => "free",
        }
    }

    fn from_sql(column: usize, wish: &str) -> rusqlite::Result<Self> {
        match wish {
            "keep" => Ok(Self::Keep),
            "fetch" => Ok(Self::Fetch),
            "free" => Ok(Self::Free),
            _ => Err(rusqlite::Error::FromSqlConversionFailure(
                column,
                Type::Text,
                "an unknown wish".into(),
            )),
        }
    }
}

/// The base has the item `old` as `new` from now on.
pub(crate) fn renamed(
    conn: &Connection,
    root: RootKey,
    old: &ItemId,
    new: &ItemId,
) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "UPDATE OR REPLACE content_wish SET item_id = ?3 WHERE root_key = ?1 AND item_id = ?2",
    )?
    .execute((root.0, old, new))?;
    pins::renamed(conn, root, old, new)
}

/// The root is bound to another folder. What was to be done once was meant for the files of the old one.
pub(crate) fn rebound(conn: &Connection, root: RootKey) -> rusqlite::Result<()> {
    conn.execute(
        "DELETE FROM content_wish WHERE root_key = ?1 AND wish <> 'keep'",
        [root.0],
    )?;
    pins::rebound(conn, root)
}

/// Ends what was to be done once with anything in `?2`, as the base or the drive has it, however deep. From
/// those few wishes up, and not from the folder down through all that is in it. `UNION` ends the walk.
const END_BELOW: &str = "\
    WITH RECURSIVE above (wished, item_id) AS ( \
      SELECT item_id, item_id FROM content_wish WHERE root_key = ?1 AND wish <> 'keep' \
      UNION \
      SELECT above.wished, item.parent_id FROM above CROSS JOIN base_item AS item \
          ON item.root_key = ?1 AND item.item_id = above.item_id \
      UNION \
      SELECT above.wished, item.parent_id FROM above CROSS JOIN remote_item AS item \
          ON item.drive_key = (SELECT drive_key FROM sync_root WHERE root_key = ?1) \
             AND item.item_id = above.item_id \
          WHERE item.parent_id IS NOT NULL) \
    DELETE FROM content_wish WHERE root_key = ?1 AND wish <> 'keep' AND item_id <> ?2 \
        AND item_id IN (SELECT wished FROM above WHERE item_id = ?2 COLLATE NOCASE)";

/// Writes one wish down, as [`Store::wish`] says.
pub(crate) fn write(
    conn: &Connection,
    path: &Path,
    root: RootKey,
    (id, wish): (&ItemId, Wish),
) -> Result<(), Error> {
    let fail = |error| from_sqlite(path, error);
    conn.prepare_cached(END_BELOW)
        .and_then(|mut statement| statement.execute((root.0, id)))
        .map_err(fail)?;
    conn.prepare_cached(&format!(
        "INSERT INTO content_wish (root_key, item_id, wish) VALUES (?1, {SPELLED}, ?3) \
         ON CONFLICT (root_key, item_id) DO UPDATE SET wish = excluded.wish \
            WHERE NOT (wish = 'keep' AND excluded.wish = 'fetch')"
    ))
    .and_then(|mut statement| statement.execute((root.0, id, wish.as_sql())))
    .map_err(fail)?;
    step("write down a wish")
}

/// Ends one wish, if it still is this one.
pub(crate) fn end(
    conn: &Connection,
    path: &Path,
    root: RootKey,
    (id, wish): (&ItemId, Wish),
) -> Result<(), Error> {
    conn.prepare_cached(
        "DELETE FROM content_wish WHERE root_key = ?1 AND item_id = ?2 AND wish = ?3",
    )
    .and_then(|mut statement| statement.execute((root.0, id, wish.as_sql())))
    .map_err(|error| from_sqlite(path, error))?;
    step("end a wish")
}

fn wishes_of(conn: &Connection, root: RootKey) -> rusqlite::Result<Vec<(ItemId, Wish)>> {
    conn.prepare_cached(
        "SELECT item_id, wish FROM content_wish WHERE root_key = ?1 ORDER BY item_id",
    )?
    .query_map([root.0], |row| {
        let wish: String = row.get(1)?;
        Ok((row.get(0)?, Wish::from_sql(1, &wish)?))
    })?
    .collect()
}

impl Store {
    /// Whether new files under `root` are only shown here, and their content comes when it is needed.
    /// Off, the next plan fetches everything that is online only: the caller has made sure that there is
    /// room for it.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn set_on_demand(&mut self, root: RootKey, on_demand: bool) -> Result<(), Error> {
        self.with_root(root, |transaction, path| {
            transaction
                .execute(
                    "UPDATE sync_root SET on_demand = ?2 WHERE root_key = ?1",
                    (root.0, on_demand),
                )
                .map(|_| ())
                .map_err(|error| from_sqlite(path, error))
        })
    }

    /// Writes down what the user wants of the content of `ids`, each a file or a folder with all that is
    /// in it. The latest wish holds; only that something is always kept already stays so when it
    /// is to be fetched, as it will be. A wish for a folder also ends what was to be done once with anything
    /// in it before: that was said earlier. All of them or none.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn wish(&mut self, root: RootKey, ids: &[ItemId], wish: Wish) -> Result<(), Error> {
        self.with_root(root, |transaction, path| {
            ids.iter()
                .try_for_each(|id| write(transaction, path, root, (id, wish)))
        })
    }

    /// Takes wishes back, or ends those that were carried out. A wish that was replaced by another
    /// meanwhile stays. All of them or none.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn end_wishes(&mut self, root: RootKey, wishes: &[(ItemId, Wish)]) -> Result<(), Error> {
        self.with_root(root, |transaction, path| {
            wishes
                .iter()
                .try_for_each(|(id, wish)| end(transaction, path, root, (id, *wish)))
        })
    }

    /// What the user wants of the content of files under `root`, by id.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn wishes(&self, root: RootKey) -> Result<Vec<(ItemId, Wish)>, Error> {
        wishes_of(&self.conn, root).map_err(|error| from_sqlite(&self.path, error))
    }
}

impl Reader {
    /// As [`Store::wishes`].
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn wishes(&self, root: RootKey) -> Result<Vec<(ItemId, Wish)>, Error> {
        wishes_of(&self.conn, root).map_err(|error| from_sqlite(&self.path, error))
    }
}
