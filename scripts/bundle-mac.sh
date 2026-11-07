#!/usr/bin/env bash
# Builds "ClickHouse Workbench.app" (WB-050) with Rune's scripts/mac-app.
#   scripts/bundle-mac.sh [--install] [--zip]
#
# 1. cargo build --release -p wb-app (binary chwb; CARGO_TARGET_DIR is honoured).
# 2. Renders the placeholder icon (scene app-icon) to target/bundle/icon-1024.png, then sips the
#    iconset sizes and iconutil -> target/bundle/AppIcon.icns.
# 3. --install: Rune's scripts/mac-app stages the bundle, signs it AD HOC (MAC_APP_SIGN is
#    cleared: never a real identity, never notarized), installs it to
#    ~/Applications/ClickHouse Workbench.app and waits for Rune's ready receipt. Without
#    --install it stops after step 2 and prints that command.
# 4. --zip (needs --install, or an installed bundle): ditto the installed bundle to
#    target/bundle/ClickHouse-Workbench.zip.
#
# Everything this script writes is under workbench/target/ (and ~/Applications with --install).
set -euo pipefail

NAME="ClickHouse Workbench"
ID="com.clickhouse.workbench"
EXE="chwb"

install=0
zip=0
for arg in "$@"; do
    case "$arg" in
        --install) install=1 ;;
        --zip) zip=1 ;;
        -h | --help)
            sed -n '2,15p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "usage: scripts/bundle-mac.sh [--install] [--zip]" >&2
            exit 2
            ;;
    esac
done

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
zipfile="$out/ClickHouse-Workbench.zip"

step() { echo "==> $*" >&2; "$@"; }

mkdir -p "$out"

# 1. The binary.
step cargo build --release -p wb-app

# 2. The icon: 1024 px from the scene, then every iconset size.
png="$out/icon-1024.png"
step "$bin" --snap "$png" --scene app-icon --size 512x512 --scale 2
iconset="$out/AppIcon.iconset"
rm -rf "$iconset"
mkdir -p "$iconset"
for size in 16 32 128 256 512; do
    double=$((size * 2))
    sips -z "$size" "$size" "$png" --out "$iconset/icon_${size}x${size}.png" >/dev/null
    sips -z "$double" "$double" "$png" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
done
step iconutil -c icns "$iconset" -o "$icon"

# 3. Rune's installer, from the pinned checkout cargo resolved.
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
cmd=("$mac_app" --name "$NAME" --id "$ID" --exe "$EXE" --bin "$bin" --icon "$icon")

if [[ $install -eq 0 ]]; then
    echo "Icon: $icon"
    echo "To install (ad hoc signed) to ~/Applications, run scripts/bundle-mac.sh --install, or:"
    printf '  env -u MAC_APP_SIGN'
    printf ' %q' "${cmd[@]}"
    printf '\n'
    if [[ $zip -eq 1 && ! -d "$app" ]]; then
        echo "bundle-mac.sh: --zip needs an installed bundle; add --install" >&2
        exit 2
    fi
else
    # Ad hoc only: a real MAC_APP_SIGN identity is never used here.
    step env -u MAC_APP_SIGN "${cmd[@]}"
fi

# 4. A zip a colleague can unpack.
if [[ $zip -eq 1 ]]; then
    rm -f "$zipfile"
    step ditto -c -k --keepParent "$app" "$zipfile"
    cat <<EOF
Zipped: $zipfile
It is ad hoc signed and not notarized, so Gatekeeper blocks a downloaded copy. On the other Mac,
unzip it into ~/Applications, then either right-click the app and choose Open (once), or run:
  xattr -dr com.apple.quarantine ~/Applications/"$NAME".app
EOF
fi
