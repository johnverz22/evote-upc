-- M5 sessions (docs/implementation-tasks.md M5, decision 17).

ALTER TABLE position_sessions ADD COLUMN suspended_at TEXT;

-- The recorded winner. M5 writes it for unopposed positions; M7.4 reuses it.
ALTER TABLE positions ADD COLUMN elected_nominee_id INTEGER REFERENCES nominees (id);
ALTER TABLE positions ADD COLUMN elected_reason TEXT;

INSERT INTO settings (key, value) VALUES ('ballot_delay_max_seconds', '20');

CREATE TRIGGER positions_state_valid_insert BEFORE INSERT ON positions
WHEN NEW.state NOT IN ('draft', 'ready', 's1_open', 's1_closed', 'top3_review',
                       's2_ready', 's2_open', 's2_closed', 'elected', 'vacated')
BEGIN
    SELECT RAISE(ABORT, 'unknown position state');
END;

CREATE TRIGGER positions_state_valid_update BEFORE UPDATE OF state ON positions
WHEN NEW.state NOT IN ('draft', 'ready', 's1_open', 's1_closed', 'top3_review',
                       's2_ready', 's2_open', 's2_closed', 'elected', 'vacated')
BEGIN
    SELECT RAISE(ABORT, 'unknown position state');
END;

CREATE TRIGGER positions_winner_write_once BEFORE UPDATE ON positions
WHEN (OLD.elected_nominee_id IS NOT NULL AND NEW.elected_nominee_id IS NOT OLD.elected_nominee_id)
    OR (OLD.elected_reason IS NOT NULL AND NEW.elected_reason IS NOT OLD.elected_reason)
BEGIN
    SELECT RAISE(ABORT, 'the recorded winner is write-once');
END;

-- A closed or voided session is final, with one exception: a closed session may be
-- flagged as voided, once, when the operator voids the round (decision 7). Nothing
-- else about it may change.
CREATE TRIGGER position_sessions_final BEFORE UPDATE ON position_sessions
WHEN NEW.id IS NOT OLD.id
    OR NEW.position_id IS NOT OLD.position_id
    OR NEW.stage IS NOT OLD.stage
    OR NEW.opened_at IS NOT OLD.opened_at
    OR NEW.duration_seconds IS NOT OLD.duration_seconds
    OR OLD.voided_at IS NOT NULL
    OR (OLD.closed_at IS NOT NULL
        AND (NEW.voided_at IS NULL
            OR NEW.closed_at IS NOT OLD.closed_at
            OR NEW.suspended_at IS NOT OLD.suspended_at
            OR NEW.deadline IS NOT OLD.deadline
            OR NEW.extended_seconds IS NOT OLD.extended_seconds))
BEGIN
    SELECT RAISE(ABORT, 'position session is final or the field is immutable');
END;

CREATE TRIGGER position_sessions_no_close_while_suspended BEFORE UPDATE ON position_sessions
WHEN NEW.closed_at IS NOT NULL AND NEW.suspended_at IS NOT NULL
BEGIN
    SELECT RAISE(ABORT, 'a suspended session cannot be closed');
END;
