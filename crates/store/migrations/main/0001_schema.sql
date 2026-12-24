-- Main schema (docs/software-plan.md section 9). Everything here lives in main.db
-- and never references ballots.db.
--
-- Dates and times are ISO 8601 TEXT in UTC. Enumerations are CHECK constraints or
-- triggers so the database rejects values the application should never write.

-- Audit log -----------------------------------------------------------------

-- Hash-chained and append-only. `at` is covered by the hash.

CREATE TABLE audit_log (
    id        INTEGER PRIMARY KEY AUTOINCREMENT,
    -- UTC time of the entry, ISO 8601 with milliseconds. Covered by the hash.
    at        TEXT NOT NULL CHECK (length(at) = 24),
    actor    TEXT NOT NULL,
    action    TEXT NOT NULL,
    detail    TEXT NOT NULL,
    prev_hash TEXT NOT NULL CHECK (length(prev_hash) = 64),
    hash      TEXT NOT NULL UNIQUE CHECK (length(hash) = 64)
) STRICT;

CREATE TRIGGER audit_log_no_update BEFORE UPDATE ON audit_log
BEGIN
    SELECT RAISE(ABORT, 'audit_log is append-only');
END;

CREATE TRIGGER audit_log_no_delete BEFORE DELETE ON audit_log
BEGIN
    SELECT RAISE(ABORT, 'audit_log is append-only');
END;

-- Reference data ------------------------------------------------------------

CREATE TABLE districts (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE CHECK (length(trim(name)) > 0)
) STRICT;

CREATE TABLE sections (
    id          INTEGER PRIMARY KEY,
    district_id INTEGER NOT NULL REFERENCES districts (id),
    name        TEXT NOT NULL CHECK (length(trim(name)) > 0),
    UNIQUE (district_id, name),
    -- Lets other tables reference (district_id, id) to prove a section sits in its district.
    UNIQUE (district_id, id)
) STRICT;

CREATE TABLE license_levels (
    id   INTEGER PRIMARY KEY,
    name TEXT NOT NULL UNIQUE CHECK (length(trim(name)) > 0),
    rank INTEGER NOT NULL UNIQUE
) STRICT;

-- Election ------------------------------------------------------------------

CREATE TABLE elections (
    id                INTEGER PRIMARY KEY,
    name              TEXT NOT NULL CHECK (length(trim(name)) > 0),
    date              TEXT NOT NULL,
    status            TEXT NOT NULL DEFAULT 'draft'
                      CHECK (status IN ('draft', 'registration', 'open', 'closed', 'archived')),
    scope_kind        TEXT NOT NULL CHECK (scope_kind IN ('national', 'district', 'section')),
    scope_district_id INTEGER REFERENCES districts (id),
    scope_section_id  INTEGER REFERENCES sections (id),
    roll_hash         TEXT CHECK (roll_hash IS NULL OR length(roll_hash) = 64),
    stage1_name       TEXT NOT NULL DEFAULT 'Nomination'
                      CHECK (length(trim(stage1_name)) BETWEEN 1 AND 40),
    stage2_name       TEXT NOT NULL DEFAULT 'Election'
                      CHECK (length(trim(stage2_name)) BETWEEN 1 AND 40),
    CHECK (
        (scope_kind = 'national' AND scope_district_id IS NULL AND scope_section_id IS NULL)
        OR (scope_kind = 'district' AND scope_district_id IS NOT NULL AND scope_section_id IS NULL)
        OR (scope_kind = 'section' AND scope_section_id IS NOT NULL)
    )
) STRICT;

CREATE TABLE voters (
    id               INTEGER PRIMARY KEY,
    election_id      INTEGER NOT NULL REFERENCES elections (id),
    first_name       TEXT NOT NULL CHECK (length(trim(first_name)) > 0),
    middle_name      TEXT,
    last_name        TEXT NOT NULL CHECK (length(trim(last_name)) > 0),
    license_number   TEXT NOT NULL CHECK (length(trim(license_number)) > 0),
    birth_date       TEXT NOT NULL,
    sex              TEXT NOT NULL CHECK (sex IN ('M', 'F')),
    district_id      INTEGER NOT NULL REFERENCES districts (id),
    section_id       INTEGER NOT NULL,
    license_level_id INTEGER REFERENCES license_levels (id),
    UNIQUE (election_id, license_number),
    FOREIGN KEY (district_id, section_id) REFERENCES sections (district_id, id)
) STRICT;

CREATE INDEX voters_section ON voters (election_id, district_id, section_id);

-- Voter-reported corrections. Rows are never deleted, and a row may change only
-- once: from 'pending' to a decision.

