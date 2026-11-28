#!/usr/bin/env bash
# Builds "ClickHouse Workbench.app" (WB-050).
#   scripts/bundle-mac.sh [--ci] [--install] [--zip]
#
# 1. cargo build --release -p wb-app -p wb-bridge (binaries: chwb, wb-bridge-stdio, wb-bridge-hook;
#    CARGO_TARGET_DIR is honoured).
# 2. Renders the placeholder icon (scene app-icon) to target/bundle/icon-1024.png, then sips the
#    iconset sizes and iconutil -> target/bundle/AppIcon.icns. If the snapshot fails (e.g. a
#    headless macOS runner without GPU/display), logs a warning and continues without an icon.
# 3. --ci: headless build for CI (never launches the app or touches ~/Applications). Stages
#    target/bundle/ClickHouse Workbench.app directly with chwb, wb-bridge-stdio, wb-bridge-hook,
#    Info.plist, and AppIcon.icns (when rendered), then ad-hoc signs it.
#    --install: Rune's scripts/mac-app stages the bundle, signs it AD HOC (MAC_APP_SIGN is
#    cleared: never a real identity, never notarized), installs it to
#    ~/Applications/ClickHouse Workbench.app and waits for Rune's ready receipt; then copies
#    wb-bridge-stdio and wb-bridge-hook into Contents/MacOS/ and re-signs ad hoc. Without
#    --ci or --install it stops after step 2 and prints that command.
# 4. --zip: ditto the staged (--ci) or installed (--install / existing ~/Applications) bundle to
#    target/bundle/ClickHouse-Workbench.zip.
#
# Everything this script writes is under workbench/target/ (and ~/Applications with --install).
set -euo pipefail

NAME="ClickHouse Workbench"
ID="com.clickhouse.workbench"
EXE="chwb"
COMPANION_BINS=("wb-bridge-stdio" "wb-bridge-hook")

usage() {
    sed -n '2,21p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

ci=0
install=0
zip=0
for arg in "$@"; do
    case "$arg" in
        --ci) ci=1 ;;
        --install) install=1 ;;
        --zip) zip=1 ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "usage: scripts/bundle-mac.sh [--ci] [--install] [--zip]" >&2
            exit 2
            ;;
    esac
done

if [[ $ci -eq 1 && $install -eq 1 ]]; then
    echo "bundle-mac.sh: --ci and --install are mutually exclusive" >&2
    exit 2
fi

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "bundle-mac.sh: macOS only (sips, iconutil, codesign, ditto)" >&2
    exit 2
fi

cd "$(dirname "${BASH_SOURCE[0]}")/.."
workbench="$(pwd)"
target="${CARGO_TARGET_DIR:-$workbench/target}"
out="$workbench/target/bundle"
bin="$target/release/$EXE"
icon="$out/AppIcon.icns"
app="$HOME/Applications/$NAME.app"
ci_app="$out/$NAME.app"
zipfile="$out/ClickHouse-Workbench.zip"

step() { echo "==> $*" >&2; "$@"; }

mkdir -p "$out"

# 1. Build chwb and the companion bridge binaries.
step cargo build --release -p wb-app -p wb-bridge

for b in "$EXE" "${COMPANION_BINS[@]}"; do
    [[ -x "$target/release/$b" ]] || {
        echo "bundle-mac.sh: expected release binary missing: $target/release/$b" >&2
        exit 1
    }
done

# 2. The icon: 1024 px from the scene, then every iconset size.
#    In --ci mode, headless macOS runners typically lack a Metal GPU and --snap can hang,
#    so skip icon rendering in --ci mode (local --install renders the icon with Metal).
png="$out/icon-1024.png"
has_icon=0
rm -f "$png" "$icon"
if [[ $ci -eq 0 ]]; then
    echo "==> $bin --snap $png --scene app-icon --size 512x512 --scale 2" >&2
    if "$bin" --snap "$png" --scene app-icon --size 512x512 --scale 2 && [[ -s "$png" ]]; then
        iconset="$out/AppIcon.iconset"
        rm -rf "$iconset"
        mkdir -p "$iconset"
        for size in 16 32 128 256 512; do
            double=$((size * 2))
            sips -z "$size" "$size" "$png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
            sips -z "$double" "$double" "$png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
        done
        step iconutil -c icns "$iconset" -o "$icon"
        has_icon=1
    else
        echo "bundle-mac.sh: warning: failed to render app icon; continuing without AppIcon.icns" >&2
    fi
