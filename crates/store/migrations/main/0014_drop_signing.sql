-- React migration task T1.4: nothing is signed any more and no operator key is
-- imported. Tallies, approvals and tie decisions stay write-once.

-- This trigger names `signature`, so it goes before the column does.
DROP TRIGGER tallies_write_once;

ALTER TABLE tallies DROP COLUMN signature;
ALTER TABLE approvals DROP COLUMN signature;

CREATE TRIGGER tallies_write_once BEFORE UPDATE ON tallies
WHEN NEW.position_session_id IS NOT OLD.position_session_id
    OR NEW.counts IS NOT OLD.counts
    OR NEW.invalid_count IS NOT OLD.invalid_count
    OR NEW.merkle_root IS NOT OLD.merkle_root
    OR OLD.published_at IS NOT NULL
    OR OLD.publish_reason IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'tallies are write-once');
END;

-- The signing public key was the last write-once setting.
DROP TRIGGER settings_keys_no_update;
DROP TRIGGER settings_keys_no_delete;

DELETE FROM settings WHERE key LIKE 'signing_public_key_%';
