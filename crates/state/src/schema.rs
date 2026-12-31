//! The schema and its versioned migrations.
//!
//! `PRAGMA user_version` is the schema version; `PRAGMA application_id` marks the file as
//! Asya Drive's. Each migration runs in one `IMMEDIATE` transaction with the version bump, so a
//! crash leaves the database at the version before or after it, never in between (SQLite's
//! DDL is transactional). Migrations are never edited once released: a change is a new one.

use rusqlite::{Connection, TransactionBehavior};

/// `PRAGMA application_id` of an Asya Drive state database: `AsDr` in ASCII.
pub(crate) const APPLICATION_ID: i32 = 0x4173_4472;

/// One step of the schema.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Migration {
    /// The version this step brings the database to.
    pub(crate) version: i64,
    /// The statements.
    pub(crate) sql: &'static str,
}

/// Every migration, in order, from version 1.
pub(crate) const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        sql: include_str!("schema/v1.sql"),
    },
    Migration {
        version: 2,
        sql: include_str!("schema/v2.sql"),
    },
    Migration {
        version: 3,
        sql: include_str!("schema/v3.sql"),
    },
    Migration {
        version: 4,
        sql: include_str!("schema/v4.sql"),
    },
];

/// The version this build creates and the newest it reads.
pub(crate) const LATEST: i64 = 4;

/// The schema version of `conn`'s database.
pub(crate) fn version(conn: &Connection) -> rusqlite::Result<i64> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
}

/// The application id of `conn`'s database.
pub(crate) fn application_id(conn: &Connection) -> rusqlite::Result<i32> {
    conn.pragma_query_value(None, "application_id", |row| row.get(0))
}

/// Brings `conn`'s database to [`LATEST`]. The caller has checked that it is not newer.
pub(crate) fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    migrate_with(conn, MIGRATIONS)
}

