-- React migration task T1.3: the server makes one ballot key per position
-- session. There is no election-wide key to import any more.

ALTER TABLE elections DROP COLUMN public_key;

-- The public half. The ballot page publishes it, and it outlives the count.
CREATE TABLE session_ballot_keys (
    position_session_id INTEGER PRIMARY KEY REFERENCES position_sessions (id),
    public_key          BLOB NOT NULL CHECK (length(public_key) = 32)
) STRICT;

-- The private half, kept apart so that it can be deleted. The row is removed in
-- the transaction that saves the session's tally; `secure_delete` zeroes it.
CREATE TABLE session_private_keys (
    position_session_id INTEGER PRIMARY KEY
                        REFERENCES session_ballot_keys (position_session_id),
    private_key         BLOB NOT NULL CHECK (length(private_key) = 32)
) STRICT;

CREATE TRIGGER session_ballot_keys_no_update BEFORE UPDATE ON session_ballot_keys
BEGIN
    SELECT RAISE(ABORT, 'ballot keys are write-once');
END;

CREATE TRIGGER session_ballot_keys_no_delete BEFORE DELETE ON session_ballot_keys
BEGIN
    SELECT RAISE(ABORT, 'ballot keys are write-once');
END;

CREATE TRIGGER session_private_keys_no_update BEFORE UPDATE ON session_private_keys
BEGIN
    SELECT RAISE(ABORT, 'ballot keys are write-once');
END;
