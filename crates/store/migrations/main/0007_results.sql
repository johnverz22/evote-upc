-- M7 results (docs/implementation-tasks.md M7, decisions 11, 15 and 18).
--
-- Signed evidence packages, write-once tallies and approvals, and write-once
-- key settings. Nothing here holds a voter or a per-ballot choice.

-- One signed evidence package per session, created with the tally.
CREATE TABLE evidence_packages (
    position_session_id INTEGER PRIMARY KEY REFERENCES position_sessions (id),
    package             BLOB NOT NULL
) STRICT;

CREATE TRIGGER evidence_packages_no_update BEFORE UPDATE ON evidence_packages
BEGIN
    SELECT RAISE(ABORT, 'evidence packages are write-once');
END;

CREATE TRIGGER evidence_packages_no_delete BEFORE DELETE ON evidence_packages
BEGIN
    SELECT RAISE(ABORT, 'evidence packages are write-once');
END;

-- A tally is written once. Only publication may change it, once: it sets
-- published_at and publish_reason together while both are still empty.
ALTER TABLE tallies ADD COLUMN publish_reason TEXT;

CREATE TRIGGER tallies_write_once BEFORE UPDATE ON tallies
WHEN NEW.position_session_id IS NOT OLD.position_session_id
    OR NEW.counts IS NOT OLD.counts
    OR NEW.invalid_count IS NOT OLD.invalid_count
    OR NEW.merkle_root IS NOT OLD.merkle_root
    OR NEW.signature IS NOT OLD.signature
    OR OLD.published_at IS NOT NULL
    OR OLD.publish_reason IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'tallies are write-once');
END;

CREATE TRIGGER tallies_no_delete BEFORE DELETE ON tallies
BEGIN
    SELECT RAISE(ABORT, 'tallies are write-once');
END;

-- The signed top-3 approval and tie decisions are written complete, once.
CREATE TRIGGER approvals_no_update BEFORE UPDATE ON approvals
BEGIN
    SELECT RAISE(ABORT, 'approvals are write-once');
END;

CREATE TRIGGER approvals_no_delete BEFORE DELETE ON approvals
BEGIN
    SELECT RAISE(ABORT, 'approvals are write-once');
END;

-- The imported signing public key and the backup recipient never change once
-- set: signatures and backups made under one must stay checkable.
CREATE TRIGGER settings_keys_no_update BEFORE UPDATE ON settings
WHEN OLD.key LIKE 'signing_public_key_%' OR OLD.key LIKE 'backup_recipient_%'
BEGIN
    SELECT RAISE(ABORT, 'imported keys are write-once');
END;

CREATE TRIGGER settings_keys_no_delete BEFORE DELETE ON settings
WHEN OLD.key LIKE 'signing_public_key_%' OR OLD.key LIKE 'backup_recipient_%'
BEGIN
    SELECT RAISE(ABORT, 'imported keys are write-once');
END;
