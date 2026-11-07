CREATE TABLE raw.sessions
(
    `id` UInt64,
    `state` String
)
ENGINE = KeeperMap('/keeper_map/{uuid}/sessions')
PRIMARY KEY id
COMMENT 'session 6a1c9d3e-0b2f-4c5d-8e7f-1a2b3c4d5e6f stays'
