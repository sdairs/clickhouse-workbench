CREATE TABLE raw.logs
(
    `line` String
)
ENGINE = MergeTree
ORDER BY tuple()
SETTINGS min_bytes_for_wide_part = 0
