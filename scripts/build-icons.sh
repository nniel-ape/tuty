#!/bin/sh
# Render each macOS representation directly from SVG at its native pixel size.
set -eu
cd "$(dirname "$0")/../crates/tuty-app/assets"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

for name in Plum Orange; do
    icons="$work/$name.iconset"
    mkdir "$icons"
    for size in 16 32 128 256 512; do
        for scale in 1 2; do
            pixels=$((size * scale))
            suffix=""
            if [ "$scale" = 2 ]; then suffix="@2x"; fi
            png="$icons/icon_${size}x${size}$suffix.png"
            # Snap pane edges to whole pixels on the two smallest grids.
            sed "s/1024/$pixels/g" "$name.svg" > "$work/source.svg"
            case "$pixels" in
                16) sed 's/x="14"/x="12"/;s/width="10"/width="12"/;s/x="27"/x="28"/;s/width="23"/width="24"/;s/y="19"/y="20"/g;s/height="26"/height="24"/g' "$work/source.svg" ;;
                32) sed 's/x="27"/x="28"/;s/width="23"/width="22"/;s/y="19"/y="20"/g;s/height="26"/height="24"/g' "$work/source.svg" ;;
                *) cat "$work/source.svg" ;;
            esac > "$work/icon.svg"
            sips -s format png "$work/icon.svg" --out "$png" >/dev/null
        done
    done
    iconutil -c icns "$icons" -o "$work/$name.icns"
    cp "$icons/icon_512x512@2x.png" "$name.png"
    cp "$work/$name.icns" "$name.icns"
done
