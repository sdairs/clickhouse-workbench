-- ClickHouse Workbench migration (generated, not run)
-- Runs on: prod-eu · database shop       (LEFT)
-- Matches: local default · database shop (RIGHT, read only)
-- Compared: 2026-11-06T12:04:51Z · 19 objects · 17
--   differences · 1 expected difference + database engine
--   ignored
-- Nothing in this file has been run. Review every
--   statement, then run it yourself in the query tab.
-- Commented lines (UNSAFE, DROP, MANUAL, REVIEW) are
--   deliberate. Renamed columns show as add + drop.
-- Ignored as expected:
--   geo: engine: SharedMergeTree vs MergeTree, default
--     settings (expected)
--   database engine: Replicated vs Atomic

-- ---- Tables ----

CREATE TABLE IF NOT EXISTS shop.countries
(
    `code` String,
    `name` String
)
ENGINE = MergeTree
ORDER BY code;

CREATE TABLE IF NOT EXISTS shop.orders_daily
(
    `day` Date,
    `country` String,
    `country_name` String,
    `orders` UInt64
)
ENGINE = SummingMergeTree
ORDER BY (day, country, country_name);

CREATE TABLE IF NOT EXISTS shop.sessions
(
    `id` UUID,
    `user_id` UInt64,
    `started` DateTime
)
ENGINE = MergeTree
ORDER BY (user_id, started);

CREATE TABLE IF NOT EXISTS shop.top_rollup
(
    `users` UInt64,
    `revenue` Decimal(38, 2)
)
ENGINE = MergeTree
ORDER BY tuple();

CREATE TABLE IF NOT EXISTS shop.top_users
(
    `user_id` UInt64,
    `revenue` Decimal(38, 2)
)
ENGINE = MergeTree
ORDER BY user_id;

-- ---- Column changes ----

-- safe: UInt16 → UInt32
ALTER TABLE shop.orders MODIFY COLUMN user_id UInt32;

-- safe: Enum8('new' = 1, 'paid' = 2) → Enum8('new' = 1, 'paid' = 2, 'shipped' = 3)
ALTER TABLE shop.orders MODIFY COLUMN status Enum8('new' = 1, 'paid' = 2, 'shipped' = 3);

ALTER TABLE shop.orders ADD COLUMN IF NOT EXISTS note String DEFAULT '' COMMENT 'free text' CODEC(ZSTD(1)) AFTER country;

ALTER TABLE shop.orders COMMENT COLUMN region 'billing region';

-- ---- Distributed, Buffer and Merge tables ----

CREATE TABLE IF NOT EXISTS shop.sessions_buf
(
    `id` UUID,
    `user_id` UInt64,
    `started` DateTime
)
ENGINE = Buffer('shop', 'sessions', 1, 10, 100, 10000, 1000000, 10000000, 100000000);

CREATE TABLE IF NOT EXISTS shop.sessions_dist
(
    `id` UUID,
    `user_id` UInt64,
    `started` DateTime
)
ENGINE = Distributed('default', 'shop', 'sessions', rand());

CREATE TABLE IF NOT EXISTS shop.sessions_all
(
    `id` UUID,
    `user_id` UInt64,
    `started` DateTime
)
ENGINE = Merge('shop', '^sessions_(buf|dist)$');

-- ---- Dictionaries ----

CREATE DICTIONARY IF NOT EXISTS shop.dict_country
(
    `code` String,
    `name` String
)
PRIMARY KEY code
SOURCE(CLICKHOUSE(TABLE 'countries' DB 'shop'))
LIFETIME(MIN 0 MAX 300)
LAYOUT(COMPLEX_KEY_HASHED());

-- ---- Materialized views ----

CREATE MATERIALIZED VIEW IF NOT EXISTS shop.mv_orders_daily TO shop.orders_daily
(
    `day` Date,
    `country` LowCardinality(String),
    `country_name` String,
    `orders` UInt64
)
AS SELECT
    toDate(ts) AS day,
    country,
    dictGet('shop.dict_country', 'name', tuple(country)) AS country_name,
    count() AS orders
FROM shop.orders
GROUP BY
    day,
    country,
    country_name;
-- Backfill (optional, once, after the view exists: it only sees new inserts):
-- INSERT INTO shop.orders_daily
-- SELECT
--     toDate(ts) AS day,
--     country,
--     dictGet('shop.dict_country', 'name', tuple(country)) AS country_name,
--     count() AS orders
-- FROM shop.orders
-- GROUP BY
--     day,
--     country,
--     country_name;

CREATE MATERIALIZED VIEW IF NOT EXISTS shop.rmv_top
REFRESH EVERY 1 HOUR TO shop.top_users
(
    `user_id` UInt32,
    `revenue` Decimal(38, 2)
)
SQL SECURITY DEFINER
AS SELECT
    user_id,
    sum(amount) AS revenue
FROM shop.orders
GROUP BY user_id
ORDER BY revenue DESC
LIMIT 100;

CREATE MATERIALIZED VIEW IF NOT EXISTS shop.rmv_a_rollup
REFRESH EVERY 1 HOUR DEPENDS ON shop.rmv_top TO shop.top_rollup
(
    `users` UInt64,
    `revenue` Decimal(38, 2)
)
SQL SECURITY DEFINER
AS SELECT
    count() AS users,
    sum(revenue) AS revenue
FROM shop.top_users;

-- ---- Views ----

CREATE VIEW IF NOT EXISTS shop.v_paid
(
    `id` UInt64,
    `user_id` UInt32,
    `amount` Decimal(18, 2)
)
AS SELECT
    id,
    user_id,
    amount
FROM shop.orders
WHERE status = 'paid';

-- ---- Not run: UNSAFE, DROP, MANUAL and REVIEW ----

-- MANUAL (ORDER BY differs; ClickHouse can't change that in place: copy into a new table and swap):
-- CREATE TABLE shop.events_new
-- (
--     `ts` DateTime,
--     `user_id` UInt64,
--     `kind` String
-- )
-- ENGINE = MergeTree
-- ORDER BY (user_id, ts);
-- INSERT INTO shop.events_new (ts, user_id, kind) SELECT ts, user_id, kind FROM shop.events;
-- EXCHANGE TABLES shop.events AND shop.events_new;
-- Once checked, shop.events_new holds the old rows: DROP TABLE shop.events_new;

-- UNSAFE (inserts are not captured while the view is missing): DROP VIEW shop.mv_land;
-- CREATE MATERIALIZED VIEW shop.mv_land TO shop.events
-- (
--     `ts` DateTime,
--     `user_id` UInt64,
--     `kind` String
-- )
-- AS SELECT
--     ts,
--     user_id,
--     kind
-- FROM shop.events_in
-- WHERE kind != '';

-- DROP (only on left): DROP TABLE shop.old_events;

-- UNSAFE (Float64 → Decimal(18, 2) is not on the safe list): ALTER TABLE shop.orders MODIFY COLUMN amount Decimal(18, 2);

-- DROP (only on left): ALTER TABLE shop.orders DROP COLUMN legacy_flag;

-- UNSAFE (MODIFY TTL can rewrite every part): ALTER TABLE shop.orders MODIFY TTL ts + toIntervalDay(90);

-- REVIEW: ALTER TABLE shop.orders MODIFY SETTING merge_with_ttl_timeout = 3600;
