-- React migration tasks T1.1 and T1.2: the participation stamp and backups are
-- removed. Participation keeps (voter_id, position_session_id) only and stays
-- append-only; its triggers are unaffected.

ALTER TABLE participation DROP COLUMN receipt_stamp;

-- The write-once triggers from 0007 cover backup recipients too. Drop them,
-- clear the settings that nothing reads any more, then keep the signing key
-- write-once.
DROP TRIGGER settings_keys_no_update;
DROP TRIGGER settings_keys_no_delete;

DELETE FROM settings WHERE key LIKE 'stamp_key_%' OR key LIKE 'backup_recipient_%';

CREATE TRIGGER settings_keys_no_update BEFORE UPDATE ON settings
WHEN OLD.key LIKE 'signing_public_key_%'
BEGIN
    SELECT RAISE(ABORT, 'imported keys are write-once');
END;

CREATE TRIGGER settings_keys_no_delete BEFORE DELETE ON settings
WHEN OLD.key LIKE 'signing_public_key_%'
BEGIN
    SELECT RAISE(ABORT, 'imported keys are write-once');
END;
