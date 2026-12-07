-- Editable display names for the two stages (docs/ui-revision-plan.md, section 4).
--
-- These are labels only. Stage numbers 1 and 2 remain the identity everywhere that is
-- signed, stored or counted, so no other table changes. The defaults match
-- election_core::setup::DEFAULT_STAGE1_NAME and DEFAULT_STAGE2_NAME, and the length
-- bound matches STAGE_NAME_MAX_CHARS. Names are edited through the store, which checks
-- the same rules, locks them once voting opens and writes a stage_names_changed audit
-- entry for each change.

ALTER TABLE elections ADD COLUMN stage1_name TEXT NOT NULL DEFAULT 'Nomination'
    CHECK (length(trim(stage1_name)) BETWEEN 1 AND 40);
ALTER TABLE elections ADD COLUMN stage2_name TEXT NOT NULL DEFAULT 'Election'
    CHECK (length(trim(stage2_name)) BETWEEN 1 AND 40);
