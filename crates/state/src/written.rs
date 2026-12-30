//! What Asya Drive itself changed on the drive, put into the drive's tree at once: the change feed
//! tells of it too, but later, and until then every plan would be made against a drive that is no
//! more.
//!
//! The provider's answer to a change describes the item as it was then. The feed may have told of a
//! later change by the time the answer is recorded, and does not tell twice; so an answer is taken
//! only where the tree still has what the change was made from ([`OwnChange::seen`]). Where it does
//! not, the tree is at least as new as the answer.
//!
//! What is written counts as listed by the last sequence that completed, never by one in progress: a
//! full enumeration that leaves a new item out makes a question of it, as of any other item.

use std::{collections::HashSet, path::Path};

use rusqlite::{OptionalExtension as _, Transaction, TransactionBehavior};

use crate::{
    answers::{WENT_WITH, is_present},
    base::{BaseUpdate, RootKey, change_base, end_upload},
    delta::{
        check, drive_row, mark_held, respell_children, to_sql_size, trashed, write_deleted,
        write_present, write_unusable,
    },
    error::{Error, from_sqlite, is_constraint},
    ids::ItemId,
    model::{DeltaItem, ItemKind, ItemState, RemoteItem, Tombstone},
    shown::show_in_reach,
    steps::step,
    store::{DriveKey, Store},
    tree::{ITEM_COLUMNS, item_from_row},
};

/// One item as a change of ours left it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnChange {
    /// The item now, as the provider answered; a [`Tombstone`] when it was deleted. A
    /// [`DeltaItem::Trashed`] folder or document is remembered as put there by Asya Drive
    /// ([`Tree::is_own_trash`](crate::Tree::is_own_trash)), and one that was in the trash already (not
    /// `by_itself`) as belonging there. An ordinary file is remembered only when Asya Drive had asked for
    /// it ([`Store::begin_trash`]) and it was that request which put it there.
    pub item: DeltaItem,
    /// What the tree had when the change was made; `None` for an item that was made.
    pub seen: Option<RemoteItem>,
}

/// What [`Store::record_written`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Taken {
    /// How many changes the tree took in; it had news of the others.
    pub taken: usize,
    /// The tree's revision before.
    pub before: u64,
    /// The tree's revision now.
    pub revision: u64,
}

/// What the tree has of `id`, and what it was before the sequence in progress.
fn known(
    transaction: &Transaction<'_>,
    drive: DriveKey,
    id: &ItemId,
) -> rusqlite::Result<Option<(RemoteItem, Option<String>)>> {
    let item = transaction
        .prepare_cached(&format!(
            "SELECT {ITEM_COLUMNS} FROM remote_item WHERE drive_key = ?1 AND item_id = ?2"
        ))?
        .query_row((drive.0, id), item_from_row)
        .optional()?;
    let Some(item) = item else {
        return Ok(None);
    };
    let before = transaction
        .prepare_cached("SELECT before FROM remote_item WHERE drive_key = ?1 AND item_id = ?2")?
        .query_row((drive.0, id), |row| row.get(0))?;
    Ok(Some((item, before)))
}

/// Whether the tree still has what the change was made from.
fn is_as_seen(now: Option<&RemoteItem>, seen: Option<&RemoteItem>) -> bool {
    match (now, seen) {
        (None, None) => true,
        // What holds an absence back says nothing of the item.
        (Some(now), Some(seen)) => {
            RemoteItem {
                held: seen.held,
                ..now.clone()
            } == *seen
        }
        _ => false,
    }
}

/// What writing one change did.
enum Outcome {
    /// Nothing: the tree is ahead of it.
    Ahead,
    Taken {
        /// Something above it is gone, or was above where it was, or it was gone itself: what nothing
        /// may act on is another now. Working that out reads the whole drive, so not for each file that was uploaded.
        holds: bool,
    },
}

