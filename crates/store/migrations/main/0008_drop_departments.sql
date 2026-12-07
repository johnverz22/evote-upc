-- no-transaction
-- Departments are gone: the department is now part of the position title
-- (docs/ui-revision-plan.md, phase 1). No election data exists yet, so titles are not
-- rewritten.
--
-- positions.department_id is a foreign key, which SQLite will not drop in place, so the
-- table is rebuilt the way the SQLite documentation prescribes (section 7, "Making Other
-- Kinds Of Table Schema Changes"): foreign keys off, rebuild inside one transaction,
-- back on. That PRAGMA does nothing inside a transaction, which is why this file runs
-- without sqlx's own transaction. Other tables reference positions (id) by name and
-- resolve to the rebuilt table. The migration test runs PRAGMA foreign_key_check.
PRAGMA foreign_keys = OFF;
BEGIN;

CREATE TABLE positions_new (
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

INSERT INTO positions_new (
    id, election_id, title, sort_order, scope_kind, scope_district_id, scope_section_id,
    min_license_rank, min_age, max_age, sex_rule, s1_seconds, s2_seconds, state,
    registered_count, vacated_from_id, round, elected_nominee_id, elected_reason
)
SELECT
    id, election_id, title, sort_order, scope_kind, scope_district_id, scope_section_id,
    min_license_rank, min_age, max_age, sex_rule, s1_seconds, s2_seconds, state,
    registered_count, vacated_from_id, round, elected_nominee_id, elected_reason
FROM positions;

DROP TABLE positions;
ALTER TABLE positions_new RENAME TO positions;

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

DROP TABLE departments;

COMMIT;
PRAGMA foreign_keys = ON;
