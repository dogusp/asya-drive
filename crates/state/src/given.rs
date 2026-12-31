//! What files are called here whose name another item of their folder has too (ARCHITECTURE §6, "Several files of one
//! name"). The drive never learns these names.

use rusqlite::OptionalExtension as _;

use crate::{
    base::RootKey,
    error::{Error, from_sqlite},
    ids::ItemId,
    store::Store,
};

/// The name a file has here in the place of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GivenName {
    /// The file.
    pub id: ItemId,
    /// What it is called here.
    pub here: String,
    /// The drive's name this was made from. When the drive has another one, `here` is worth nothing.
    pub there: String,
}

impl Store {
    /// The names given under `root`, by id.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn given_names(&self, root: RootKey) -> Result<Vec<GivenName>, Error> {
        let read = || -> rusqlite::Result<Vec<GivenName>> {
            self.conn
                .prepare_cached(
                    "SELECT item_id, here, there FROM given_name WHERE root_key = ?1 ORDER BY item_id",
                )?
                .query_map([root.0], |row| {
                    Ok(GivenName {
                        id: row.get(0)?,
                        here: row.get(1)?,
                        there: row.get(2)?,
                    })
                })?
                .collect()
        };
        read().map_err(|error| from_sqlite(&self.path, error))
    }

    /// What `id` is called here when the drive calls it `there`: the name it was given, or that one.
    ///
    /// # Errors
    ///
    /// [`Error::Unavailable`], [`Error::Corrupt`].
    pub fn name_here(&self, root: RootKey, id: &ItemId, there: &str) -> Result<String, Error> {
        let given: Option<String> = self
            .conn
            .prepare_cached(
                "SELECT here FROM given_name WHERE root_key = ?1 AND item_id = ?2 AND there = ?3",
            )
            .and_then(|mut statement| {
                let row = statement.query_row((root.0, id, there), |row| row.get(0));
                row.optional()
            })
            .map_err(|error| from_sqlite(&self.path, error))?;
        Ok(given.unwrap_or_else(|| there.to_owned()))
    }

    /// Writes down the names given under `root` in the place of all there were, before anything here gets one of them.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`]; then the old ones stay.
    pub fn set_given_names(&mut self, root: RootKey, names: &[GivenName]) -> Result<(), Error> {
        self.with_root(root, |transaction, path| {
            let fail = |error| from_sqlite(path, error);
            transaction
                .execute("DELETE FROM given_name WHERE root_key = ?1", [root.0])
                .map_err(fail)?;
            for name in names {
                transaction
                    .prepare_cached(
                        "INSERT INTO given_name (root_key, item_id, here, there) VALUES (?1, ?2, ?3, ?4)",
                    )
                    .and_then(|mut line| line.execute((root.0, &name.id, &name.here, &name.there)))
                    .map_err(fail)?;
            }
            Ok(())
        })
    }

    /// Writes down the name of one file given under `root`, in the place of the one it had.
    ///
    /// # Errors
    ///
    /// [`Error::UnknownRoot`], [`Error::Unavailable`], [`Error::Corrupt`]; then the old one stays.
    pub fn set_given_name(&mut self, root: RootKey, name: &GivenName) -> Result<(), Error> {
        self.with_root(root, |transaction, path| {
            transaction
                .prepare_cached(
                    "INSERT INTO given_name (root_key, item_id, here, there) VALUES (?1, ?2, ?3, ?4)
                       ON CONFLICT (root_key, item_id) DO UPDATE SET here = excluded.here, there = excluded.there",
                )
                .and_then(|mut line| line.execute((root.0, &name.id, &name.here, &name.there)))
                .map_err(|error| from_sqlite(path, error))?;
            Ok(())
        })
    }
}
