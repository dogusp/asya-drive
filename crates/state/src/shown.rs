//! Which of its folders an item in several is shown in.
//!
//! Google's old items can be in several folders at once
//! ([`RemoteEntry::also_in`](crate::RemoteEntry::also_in)). Each is one item with one place here,
//! `parent_id`. That stays what it was as long as the item is in it, so nothing moves on the disk
//! because the provider names the folders in another order; and once a sequence of changes is
//! complete, an item whose folder is not there is shown in one that is.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension as _};

use crate::{
    ids::ItemId,
    store::DriveKey,
    tree::{MAX_DEPTH, also_in, conversion},
};

/// The present items in several folders.
pub(crate) const SEVERAL: &str = "\
    SELECT item_id, parent_id, also_in FROM remote_item INDEXED BY remote_item_several \
     WHERE drive_key = ?1 AND also_in IS NOT NULL AND state = 'present' ORDER BY item_id";

/// What is above an item that has a place: its parent, and whether it is the root.
const ABOVE: &str = "\
    SELECT parent_id, kind = 'root' FROM remote_item \
     WHERE drive_key = ?1 AND item_id = ?2 AND state = 'present' AND kind NOT GLOB 'unusable_*'";

/// The folders beside the shown one, as they are stored.
pub(crate) fn stored(also_in: &[ItemId]) -> Option<String> {
    let ids: Vec<&str> = also_in.iter().map(ItemId::as_str).collect();
    (!ids.is_empty()).then(|| ids.join(" "))
}

/// Of the folders `parent` and `also_in`, the one the item `id` was shown in before, if it is still
/// one of them, and the others.
pub(crate) fn where_it_was(
    conn: &Connection,
    drive: DriveKey,
    id: &ItemId,
    parent: Option<&ItemId>,
    also_in: &[ItemId],
) -> rusqlite::Result<(Option<ItemId>, Vec<ItemId>)> {
    let as_named = (parent.cloned(), also_in.to_vec());
    if also_in.is_empty() {
        return Ok(as_named);
    }
    let shown: Option<Option<ItemId>> = conn
        .prepare_cached("SELECT parent_id FROM remote_item WHERE drive_key = ?1 AND item_id = ?2")?
        .query_row((drive.0, id), |row| row.get(0))
        .optional()?;
    Ok(match shown.flatten() {
        Some(shown) if also_in.contains(&shown) => {
            let others = parent
                .into_iter()
                .chain(also_in)
                .filter(|other| **other != shown)
                .cloned()
                .collect();
            (Some(shown), others)
        }
        _ => as_named,
    })
}

/// Whether `folder` is joined to the root through items that are there.
fn is_in_reach(conn: &Connection, drive: DriveKey, folder: &ItemId) -> rusqlite::Result<bool> {
    let mut statement = conn.prepare_cached(ABOVE)?;
    let mut met = HashSet::new();
    let mut current = folder.clone();
    while met.len() <= MAX_DEPTH && met.insert(current.clone()) {
        let above: Option<(Option<ItemId>, bool)> = statement
            .query_row((drive.0, &current), |row| Ok((row.get(0)?, row.get(1)?)))
            .optional()?;
        match above {
            Some((_, true)) => return Ok(true),
            Some((Some(parent), false)) => current = parent,
            _ => return Ok(false),
        }
    }
    Ok(false)
}

/// Shows every present item in several folders whose shown one is not in reach in the first of the
/// others that is. That can bring others into reach, so it is repeated until nothing changes; it
/// never makes a loop, since what is below an item that is not in reach is not in reach either.
pub(crate) fn show_in_reach(conn: &Connection, drive: DriveKey) -> rusqlite::Result<()> {
    loop {
        let several: Vec<(ItemId, ItemId, Vec<ItemId>)> = conn
            .prepare_cached(SEVERAL)?
            .query_map([drive.0], |row| {
                let parent: Option<ItemId> = row.get(1)?;
                Ok((
                    row.get(0)?,
                    parent
                        .ok_or_else(|| conversion(1, "an item in several folders without one"))?,
                    also_in(2, row.get(2)?)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut changed = false;
        for (id, shown, others) in several {
            if is_in_reach(conn, drive, &shown)? {
                continue;
            }
            let mut reached = None;
            for other in &others {
                if is_in_reach(conn, drive, other)? {
                    reached = Some(other);
                    break;
                }
            }
            let Some(reached) = reached else {
                continue;
            };
            let left: Vec<ItemId> = std::iter::once(&shown)
                .chain(others.iter().filter(|other| *other != reached))
                .cloned()
                .collect();
            conn.prepare_cached(
                "UPDATE remote_item SET also_in = ?4, \
                        parent_id = (SELECT item_id FROM remote_item \
                                      WHERE drive_key = ?1 AND item_id = ?3) \
                  WHERE drive_key = ?1 AND item_id = ?2",
            )?
            .execute((drive.0, &id, reached, stored(&left)))?;
            changed = true;
        }
        if !changed {
            return Ok(());
        }
    }
}
