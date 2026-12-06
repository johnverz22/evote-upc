-- M4 enrollment foundations: device label, one-live-device index, immutability
-- and same-election triggers on devices, and one-pending-correction index.

ALTER TABLE devices ADD COLUMN label TEXT NOT NULL DEFAULT '';

DROP INDEX devices_one_active;
CREATE UNIQUE INDEX devices_one_live
    ON devices (voter_id)
    WHERE status IN ('active', 'pending_approval');

CREATE TRIGGER devices_voter_same_election BEFORE INSERT ON devices
WHEN NOT EXISTS (
    SELECT 1 FROM voters WHERE id = NEW.voter_id AND election_id = NEW.election_id
)
BEGIN
    SELECT RAISE(ABORT, 'device voter must belong to the same election');
END;

CREATE TRIGGER devices_immutable_and_revoked_final BEFORE UPDATE ON devices
WHEN NEW.id IS NOT OLD.id
    OR NEW.election_id IS NOT OLD.election_id
    OR NEW.voter_id IS NOT OLD.voter_id
    OR NEW.token_hash IS NOT OLD.token_hash
    OR NEW.pin_hash IS NOT OLD.pin_hash
    OR OLD.status = 'revoked'
BEGIN
    SELECT RAISE(ABORT, 'device identity fields are immutable and revoked is final');
END;

CREATE UNIQUE INDEX voter_corrections_one_pending
    ON voter_corrections (voter_id, field)
    WHERE status = 'pending';
