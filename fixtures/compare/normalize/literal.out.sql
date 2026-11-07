CREATE VIEW analytics.v_legacy
(
    `analytics_prod.legacy` String
)
AS SELECT payload AS `analytics_prod.legacy`
FROM `analytics`.events
WHERE source = 'analytics_prod.events'
