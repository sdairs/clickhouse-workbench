CREATE TABLE raw.users
(
    `id` UInt64,
    `name` String,
    `ver` UInt32
)
ENGINE = ReplicatedReplacingMergeTree('/clickhouse/tables/0f1e2d3c-4b5a-4968-8776-655443322110/{shard}', '{replica}', ver)
ORDER BY id
SETTINGS index_granularity = 8192
