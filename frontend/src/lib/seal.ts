/**
 * Seals one ballot choice to the session's ballot public key.
 *
 * A libsodium `crypto_box_seal` sealed box, which the tally opens with
 * `crypto_box`: ephemeral X25519 public key, then the NaCl box, with the nonce
 * BLAKE2b-24(ephemeral public key || recipient public key). The bytes match
 * the tally and the M6 sealing format (decisions 1 to 3). Only
 * `crypto.getRandomValues` is used, so it works over plain HTTP. With no random
 * source this throws; there is no weaker fallback.
 *
 * Node runs this file as it is (tests and the interop fixture), so it imports
 * packages only and uses no TypeScript that needs compiling.
 */
import blake from "blakejs";
import nacl from "tweetnacl";

/** Version 1, session (8), choice (4), random padding. */
const PLAINTEXT_LEN = 256;
const HEADER_LEN = 13;
const VERSION = 1;
const NONCE_LEN = 24;

function randomBytes(length: number): Uint8Array {
  return crypto.getRandomValues(new Uint8Array(length));
}

export function bytesToHex(bytes: Uint8Array): string {
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

export function hexToBytes(hex: string): Uint8Array {
  if (hex.length % 2 !== 0 || /[^0-9a-f]/i.test(hex)) throw new Error("bad hex");
  return Uint8Array.from({ length: hex.length / 2 }, (_, i) =>
    parseInt(hex.slice(i * 2, i * 2 + 2), 16),
  );
}

/** 128 random bits as 32 hex characters. */
export function newInclusionCode(): string {
  return bytesToHex(randomBytes(16));
}

/** `choice` is a nominee id, or 0 to abstain. */
export function encodePlaintext(sessionId: number, choice: number): Uint8Array {
  if (!Number.isSafeInteger(sessionId) || sessionId < 1) throw new Error("bad session id");
  if (!Number.isInteger(choice) || choice < 0 || choice > 0xffffffff) throw new Error("bad choice");
  const out = new Uint8Array(PLAINTEXT_LEN);
  const view = new DataView(out.buffer);
  out[0] = VERSION;
  view.setUint32(1, Math.floor(sessionId / 0x100000000));
  view.setUint32(5, sessionId % 0x100000000);
  view.setUint32(9, choice);
  out.set(randomBytes(PLAINTEXT_LEN - HEADER_LEN), HEADER_LEN);
  return out;
}

/** The sealed ballot as 608 hex characters. */
export function sealBallot(sessionId: number, choice: number, publicKeyHex: string): string {
  const publicKey = hexToBytes(publicKeyHex);
  if (publicKey.length !== nacl.box.publicKeyLength) throw new Error("bad public key length");
  const plaintext = encodePlaintext(sessionId, choice);
  const ephemeral = nacl.box.keyPair();
  const state = blake.blake2bInit(NONCE_LEN);
  blake.blake2bUpdate(state, ephemeral.publicKey);
  blake.blake2bUpdate(state, publicKey);
  const boxed = nacl.box(plaintext, blake.blake2bFinal(state), publicKey, ephemeral.secretKey);
  const sealed = new Uint8Array(ephemeral.publicKey.length + boxed.length);
  sealed.set(ephemeral.publicKey);
  sealed.set(boxed, ephemeral.publicKey.length);
  plaintext.fill(0);
  ephemeral.secretKey.fill(0);
  return bytesToHex(sealed);
}
