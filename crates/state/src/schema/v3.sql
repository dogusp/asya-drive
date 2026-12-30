-- What a cycle asks on a drive whose trash takes along what is in a folder (ARCHITECTURE §6).

-- Every file that Asya Drive ever put into the provider's trash is remembered too. With the kind in it
-- the index finds the folders without reading those, however many there are.
DROP INDEX remote_item_own_trash;
CREATE INDEX remote_item_own_trash ON remote_item (drive_key, own_trash, kind, item_id)
    WHERE own_trash IS NOT NULL;

-- What Asya Drive began to delete, and which is still in the base.
CREATE INDEX base_item_removing ON base_item (root_key, removing, item_id)
    WHERE removing IS NOT NULL;