fi

# 3. Stage/install the .app bundle.
bundle_to_zip="$app"

if [[ $ci -eq 1 ]]; then
    version="$(awk -F'"' '/^version[[:space:]]*=/ { print $2; exit }' "$workbench/crates/wb-app/Cargo.toml")"
    version="${version:-0.0.1}"

    rm -rf "$ci_app"
    mkdir -p "$ci_app/Contents/MacOS" "$ci_app/Contents/Resources"

    cp "$bin" "$ci_app/Contents/MacOS/$EXE"
    chmod +x "$ci_app/Contents/MacOS/$EXE"
    for b in "${COMPANION_BINS[@]}"; do
        cp "$target/release/$b" "$ci_app/Contents/MacOS/$b"
        chmod +x "$ci_app/Contents/MacOS/$b"
    done

    if [[ $has_icon -eq 1 ]]; then
        cp "$icon" "$ci_app/Contents/Resources/AppIcon.icns"
    fi

    cat > "$ci_app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleName</key>
    <string>$NAME</string>
    <key>CFBundleDisplayName</key>
    <string>$NAME</string>
    <key>CFBundleIdentifier</key>
    <string>$ID</string>
    <key>CFBundleExecutable</key>
    <string>$EXE</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$version</string>
    <key>CFBundleVersion</key>
    <string>$version</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSSupportsAutomaticGraphicsSwitching</key>
    <true/>
</dict>
</plist>
EOF

    step codesign --force --deep --sign - "$ci_app"
    bundle_to_zip="$ci_app"
    echo "Staged: $ci_app"
else
    # Rune's installer, from the pinned checkout cargo resolved.
    rune_dir="$(
        cargo metadata --format-version 1 | python3 -c '
import json, os, sys
meta = json.load(sys.stdin)
for p in meta["packages"]:
    if p["name"] == "rune":
        print(os.path.dirname(os.path.dirname(os.path.dirname(p["manifest_path"]))))
        break
else:
    sys.exit("bundle-mac.sh: no rune package in cargo metadata")
'
    )"
    mac_app="$rune_dir/scripts/mac-app"
    [[ -x "$mac_app" ]] || { echo "bundle-mac.sh: $mac_app is missing" >&2; exit 1; }
    cmd=("$mac_app" --name "$NAME" --id "$ID" --exe "$EXE" --bin "$bin")
    if [[ $has_icon -eq 1 ]]; then
        cmd+=(--icon "$icon")
    fi

    if [[ $install -eq 0 ]]; then
        if [[ $has_icon -eq 1 ]]; then
            echo "Icon: $icon"
        fi
        echo "To install (ad hoc signed) to ~/Applications, run scripts/bundle-mac.sh --install, or:"
        printf '  env -u MAC_APP_SIGN'
        printf ' %q' "${cmd[@]}"
        printf '\n'
        if [[ $zip -eq 1 && ! -d "$app" ]]; then
            echo "bundle-mac.sh: --zip needs a staged or installed bundle; add --ci or --install" >&2
            exit 2
        fi
    else
        # Ad hoc only: a real MAC_APP_SIGN identity is never used here.
        step env -u MAC_APP_SIGN "${cmd[@]}"
        for b in "${COMPANION_BINS[@]}"; do
            cp "$target/release/$b" "$app/Contents/MacOS/$b"
            chmod +x "$app/Contents/MacOS/$b"
        done
        step codesign --force --deep --sign - "$app"
    fi
fi

# 4. A zip a colleague (or CI artifact) can unpack.
if [[ $zip -eq 1 ]]; then
    rm -f "$zipfile"
    step ditto -c -k --keepParent "$bundle_to_zip" "$zipfile"
    cat <<EOF
Zipped: $zipfile
It is ad hoc signed and not notarized, so Gatekeeper blocks a downloaded copy. On the other Mac,
unzip it into ~/Applications, then either right-click the app and choose Open (once), or run:
  xattr -dr com.apple.quarantine ~/Applications/"$NAME".app
EOF
fi
