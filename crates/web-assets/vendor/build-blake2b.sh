#!/bin/sh
# Builds assets/blake2b.js from the unmodified blakejs 1.2.1 sources kept in
# vendor/src. The two upstream files are CommonJS; this wraps them in one
# function with a local `require` and exposes `self.blake2b`. No upstream line
# is edited. Run from crates/web-assets; check the result with `git diff`.
set -eu
cd "$(dirname "$0")"
{
  echo '// blakejs 1.2.1 (MIT), blake2b only: util.js and blake2b.js, unmodified,'
  echo '// inside one wrapper. Built by vendor/build-blake2b.sh. See assets/README.md.'
  echo '(function (root) {'
  echo '"use strict";'
  echo 'var __mods = {};'
  echo 'function require(name) { return __mods[name.replace(/^\.\//, "")]; }'
  echo '(function () { var module = { exports: {} }; var exports = module.exports;'
  cat src/blakejs-util.js
  echo '; __mods["util"] = module.exports; })();'
  echo '(function () { var module = { exports: {} }; var exports = module.exports;'
  cat src/blakejs-blake2b.js
  echo '; __mods["blake2b"] = module.exports; })();'
  echo 'root.blake2b = __mods["blake2b"];'
  echo '})(typeof self !== "undefined" ? self : globalThis);'
} > ../assets/blake2b.js
