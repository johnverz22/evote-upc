-- Main schema (docs/software-plan.md section 9). Everything here lives in main.db
-- and never references ballots.db.
--
-- Dates and times are ISO 8601 TEXT in UTC. Enumerations are CHECK constraints so
-- the database rejects values the application should never write.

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

CREATE TABLE departments (
    id         INTEGER PRIMARY KEY,
    name       TEXT NOT NULL UNIQUE CHECK (length(trim(name)) > 0),
    sort_order INTEGER NOT NULL
) STRICT;

-- Election ------------------------------------------------------------------

CREATE TABLE elections (
    id                INTEGER PRIMARY KEY,
    name              TEXT NOT NULL CHECK (length(trim(name)) > 0),
    date              TEXT NOT NULL,
    public_key        BLOB,
    status            TEXT NOT NULL DEFAULT 'draft'
                      CHECK (status IN ('draft', 'registration', 'open', 'closed', 'archived')),
    scope_kind        TEXT NOT NULL CHECK (scope_kind IN ('national', 'district', 'section')),
    scope_district_id INTEGER REFERENCES districts (id),
    scope_section_id  INTEGER REFERENCES sections (id),
    roll_hash         TEXT CHECK (roll_hash IS NULL OR length(roll_hash) = 64),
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
-- once: from 'pending' to a decision, setting decided_at and nothing else.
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

-- Positions and nominees ------------------------------------------------------

CREATE TABLE positions (
    id                INTEGER PRIMARY KEY,
    election_id       INTEGER NOT NULL REFERENCES elections (id),
    department_id     INTEGER NOT NULL REFERENCES departments (id),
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
    CHECK (min_age IS NULL OR max_age IS NULL OR min_age <= max_age),
    CHECK (
        (scope_kind = 'national' AND scope_district_id IS NULL AND scope_section_id IS NULL)
        OR (scope_kind = 'district' AND scope_district_id IS NOT NULL AND scope_section_id IS NULL)
        OR (scope_kind = 'section' AND scope_section_id IS NOT NULL)
    )
) STRICT;

CREATE INDEX positions_election ON positions (election_id, sort_order);

CREATE TABLE nominees (
    id                   INTEGER PRIMARY KEY,
    position_id          INTEGER NOT NULL REFERENCES positions (id),
    voter_id             INTEGER REFERENCES voters (id),
    display_name         TEXT NOT NULL CHECK (length(trim(display_name)) > 0),
    outside_person       INTEGER NOT NULL DEFAULT 0 CHECK (outside_person IN (0, 1)),
    qualified            INTEGER NOT NULL DEFAULT 0 CHECK (qualified IN (0, 1)),
    qualification_reason TEXT,
    exception_reason     TEXT,
    -- An outside person has no roll record; everyone else must have one.
    CHECK ((outside_person = 1) = (voter_id IS NULL)),
    UNIQUE (position_id, voter_id)
) STRICT;

CREATE TABLE vacancies (
    id                INTEGER PRIMARY KEY,
    position_id       INTEGER NOT NULL REFERENCES positions (id),
    holder_nominee_id INTEGER REFERENCES nominees (id),
    reason            TEXT NOT NULL CHECK (length(trim(reason)) > 0),
    created_at        TEXT NOT NULL
) STRICT;

-- Devices and credentials ----------------------------------------------------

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
    CHECK ((status = 'revoked') = (revoked_reason IS NOT NULL))
) STRICT;

-- One active device per voter (plan section 5).
CREATE UNIQUE INDEX devices_one_active ON devices (voter_id) WHERE status = 'active';

-- Sessions and voting --------------------------------------------------------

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
    CHECK ((voided_at IS NULL) = (void_reason IS NULL))
) STRICT;

-- Only one position session is open at a time.
CREATE UNIQUE INDEX position_sessions_one_open ON position_sessions ((1))
    WHERE closed_at IS NULL AND voided_at IS NULL;

-- Who has voted in a session. No timestamp, and WITHOUT ROWID so there is no
-- hidden insertion order that would reveal when each voter submitted.
CREATE TABLE participation (
    voter_id            INTEGER NOT NULL REFERENCES voters (id),
    position_session_id INTEGER NOT NULL REFERENCES position_sessions (id),
    receipt_stamp       TEXT NOT NULL,
    PRIMARY KEY (voter_id, position_session_id)
) STRICT, WITHOUT ROWID;

CREATE TRIGGER participation_no_update BEFORE UPDATE ON participation
BEGIN
    SELECT RAISE(ABORT, 'participation is append-only');
END;

CREATE TRIGGER participation_no_delete BEFORE DELETE ON participation
BEGIN
    SELECT RAISE(ABORT, 'participation is append-only');
END;

CREATE TABLE approvals (
    position_session_id INTEGER PRIMARY KEY REFERENCES position_sessions (id),
    approved_list       TEXT NOT NULL,
    tie_decisions       TEXT,
    reasons             TEXT,
    signature           BLOB
) STRICT;

CREATE TABLE tallies (
    position_session_id INTEGER PRIMARY KEY REFERENCES position_sessions (id),
    counts              TEXT NOT NULL,
    invalid_count       INTEGER NOT NULL DEFAULT 0 CHECK (invalid_count >= 0),
    merkle_root         TEXT NOT NULL,
    signature           BLOB,
    published_at        TEXT
) STRICT;

-- Operator and settings ------------------------------------------------------

CREATE TABLE operator (
    id            INTEGER PRIMARY KEY,
    username      TEXT NOT NULL UNIQUE CHECK (length(trim(username)) > 0),
    password_hash TEXT NOT NULL,
    totp_secret   BLOB NOT NULL
) STRICT;

CREATE TABLE settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT, WITHOUT ROWID;

INSERT INTO settings (key, value) VALUES
    ('s1_default_seconds', '60'),
    ('s2_default_seconds', '60'),
    ('approve_enrollments', 'false');
