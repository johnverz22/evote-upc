import assert from "node:assert/strict";
import { test } from "node:test";
import { ApiError } from "../src/lib/api.ts";
import { encodePlaintext, newInclusionCode, sealBallot } from "../src/lib/seal.ts";
import {
  loadPending,
  loadReceipt,
  RECEIPT_MS,
  savePending,
  saveReceipt,
} from "../src/voter/storage.ts";
import { submitFailure } from "../src/voter/submit.ts";

const memory = new Map();
globalThis.sessionStorage = {
  getItem: (key) => memory.get(key) ?? null,
  setItem: (key, value) => memory.set(key, value),
  removeItem: (key) => memory.delete(key),
};
const pending = {
  session_id: 9,
  inclusion_code: "a".repeat(32),
  sealed_payload: "b".repeat(608),
  unsure: false,
};

test("plaintext and sealed ballot have the fixed layout and size", () => {
  const plain = encodePlaintext(4294967297, 7);
  assert.equal(plain.length, 256);
  assert.deepEqual([...plain.slice(0, 13)], [1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 7]);
  assert.match(sealBallot(9, 0, "11".repeat(32)), /^[0-9a-f]{608}$/);
  assert.match(newInclusionCode(), /^[0-9a-f]{32}$/);
  assert.throws(() => sealBallot(9, 0, "11".repeat(31)));
  assert.throws(() => encodePlaintext(0, 1));
});

test("a reload keeps the same code and bytes, and knows they may have arrived", () => {
  savePending(pending);
  assert.deepEqual(loadPending(), { ...pending, unsure: true });
});

test("a receipt is gone after its minute", () => {
  saveReceipt({ inclusion_code: "a", qr_svg: "<svg/>", at: 1000 });
  assert.equal(loadReceipt(1000 + RECEIPT_MS - 1).inclusion_code, "a");
  assert.equal(loadReceipt(1000 + RECEIPT_MS), null);
});

test("what a failed send leads to", () => {
  const lost = submitFailure(new TypeError("offline"), pending);
  assert.deepEqual([lost.kind, lost.unsure], ["retry", true]);
  const busy = submitFailure(new ApiError(503, "busy", "Busy", 3), pending);
  assert.deepEqual([busy.kind, busy.after], ["retry", 3]);
  assert.equal(submitFailure(new ApiError(401, "unlock_required", "PIN"), pending).kind, "unlock");
  assert.equal(submitFailure(new ApiError(410, "closed", "Closed"), pending).keepCode, false);
  assert.equal(
    submitFailure(new ApiError(410, "closed", "Closed"), { ...pending, unsure: true }).keepCode,
    true,
  );
  assert.equal(submitFailure(new ApiError(409, "already_voted", "x"), pending).kind, "refused");
});
