-- TOTP and the step-up step are deferred (docs/implementation-tasks.md M5, decision 19).
--
-- operator.totp_secret becomes nullable. SQLite cannot drop NOT NULL in place, so the
-- table is rebuilt. Nothing references `operator` (no foreign key, trigger or view),
-- so the rebuild is safe. An existing secret is copied as it is, so TOTP can return
-- without asking the operator to enrol again; new accounts get NULL.
CREATE TABLE operator_new (
    id            INTEGER PRIMARY KEY,
    username      TEXT NOT NULL UNIQUE CHECK (length(trim(username)) > 0),
    password_hash TEXT NOT NULL,
    totp_secret   BLOB
) STRICT;

INSERT INTO operator_new (id, username, password_hash, totp_secret)
SELECT id, username, password_hash, totp_secret FROM operator;

DROP TABLE operator;
ALTER TABLE operator_new RENAME TO operator;

-- The last accepted TOTP time step lived here; nothing reads it any more.
DELETE FROM settings WHERE key = 'last_totp_step';
