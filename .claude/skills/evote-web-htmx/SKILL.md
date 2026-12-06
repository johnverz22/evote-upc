---
name: evote-web-htmx
description: Server-rendered axum + htmx conventions for evote-upc voter and operator pages, SSE, auth, and embedded assets. Use when working in crates/server or crates/web-assets, adding routes, templates, htmx attributes, SSE streams, cookies, CSRF, CSP, sensitive operator actions, or the roll import UI. Triggers on axum, htmx, hx-, SSE, askama, maud, rust-embed, CSP, cookie, template.
---

# axum + htmx pages (evote-upc)

Source: `docs/software-plan.md` sections 5, 7, 10, 11 and `docs/design-specification.md` sections 7, 12 to 13. Rules belong in `election-core`, never in handlers or JavaScript.

## Shape

- Server-rendered HTML. Handlers return HTML fragments for htmx requests and full pages otherwise (check the `HX-Request` header). No JSON API for the UI.
- Templates: `askama` or `maud`, one choice per project; stay consistent with what is already in `web-assets`. Escape by default. Never build HTML by string concatenation with user input.
- Mobile first, tiny JavaScript, works on older phones. JavaScript sent to phones holds presentation code and the vendored sealing library only.
- Everything is embedded in the binary (`rust-embed` or `include_str!`): CSS, JS, templates, htmx itself, the sealing library, fonts. No CDNs, no external fonts, no analytics. The app must work fully offline.
- Static assets get long-lived cache headers with versioned or hashed file names. No service worker while the site runs on plain HTTP.

## Handlers

- Keep handlers thin: parse and validate input, call `election-core` or a store command, render. Shared state is an `Arc`-wrapped `AppState` passed with `State`.
- Typed errors with `thiserror`, mapped once to a response through `IntoResponse`. Client messages are generic; details go to the log, never with ballot data or voter-to-ballot identifiers.
- Use `tower` layers for cross-cutting work: request limits, timeouts, rate limits, security headers.
- Test routes with `tower::ServiceExt::oneshot` against the `Router`, no real socket.

## SSE and countdown

- One SSE stream tells phones when a session opens, extends, closes, or is voided. Send a small HTML fragment or an event name that triggers an `hx-get`.
- Clients reconnect on their own. Add jitter to reconnect-driven fetches so 1,000 phones do not stampede.
- Countdowns on the server use the monotonic clock (`tokio::time::Instant`). Phones show a countdown for display only; the server decides when a session closes.
- Turnout shown to the operator is a count only, never choices.

## Voter auth

- Device credential is a random 256-bit secret in a server-set cookie. Store only its hash. Cookie: `HttpOnly`, `SameSite=Strict`, `Secure` only when HTTPS is on (plain HTTP at the venue).
- The PIN is checked on the server, hashed with Argon2id, and required at every session unlock. Five wrong PINs lock the device.
- Match step: rate limit per IP, per license number and globally. Every mismatch gives one generic message.
- Credentials are bound to `election_id` and rejected for any other event. Hide behind a `CredentialStore` trait.
- CSRF protection on every state-changing route. Strict CSP: no inline script, no third-party sources.

## Operator pages

- Sign-in uses username and password; TOTP is deferred (plan section 2). Sensitive actions (void, extend, close now, vacate, nomination exceptions, revoke) need a typed reason and an audit entry, all in one writer command. Handlers call `require_reason`, the single seam where a step-up would return.
- The console is one page: positions on the left, the active session in the middle, recent audit events below. Start is disabled while another session is unfinished (server-enforced, not only in the UI).
- Excel/CSV import shows a preview, then commits atomically. Bad rows show clear reasons. The roll is frozen when the election opens.

## htmx habits

- Prefer `hx-target` plus `hx-swap` with a narrow target. Use `hx-swap-oob` for small side updates such as the turnout count.
- Validation errors return `422` with the form fragment so htmx swaps it in. Configure htmx to swap 4xx fragments you render.
- Use `HX-Redirect` or `HX-Trigger` response headers instead of client logic.
- Ballot submit is a normal form POST that carries the browser-generated inclusion code; it must retry safely on `503` with `Retry-After`.
- Check the htmx version in `web-assets` before using attributes; pin it and do not load it from a CDN.
