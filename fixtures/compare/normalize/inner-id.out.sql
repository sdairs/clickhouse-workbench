CREATE MATERIALIZED VIEW mart.mv_rollup TO mart.`.inner_id.mv_rollup`
(
    `h` DateTime,
    `c` UInt64
)
AS SELECT
    h,
    sum(c) AS c
FROM mart.`.inner_id.mv_rollup`
GROUP BY h
