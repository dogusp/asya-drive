-- Names here for files whose name another item of their folder has too (ARCHITECTURE §6): Google Drive's folders can
-- hold several of one name, a folder here only one. `here` is what such a file is called on this computer, `there` the
-- drive's name it was made from: once the drive has another one, this is worth nothing. No foreign key to the base: a
-- file has its name before it comes.
CREATE TABLE given_name (
    root_key INTEGER NOT NULL REFERENCES sync_root (root_key) ON DELETE CASCADE,
    item_id TEXT NOT NULL COLLATE NOCASE,
    here TEXT NOT NULL CHECK (length(here) > 0),
    there TEXT NOT NULL CHECK (length(there) > 0),
    PRIMARY KEY (root_key, item_id),
    CHECK (here <> there),
    CHECK (octet_length(item_id) BETWEEN 1 AND 512 AND length(item_id) = octet_length(item_id)
           AND item_id NOT GLOB '*[^!-~]*')
) STRICT, WITHOUT ROWID;