/// Runs every migration of `migrations` above the database's version, each in its own
/// transaction with its version bump.
pub(crate) fn migrate_with(
    conn: &mut Connection,
    migrations: &[Migration],
) -> rusqlite::Result<()> {
    for migration in migrations {
        let transaction = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Read inside the transaction: another connection may have migrated meanwhile.
        if version(&transaction)? >= migration.version {
            continue;
        }
        transaction.execute_batch(migration.sql)?;
        if migration.version == 1 {
            transaction.pragma_update(None, "application_id", APPLICATION_ID)?;
        }
        transaction.pragma_update(None, "user_version", migration.version)?;
        transaction.commit()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// FNV-1a, 64 bits: enough to notice an edited migration.
    fn fingerprint(text: &str) -> u64 {
        text.bytes().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        })
    }

    fn tables(conn: &Connection) -> Vec<String> {
        let mut statement = conn
            .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
            .unwrap();
        statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn migrations_are_numbered_from_one_without_gaps() {
        for (index, migration) in MIGRATIONS.iter().enumerate() {
            assert_eq!(migration.version, i64::try_from(index).unwrap() + 1);
        }
        assert_eq!(MIGRATIONS.last().unwrap().version, LATEST);
    }

    /// A released migration is never edited (a database that ran it would differ from one that
    /// runs the edited one). When this fails, undo the edit and add a migration instead; only
    /// before the first release may the fingerprint be updated with the migration.
    #[test]
    fn released_migrations_are_not_edited() {
        let pinned: &[(i64, u64)] = &[
            (1, 0xace1_9ee9_21f6_0265),
            (2, 0x063d_b0aa_1687_8d99),
            (3, 0xa109_bbf6_b298_6977),
            (4, 0x1a08_7642_ec5a_7b3f),
        ];
        assert_eq!(pinned.len(), MIGRATIONS.len());
        for (version, expected) in pinned {
            let migration = MIGRATIONS
                .iter()
                .find(|migration| migration.version == *version)
                .unwrap();
            assert_eq!(
                fingerprint(migration.sql),
                *expected,
                "migration {version} was edited: {:#x}",
                fingerprint(migration.sql)
            );
        }
    }

    #[test]
    fn a_new_database_is_brought_to_the_latest_version_once() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn).unwrap(), LATEST);
        assert_eq!(application_id(&conn).unwrap(), APPLICATION_ID);
        let before = tables(&conn);
        assert_eq!(
            before,
            [
                "base_item",
                "conflict_pair",
                "content_wish",
                "drive",
                "excluded_folder",
                "given_name",
                "recent_deletion",
                "remote_item",
                "returned_folder",
                "shown_pin",
                // SQLite's own, for the drive keys that are never given twice.
                "sqlite_sequence",
                "store",
                "sync_root",
                "upload_session"
            ]
        );
        // Running again changes nothing (the version says it is done).
        migrate(&mut conn).unwrap();
        assert_eq!(tables(&conn), before);
    }

    #[test]
    fn every_table_is_strict() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        let mut statement = conn
            .prepare("SELECT name, strict FROM pragma_table_list WHERE schema = 'main' AND name NOT LIKE 'sqlite_%'")
            .unwrap();
        let rows: Vec<(String, i64)> = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(rows.len(), 13);
        for (name, strict) in rows {
            assert_eq!(strict, 1, "{name} is not STRICT");
        }
    }

    /// A database from before files on demand keeps all it had: every file's content is here, and no root
    /// has them.
    #[test]
    fn a_database_of_version_1_goes_on() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_with(&mut conn, &MIGRATIONS[..1]).unwrap();
        assert_eq!(version(&conn).unwrap(), 1);
        conn.execute_batch(
            "INSERT INTO drive (drive_key, drive_id, hash_kind) VALUES (1, 'd', 'quick_xor');
             INSERT INTO sync_root (root_key, drive_key, remote_folder_id, local_path, fs_id, inode,
                   marker_id, round, created_at, two_way)
               VALUES (1, 1, 'root', x'2f61', x'0000000000000001', 2, zeroblob(16), 3, 4, 1);
             INSERT INTO base_item (root_key, item_id, parent_id, name, kind, local_fs_id, local_inode,
                   local_size, local_mtime_sec, local_mtime_nsec, local_hash)
               VALUES (1, 'f', 'root', 'f', 'folder', x'0000000000000001', 5, 0, 6, 7, NULL),
                      (1, 'a', 'f', 'a', 'file', x'0000000000000001', 8, 9, 6, 7, 'h');",
        )
        .unwrap();
        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn).unwrap(), LATEST);
        let root: (i64, bool, bool) = conn
            .query_row(
                "SELECT round, two_way, on_demand FROM sync_root",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(root, (3, true, false));
        let items: Vec<(String, Option<String>, Option<String>)> = conn
            .prepare("SELECT item_id, local_hash, online_version FROM base_item ORDER BY item_id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(
            items,
            [
                ("a".to_owned(), Some("h".to_owned()), None),
                ("f".to_owned(), None, None)
            ]
        );
        // The rules hold for what was there before, too.
        for wrong in [
            "UPDATE base_item SET online_version = 'v'",
            "UPDATE sync_root SET on_demand = 2",
        ] {
            assert!(conn.execute(wrong, []).is_err(), "{wrong}");
        }
    }

    /// Whoever comes from 1.0.0 has one of these: nothing in it changes, and names can be given in it.
    #[test]
    fn a_database_of_version_3_goes_on() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_with(&mut conn, &MIGRATIONS[..3]).unwrap();
        assert_eq!(version(&conn).unwrap(), 3);
        conn.execute_batch(
            "INSERT INTO drive (drive_key, drive_id, hash_kind) VALUES (1, 'd', 'md5');
             INSERT INTO sync_root (root_key, drive_key, remote_folder_id, local_path, fs_id, inode,
                   marker_id, round, created_at, two_way, on_demand)
               VALUES (1, 1, 'root', x'2f61', x'0000000000000001', 2, zeroblob(16), 3, 4, 1, 1);
             INSERT INTO base_item (root_key, item_id, parent_id, name, kind, local_fs_id, local_inode,
                   local_size, local_mtime_sec, local_mtime_nsec, online_version, removing)
               VALUES (1, 'a', 'root', 'a.txt', 'file', x'0000000000000001', 5, 0, 6, 7, 'v', 'remote'),
                      (1, 'b', 'root', 'a (2).txt', 'file', x'0000000000000001', 8, 9, 6, 7, NULL, NULL);",
        )
        .unwrap();
        let all = |conn: &Connection| -> Vec<Vec<rusqlite::types::Value>> {
            let mut rows = Vec::new();
            for table in ["drive", "sync_root", "base_item"] {
                let mut statement = conn.prepare(&format!("SELECT * FROM {table}")).unwrap();
                let columns = statement.column_count();
                let read = statement
                    .query_map([], |row| (0..columns).map(|at| row.get(at)).collect())
                    .unwrap();
                rows.extend(read.map(Result::unwrap));
            }
            rows
        };
        let before = all(&conn);
        assert_eq!(before.len(), 4);
        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn).unwrap(), LATEST);
        assert_eq!(all(&conn), before);
        let names = |conn: &Connection| -> i64 {
            conn.query_row("SELECT count(*) FROM given_name", [], |row| row.get(0))
                .unwrap()
        };
        assert_eq!(names(&conn), 0);
        let give =
            "INSERT INTO given_name (root_key, item_id, here, there) VALUES (1, 'b', ?1, 'a.txt')";
        assert!(conn.execute(give, ["a.txt"]).is_err());
        conn.execute(give, ["a (2).txt"]).unwrap();
        assert_eq!(names(&conn), 1);
        // They go with their folder.
        conn.pragma_update(None, "foreign_keys", true).unwrap();
        conn.execute("DELETE FROM sync_root", []).unwrap();
        assert_eq!(names(&conn), 0);
        let damage: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(damage, "ok");
    }

    /// What was put into the provider's trash, and what is about to be deleted, is known as before.
    #[test]
    fn a_database_of_version_2_goes_on() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate_with(&mut conn, &MIGRATIONS[..2]).unwrap();
        assert_eq!(version(&conn).unwrap(), 2);
        conn.execute_batch(
            "INSERT INTO drive (drive_key, drive_id, hash_kind) VALUES (1, 'd', 'quick_xor');
             INSERT INTO sync_root (root_key, drive_key, remote_folder_id, local_path, fs_id, inode,
                   marker_id, round, created_at, two_way, on_demand)
               VALUES (1, 1, 'root', x'2f61', x'0000000000000001', 2, zeroblob(16), 3, 4, 1, 1);
             INSERT INTO base_item (root_key, item_id, parent_id, name, kind, local_fs_id, local_inode,
                   local_size, local_mtime_sec, local_mtime_nsec, online_version, removing)
               VALUES (1, 'a', 'root', 'a', 'file', x'0000000000000001', 5, 0, 6, 7, 'v', 'remote'),
                      (1, 'b', 'root', 'b', 'file', x'0000000000000001', 8, 0, 6, 7, 'v', 'local'),
                      (1, 'c', 'root', 'c', 'file', x'0000000000000001', 9, 0, 6, 7, 'v', NULL);",
        )
        .unwrap();
        let all = |conn: &Connection| -> Vec<(String, Option<String>, Option<String>)> {
            conn.prepare("SELECT item_id, online_version, removing FROM base_item ORDER BY item_id")
                .unwrap()
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        let before = all(&conn);
        assert_eq!(before.len(), 3);
        migrate(&mut conn).unwrap();
        assert_eq!(version(&conn).unwrap(), LATEST);
        assert_eq!(all(&conn), before);
        let columns = |index: &str| -> Vec<String> {
            conn.prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")
                .unwrap()
                .query_map([index], |row| row.get(0))
                .unwrap()
                .map(Result::unwrap)
                .collect()
        };
        assert_eq!(
            columns("remote_item_own_trash"),
            ["drive_key", "own_trash", "kind", "item_id"]
        );
        assert_eq!(
            columns("base_item_removing"),
            ["root_key", "removing", "item_id"]
        );
        let going: String = conn
            .query_row(
                "SELECT item_id FROM base_item INDEXED BY base_item_removing \
                  WHERE root_key = 1 AND removing = 'remote'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(going, "a");
        let damage: String = conn
            .query_row("PRAGMA integrity_check", [], |row| row.get(0))
            .unwrap();
        assert_eq!(damage, "ok");
    }

    /// A later migration keeps what the earlier ones stored, and one that fails leaves the
    /// database exactly at the version before it.
    #[test]
    fn a_failing_migration_leaves_the_version_before_it() {
        let mut conn = Connection::open_in_memory().unwrap();
        migrate(&mut conn).unwrap();
        conn.execute(
            "INSERT INTO drive (drive_id, hash_kind) VALUES ('d', 'quick_xor')",
            [],
        )
        .unwrap();
        let mut later = MIGRATIONS.to_vec();
        later.extend([
            Migration {
                version: LATEST + 1,
                sql: "ALTER TABLE drive ADD COLUMN note TEXT NOT NULL DEFAULT 'kept';",
            },
            Migration {
                version: LATEST + 2,
                sql: "CREATE TABLE half (x INTEGER) STRICT; INSERT INTO nowhere VALUES (1);",
            },
        ]);
        assert!(migrate_with(&mut conn, &later).is_err());
        assert_eq!(version(&conn).unwrap(), LATEST + 1);
        assert!(!tables(&conn).contains(&"half".to_owned()));
        let (drive, note): (String, String) = conn
            .query_row("SELECT drive_id, note FROM drive", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!((drive.as_str(), note.as_str()), ("d", "kept"));
        // Fixed, it runs on from there.
        later.pop();
        later.push(Migration {
            version: LATEST + 2,
            sql: "CREATE TABLE half (x INTEGER) STRICT;",
        });
        migrate_with(&mut conn, &later).unwrap();
        assert_eq!(version(&conn).unwrap(), LATEST + 2);
        assert!(tables(&conn).contains(&"half".to_owned()));
    }
}
