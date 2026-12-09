#!/bin/sh
# Regenerate docs/screenshots/*.png from --demo data (no real sessions shown).
# Needs ImageMagick with SVG support (librsvg) and, for the intended look,
# the JetBrains Mono (Nerd Font Mono) font.
set -eu
cd "$(dirname "$0")/.."
cargo build --release --quiet
bin=target/release/rc-monitor
out=docs/screenshots
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir -p "$out"

png() { magick -density 192 -background none "$1" -depth 8 "$2"; }

"$bin" --demo --preview 150x32 --svg "$tmp/wide.svg"
"$bin" --demo --preview 46x32 --page overview --svg "$tmp/p1.svg"
RC_PREVIEW_DETAIL=1 "$bin" --demo --preview 46x32 --page agents --svg "$tmp/p2.svg"
"$bin" --demo --preview 46x32 --page system --svg "$tmp/p3.svg"
for f in wide p1 p2 p3; do png "$tmp/$f.svg" "$tmp/$f.png"; done

cp "$tmp/wide.png" "$out/wide.png"
magick "$tmp/p1.png" "$tmp/p2.png" "$tmp/p3.png" -background none -splice 48x0 +append -chop 48x0 +repage "$out/phone.png"
echo "wrote $out/wide.png $out/phone.png"
