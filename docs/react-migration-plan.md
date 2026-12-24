# evote-upc: React frontend and simpler flow plan

2026-12-23. Tasks: [react-migration-tasks.md](react-migration-tasks.md).

## Goal

Replace the htmx/maud pages with a React app, keep the Rust server as a compiled binary, and cut the operator's work down to setup, enrollment and running the vote. Voters keep the same steps.

## Decisions

"Assumed" rows use the proposed default because they were not commented on.

| Topic | Decision | Status |
| --- | --- | --- |
| Ballot encryption | The phone still encrypts. The server makes one key per position session and destroys the private key once the count is saved or the round is voided | Confirmed; key destruction added by the plan |
| Signing | Removed. An unsigned evidence export keeps ballot hashes and the Merkle root | Confirmed |
| Backups | Removed for now, including restore and the backup start-up check | Confirmed |
| Participation stamp | Removed. Proving a voter took part is not needed | Confirmed |
| Vote verification | The operator checks a voter's receipt on the server laptop | Confirmed |
| Operator sign-in | Server laptop only, with a setting to allow the LAN | Confirmed |
| Venue server | Windows x86-64 most of the time. Linux keeps working | Confirmed |
| Typed reasons | Only for void, vacate and roll corrections. Other actions are a confirm button, still audited | Assumed |
| Stage rules | Unchanged: 2/3 of enrolled voters in stage 1, then top 3 | Assumed |
| Existing data | None to keep. One clean database schema | Assumed |
| Frontend delivery | React build embedded in the binary; source readable in the repo | Assumed |

## Verifying a vote

A **Verify** screen answers one question: was this ballot counted? It never shows who the voter chose.

1. The voter shows the receipt or a screenshot of it.
2. The operator types the inclusion code (no camera scan: checks are expected to be rare).
3. The screen shows **Counted** with position and stage, **Recorded, position still open**, or **Not found**.

The lookup writes nothing to the logs and replaces the public receipt check pages. Published results stay public. Because the server holds the ballot key, a receipt code plus the database could reveal a choice; deleting the key after each count closes this, at the cost of no later recount from ballots.

## User journeys

| Operator today | After |
| --- | --- |
| `operator-init` in a terminal | First-run screen: username and password |
| Start-up checks page | A "Time is correct" banner on the Live screen |
| 6-step wizard | Setup page with Event, Positions and Voters tabs |
| Import three key files, type a reason to open | No keys; Open voting button with a checklist |
| Start, close, reconcile, passphrase, count, reason, publish | Start, automatic close and count, Publish |
| Separate top-3 and tie pages | A card on the Live screen, top 3 preselected |

Screens: Setup, Enrollment, Live, Results, Verify. Failed reconciliation blocks Publish and names the failed check.

Voter flow is unchanged: license number and birthdate, confirm, PIN, unlock, choose, review, submit, receipt (inclusion code only).

## Architecture

One binary on one port serves the embedded React build and a JSON API; only the server touches SQLite; live updates use SSE with polling fallback.

- Vite, React, TypeScript, React Router, TanStack Query, Tailwind with the existing color tokens.
- Voter, operator and display code load as separate bundles.
- Ballot sealing uses pinned `tweetnacl` and `blakejs`, same payload format.
- Plain HTTP: no `crypto.subtle`, `crypto.randomUUID`, service workers or clipboard API.
- HttpOnly, SameSite=Strict cookies; same-origin check replaces the CSRF token; operator idle timeout relaxed to the 4-hour cap.
- Errors are `{ "code": "...", "message": "..." }` with today's status codes (409, 410, 429, 503).

## Windows

- Spool folder sync is skipped on Windows (folders cannot be opened that way).
- CI tests on Windows and Linux.
- Ship `server.exe` with `start.bat`; allow it through the firewall and turn off sleep.
- Test a forced shutdown and restart on the venue laptop.

## Risks

| Risk | Handling |
| --- | --- |
| No backups: a failed laptop or disk loses the election | Accepted for now. Between positions, stop the server and copy the data folder |
| Server files during voting can decrypt ballots | Key lasts only until the count; laptop login and disk encryption |
| First load exceeds the 50 KB per voter target | Split bundles, compress, cache; set a new budget after measuring |
| Many or old phones | Load-test static files; test the oldest expected phone |
| Rewrite breaks a voting guarantee | Keep rule and store tests; port route tests before deleting routes |
