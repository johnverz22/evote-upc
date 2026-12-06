// Makes crates/server/tests/fixtures/sealed_ballots.txt with the vendored
// browser code, using invented keys. Run from the repository root:
//   node crates/web-assets/vendor/make-seal-fixture.js
// The Rust interop test opens each line with crypto_box and decodes it.
"use strict";
const fs = require("fs");
const path = require("path");
const assets = path.join(__dirname, "..", "assets");

globalThis.self = globalThis; // the browser files attach to `self`
for (const f of ["nacl-fast.min.js", "blake2b.js", "seal.js"]) {
  (0, eval)(fs.readFileSync(path.join(assets, f), "utf8"));
}
const seal = globalThis.EvoteSeal;
const kp = globalThis.nacl.box.keyPair();
const cases = [
  ["abstain", 42, 0],
  ["nominee_one", 42, 1],
  ["nominee_seven", 9, 7],
  ["large_ids", 4294967297, 4294967295],
];
const lines = [
  "# Invented keys. Made by crates/web-assets/vendor/make-seal-fixture.js",
  "secret_key " + seal.bytesToHex(kp.secretKey),
  "public_key " + seal.bytesToHex(kp.publicKey),
];
for (const [name, session, choice] of cases) {
  const sealed = seal.sealBallot(session, choice, seal.bytesToHex(kp.publicKey));
  if (sealed.length !== seal.SEALED_LEN * 2) throw new Error("wrong sealed length");
  lines.push(["case", name, session, choice, sealed].join(" "));
}
const out = path.join(__dirname, "..", "..", "server", "tests", "fixtures", "sealed_ballots.txt");
fs.writeFileSync(out, lines.join("\n") + "\n");
console.log("wrote", out);
