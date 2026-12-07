#!/usr/bin/env sh
# Downloads the pinned standalone Tailwind CLI (no Node) into scripts/tailwind/
# and checks its SHA-256. Prints the binary path on stdout. Idempotent: an
# existing binary is re-verified and reused.
#
# To upgrade: change TAILWIND_VERSION, replace the checksums with the values in
# the release's sha256sums.txt, regenerate app.css and review the diff.
set -eu

TAILWIND_VERSION="4.3.5"
# SHA-256 from https://github.com/tailwindlabs/tailwindcss/releases/download/v4.3.5/sha256sums.txt
sha_linux_x64="e47695cee3f0d90623a91f3939b08bdee610eb5ad99340adff9d4145b284d6cc"
sha_linux_x64_musl="bb050edd13f15006d872a9bb1772b908618a8df6806d30bf095cba26a09e640b"
sha_linux_arm64="ffcd0d21dbd7c605dc12743ff0c0b47debc963c86b399674084c1c8f2c96ecad"
sha_linux_arm64_musl="564dad3028c029b0c69042c66a7a79873ed7289b73fcb7b37973fbf79cb9a32f"
sha_macos_x64="a63702686a3ed048b3135d84a73be49ea9d47f880c9b20e54b3ef60934ad8cdf"
sha_macos_arm64="f3f4f5d1727e2b693b8f1c9a1492b5dd87008c86ea286bee1589cb458e6235fc"

cd "$(dirname "$0")"
dir="tailwind"

case "$(uname -s)" in
    Linux) os=linux ;;
    Darwin) os=macos ;;
    *) echo "unsupported OS: $(uname -s) (use WSL or a Linux container)" >&2; exit 1 ;;
esac
case "$(uname -m)" in
    x86_64 | amd64) arch=x64 ;;
    aarch64 | arm64) arch=arm64 ;;
    *) echo "unsupported CPU: $(uname -m)" >&2; exit 1 ;;
esac

target="$os-$arch"
if [ "$os" = linux ] && (ldd --version 2>&1 || true) | grep -qi musl; then
    target="$target-musl"
fi

name="tailwindcss-$target-$TAILWIND_VERSION"
binary="$dir/$name"
expected=$(eval "echo \"\$sha_$(echo "$target" | tr '-' '_')\"")

verify() {
    actual=$(sha256sum "$1" 2>/dev/null || shasum -a 256 "$1")
    [ "${actual%% *}" = "$expected" ]
}

if [ -x "$binary" ] && verify "$binary"; then
    echo "$PWD/$binary"
    exit 0
fi

mkdir -p "$dir"
partial="$binary.partial"
url="https://github.com/tailwindlabs/tailwindcss/releases/download/v$TAILWIND_VERSION/tailwindcss-$target"
echo "downloading Tailwind CLI v$TAILWIND_VERSION ($target)" >&2
curl --fail --silent --show-error --location --output "$partial" "$url"
if ! verify "$partial"; then
    rm -f "$partial"
    echo "checksum mismatch for $url" >&2
    exit 1
fi
chmod +x "$partial"
mv "$partial" "$binary"
echo "$PWD/$binary"
