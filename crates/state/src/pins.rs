//! What the system's own file manager shows of the wishes for files on demand, and lets the user say there
//! (ARCHITECTURE §7): on Windows "Always keep on this device" and "Free up space", which are two attributes of a
//! file. The [wishes](crate::Wish) are the truth. This is what tells a word of the user's from what we wrote
//! ourselves.

use rusqlite::{Connection, OptionalExtension as _, Row, types::Type};

use crate::{
    base::{RootKey, SPELLED, bits, unbits},
    error::{Error, from_sqlite},
    ids::ItemId,
    steps::step,
    store::Store,
    wishes::{self, Wish},
};

/// What a file or a folder has there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Pin {
    /// Nothing.
    #[default]
    None,
    /// It is always kept on this device.
    Keep,
    /// Its space is to be freed.
    Free,
}

impl Pin {
    fn as_sql(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Keep => "keep",
            Self::Free => "free",
        }
    }

    fn from_sql(column: usize, pin: &str) -> rusqlite::Result<Self> {
        match pin {
            "none" => Ok(Self::None),
            "keep" => Ok(Self::Keep),
            "free" => Ok(Self::Free),
            _ => Err(rusqlite::Error::FromSqlConversionFailure(
                column,
                Type::Text,
                "an unknown pin".into(),
            )),
        }
    }
}

/// What is known of the pin of an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pinned {
    /// The item.
    pub id: ItemId,
    /// The number of its file or folder on the disk. Of another one in its place nothing is known.
    pub inode: u64,
    /// What it had when it was last looked at or written.
    pub pin: Pin,
    /// What is being written: after a crash it may have this or [`pin`](Self::pin), and neither is a word of the
    /// user's. Never [`Pin::Free`], which only the user says.
    pub next: Option<Pin>,
}

/// What the user said in the file manager, as wishes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Said {
    /// Wishes that begin, as with [`Store::wish`].
    pub wishes: Vec<(ItemId, Wish)>,
    /// Wishes that end, as with [`Store::end_wishes`].
    pub ended: Vec<(ItemId, Wish)>,
}

/// The base has the item `old` as `new` from now on.
pub(crate) fn renamed(
    conn: &Connection,
    root: RootKey,
    old: &ItemId,
    new: &ItemId,
) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "UPDATE OR REPLACE shown_pin SET item_id = ?3 WHERE root_key = ?1 AND item_id = ?2",
    )?
    .execute((root.0, old, new))
    .map(|_| ())
}

/// The root is bound to another folder: nothing is known of what its files have.
pub(crate) fn rebound(conn: &Connection, root: RootKey) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM shown_pin WHERE root_key = ?1", [root.0])
        .map(|_| ())
}

fn write(conn: &Connection, root: RootKey, pinned: &Pinned) -> rusqlite::Result<()> {
    if pinned.pin == Pin::None && pinned.next.is_none() {
        return conn
            .prepare_cached("DELETE FROM shown_pin WHERE root_key = ?1 AND item_id = ?2")?
            .execute((root.0, &pinned.id))
            .map(|_| ());
    }
    conn.prepare_cached(&format!(
        "INSERT INTO shown_pin (root_key, item_id, inode, pin, next) VALUES (?1, {SPELLED}, ?3, ?4, ?5) \
         ON CONFLICT (root_key, item_id) DO UPDATE SET inode = excluded.inode, pin = excluded.pin, \
            next = excluded.next"
    ))?
    .execute((
        root.0,
        &pinned.id,
        bits(pinned.inode),
        pinned.pin.as_sql(),
        pinned.next.map(Pin::as_sql),
    ))
    .map(|_| ())
}

const COLUMNS: &str = "item_id, inode, pin, next";

fn pinned_from(row: &Row<'_>) -> rusqlite::Result<Pinned> {
    let (pin, next): (String, Option<String>) = (row.get(2)?, row.get(3)?);
    Ok(Pinned {
        id: row.get(0)?,
        inode: unbits(row.get(1)?),
        pin: Pin::from_sql(2, &pin)?,
        next: next.map(|next| Pin::from_sql(3, &next)).transpose()?,
    })
}

impl Store {
    /// What is known of the pins under `root`, by id. Of an item that is not among them there was none.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn pins(&self, root: RootKey) -> Result<Vec<Pinned>, Error> {
        let read = || -> rusqlite::Result<Vec<Pinned>> {
            self.conn
                .prepare_cached(&format!(
                    "SELECT {COLUMNS} FROM shown_pin WHERE root_key = ?1 ORDER BY item_id"
                ))?
                .query_map([root.0], pinned_from)?
                .collect()
        };
        read().map_err(|error| from_sqlite(&self.path, error))
    }

    /// What is known of the pin of `id` under `root`; `None` when there was none.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn pin_of(&self, root: RootKey, id: &ItemId) -> Result<Option<Pinned>, Error> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM shown_pin WHERE root_key = ?1 AND item_id = ?2"
            ))
            .and_then(|mut statement| statement.query_row((root.0, id), pinned_from).optional())
            .map_err(|error| from_sqlite(&self.path, error))
    }

    /// Writes down what is known of one pin.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn note_pin(&mut self, root: RootKey, pinned: &Pinned) -> Result<(), Error> {
        self.with_root(root, |transaction, path| {
            write(transaction, root, pinned).map_err(|error| from_sqlite(path, error))
        })
    }

    /// Writes down what the user `said` in the file manager and what is known of the `pins` with it: all of it or
    /// none, so that no word counts twice, and none is lost. What was known of items the base has no more is
    /// forgotten.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn record_pins(
        &mut self,
        root: RootKey,
        said: &Said,
        pins: &[Pinned],
    ) -> Result<(), Error> {
        self.with_root(root, |transaction, path| {
            for (id, wish) in &said.ended {
                wishes::end(transaction, path, root, (id, *wish))?;
            }
            for (id, wish) in &said.wishes {
                wishes::write(transaction, path, root, (id, *wish))?;
            }
            for pinned in pins {
                write(transaction, root, pinned).map_err(|error| from_sqlite(path, error))?;
            }
            step("write down what is pinned")?;
            transaction
                .prepare_cached(
                    "DELETE FROM shown_pin WHERE root_key = ?1 \
                        AND NOT EXISTS (SELECT 1 FROM base_item WHERE root_key = ?1 \
                                           AND item_id = shown_pin.item_id) \
                        AND item_id <> (SELECT remote_folder_id FROM sync_root WHERE root_key = ?1)",
                )
                .and_then(|mut statement| statement.execute([root.0]))
                .map(|_| ())
                .map_err(|error| from_sqlite(path, error))
        })
    }
}
