CREATE VIEW analytics_prod.v_legacy
(
    `analytics_prod.legacy` String
)
AS SELECT payload AS `analytics_prod.legacy`
FROM `analytics_prod`.events
WHERE source = 'analytics_prod.events'
