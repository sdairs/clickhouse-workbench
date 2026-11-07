CREATE TABLE raw.events
(
    `ts` DateTime,
    `user_id` UInt64,
    `country` String,
    `payload` String
)
ENGINE = MergeTree
ORDER BY ts
