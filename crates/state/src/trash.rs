//! What Asya Drive itself put into the provider's trash, for a provider whose trash takes along what
//! is in a folder and says nothing of it (Google Drive; ARCHITECTURE §5, "A folder in the trash
//! takes along what nobody saw").
//!
//! - Before anything is put there, [`Store::begin_trash`] writes that down. Until the request has an
//!   answer it stays written ([`Tree::asked_trash`]): after an error or a crash the drive is asked
//!   what became of it, since the look for what went along, or whether somebody changed it in that
//!   moment, may not have been made. It is not put there again for that: only a new plan does so.
//! - The answer is recorded as every change of ours is
//!   ([`Store::record_own_step`]), with a [`DeltaItem::Trashed`](crate::DeltaItem::Trashed): the
//!   folder is remembered from then on, until it is out of the trash or gone for good.
//! - Whatever the change feed then says went to the trash below such a folder, and was not known to
//!   belong there, went along unseen: [`Tree::took_along`].
//!
//! Documents are remembered in the same way: a page brought back from the desktop's trash brings its
//! document back, if it was Asya Drive that put it there ([`Tree::is_own_trash`]).
//!
//! So are ordinary files, for what stands here for one whose content is on the drive alone
//! (ARCHITECTURE §7), but only after an answer that said so. Without one it
//! may as well have been somebody else, and what others deleted is never brought back.

use std::collections::HashSet;

use rusqlite::{OptionalExtension as _, TransactionBehavior};

use crate::{
    error::{Error, from_sqlite},
    ids::ItemId,
    model::RemoteItem,
    store::{DriveKey, Store},
    tree::{ITEM_COLUMNS, Tree, item_from_row},
};

/// The trashed folders of ours.
pub(crate) const OWN: &str = "\
    SELECT item_id FROM remote_item INDEXED BY remote_item_own_trash \
     WHERE drive_key = ?1 AND own_trash = 'done' AND kind = 'folder'";

/// Everything gone below the folder `?2`.
const GONE_BELOW: &str = "\
    WITH RECURSIVE below (item_id) AS ( \
      SELECT child.item_id FROM remote_item AS child INDEXED BY remote_item_gone_children \
       WHERE child.drive_key = ?1 AND child.parent_id = ?2 AND child.state <> 'present' \
      UNION \
      SELECT child.item_id FROM below \
          CROSS JOIN remote_item AS child INDEXED BY remote_item_gone_children \
          ON child.drive_key = ?1 AND child.parent_id = below.item_id \
         AND child.state <> 'present') ";

/// What went to the trash with a folder that Asya Drive put there, and is not known to belong there.
pub(crate) const TOOK_ALONG: &str = "\
    WITH RECURSIVE below (item_id) AS ( \
      SELECT child.item_id FROM remote_item AS top INDEXED BY remote_item_own_trash \
          CROSS JOIN remote_item AS child INDEXED BY remote_item_gone_children \
          ON child.drive_key = ?1 AND child.parent_id = top.item_id \
         AND child.state <> 'present' \
       WHERE top.drive_key = ?1 AND top.own_trash = 'done' AND top.kind = 'folder' \
      UNION \
      SELECT child.item_id FROM below \
          CROSS JOIN remote_item AS child INDEXED BY remote_item_gone_children \
          ON child.drive_key = ?1 AND child.parent_id = below.item_id \
         AND child.state <> 'present') \
    SELECT item.item_id FROM below CROSS JOIN remote_item AS item \
        ON item.drive_key = ?1 AND item.item_id = below.item_id \
     WHERE item.trashed = 'along' AND item.known_trash = 0 ORDER BY item.item_id";

/// Something that went to the trash with a folder of ours unseen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TookAlong {
    /// The item, as last described.
    pub item: RemoteItem,
    /// The folders above it that Asya Drive put into the trash, the topmost first: taken out in this
    /// order, the item is out too.
    pub folders: Vec<ItemId>,
}

