Static assets sent to phones. Local only: no CDNs or external fonts.

## app.css is generated

`app.css` is built by the standalone Tailwind CLI from `../styles/app.src.css`
(which imports `../styles/tokens.css` and `../tailwind.config.js`). Do not edit
it by hand. After changing a source, a Rust file that renders classes, or a
template, run `./scripts/gen-css.sh` and commit the result; `scripts/check.sh`
and CI fail when the committed file differs (`./scripts/gen-css.sh --check`).
The CLI is downloaded once by `scripts/fetch-tailwind.sh` (pinned version,
SHA-256 verified). `cargo build` needs no Tailwind or Node.

## Vendored sealing code (M6.2)

Nothing here is fetched at run time. Three files seal a ballot in the browser
(`docs/implementation-tasks.md`, M6 decisions 1 to 3). Load order on the
ballot page: `nacl-fast.min.js`, `blake2b.js`, `seal.js`.

| File | Source | Licence | SHA-256 |
| --- | --- | --- | --- |
| `nacl-fast.min.js` | `tweetnacl` 1.0.3 (`nacl-fast.min.js`, unmodified) | Public domain (Unlicense), `vendor/licenses/tweetnacl-LICENSE` | `3ec535c004aeeb225785d8e93fb33bf99f52e399bd7dfc01969b5629baea5131` |
| `blake2b.js` | `blakejs` 1.2.1, `util.js` and `blake2b.js` unmodified in `vendor/src/`, wrapped by `vendor/build-blake2b.sh` | MIT, `vendor/licenses/blakejs-LICENSE` | `153e15d7375560db4ee66cef183c2ab89b4871d67225bbaf657ab0f3df413473` |
| `seal.js` | Written for this project; the sealed-box construction of libsodium's `crypto_box_seal` using the two libraries above | Project | not pinned |

Package tarballs the sources came from (npm, SHA-256): `tweetnacl-1.0.3.tgz`
`5f8dc49cb4483e206ba3ebb22abbccfc0218c59b60fc78cce24197ced5b9e102`,
`blakejs-1.2.1.tgz`
`3f5010267c1a3c5234fc6eb11820ea8ad63a1c65f447c7135c2cfaf3bba01ede`.
To upgrade, replace the files in `vendor/src/`, run
`vendor/build-blake2b.sh`, update this table, and remake the interop fixture
with `node crates/web-assets/vendor/make-seal-fixture.js`.

## Receipt QR encoder (M6.7)

`qrcodegen.js` is the compiled browser build of Nayuki's QR Code generator
1.8.0 (MIT), fetched from `nayuki-qr-code-generator@1.8.0` and adapted only
to expose `window.qrcodegen` instead of an ES module export. Its license is in
`vendor/licenses/nayuki-qrcodegen-LICENSE`; SHA-256:
`837d2944ff9051ca729c25f62cdee7d24baed20f626b1b73ca33a2b0143aa9c0`.
The receipt page loads it locally; nothing is fetched at run time.
