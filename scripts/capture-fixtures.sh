#!/usr/bin/env bash
# Re-captures the local clickhousectl fixtures (WB-005) with read-only commands, then scrubs them.
#
#   capture-fixtures.sh --scratch       start servers in a scratch project, capture, stop and remove them
#   capture-fixtures.sh --project DIR   capture from DIR, a project that already has a running server
#   options: --out DIR (default workbench/fixtures/chctl)
#
# --scratch creates workbench/target/scratch/capture-<pid>/acme, runs
# `local clickhouse start default --json` and `local clickhouse start dev --json` there with the
# installed default version, stops `dev` (so the lists show a stopped server), and on exit stops
# and removes both via `trap`. Captures then run only read-only commands: `--version`,
# `local clickhouse list [--global]`, `local postgres list`, `local list`, `local which`,
# `cloud auth status` (with an empty HOME and no API-key env, so it is signed out and offline). Never any
# other Cloud command, never Postgres or Docker lifecycle. Review the diff before committing.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
workbench="$(dirname "$here")"
chctl="${CLICKHOUSECTL:-clickhousectl}"
out="$workbench/fixtures/chctl"
mode=""
project=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    --scratch) mode=scratch; shift ;;
    --project) mode=project; project="${2:?--project needs a directory}"; shift 2 ;;
    --out) out="${2:?--out needs a directory}"; shift 2 ;;
    *) echo "capture-fixtures: unknown argument $1" >&2; exit 2 ;;
  esac
done
[[ -n "$mode" ]] || { echo "usage: capture-fixtures.sh --scratch | --project DIR [--out DIR]" >&2; exit 2; }

export DO_NOT_TRACK=1
scratch="$workbench/target/scratch/capture-$$"
mkdir -p "$scratch/empty" "$scratch/home" "$out"

cleanup() {
  if [[ "$mode" == scratch && -d "$scratch/acme" ]]; then
    for name in default dev; do
      (cd "$scratch/acme" && "$chctl" local clickhouse stop "$name" --json >/dev/null 2>&1) || true
      (cd "$scratch/acme" && "$chctl" local clickhouse remove "$name" --json >/dev/null 2>&1) || true
    done
  fi
  rm -rf "$scratch"
}
trap cleanup EXIT

if [[ "$mode" == scratch ]]; then
  project="$scratch/acme"
  mkdir -p "$project"
  (cd "$project" && "$chctl" local clickhouse start default --json >/dev/null)
  (cd "$project" && "$chctl" local clickhouse start dev --json >/dev/null)
  (cd "$project" && "$chctl" local clickhouse stop dev --json >/dev/null)
fi
project="$(cd "$project" && pwd)"

# capture FILE DIR ARGS...: runs chctl in DIR, writing stdout to FILE (exit status must be 0).
capture() {
  local file="$1" dir="$2"
  shift 2
  (cd "$dir" && "$chctl" "$@") >"$out/$file"
  echo "captured $file"
}

capture version.stdout "$project" --version
capture local-clickhouse-list.empty.json "$scratch/empty" local clickhouse list --json
capture local-clickhouse-list.populated.json "$project" local clickhouse list --json
capture local-clickhouse-list-global.populated.json "$project" local clickhouse list --global --json
capture local-postgres-list.empty.json "$scratch/empty" local postgres list --json
capture local-list.json "$project" local list --json
capture local-which.json "$project" local which --json
(cd "$scratch/empty" && env -u CLICKHOUSE_CLOUD_API_KEY -u CLICKHOUSE_CLOUD_API_SECRET \
  HOME="$scratch/home" "$chctl" cloud auth status --json) >"$out/cloud-auth-status.signed-out.json"
echo "captured cloud-auth-status.signed-out.json"

# The global list sees every running server on this machine: keep only this project's.
python3 - "$out/local-clickhouse-list-global.populated.json" "$project" <<'PY'
import json, sys
path, project = sys.argv[1], sys.argv[2]
data = json.load(open(path))
data["servers"] = [s for s in data.get("servers", []) if s.get("project") == project]
data["total_servers"] = len(data["servers"])
data["total_running_servers"] = sum(1 for s in data["servers"] if s.get("running"))
open(path, "w").write(json.dumps(data, indent=2) + "\n")
PY

# The empty project's path stands in for the same project, so both scrub to /home/user/acme.
python3 "$here/scrub-fixture.py" --project "$scratch/empty" \
  "$out/local-clickhouse-list.empty.json" "$out/local-postgres-list.empty.json"
python3 "$here/scrub-fixture.py" --project "$project" \
  "$out/version.stdout" "$out/local-clickhouse-list.populated.json" \
  "$out/local-clickhouse-list-global.populated.json" "$out/local-list.json" \
  "$out/local-which.json" "$out/cloud-auth-status.signed-out.json"
python3 "$here/scrub-fixture.py" --check "$out"
echo "done: review the diff under $out"
