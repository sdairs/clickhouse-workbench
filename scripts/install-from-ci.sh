#!/usr/bin/env bash
# Download the latest macOS build of ClickHouse Workbench from GitHub Actions and install it
# into ~/Applications/ClickHouse Workbench.app.
#
# Usage:
#   scripts/install-from-ci.sh [--run ID] [--no-open]
#
# Environment:
#   WB_REPO   GitHub repo in OWNER/REPO format (default: sdairs/clickhouse-workbench)
set -euo pipefail

REPO="${WB_REPO:-sdairs/clickhouse-workbench}"
WORKFLOW="build.yml"
BRANCH="main"
ARTIFACT_NAME="clickhouse-workbench-macos"
ZIP_NAME="ClickHouse-Workbench.zip"
APP_NAME="ClickHouse Workbench"

usage() {
    cat >&2 <<'USAGE'
usage: scripts/install-from-ci.sh [--run ID] [--no-open]

Options:
  --run ID     Download artifact from a specific GitHub Actions run ID
               (defaults to latest successful build.yml run on main)
  --no-open    Install the app without launching it
  -h, --help   Show this help message

Environment:
  WB_REPO      Override GitHub repository (default: sdairs/clickhouse-workbench)
USAGE
}

run_id=""
no_open=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --run)
            [[ $# -ge 2 ]] || { echo "install-from-ci.sh: --run requires a run ID" >&2; usage; exit 2; }
            run_id="$2"
            shift
            ;;
        --run=*)
            run_id="${1#--run=}"
            [[ -n "$run_id" ]] || { echo "install-from-ci.sh: --run requires a run ID" >&2; usage; exit 2; }
            ;;
        --no-open)
            no_open=1
            ;;
        -h | --help)
            usage
            exit 0
            ;;
        *)
            echo "install-from-ci.sh: unknown argument: $1" >&2
            usage
            exit 2
            ;;
    esac
    shift
done

if [[ "$(uname -s)" != "Darwin" ]]; then
    echo "install-from-ci.sh: macOS only" >&2
    exit 2
fi

command -v gh >/dev/null 2>&1 || {
    echo "install-from-ci.sh: gh CLI not found on PATH (install GitHub CLI and run 'gh auth login')" >&2
    exit 1
}

step() { echo "==> $*" >&2; "$@"; }

if [[ -z "$run_id" ]]; then
    echo "==> Finding latest successful $WORKFLOW run on $BRANCH in $REPO" >&2
    run_id="$(
        gh run list \
            --repo "$REPO" \
            --workflow "$WORKFLOW" \
            --branch "$BRANCH" \
            --status success \
            --limit 1 \
            --json databaseId \
            --jq '.[0].databaseId // empty'
    )"
    if [[ -z "$run_id" ]]; then
        echo "install-from-ci.sh: no successful '$WORKFLOW' run found on '$BRANCH' in $REPO (pass --run ID to specify one)" >&2
        exit 1
    fi
fi

echo "==> Using GitHub Actions run $run_id ($REPO)" >&2

tmp="$(mktemp -d "${TMPDIR:-/tmp}/wb-install-ci.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

step gh run download "$run_id" \
    --repo "$REPO" \
    --name "$ARTIFACT_NAME" \
    --dir "$tmp"

zip_path="$tmp/$ZIP_NAME"
if [[ ! -f "$zip_path" ]]; then
    zip_path="$(find "$tmp" -maxdepth 3 -name "$ZIP_NAME" -type f | head -n 1 || true)"
fi
[[ -f "$zip_path" ]] || {
    echo "install-from-ci.sh: $ZIP_NAME not found in artifact '$ARTIFACT_NAME'" >&2
    exit 1
}

stage="$tmp/extracted"
mkdir -p "$stage"
step ditto -x -k "$zip_path" "$stage"

staged_app="$stage/$APP_NAME.app"
[[ -d "$staged_app" ]] || {
    echo "install-from-ci.sh: expected '$APP_NAME.app' inside $ZIP_NAME" >&2
    exit 1
}

install_dir="$HOME/Applications"
target_app="$install_dir/$APP_NAME.app"
mkdir -p "$install_dir"
rm -rf "$target_app"
step mv "$staged_app" "$target_app"

echo "==> xattr -dr com.apple.quarantine $target_app" >&2
xattr -dr com.apple.quarantine "$target_app" 2>/dev/null || true

echo "Installed: $target_app"
echo "Binaries in Contents/MacOS/:"
ls -la "$target_app/Contents/MacOS/"

if [[ $no_open -eq 0 ]]; then
    step open "$target_app"
fi
