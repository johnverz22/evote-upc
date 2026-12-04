---
name: evote-sqlite-writer
description: SQLite, sqlx, migrations, the single writer task, and the durable spool for evote-upc. Use when working in crates/store, adding or changing a migration, writing a query, changing the writer channel, group commit, spool, backups, or WAL settings. Triggers on sqlx, SQLite, WAL, migration, writer task, spool, group commit, 503 Retry-After, main.db, ballots.db.
---

# SQLite and the single writer (evote-upc)

Source: `docs/software-plan.md` sections 8 to 10, `docs/design-specification.md` sections 8 and 10. `store` is the only crate that touches SQLite.

## Two databases, one writer

- `main.db` and `ballots.db` are separate files and never reference each other.
- Both run in WAL mode with `synchronous=FULL`. Set pragmas on every connection, and enable `foreign_keys` on `main.db`.
- All writes go through one writer task that owns the write connections. Reads use a separate read-only pool and run concurrently.
- Handlers never hold a write connection and never open a transaction themselves. They send a typed command over a bounded `tokio::sync::mpsc` channel with a `oneshot` reply.
- The writer group-commits small batches with one fsync per batch.
- Back-pressure: when the channel is full, reply `503` with `Retry-After`. Retry is safe because submit is idempotent by inclusion code.

## Spool

- A submit appends the sealed ballot to the durable spool (write, flush, `sync_all`) before the participation row is committed.
- On start, replay the spool, mark any open session `suspended`, and let the operator resume with a new deadline or void.
- The batch writer drains the spool into `ballots.db` in shuffled order (at least 20 waiting, always at close), then deletes the spool entries after commit.
- Checkpoint the WALs at close.

## Migrations

- Two directories: `crates/store/migrations/main` and `crates/store/migrations/ballots`. Embed them (`sqlx::migrate!`), since nothing readable sits beside the binary.
- Forward-only. Never edit a migration that has been released; add a new one.
- Append-only tables get `BEFORE UPDATE` and `BEFORE DELETE` triggers that `RAISE(ABORT, ...)`. Each trigger needs a test that proves the write is rejected.
- Use `STRICT` tables, `CHECK` constraints, and `UNIQUE` constraints for invariants (for example `UNIQUE(voter_id, position_session_id)`). Do not rely on application checks alone.
- Never add a timestamp, sequence or voter column to `ballots`, or a timestamp to `participation`.

## Queries

- Use sqlx with explicit SQL. Prefer compile-time checked `query!` only if offline metadata (`.sqlx/`) is committed and CI checks it; otherwise use `query_as` with tests.
- Use integer arithmetic for rules. The stage 1 test `3 * N >= 2 * R` lives in `election-core`, not in SQL.
- Wrap each logical change in one transaction owned by the writer.

## Tests

- Use in-memory or temp-dir databases created per test. Never touch a real `data/` directory.
- Cover: trigger rejection, idempotent submit, kill-and-replay of the spool, channel full yields 503 path, and no cross-reference between the two files.
- Fault tests from the spec: kill mid-submit, kill the batch writer, full disk, power cut during write.

## Backups

- Back up with a WAL-safe method (checkpoint, then `VACUUM INTO` or the SQLite backup API). Never copy a live WAL database file by hand. Backups must still contain no voter-to-ballot link.
