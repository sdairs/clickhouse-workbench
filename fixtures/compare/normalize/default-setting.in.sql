CREATE TABLE raw.logs
(
    `line` String
)
ENGINE = MergeTree
ORDER BY tuple()
SETTINGS index_granularity = 8192, min_bytes_for_wide_part = 0