CREATE TABLE voter_corrections (
    id         INTEGER PRIMARY KEY,
    voter_id   INTEGER NOT NULL REFERENCES voters (id),
    field      TEXT NOT NULL,
    old_value  TEXT,
    new_value  TEXT,
    status     TEXT NOT NULL DEFAULT 'pending'
               CHECK (status IN ('pending', 'approved', 'rejected')),
    decided_at TEXT,
    CHECK ((status = 'pending') = (decided_at IS NULL))
) STRICT;

CREATE UNIQUE INDEX voter_corrections_one_pending
    ON voter_corrections (voter_id, field)
    WHERE status = 'pending';

CREATE TRIGGER voter_corrections_no_delete BEFORE DELETE ON voter_corrections
BEGIN
    SELECT RAISE(ABORT, 'voter_corrections is append-only');
END;

CREATE TRIGGER voter_corrections_decide_once BEFORE UPDATE ON voter_corrections
WHEN OLD.status <> 'pending'
    OR NEW.id IS NOT OLD.id
    OR NEW.voter_id IS NOT OLD.voter_id
    OR NEW.field IS NOT OLD.field
    OR NEW.old_value IS NOT OLD.old_value
    OR NEW.new_value IS NOT OLD.new_value
BEGIN
    SELECT RAISE(ABORT, 'voter_corrections is append-only');
END;

-- Positions and nominees ----------------------------------------------------

CREATE TABLE positions (
    id                INTEGER PRIMARY KEY,
    election_id       INTEGER NOT NULL REFERENCES elections (id),
    title             TEXT NOT NULL CHECK (length(trim(title)) > 0),
    sort_order        INTEGER NOT NULL,
    scope_kind        TEXT NOT NULL CHECK (scope_kind IN ('national', 'district', 'section')),
    scope_district_id INTEGER REFERENCES districts (id),
    scope_section_id  INTEGER REFERENCES sections (id),
    min_license_rank  INTEGER,
    min_age           INTEGER CHECK (min_age IS NULL OR min_age >= 0),
    max_age           INTEGER CHECK (max_age IS NULL OR max_age >= 0),
    sex_rule          TEXT NOT NULL DEFAULT 'any' CHECK (sex_rule IN ('any', 'M', 'F')),
    s1_seconds        INTEGER NOT NULL CHECK (s1_seconds > 0),
    s2_seconds        INTEGER NOT NULL CHECK (s2_seconds > 0),
    state             TEXT NOT NULL DEFAULT 'draft',
    registered_count  INTEGER CHECK (registered_count IS NULL OR registered_count >= 0),
    vacated_from_id   INTEGER REFERENCES positions (id),
    round             INTEGER NOT NULL DEFAULT 1 CHECK (round >= 1),
    elected_nominee_id INTEGER REFERENCES nominees (id),
    elected_reason    TEXT,
    CHECK (min_age IS NULL OR max_age IS NULL OR min_age <= max_age),
    CHECK (
        (scope_kind = 'national' AND scope_district_id IS NULL AND scope_section_id IS NULL)
        OR (scope_kind = 'district' AND scope_district_id IS NOT NULL AND scope_section_id IS NULL)
        OR (scope_kind = 'section' AND scope_section_id IS NOT NULL)
    )
) STRICT;

CREATE INDEX positions_election ON positions (election_id, sort_order);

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

CREATE TABLE nominees (
    id                   INTEGER PRIMARY KEY,
    position_id          INTEGER NOT NULL REFERENCES positions (id),
    voter_id             INTEGER REFERENCES voters (id),
    display_name         TEXT NOT NULL CHECK (length(trim(display_name)) > 0),
    outside_person       INTEGER NOT NULL DEFAULT 0 CHECK (outside_person IN (0, 1)),
    qualified            INTEGER NOT NULL DEFAULT 0 CHECK (qualified IN (0, 1)),
    qualification_reason TEXT,
    exception_reason     TEXT,
    auto                 INTEGER NOT NULL DEFAULT 0 CHECK (auto IN (0, 1)),
    -- An outside person has no roll record; everyone else must have one.
    CHECK ((outside_person = 1) = (voter_id IS NULL)),
    UNIQUE (position_id, voter_id)
) STRICT;

-- Voters removed from an automatically picked list stay removed.

CREATE TABLE auto_nominee_opt_outs (
    position_id INTEGER NOT NULL REFERENCES positions (id),
    voter_id     INTEGER NOT NULL REFERENCES voters (id),
    PRIMARY KEY (position_id, voter_id)
) STRICT;

CREATE TABLE vacancies (
    id                INTEGER PRIMARY KEY,
    position_id       INTEGER NOT NULL REFERENCES positions (id),
    holder_nominee_id INTEGER REFERENCES nominees (id),
    reason            TEXT NOT NULL CHECK (length(trim(reason)) > 0),
    created_at        TEXT NOT NULL
) STRICT;

-- Devices -------------------------------------------------------------------

