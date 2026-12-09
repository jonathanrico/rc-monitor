#!/bin/sh
# Install or update rc-monitor from the latest GitHub release.
#
#   curl -fsSL https://raw.githubusercontent.com/jonathanrico/rc-monitor/main/install.sh | sh
#
# Environment:
#   RC_MONITOR_BIN_DIR   where to install (default: ~/.local/bin)
#   RC_MONITOR_VERSION   a release tag such as v0.1.0 (default: latest)
#   RC_MONITOR_REPO      owner/name to install from (default: jonathanrico/rc-monitor)
#   GITHUB_TOKEN         only needed if that repo is private
set -eu

REPO="${RC_MONITOR_REPO:-jonathanrico/rc-monitor}"
BIN_DIR="${RC_MONITOR_BIN_DIR:-$HOME/.local/bin}"
VERSION="${RC_MONITOR_VERSION:-latest}"

say() { printf 'rc-monitor: %s\n' "$*" >&2; }
die() { say "$*"; exit 1; }

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64 | Linux-amd64) target=x86_64-unknown-linux-musl ;;
  Linux-aarch64 | Linux-arm64) target=aarch64-unknown-linux-musl ;;
  Darwin-arm64) target=aarch64-apple-darwin ;;
  Darwin-x86_64) target=x86_64-apple-darwin ;;
  *) die "no prebuilt binary for $(uname -s) $(uname -m); build it with: cargo install --git https://github.com/$REPO" ;;
esac
asset="rc-monitor-$target.tar.gz"

command -v curl >/dev/null || die "curl is required"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

token="${GITHUB_TOKEN:-${GH_TOKEN:-}}"
if [ -z "$token" ]; then
  if [ "$VERSION" = latest ]; then base="https://github.com/$REPO/releases/latest/download"
  else base="https://github.com/$REPO/releases/download/$VERSION"; fi
  for name in "$asset" "$asset.sha256"; do
    curl -fsSL "$base/$name" -o "$tmp/$name" || die "could not download $base/$name"
  done
else
  # Private repo: release assets are only reachable through the API.
  if [ "$VERSION" = latest ]; then api="releases/latest"; else api="releases/tags/$VERSION"; fi
  curl -fsSL -H "Authorization: Bearer $token" -H "Accept: application/vnd.github+json" \
    "https://api.github.com/repos/$REPO/$api" -o "$tmp/release.json" ||
    die "could not read release $VERSION of $REPO (does the token have access?)"
  for name in "$asset" "$asset.sha256"; do
    # Each asset object lists its API "url" before its "name".
    url=$(awk -v want="\"$name\"" '
      /"url": *"[^"]*\/releases\/assets\// { u = $0; sub(/.*"url": *"/, "", u); sub(/".*/, "", u) }
      /"name": *"/ { n = $0; sub(/.*"name": *"/, "\"", n); sub(/",? *$/, "\"", n); if (n == want && u != "") { print u; exit } }
    ' "$tmp/release.json")
    [ -n "$url" ] || die "release $VERSION has no $name"
    curl -fsSL -H "Authorization: Bearer $token" -H "Accept: application/octet-stream" "$url" -o "$tmp/$name" ||
      die "download of $name failed"
  done
fi

cd "$tmp"
if command -v sha256sum >/dev/null; then
  sha256sum -c "$asset.sha256" >/dev/null || die "checksum mismatch for $asset"
else
  shasum -a 256 -c "$asset.sha256" >/dev/null || die "checksum mismatch for $asset"
fi
tar -xzf "$asset"
mkdir -p "$BIN_DIR"
# Install via a temp file and rename, so a running rc-monitor is not disturbed.
cp rc-monitor "$BIN_DIR/.rc-monitor.new"
chmod 755 "$BIN_DIR/.rc-monitor.new"
mv -f "$BIN_DIR/.rc-monitor.new" "$BIN_DIR/rc-monitor"

say "installed $("$BIN_DIR/rc-monitor" --version) to $BIN_DIR/rc-monitor"
case ":$PATH:" in
  *":$BIN_DIR:"*) ;;
  *) say "note: $BIN_DIR is not on your PATH; add it in your shell profile" ;;
esac
