CREATE MATERIALIZED VIEW analytics_prod.mv_geo TO analytics_prod.events_geo
(
    `ts` DateTime,
    `region` String
)
AS SELECT
    ts,
    dictGet('analytics_prod.dict_geo', 'region', tuple(country)) AS region
FROM analytics_prod.events
