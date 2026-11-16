BEGIN IMMEDIATE;
-- Only catalogue text is indexed, never state/auth payloads or raw metadata.
CREATE VIRTUAL TABLE IF NOT EXISTS app_backup_search USING fts5(
    app_id UNINDEXED, title, note, tokenize='trigram'
);
CREATE TRIGGER IF NOT EXISTS app_backup_search_insert AFTER INSERT ON app_backups BEGIN
    INSERT INTO app_backup_search(rowid,app_id,title,note) VALUES(new.rowid,new.app_id,new.title,
        CASE WHEN json_valid(new.metadata) THEN
            COALESCE(CASE WHEN json_type(new.metadata,'$.note')='text' THEN json_extract(new.metadata,'$.note') END,'') || char(10) ||
            COALESCE(CASE WHEN json_type(new.metadata,'$.content')='text' THEN json_extract(new.metadata,'$.content') END,'')
        ELSE '' END);
END;
CREATE TRIGGER IF NOT EXISTS app_backup_search_update AFTER UPDATE ON app_backups BEGIN
    DELETE FROM app_backup_search WHERE rowid=old.rowid;
    INSERT INTO app_backup_search(rowid,app_id,title,note) VALUES(new.rowid,new.app_id,new.title,
        CASE WHEN json_valid(new.metadata) THEN
            COALESCE(CASE WHEN json_type(new.metadata,'$.note')='text' THEN json_extract(new.metadata,'$.note') END,'') || char(10) ||
            COALESCE(CASE WHEN json_type(new.metadata,'$.content')='text' THEN json_extract(new.metadata,'$.content') END,'')
        ELSE '' END);
END;
CREATE TRIGGER IF NOT EXISTS app_backup_search_delete AFTER DELETE ON app_backups BEGIN
    DELETE FROM app_backup_search WHERE rowid=old.rowid;
END;
-- Backfill existing catalogue records once during the version upgrade.
INSERT OR REPLACE INTO app_backup_search(rowid,app_id,title,note)
SELECT rowid,app_id,title,CASE WHEN json_valid(metadata) THEN
    COALESCE(CASE WHEN json_type(metadata,'$.note')='text' THEN json_extract(metadata,'$.note') END,'') || char(10) ||
    COALESCE(CASE WHEN json_type(metadata,'$.content')='text' THEN json_extract(metadata,'$.content') END,'')
    ELSE '' END
FROM app_backups;
PRAGMA user_version=16;
COMMIT;
