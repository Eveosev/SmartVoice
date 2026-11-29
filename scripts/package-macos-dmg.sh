#!/usr/bin/env bash
# Package a native Tauri macOS bundle without modifying the original app.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
if [[ $# -eq 0 ]]; then
  cd "$root"
  # Keep the CMake cache separate from development builds using -mcpu=native.
  export CARGO_TARGET_DIR="$root/target/macos-dmg"
  export GGML_NATIVE=OFF
  if [[ "$(uname -m)" == arm64 ]]; then
    export GGML_CPU_ARM_ARCH=armv8.2-a
  fi
  export MACOSX_DEPLOYMENT_TARGET=13.3
  export CARGO_PROFILE_RELEASE_STRIP=none
  version="${SMARTVOICE_VERSION:-$(node -p "require('./apps/desktop/src-tauri/tauri.conf.json').version")}"
  [[ "$version" =~ ^[0-9A-Za-z.+-]+$ ]]
  config="$(node -e 'console.log(JSON.stringify({version:process.argv[1],bundle:{macOS:{minimumSystemVersion:process.env.MACOSX_DEPLOYMENT_TARGET}}}))' "$version")"
  npm run tauri -w @smartvoice/desktop -- build --ci --bundles app --config "$config"
  app="$CARGO_TARGET_DIR/release/bundle/macos/SmartVoice.app"
else
  app="$1"
fi
out="${2:-$root/target/release/bundle/dmg}"
info="$app/Contents/Info.plist"
plist=/usr/libexec/PlistBuddy
[[ "$("$plist" -c 'Print :CFBundleIdentifier' "$info")" == dev.smartvoice.app ]]
version="$("$plist" -c 'Print :CFBundleShortVersionString' "$info")"
[[ "$version" =~ ^[0-9A-Za-z.+-]+$ ]]
arch="$(lipo -archs "$app/Contents/MacOS/smartvoice-desktop")"
case "$arch" in
  arm64|x86_64) ;;
  "x86_64 arm64"|"arm64 x86_64") arch=universal ;;
  *) echo "Unknown binary architecture: $arch" >&2; exit 1 ;;
esac

mkdir -p "$out"
out="$(cd "$out" && pwd)"
stage="$(mktemp -d "$out/.smartvoice-dmg.XXXXXX")"
trap 'rm -rf "$stage"' EXIT
payload="$stage/volume"
mkdir -p "$payload/Licenses"
ditto --noqtn "$app" "$payload/SmartVoice.app"
ln -s /Applications "$payload/Applications"
cp "$root/LICENSE" "$root/THIRD_PARTY.md" "$payload/Licenses/"
# On Apple Silicon a local test binary needs a valid structural signature.
# Preserve any existing certificate signature; seal bare developer builds ad hoc.
signature="$(codesign -dv --verbose=2 "$payload/SmartVoice.app" 2>&1 || true)"
if ! grep -q '^Authority=' <<< "$signature"; then
  strip -x "$payload/SmartVoice.app/Contents/MacOS/smartvoice-desktop"
  codesign --force --sign - --identifier dev.smartvoice.app "$payload/SmartVoice.app"
fi
codesign --verify --deep --strict "$payload/SmartVoice.app"

name="SmartVoice-$version-macOS-$arch.dmg"
# Create the HFS+ filesystem directly, including the Applications symlink.
# This also works on build hosts without a writable mounted disk image.
hdiutil makehybrid -hfs -hfs-volume-name SmartVoice -o "$stage/filesystem.dmg" "$payload"
hdiutil convert "$stage/filesystem.dmg" -format UDZO -o "$stage/$name"
hdiutil verify "$stage/$name"
(cd "$stage" && shasum -a 256 "$name" > "$name.sha256")
mv "$stage/$name" "$stage/$name.sha256" "$out/"
echo "$out/$name"
