-- Auto-picked stage-1 candidates and operator opt-outs.
--
-- When the roll or a position's requirements are saved, every roll voter who
-- meets the position's scope and nominee rules becomes a candidate
-- automatically (auto = 1). The operator can still remove one; the removal is
-- recorded in auto_nominee_opt_outs so a later save does not add them back.
-- Manually added nominees keep auto = 0 and are never touched by the sync.

ALTER TABLE nominees ADD COLUMN auto INTEGER NOT NULL DEFAULT 0
    CHECK (auto IN (0, 1));

CREATE TABLE auto_nominee_opt_outs (
    position_id INTEGER NOT NULL REFERENCES positions (id),
    voter_id     INTEGER NOT NULL REFERENCES voters (id),
    PRIMARY KEY (position_id, voter_id)
) STRICT;