/// Writes one change, unless the tree is ahead of it.
fn write(
    transaction: &Transaction<'_>,
    drive: DriveKey,
    completed: i64,
    change: &OwnChange,
) -> rusqlite::Result<Outcome> {
    let id = change.item.id();
    let known = known(transaction, drive, id)?;
    if !is_as_seen(known.as_ref().map(|(item, _)| item), change.seen.as_ref()) {
        if matches!(
            &change.item,
            DeltaItem::Trashed {
                by_itself: Some(true),
                ..
            }
        ) {
            // The feed told of it first, and does not know whose doing it was. The answer does.
            transaction
                .prepare_cached(
                    "UPDATE remote_item SET own_trash = 'done' \
                      WHERE drive_key = ?1 AND item_id = ?2 AND kind = 'file' \
                        AND own_trash = 'asked' AND trashed IS NOT NULL",
                )?
                .execute((drive.0, id))?;
        }
        return Ok(Outcome::Ahead);
    }
    match &change.item {
        // Only a full enumeration tells which item is the root.
        DeltaItem::Present(entry) if entry.kind == ItemKind::Root => return Ok(Outcome::Ahead),
        DeltaItem::Present(entry) => {
            // `check` has refused a size that does not fit.
            let size = entry.size.and_then(|size| to_sql_size(size, id).ok());
            write_present(transaction, drive, completed, entry, size)?;
        }
        DeltaItem::Unusable(item) => write_unusable(transaction, drive, completed, item)?,
        DeltaItem::Deleted(tombstone)
        | DeltaItem::Trashed {
            item: tombstone, ..
        } => {
            write_deleted(
                transaction,
                drive,
                completed,
                tombstone,
                trashed(&change.item),
            )?;
            if let DeltaItem::Trashed { by_itself, .. } = &change.item {
                transaction
                    .prepare_cached(
                        "UPDATE remote_item SET known_trash = ?3, \
                         own_trash = CASE WHEN kind IN ('folder', 'document', 'encrypted') \
                                     THEN 'done' \
                                     WHEN kind = 'file' AND own_trash IS NOT NULL AND ?3 = 0 \
                                     THEN 'done' END \
                         WHERE drive_key = ?1 AND item_id = ?2",
                    )?
                    .execute((drive.0, id, *by_itself != Some(true)))?;
            }
        }
    }
    // No sequence made it gone or brought it back.
    let is_new = known.is_none();
    let was_gone = known
        .as_ref()
        .is_some_and(|(item, _)| item.state != ItemState::Present);
    // It may have been the last that held the folder back which it leaves.
    let left = known.as_ref().and_then(|(item, _)| item.parent.clone());
    transaction
        .prepare_cached("UPDATE remote_item SET before = ?3 WHERE drive_key = ?1 AND item_id = ?2")?
        .execute((drive.0, id, known.and_then(|(_, before)| before)))?;
    if is_new {
        respell_children(transaction, drive, id)?;
    }
    let parent: Option<ItemId> = transaction
        .prepare_cached("SELECT parent_id FROM remote_item WHERE drive_key = ?1 AND item_id = ?2")?
        .query_row((drive.0, id), |row| row.get(0))?;
    let is_gone = |folder: &Option<ItemId>| match folder {
        Some(folder) => is_present(transaction, drive, folder).map(|is_present| !is_present),
        None => Ok(false),
    };
    Ok(Outcome::Taken {
        holds: was_gone || is_gone(&parent)? || left != parent && is_gone(&left)?,
    })
}

/// Whether something in the folder `?2` is gone without the provider's word for it, or waits for something
/// like that.
pub(crate) const HOLDS_UNANSWERED: &str = "\
    SELECT EXISTS (SELECT 1 FROM remote_item AS child INDEXED BY remote_item_gone_children \
     WHERE drive_key = ?1 AND parent_id = ?2 AND state <> 'present' \
       AND (state <> 'deleted' OR held = 1))";

