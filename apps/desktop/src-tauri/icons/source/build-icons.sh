#!/bin/sh
# Regenerate every app icon from the two SVGs here. Needs rsvg-convert (brew install librsvg) and Pillow.
#   app-icon.svg      rounded plate on Apple's macOS grid: macOS, Windows, Linux
#   app-icon-ios.svg  full bleed, since iOS rounds the corners itself
set -e
cd "$(dirname "$0")"
tmp=$(mktemp -d)
rsvg-convert -w 1024 app-icon.svg > "$tmp/desktop.png"
rsvg-convert -w 1024 app-icon-ios.svg > "$tmp/ios.png"
cd ../../..   # apps/desktop
npx -y pnpm@10.34.9 tauri icon "$tmp/desktop.png" > /dev/null
npx -y pnpm@10.34.9 tauri icon "$tmp/ios.png" -o "$tmp/ios-set" > /dev/null
rm -rf src-tauri/icons/android   # no Android target
set=src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset
cp "$tmp"/ios-set/ios/*.png "$set/"
# The App Store rejects app icons with an alpha channel, even a fully opaque one.
python3 - "$set" <<'PY'
import glob, sys
from PIL import Image
for p in glob.glob(sys.argv[1] + '/*.png'):
    Image.open(p).convert('RGB').save(p, optimize=True)
PY
rm -rf "$tmp"
echo "icons regenerated"