impl Store {
    /// Writes down that `item` is about to be put into the trash, and gives the items below it, when it
    /// is a folder, that are there already and belong there: those the feed said were in it with a folder, and those
    /// that were there when Asya Drive wanted to put them there. Asked again before
    /// [`end_trash`](Self::end_trash) or a record of the answer, it gives them again.
    ///
    /// # Errors
    ///
    /// [`Error::NotAFolder`] when the drive never listed it; [`Error::Unavailable`],
    /// [`Error::Corrupt`].
    pub fn begin_trash(&mut self, drive: DriveKey, item: &ItemId) -> Result<Vec<ItemId>, Error> {
        let path = self.path.clone();
        let fail = |error| from_sqlite(&path, error);
        let transaction = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(fail)?;
        let known: Option<(bool, bool)> = transaction
            .query_row(
                "SELECT own_trash IS 'asked', kind IS 'folder' FROM remote_item \
                  WHERE drive_key = ?1 AND item_id = ?2",
                (drive.0, item),
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(fail)?;
        let Some((is_asked, is_folder)) = known else {
            return Err(Error::NotAFolder(item.clone()));
        };
        if is_folder && !is_asked {
            let along: Vec<ItemId> = below(
                &transaction,
                drive,
                item,
                "trashed = 'along' AND known_trash = 0",
            )
            .map_err(fail)?;
            // What a folder of ours below this one took along is not known: it still has to be told. Not
            // looked for in vain, since that reads everything that was ever put there.
            let unseen: HashSet<ItemId> = if along.is_empty() {
                HashSet::new()
            } else {
                unseen(&transaction, drive).map_err(fail)?
            };
            for id in along.iter().filter(|id| !unseen.contains(*id)) {
                know(&transaction, drive, id).map_err(fail)?;
            }
        }
        transaction
            .prepare_cached(
                "UPDATE remote_item SET own_trash = 'asked' \
                 WHERE drive_key = ?1 AND item_id = ?2",
            )
            .and_then(|mut statement| statement.execute((drive.0, item)))
            .map_err(fail)?;
        let known = if is_folder {
            below(&transaction, drive, item, "known_trash = 1").map_err(fail)?
        } else {
            Vec::new()
        };
        transaction.commit().map_err(fail)?;
        Ok(known)
    }

    /// Forgets that `item` was about to be put into the trash: it was not, or is gone for good.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn end_trash(&mut self, drive: DriveKey, item: &ItemId) -> Result<(), Error> {
        self.conn
            .execute(
                "UPDATE remote_item SET own_trash = NULL \
                 WHERE drive_key = ?1 AND item_id = ?2 AND own_trash = 'asked'",
                (drive.0, item),
            )
            .map(drop)
            .map_err(|error| from_sqlite(&self.path, error))
    }

    /// Takes `items` as belonging in the trash from now on: they could not be brought back, and the
    /// user is told.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn accept_trash(&mut self, drive: DriveKey, items: &[ItemId]) -> Result<(), Error> {
        let path = self.path.clone();
        let fail = |error| from_sqlite(&path, error);
        let transaction = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(fail)?;
        for id in items {
            know(&transaction, drive, id).map_err(fail)?;
        }
        transaction.commit().map_err(fail)
    }
}

/// What is gone below `folder` and is `such`.
fn below(
    conn: &rusqlite::Connection,
    drive: DriveKey,
    folder: &ItemId,
    such: &str,
) -> rusqlite::Result<Vec<ItemId>> {
    conn.prepare_cached(&format!(
        "{GONE_BELOW} SELECT item_id FROM remote_item \
          WHERE drive_key = ?1 AND {such} AND item_id IN (SELECT item_id FROM below) \
          ORDER BY item_id"
    ))?
    .query_map((drive.0, folder), |row| row.get(0))?
    .collect()
}

fn unseen<T: FromIterator<ItemId>>(
    conn: &rusqlite::Connection,
    drive: DriveKey,
) -> rusqlite::Result<T> {
    conn.prepare_cached(TOOK_ALONG)?
        .query_map([drive.0], |row| row.get(0))?
        .collect()
}

fn know(conn: &rusqlite::Connection, drive: DriveKey, id: &ItemId) -> rusqlite::Result<()> {
    conn.prepare_cached(
        "UPDATE remote_item SET known_trash = 1 \
          WHERE drive_key = ?1 AND item_id = ?2 AND state = 'deleted'",
    )?
    .execute((drive.0, id))
    .map(drop)
}

