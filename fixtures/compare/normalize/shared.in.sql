CREATE TABLE raw.events
(
    `ts` DateTime,
    `user_id` UInt64,
    `country` String,
    `payload` String
)
ENGINE = SharedMergeTree('/clickhouse/tables/{uuid}/{shard}', '{replica}')
ORDER BY ts
SETTINGS index_granularity = 8192, storage_policy = 's3_with_keeper'