/// Puts `changes` into the tree of `drive`.
fn take_in(
    transaction: &Transaction<'_>,
    path: &Path,
    drive: DriveKey,
    changes: &[OwnChange],
) -> Result<Taken, Error> {
    let fail = |error| from_sqlite(path, error);
    let row = drive_row(transaction, drive)
        .map_err(fail)?
        .ok_or(Error::UnknownDrive)?;
    let before = u64::try_from(row.revision).unwrap_or(0);
    let completed = (row.generation - 1).max(1);
    let (mut taken, mut holds) = (0, false);
    let mut gone: Vec<&Tombstone> = Vec::new();
    for change in changes {
        match write(transaction, drive, completed, change) {
            Ok(Outcome::Taken { holds: here }) => {
                taken += 1;
                holds |= here;
                gone.extend(change.item.gone());
            }
            Ok(Outcome::Ahead) => {}
            Err(error) if is_constraint(&error) => {
                return Err(Error::InvalidPage(format!(
                    "it breaks a rule of the tree: {error}"
                )));
            }
            Err(error) => return Err(fail(error)),
        }
    }
    if taken == 0 {
        return Ok(Taken {
            taken,
            before,
            revision: before,
        });
    }
    // An item in several folders that was shown in one of these is in the others still.
    if !gone.is_empty() {
        show_in_reach(transaction, drive).map_err(fail)?;
    }
    // The walk below a folder goes through all that is gone in it, so the topmost ones do.
    let all: HashSet<&ItemId> = gone.iter().map(|gone| &gone.id).collect();
    for top in gone.iter().filter(|gone| {
        gone.parent
            .as_ref()
            .is_none_or(|above| !all.contains(above))
    }) {
        let went = transaction
            .prepare_cached(WENT_WITH)
            .and_then(|mut statement| statement.execute((drive.0, &top.id)))
            .map_err(fail)?;
        // Also what an earlier deletion of the same folder left without an answer.
        holds |= went > 0
            || transaction
                .prepare_cached(HOLDS_UNANSWERED)
                .and_then(|mut statement| statement.query_row((drive.0, &top.id), |row| row.get(0)))
                .map_err(fail)?;
    }
    if holds {
        mark_held(transaction, drive).map_err(fail)?;
    }
    let revision = row.revision.saturating_add(1);
    transaction
        .execute(
            "UPDATE drive SET revision = ?2 WHERE drive_key = ?1",
            (drive.0, revision),
        )
        .map_err(fail)?;
    step("record what was changed on the drive")?;
    Ok(Taken {
        taken,
        before,
        revision: u64::try_from(revision).unwrap_or(0),
    })
}

fn check_all(changes: &[OwnChange]) -> Result<(), Error> {
    changes
        .iter()
        .try_for_each(|change| check(std::slice::from_ref(&change.item)))
}

impl Store {
    /// Records what Asya Drive changed on `drive`, all or nothing. A deleted folder comes with what
    /// was in it; what the tree has below it besides that becomes a question to the provider.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidPage`] for an item that breaks a rule of the tree; nothing is recorded then.
    /// [`Error::UnknownDrive`], [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn record_written(
        &mut self,
        drive: DriveKey,
        changes: &[OwnChange],
    ) -> Result<Taken, Error> {
        check_all(changes)?;
        let path = self.path.clone();
        let fail = |error| from_sqlite(&path, error);
        let transaction = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(fail)?;
        let taken = take_in(&transaction, &path, drive, changes)?;
        transaction.commit().map_err(fail)?;
        Ok(taken)
    }

    /// The same together with what the step changes in the base of `root`
    /// ([`update_base`](Self::update_base)) and the end of `upload`
    /// ([`keep_upload`](Self::keep_upload)): in one transaction, so that no crash leaves a tree that
    /// knows of the change with a base that does not.
    ///
    /// # Errors
    ///
    /// As both of them; nothing is recorded then.
    pub fn record_own_step(
        &mut self,
        (drive, root): (DriveKey, RootKey),
        changes: &[OwnChange],
        update: &BaseUpdate,
        upload: Option<&str>,
    ) -> Result<Taken, Error> {
        check_all(changes)?;
        self.with_root(root, |transaction, path| {
            let taken = take_in(transaction, path, drive, changes)?;
            change_base(transaction, path, root, update)?;
            if let Some(upload) = upload {
                end_upload(transaction, root, upload).map_err(|error| from_sqlite(path, error))?;
            }
            Ok(taken)
        })
    }
}
