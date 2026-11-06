-- WB-034 lineage seed schema. Run against a throwaway server only; every host is `.invalid`, so captured
-- fixtures hold no real hostnames.
--   cp workbench/fixtures/lineage/seed-cluster.xml ~/.clickhouse/configs/
--   clickhousectl local clickhouse start lineage-seed --tcp-port 19000 --config seed-cluster
--   clickhousectl local client lineage-seed --queries-file workbench/fixtures/lineage/seed.sql
--   workbench/scripts/capture-lineage-fixture.sh lineage-seed workbench/fixtures/lineage/seed-26.9.json
CREATE DATABASE raw;
CREATE DATABASE mart;
CREATE TABLE raw.events_in (ts DateTime, user_id UInt64, country String, payload String) ENGINE = Null;
CREATE TABLE raw.events (ts DateTime, user_id UInt64, country String, payload String) ENGINE = MergeTree ORDER BY ts;
CREATE MATERIALIZED VIEW raw.mv_land TO raw.events AS SELECT * FROM raw.events_in;
CREATE TABLE raw.geo (country String, region String) ENGINE = MergeTree ORDER BY country;
CREATE DICTIONARY raw.dict_geo (country String, region String) PRIMARY KEY country
  SOURCE(CLICKHOUSE(TABLE 'geo' DB 'raw')) LIFETIME(300) LAYOUT(COMPLEX_KEY_HASHED());
CREATE TABLE mart.events_geo (ts DateTime, country String, region String) ENGINE = MergeTree ORDER BY ts;
CREATE MATERIALIZED VIEW raw.mv_geo TO mart.events_geo AS
  SELECT ts, country, dictGet('raw.dict_geo', 'region', tuple(country)) AS region FROM raw.events_in;
-- implicit inner table `.inner_id.<uuid>`
CREATE MATERIALIZED VIEW mart.mv_hourly ENGINE = SummingMergeTree ORDER BY h AS
  SELECT toStartOfHour(ts) AS h, count() AS c FROM raw.events GROUP BY h;
CREATE TABLE mart.daily (d Date, c UInt64) ENGINE = MergeTree ORDER BY d;
CREATE MATERIALIZED VIEW mart.rmv_daily REFRESH EVERY 1 HOUR TO mart.daily AS
  SELECT toDate(ts) AS d, count() AS c FROM raw.events GROUP BY d;
CREATE TABLE raw.logs (line String) ENGINE = MergeTree ORDER BY tuple();
-- fails on refresh: gives an exception row in system.view_refreshes
CREATE MATERIALIZED VIEW raw.rmv_s3 REFRESH EVERY 1 DAY TO raw.logs AS
  SELECT line FROM s3('https://wb-fixtures.invalid/logs/*.csv', NOSIGN, 'CSV', 'line String');
CREATE TABLE raw.events_dist AS raw.events ENGINE = Distributed(wb_local, raw, events, rand());
CREATE TABLE raw.events_buf AS raw.events ENGINE = Buffer(raw, events, 1, 10, 100, 10000, 1000000, 10000000, 100000000);
CREATE TABLE raw.events_all AS raw.events ENGINE = Merge(raw, '^events$|^events_old$');
CREATE VIEW mart.v_by_country AS SELECT country, count() AS n FROM raw.events GROUP BY country;
CREATE TABLE raw.pg_users (id UInt64, name String)
  ENGINE = PostgreSQL('pg.invalid:5432', 'app', 'users', 'app', 'not-a-secret', 'public');
CREATE TABLE mart.orphan (x UInt64) ENGINE = MergeTree ORDER BY x;
CREATE MATERIALIZED VIEW mart.mv_orphan TO mart.orphan AS SELECT user_id AS x FROM raw.events_in;
-- dangling target
DROP TABLE mart.orphan;
