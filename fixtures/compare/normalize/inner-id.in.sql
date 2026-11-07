CREATE MATERIALIZED VIEW mart.mv_rollup TO mart.`.inner_id.0f1e2d3c-4b5a-4968-8776-655443322110`
(
    `h` DateTime,
    `c` UInt64
)
AS SELECT
    h,
    sum(c) AS c
FROM mart.`.inner_id.0f1e2d3c-4b5a-4968-8776-655443322110`
GROUP BY h
