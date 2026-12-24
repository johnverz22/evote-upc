// Makes crates/server/tests/fixtures/sealed_ballots_react.txt with the React
// app's sealing code and invented keys. The Rust interop test opens each line
// with crypto_box. Run from frontend/: npm run seal-fixture
import { writeFileSync } from "node:fs";
import nacl from "tweetnacl";
import { bytesToHex, sealBallot } from "../src/lib/seal.ts";

const keys = nacl.box.keyPair();
const cases = [
  ["abstain", 42, 0],
  ["nominee_one", 42, 1],
  ["nominee_seven", 9, 7],
  ["large_ids", 4294967297, 4294967295],
];
const lines = [
  "# Invented keys. Made by frontend/scripts/make-seal-fixture.mjs",
  `secret_key ${bytesToHex(keys.secretKey)}`,
  `public_key ${bytesToHex(keys.publicKey)}`,
  ...cases.map(
    ([name, session, choice]) =>
      `case ${name} ${session} ${choice} ${sealBallot(session, choice, bytesToHex(keys.publicKey))}`,
  ),
];
const out = new URL("../../crates/server/tests/fixtures/sealed_ballots_react.txt", import.meta.url);
writeFileSync(out, `${lines.join("\n")}\n`);
