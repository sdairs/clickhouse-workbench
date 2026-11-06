#!/usr/bin/env bash
# The full check (design/06-swarm-playbook.md): fmt, clippy, tests, then every scene's snapshot.
#   scripts/check.sh [--no-snap] [--only PREFIX]
# Runs from any cwd; exits with the first failing step's status.
set -euo pipefail

snap=1
only=()
while [[ $# -gt 0 ]]; do
    case "$1" in
        --no-snap) snap=0 ;;
        --only)
            [[ $# -ge 2 ]] || { echo "check.sh: --only needs a prefix" >&2; exit 2; }
            only=(--only "$2")
            shift
            ;;
        *) echo "usage: scripts/check.sh [--no-snap] [--only PREFIX]" >&2; exit 2 ;;
    esac
    shift
done

cd "$(dirname "${BASH_SOURCE[0]}")/.."

step() { echo "==> $*" >&2; "$@"; }

step cargo fmt --all --check
step cargo clippy --workspace --all-targets -- -D warnings
step cargo test --workspace
if [[ $snap -eq 1 ]]; then
    step cargo run -p wb-app --release -- --snap-all target/snaps/all ${only[@]+"${only[@]}"}
fi