-- One active or waiting device per voter.

CREATE TABLE devices (
    id              INTEGER PRIMARY KEY,
    election_id     INTEGER NOT NULL REFERENCES elections (id),
    voter_id        INTEGER NOT NULL REFERENCES voters (id),
    token_hash      TEXT NOT NULL UNIQUE,
    pin_hash        TEXT NOT NULL,
    failed_attempts INTEGER NOT NULL DEFAULT 0 CHECK (failed_attempts >= 0),
    locked_at       TEXT,
    enrolled_at     TEXT NOT NULL,
    status          TEXT NOT NULL CHECK (status IN ('active', 'pending_approval', 'revoked')),
    revoked_reason  TEXT,
    label           TEXT NOT NULL DEFAULT '',
    CHECK ((status = 'revoked') = (revoked_reason IS NOT NULL))
) STRICT;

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

-- Sessions and voting -------------------------------------------------------

-- Only one position session is open at a time.

CREATE TABLE position_sessions (
    id               INTEGER PRIMARY KEY,
    position_id      INTEGER NOT NULL REFERENCES positions (id),
    stage            INTEGER NOT NULL CHECK (stage IN (1, 2)),
    opened_at        TEXT NOT NULL,
    deadline         TEXT NOT NULL,
    closed_at        TEXT,
    duration_seconds INTEGER NOT NULL CHECK (duration_seconds > 0),
    extended_seconds INTEGER NOT NULL DEFAULT 0 CHECK (extended_seconds >= 0),
    voided_at        TEXT,
    void_reason      TEXT,
    suspended_at     TEXT,
    CHECK ((voided_at IS NULL) = (void_reason IS NULL))
) STRICT;

CREATE UNIQUE INDEX position_sessions_one_open ON position_sessions ((1))
    WHERE closed_at IS NULL AND voided_at IS NULL;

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

-- Who has voted in a session. No timestamp, and WITHOUT ROWID so there is no
-- hidden insertion order that would reveal when each voter submitted.

CREATE TABLE participation (
    voter_id            INTEGER NOT NULL REFERENCES voters (id),
    position_session_id INTEGER NOT NULL REFERENCES position_sessions (id),
    PRIMARY KEY (voter_id, position_session_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX participation_by_session ON participation (position_session_id);

CREATE TRIGGER participation_no_update BEFORE UPDATE ON participation
BEGIN
    SELECT RAISE(ABORT, 'participation is append-only');
END;

CREATE TRIGGER participation_no_delete BEFORE DELETE ON participation
BEGIN
    SELECT RAISE(ABORT, 'participation is append-only');
END;

-- One ballot key pair per session. The private half is deleted in the
-- transaction that saves the tally or voids the round.

CREATE TABLE session_ballot_keys (
    position_session_id INTEGER PRIMARY KEY REFERENCES position_sessions (id),
    public_key          BLOB NOT NULL CHECK (length(public_key) = 32)
) STRICT;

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

-- Results -------------------------------------------------------------------

-- Written once. Only publication may change a tally, once: it sets
-- published_at and publish_reason while both are still empty.

CREATE TABLE tallies (
    position_session_id INTEGER PRIMARY KEY REFERENCES position_sessions (id),
    counts              TEXT NOT NULL,
    invalid_count       INTEGER NOT NULL DEFAULT 0 CHECK (invalid_count >= 0),
    merkle_root         TEXT NOT NULL,
    published_at        TEXT,
    publish_reason      TEXT
) STRICT;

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

CREATE TRIGGER tallies_no_delete BEFORE DELETE ON tallies
BEGIN
    SELECT RAISE(ABORT, 'tallies are write-once');
END;

CREATE TABLE approvals (
    position_session_id INTEGER PRIMARY KEY REFERENCES position_sessions (id),
    approved_list       TEXT NOT NULL,
    tie_decisions       TEXT,
    reasons             TEXT
) STRICT;

CREATE TRIGGER approvals_no_update BEFORE UPDATE ON approvals
BEGIN
    SELECT RAISE(ABORT, 'approvals are write-once');
END;

CREATE TRIGGER approvals_no_delete BEFORE DELETE ON approvals
BEGIN
    SELECT RAISE(ABORT, 'approvals are write-once');
END;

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

-- Operator and settings -----------------------------------------------------

-- totp_secret stays empty while a second factor is deferred.

CREATE TABLE operator (
    id            INTEGER PRIMARY KEY,
    username      TEXT NOT NULL UNIQUE CHECK (length(trim(username)) > 0),
    password_hash TEXT NOT NULL,
    totp_secret   BLOB
) STRICT;

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT, WITHOUT ROWID;

INSERT INTO settings (key, value) VALUES
    ('s1_default_seconds', '60'),
    ('s2_default_seconds', '60'),
    ('approve_enrollments', 'false');
