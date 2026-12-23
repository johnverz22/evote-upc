---
name: evote-ballot-secrecy
description: Ballot secrecy, receipt, and append-only rules for evote-upc. Use when writing or reviewing anything that touches ballots, participation, receipts, the spool, the audit log, tallies, logging, tracing, error messages, or tests that create voting data. Triggers on ballots.db, participation, inclusion code, receipt, spool, audit_log, tally, reconciliation, secrecy.
---

# Ballot secrecy and integrity (evote-upc)

Source of truth: `AGENTS.md` invariants, `docs/software-plan.md` sections 8 and 9, `docs/design-specification.md` sections 7 to 10. The plan wins over the spec. This skill restates them as a checklist; if it disagrees with those files, they win.

## The one rule

No file, column, ordering, timestamp, log line, error or metric may let anyone link a voter to a ballot.

## Schema rules

- `ballots` lives in `ballots.db`, never in `main.db`, and neither file has a foreign key or reference to the other.
- A ballot row has: random `id` (primary key, no autoincrement, `WITHOUT ROWID`), `position_session_id`, `sealed_payload`, `inclusion_hash`. Nothing else. No voter ID, timestamp, sequence, rowid order or `created_at`.
- `participation` has `(voter_id, position_session_id)` and `UNIQUE(voter_id, position_session_id)`. No timestamp column.
- Participation, ballots and `audit_log` are append-only: triggers reject `UPDATE` and `DELETE`. Test the triggers.
- `audit_log` is hash-chained: `hash = H(prev_hash || canonical(actor, action, detail))`. Use an established hash crate.

## Write path rules

- Order is fixed: append sealed ballot to the durable spool (fsync) then commit the participation row, then issue the receipt. Never issue a receipt first.
- Submit is idempotent by the browser's 128-bit inclusion code. Same code returns the same receipt. A different code from the same voter returns "already voted" and spools nothing.
- The batch writer moves ballots into `ballots.db` in shuffled order, only when at least 20 are waiting, and always at close. Shuffle with an OS-seeded CSPRNG, not an input-derived order.
- At close, sort ballots by hash before decryption. Undecryptable or invalid payloads count as invalid.
- Eligibility is checked server-side: roll voter, inside the position's scope, active device, session open.

## Logging and errors

- Never log ballot payloads, inclusion codes, receipt contents, or per-voter submit timing.
- Do not log voter ID next to a session ID at submit time. Request logs for the submit route record status class and latency bucket only, with no identifier.
- Error messages to clients are generic. Do not echo submitted values.
- `tracing` fields must not include `voter_id`, `device`, cookies, or request bodies on voting routes.

## Keys

- The server makes one ballot key per position session. Its private half is stored only in `main.db` and deleted in the transaction that saves the tally or voids the round (`secure_delete`, then a WAL checkpoint). Never log or export it.
- Until task T1.4, the signing private key stays off the server. No key is ever committed; tests use throwaway keys.
- Use established crates for all cryptography. Write none by hand.

## Test data

- Invented data only. No real names, license numbers or rolls. Do not commit `*.db`, `*.spool`, `*.xlsx`, `*.csv`.

## Review checklist

1. Any join, index or ordering that correlates `participation` and `ballots` by time or position?
2. Any column or log that adds a timestamp or sequence to ballots or participation?
3. Receipt issued before spool and participation are durable?
4. Mutable path to an append-only table?
5. Secrets, keys, databases or personal data in the diff?
6. Does a new test inspect the WAL, spool and logs for a voter-to-ballot link?

Use `/secrecy-review` for a full pass.
