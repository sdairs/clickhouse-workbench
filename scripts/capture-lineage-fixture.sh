#!/usr/bin/env bash
# Capture a WB-034 lineage fixture from a local server (issues/WB-034-lineage-extraction.md).
#   scripts/capture-lineage-fixture.sh <server> <out.json>
# Run from the clickhousectl project directory that owns <server> (a scratch project under
# workbench/target/scratch/, never a real one). Runs WB-035's lineage queries through
# `clickhousectl local client <server> -q "… FORMAT JSONEachRow"`, assembles one JSON object with keys
# captured_with, server, databases, tables, dictionaries, view_refreshes, clickpipes, and replaces every UUID
# with a stable fake (00000000-0000-4000-8000-00000000000N by order of appearance, also inside names such as
# `.inner_id.<uuid>`). Exception stack traces are cut. Local servers have no ClickPipes, so `clickpipes` is always [].
set -euo pipefail

[[ $# -eq 2 ]] || { echo "usage: scripts/capture-lineage-fixture.sh <server> <out.json>" >&2; exit 2; }
server=$1
out=$2
chctl=${CLICKHOUSECTL:-clickhousectl}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

q() {
    "$chctl" local client "$server" -q "$1 SETTINGS output_format_json_quote_64bit_integers = 0 FORMAT JSONEachRow"
}

excluded="('system', 'INFORMATION_SCHEMA', 'information_schema')"
targets=$(q "SELECT name FROM system.columns WHERE database = 'system' AND table = 'tables'
             AND name IN ('target_database', 'target_table')" | jq -s 'length')
target_cols=""
if [[ $targets -eq 2 ]]; then target_cols="target_database, target_table,"; fi

q "SELECT version() AS version" | jq -s '{version: .[0].version, cloud: false}' > "$tmp/server.json"
q "SELECT name, engine, engine_full FROM system.databases WHERE name NOT IN $excluded ORDER BY name" \
    | jq -s . > "$tmp/databases.json"
q "SELECT database, name, toString(uuid) AS uuid, engine, engine_full, create_table_query, as_select,
          dependencies_database, dependencies_table, loading_dependencies_database, loading_dependencies_table,
          $target_cols
          total_rows, total_bytes, toString(metadata_modification_time) AS metadata_modification_time, comment
   FROM system.tables
   WHERE database NOT IN $excluded AND NOT is_temporary
   ORDER BY database, name" | jq -s . > "$tmp/tables.json"
q "SELECT database, name, toString(status) AS status, origin, type, source, last_exception, element_count
   FROM system.dictionaries ORDER BY database, name" | jq -s 'map(.last_exception |= sub("(?s),? ?Stack trace.*"; ""))' > "$tmp/dictionaries.json"
q "SELECT database, view, toString(status) AS status, toString(last_success_time) AS last_success_time,
          toString(next_refresh_time) AS next_refresh_time, exception
   FROM system.view_refreshes ORDER BY database, view" | jq -s 'map(.exception |= sub("(?s),? ?Stack trace.*"; ""))' > "$tmp/view_refreshes.json"

version=$(jq -r .version "$tmp/server.json")
jq -n --arg cw "clickhousectl local client (scripts/capture-lineage-fixture.sh), ClickHouse $version" \
    --slurpfile server "$tmp/server.json" --slurpfile databases "$tmp/databases.json" \
    --slurpfile tables "$tmp/tables.json" --slurpfile dictionaries "$tmp/dictionaries.json" \
    --slurpfile refreshes "$tmp/view_refreshes.json" \
    '{captured_with: $cw, server: $server[0], databases: $databases[0], tables: $tables[0],
      dictionaries: $dictionaries[0], view_refreshes: $refreshes[0], clickpipes: []}' > "$tmp/raw.json"

# Stable fake UUIDs by order of appearance; the nil UUID stays as it is.
perl -0pe '
    my %seen; my $n = 0;
    s{\b([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})\b}{
        $1 eq "00000000-0000-0000-0000-000000000000" ? $1
            : ($seen{$1} //= sprintf("00000000-0000-4000-8000-%012d", ++$n))
    }ge
' "$tmp/raw.json" | jq . > "$out"
echo "wrote $out" >&2
