# evote-upc invariants

These rules must never be broken. Check them before every commit.

## Ballot secrecy

- Never store or log a link between a voter and a ballot. `ballots.db` has no voter ID, timestamp or sequence; participation rows have no timestamp.
- Never log ballot payloads or per-voter submit timing.

## Append-only data

- Participation, ballots and the audit log are append-only, enforced by triggers. The audit log is hash-chained.
- Participation is unique per `(voter_id, position_session_id)`. Submit is idempotent by inclusion code.

## Receipt ordering

- Issue a receipt only after the spool entry and participation row are durable.

## Election rules

- Stage 1 win: `3 * N >= 2 * R` in integer arithmetic, with `R` fixed at election opening.
- Only one position session is open at a time. Deadlines use the server's monotonic clock.

## Operator actions

- Void, vacate and roll corrections need a typed reason; other actions are a confirm button. All are audited. Fresh TOTP is deferred (plan section 2): operators sign in with username and password only, and `require_reason` is the one place a step-up check would be added back.

## Keys and cryptography

- No ballot key is ever committed. There is no signing key.
- Use established crates for all cryptography. Write none by hand.

## Offline requirement

- The system must work fully offline.

## Code safety

- `unsafe` is forbidden.
- Never commit secrets, keys, databases or real voter data. Use invented data in tests.
- Do not commit or push unless asked.
