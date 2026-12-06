-- M6.0: voting (docs/implementation-tasks.md, M6 decision 8).
--
-- Turnout and the unreceipted-ballot count D are both "how many rows in this
-- session", asked on every console refresh and on every submit retry. The
-- primary key is (voter_id, position_session_id), so counting by session needs
-- its own index. The index adds no time, sequence or order: entries sort by
-- session and voter id only, and the table stays WITHOUT ROWID.
CREATE INDEX participation_by_session ON participation (position_session_id);
