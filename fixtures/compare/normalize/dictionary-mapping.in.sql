CREATE DICTIONARY analytics_prod.dict_geo
(
    `country` String,
    `region` String
)
PRIMARY KEY country
SOURCE(CLICKHOUSE(TABLE 'geo' DB 'analytics_prod'))
LIFETIME(MIN 0 MAX 300)
LAYOUT(COMPLEX_KEY_HASHED())
