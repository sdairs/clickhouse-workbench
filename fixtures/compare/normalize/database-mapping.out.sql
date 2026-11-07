CREATE MATERIALIZED VIEW analytics.mv_geo TO analytics.events_geo
(
    `ts` DateTime,
    `region` String
)
AS SELECT
    ts,
    dictGet('analytics.dict_geo', 'region', tuple(country)) AS region
FROM analytics.events
