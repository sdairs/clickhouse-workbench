#!/usr/bin/env bash
# Sync ClickHouse Workbench into an OrbStack VM and run checks/commands there.
# Preserves ~/clickhouse-workbench/target/ and .git/ inside the VM for fast incremental builds.
#
# Usage:
#   scripts/vm-check.sh                  # sync + fmt, clippy, cargo test --workspace
#   scripts/vm-check.sh --sync-only      # sync only
#   scripts/vm-check.sh -- <cmd...>      # sync + run <cmd...> in ~/clickhouse-workbench
#
# Override VM name with WB_VM (default: workbench-dev).
set -euo pipefail

WB_VM="${WB_VM:-workbench-dev}"
REMOTE_DIR="clickhouse-workbench"

usage() {
    cat >&2 <<'USAGE'
usage:
  scripts/vm-check.sh                  sync + fmt, clippy, test in $WB_VM
  scripts/vm-check.sh --sync-only      sync files only
  scripts/vm-check.sh -- <cmd...>      sync + run <cmd...> in ~/clickhouse-workbench
USAGE
}

sync_only=0
custom_cmd=()

if [[ $# -gt 0 ]]; then
    case "$1" in
        --sync-only)
            [[ $# -eq 1 ]] || { usage; exit 2; }
            sync_only=1
            ;;
        --)
            shift
            [[ $# -gt 0 ]] || { echo "vm-check.sh: -- requires a command" >&2; usage; exit 2; }
            custom_cmd=("$@")
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "vm-check.sh: unknown argument: $1" >&2
            usage
            exit 2
            ;;
    esac
fi

command -v orb >/dev/null 2>&1 || { echo "vm-check.sh: orb not found on PATH (install OrbStack)" >&2; exit 1; }
orb info "$WB_VM" >/dev/null 2>&1 || { echo "vm-check.sh: OrbStack VM '$WB_VM' not found (set WB_VM to override)" >&2; exit 1; }

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "==> syncing $REPO_ROOT -> $WB_VM:~/$REMOTE_DIR" >&2
(
    cd "$REPO_ROOT"
    COPYFILE_DISABLE=1 tar \
        --no-xattrs \
        --no-mac-metadata \
        --exclude='./.git' \
        --exclude='./target' \
        --exclude='.DS_Store' \
        -cf - .
) | orb -m "$WB_VM" bash -c '
set -euo pipefail
dest="$HOME/$1"
stage="$(mktemp -d "$HOME/.${1}-sync.XXXXXX")"
trap '\''rm -rf "$stage"'\'' EXIT

tar -xf - -C "$stage" --no-same-owner --warning=no-unknown-keyword

mkdir -p "$dest"
find "$dest" -mindepth 1 -maxdepth 1 ! -name '\''target'\'' ! -name '\''.git'\'' -exec rm -rf {} +
find "$stage" -mindepth 1 -maxdepth 1 -exec mv -t "$dest" -- {} +
' _ "$REMOTE_DIR"

if [[ $sync_only -eq 1 ]]; then
    exit 0
fi

if [[ ${#custom_cmd[@]} -gt 0 ]]; then
    echo "==> [$WB_VM] ${custom_cmd[*]}" >&2
    orb -m "$WB_VM" bash -lc '
        set -euo pipefail
        [ -f "$HOME/.devvm-env" ] && . "$HOME/.devvm-env"
        cd "$HOME/$1"
        shift
        exec "$@"
    ' _ "$REMOTE_DIR" "${custom_cmd[@]}"
else
    orb -m "$WB_VM" bash -ls -- "$REMOTE_DIR" <<'CHECK_EOF'
set -euo pipefail
[ -f "$HOME/.devvm-env" ] && . "$HOME/.devvm-env"
cd "$HOME/$1"

step() { echo "==> $*" >&2; "$@"; }

step cargo fmt --all --check
step cargo clippy --workspace --all-targets -- -D warnings
step cargo test --workspace
CHECK_EOF
fi
