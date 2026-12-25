SET LOCAL lock_timeout = '1s';
-- The saved config file with its secrets redacted. NULL for a version saved
-- before this column existed, or by an older binary during a rolling update.
ALTER TABLE config_history_v1 ADD COLUMN config JSONB;
