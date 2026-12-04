-- Sealed ballots (docs/software-plan.md sections 8 and 9).
--
-- Secrecy rules: no voter reference, no timestamp, no sequence. The random id is
-- the primary key and the table is WITHOUT ROWID so that no hidden insertion
-- order exists. This file never references main.db.
CREATE TABLE ballots (
    id                  BLOB NOT NULL PRIMARY KEY CHECK (length(id) = 16),
    position_session_id INTEGER NOT NULL,
    sealed_payload      BLOB NOT NULL,
    inclusion_hash      BLOB NOT NULL UNIQUE
) STRICT, WITHOUT ROWID;

CREATE TRIGGER ballots_no_update BEFORE UPDATE ON ballots
BEGIN
    SELECT RAISE(ABORT, 'ballots is append-only');
END;

CREATE TRIGGER ballots_no_delete BEFORE DELETE ON ballots
BEGIN
    SELECT RAISE(ABORT, 'ballots is append-only');
END;
