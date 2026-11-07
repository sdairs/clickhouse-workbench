CREATE TABLE raw.users
(
    `id` UInt64,
    `name` String,
    `ver` UInt32
)
ENGINE = ReplacingMergeTree(ver)
ORDER BY id
