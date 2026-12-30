-- Files on demand (ARCHITECTURE §7).

-- 1 when new files under this root are only shown here, and their content comes when it is needed.
ALTER TABLE sync_root ADD COLUMN on_demand INTEGER NOT NULL DEFAULT 0 CHECK (on_demand IN (0, 1));

-- The version of the drive's file that an online-only file here stands for; NULL when its content is
-- here. There is nothing here to have a hash then: local_* say who the file is that stands for it.
ALTER TABLE base_item ADD COLUMN online_version TEXT
    CHECK (online_version IS NULL
           OR (length(online_version) > 0 AND kind = 'file' AND local_hash IS NULL));

-- What the user wants of the content of a file, or of everything in a folder: 'keep' it always on this
-- device, which stands until they say otherwise, or once 'fetch' it or 'free' its space, until that is
-- done. By item id, so a rename or a move keeps it. No foreign key to the base: it is emptied when the
-- root is bound again, and a file may be kept before it was ever synced.
CREATE TABLE content_wish (
    root_key INTEGER NOT NULL REFERENCES sync_root (root_key) ON DELETE CASCADE,
    item_id TEXT NOT NULL COLLATE NOCASE,
    wish TEXT NOT NULL CHECK (wish IN ('keep', 'fetch', 'free')),
    PRIMARY KEY (root_key, item_id),
    CHECK (octet_length(item_id) BETWEEN 1 AND 512 AND length(item_id) = octet_length(item_id)
           AND item_id NOT GLOB '*[^!-~]*')
) STRICT, WITHOUT ROWID;

-- What the system's own file manager shows, or lets the user say, of the wishes above, where it can (Windows'
-- "Always keep on this device" and "Free up space"). `pin` is what an item had when it was last looked at or
-- written, `next` what is being written: anything else found there is a word of the user's. `inode` says of
-- which file or folder that is; of another one in its place nothing is known. No row: nothing was there.
CREATE TABLE shown_pin (
    root_key INTEGER NOT NULL REFERENCES sync_root (root_key) ON DELETE CASCADE,
    item_id TEXT NOT NULL COLLATE NOCASE,
    inode INTEGER NOT NULL,
    pin TEXT NOT NULL CHECK (pin IN ('none', 'keep', 'free')),
    next TEXT CHECK (next IS NULL OR next IN ('none', 'keep')),
    PRIMARY KEY (root_key, item_id),
    CHECK (pin <> 'none' OR next IS NOT NULL),
    CHECK (octet_length(item_id) BETWEEN 1 AND 512 AND length(item_id) = octet_length(item_id)
           AND item_id NOT GLOB '*[^!-~]*')
) STRICT, WITHOUT ROWID;
