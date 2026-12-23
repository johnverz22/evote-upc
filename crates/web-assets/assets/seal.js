// Seals one ballot choice to the session's ballot public key in the browser
// (docs/software-plan.md section 8, docs/implementation-tasks.md M6 decisions 1 to 3).
//
// Needs nacl-fast.min.js (tweetnacl) and blake2b.js (blakejs) loaded first.
// The result is a libsodium-compatible sealed box that `crypto_box` opens at
// tally: ephemeral X25519 public key, then the NaCl box, with the nonce the
// first 24 bytes of BLAKE2b(ephemeral public key || recipient public key).
// Only crypto.getRandomValues is used (no WebCrypto subtle API), so it works
// over plain HTTP. With no random source it throws and the page must refuse
// to vote; there is no weaker fallback.
(function (root) {
  "use strict";

  var PLAINTEXT_LEN = 256; // version 1 + session 8 + choice 4 + padding
  var VERSION = 1;
  var HEADER_LEN = 13;
  var NONCE_LEN = 24;
  var MAX_SESSION = 9007199254740991; // 2^53 - 1, the largest exact integer

  function randomBytes(n) {
    var c = root.crypto;
    if (!c || typeof c.getRandomValues !== "function") {
      throw new Error("no secure random source");
    }
    var out = new Uint8Array(n);
    c.getRandomValues(out);
    return out;
  }

  function bytesToHex(bytes) {
    var s = "";
    for (var i = 0; i < bytes.length; i++) {
      s += (bytes[i] < 16 ? "0" : "") + bytes[i].toString(16);
    }
    return s;
  }

  function hexToBytes(hex) {
    if (typeof hex !== "string" || hex.length % 2 !== 0 || /[^0-9a-fA-F]/.test(hex)) {
      throw new Error("bad hex");
    }
    var out = new Uint8Array(hex.length / 2);
    for (var i = 0; i < out.length; i++) {
      out[i] = parseInt(hex.substr(i * 2, 2), 16);
    }
    return out;
  }

  // 128 random bits as 32 hex characters (decision 3).
  function newInclusionCode() {
    return bytesToHex(randomBytes(16));
  }

  // Builds the 256-byte plaintext. choice is a nominee id, or 0 to abstain.
  // padding (optional, 243 bytes) exists so tests can pin the output.
  function encodePlaintext(sessionId, choice, padding) {
    if (!Number.isInteger(sessionId) || sessionId < 1 || sessionId > MAX_SESSION) {
      throw new Error("bad session id");
    }
    if (!Number.isInteger(choice) || choice < 0 || choice > 0xffffffff) {
      throw new Error("bad choice");
    }
    var pad = padding || randomBytes(PLAINTEXT_LEN - HEADER_LEN);
    if (pad.length !== PLAINTEXT_LEN - HEADER_LEN) {
      throw new Error("bad padding length");
    }
    var out = new Uint8Array(PLAINTEXT_LEN);
    var view = new DataView(out.buffer);
    out[0] = VERSION;
    view.setUint32(1, Math.floor(sessionId / 4294967296));
    view.setUint32(5, sessionId % 4294967296);
    view.setUint32(9, choice);
    out.set(pad, HEADER_LEN);
    return out;
  }

  function sealNonce(epk, pk) {
    var state = root.blake2b.blake2bInit(NONCE_LEN, null);
    root.blake2b.blake2bUpdate(state, epk);
    root.blake2b.blake2bUpdate(state, pk);
    return root.blake2b.blake2bFinal(state);
  }

  // crypto_box_seal: epk || box(message, nonce(epk, pk), pk, esk).
  function sealBytes(message, publicKey) {
    var nacl = root.nacl;
    if (!nacl || !root.blake2b) {
      throw new Error("sealing library missing");
    }
    if (publicKey.length !== nacl.box.publicKeyLength) {
      throw new Error("bad public key length");
    }
    var ek = nacl.box.keyPair(); // draws from crypto.getRandomValues
    var boxed = nacl.box(message, sealNonce(ek.publicKey, publicKey), publicKey, ek.secretKey);
    var out = new Uint8Array(ek.publicKey.length + boxed.length);
    out.set(ek.publicKey, 0);
    out.set(boxed, ek.publicKey.length);
    ek.secretKey.fill(0);
    return out;
  }

  // The one call the ballot page makes. Returns the sealed payload as hex
  // (608 characters: 32-byte key + 256-byte plaintext + 16-byte tag).
  function sealBallot(sessionId, choice, publicKeyHex) {
    var plaintext = encodePlaintext(sessionId, choice);
    var sealed = sealBytes(plaintext, hexToBytes(publicKeyHex));
    plaintext.fill(0);
    return bytesToHex(sealed);
  }

  root.EvoteSeal = {
    PLAINTEXT_LEN: PLAINTEXT_LEN,
    SEALED_LEN: PLAINTEXT_LEN + 48,
    newInclusionCode: newInclusionCode,
    encodePlaintext: encodePlaintext,
    sealBytes: sealBytes,
    sealBallot: sealBallot,
    bytesToHex: bytesToHex,
    hexToBytes: hexToBytes
  };
})(typeof self !== "undefined" ? self : globalThis);
