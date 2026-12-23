-- The random ballot delay is gone: the ballot link appears as soon as voting
-- opens. Drop the now-unused setting row.
DELETE FROM settings WHERE key = 'ballot_delay_max_seconds';
