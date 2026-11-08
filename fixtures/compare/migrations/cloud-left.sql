-- ClickHouse Workbench migration (generated, not run)
-- Runs on: prod-eu · database raw       (LEFT)
-- Matches: local default · database raw (RIGHT, read only)
-- Compared: 2026-11-06T12:04:51Z · 11 objects · 1
--   difference · 3 expected differences + database engine
--   ignored
-- Nothing in this file has been run. Review every
--   statement, then run it yourself in the query tab.
-- Commented lines (UNSAFE, DROP, MANUAL, REVIEW) are
--   deliberate. Renamed columns show as add + drop.
-- Ignored as expected:
--   geo: engine: SharedMergeTree vs MergeTree, default
--     settings (expected)
--   logs: engine: SharedMergeTree vs MergeTree, default
--     settings (expected)
--   rmv_s3: definer (expected)
--   database engine: Replicated vs Atomic

-- ---- Column changes ----

-- safe: LowCardinality(String) → String
ALTER TABLE raw.events MODIFY COLUMN country String;