impl Tree<'_> {
    /// What was about to be put into the trash when nobody heard the answer, or when the feed told of
    /// it before the answer was recorded.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn asked_trash(&self) -> Result<Vec<RemoteItem>, Error> {
        self.conn
            .prepare_cached(&format!(
                "SELECT {ITEM_COLUMNS} FROM remote_item INDEXED BY remote_item_own_trash \
                  WHERE drive_key = ?1 AND own_trash = 'asked' ORDER BY item_id"
            ))
            .and_then(|mut statement| {
                statement
                    .query_map([self.drive.0], item_from_row)?
                    .collect()
            })
            .map_err(|error| self.fail(error))
    }

    /// Whether `id` is in the trash because Asya Drive put it there. Of a folder or a document that is so
    /// also when nobody heard the answer to its request, and the item is there; of an ordinary file only
    /// when the answer said so: else it may as well have been another device, or somebody on the web.
    /// Forgotten as soon as the provider has the item again, or it is gone for good.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn is_own_trash(&self, id: &ItemId) -> Result<bool, Error> {
        self.is_one(
            "SELECT EXISTS (SELECT 1 FROM remote_item \
              WHERE drive_key = ?1 AND item_id = ?2 \
                AND (own_trash = 'done' OR own_trash = 'asked' AND trashed IS NOT NULL \
                     AND kind IS NOT 'file'))",
            id,
        )
    }

    /// Whether the provider said that `id` is in its trash, by whomever it was put there. What is gone
    /// and not in it was deleted for good, or this account has no access to it any more.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn is_in_trash(&self, id: &ItemId) -> Result<bool, Error> {
        self.is_one(
            "SELECT EXISTS (SELECT 1 FROM remote_item \
              WHERE drive_key = ?1 AND item_id = ?2 AND trashed IS NOT NULL)",
            id,
        )
    }

    /// Whether the provider said that `id` was in its trash since it last listed it, also when it has been
    /// deleted for good since: then it is known that somebody deleted it, and that the account did not only
    /// lose its access.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn was_in_trash(&self, id: &ItemId) -> Result<bool, Error> {
        self.is_one(
            "SELECT EXISTS (SELECT 1 FROM remote_item \
              WHERE drive_key = ?1 AND item_id = ?2 AND was_trashed = 1)",
            id,
        )
    }

    fn is_one(&self, sql: &str, id: &ItemId) -> Result<bool, Error> {
        self.conn
            .prepare_cached(sql)
            .and_then(|mut statement| statement.query_row((self.drive.0, id), |row| row.get(0)))
            .map_err(|error| self.fail(error))
    }

    /// What went to the trash with a folder that Asya Drive put there, though nobody meant it to:
    /// someone had added it, or had taken it out of the trash again. The folder is to be taken out,
    /// and if that is not possible the user has to know ([`Store::accept_trash`]).
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn took_along(&self) -> Result<Vec<TookAlong>, Error> {
        self.consistent(|tree| {
            let items: Vec<ItemId> =
                unseen(tree.conn, tree.drive).map_err(|error| tree.fail(error))?;
            if items.is_empty() {
                return Ok(Vec::new());
            }
            let own: HashSet<ItemId> = tree
                .conn
                .prepare_cached(OWN)
                .and_then(|mut statement| {
                    statement
                        .query_map([tree.drive.0], |row| row.get(0))?
                        .collect()
                })
                .map_err(|error| tree.fail(error))?;
            let mut along = Vec::with_capacity(items.len());
            for id in items {
                let Some(item) = tree.item(&id)? else {
                    continue;
                };
                let mut folders = Vec::new();
                let mut met = HashSet::from([id]);
                let mut above = item.parent.clone();
                while let Some(folder) = above.take() {
                    if !met.insert(folder.clone()) {
                        break;
                    }
                    let Some(row) = tree.item(&folder)? else {
                        break;
                    };
                    above = row.parent;
                    if own.contains(&folder) {
                        folders.push(row.id);
                    }
                }
                folders.reverse();
                along.push(TookAlong { item, folders });
            }
            Ok(along)
        })
    }
}
