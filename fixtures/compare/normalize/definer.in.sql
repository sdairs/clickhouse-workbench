CREATE MATERIALIZED VIEW raw.rmv_daily
REFRESH EVERY 1 HOUR TO raw.daily
(
    `d` Date,
    `c` UInt64
)
DEFINER = alice SQL SECURITY DEFINER
AS SELECT
    toDate(ts) AS d,
    count() AS c
FROM raw.events
GROUP BY d
