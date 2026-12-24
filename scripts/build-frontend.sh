#!/usr/bin/env sh
# Type check and build the React app that the server embeds.
set -eu
cd "$(dirname "$0")/../frontend"
npm ci
npm run build
