# evote-upc workflow

## Milestone order

Follow milestones M0 to M8 in `docs/software-plan.md` section 12. A milestone is done only when its checkpoint passes. Check prerequisites before declaring one done.

## Before reporting work complete

Run `./scripts/in-rust-container.sh ./scripts/check.sh` and fix all failures. Do not weaken tests or lint settings.

## Every behavior change

Add tests. Use invented voter data only; never use real names, license numbers or rolls.

## Dependencies

Add shared versions to `[workspace.dependencies]`. Explain any new dependency.

## Focused skills to load by domain

- **Ballot secrecy, receipts, spool, audit log, tally, voting data in logs** → `evote-ballot-secrecy`
- **SQLite, sqlx, migrations, writer task, WAL, spool, backups** → `evote-sqlite-writer`
- **Axum, htmx, routes, templates, SSE, auth, embedded assets** → `evote-web-htmx`
- **Rust implementation and tests** → `rust-engineer`, `rust-best-practices`, `rust-testing`
- **Any milestone or cross-crate work** → `evote-project`

Skills are supplementary. `AGENTS.md` and the design documents win on any disagreement.
