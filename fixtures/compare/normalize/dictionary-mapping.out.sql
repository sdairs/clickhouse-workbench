CREATE DICTIONARY analytics.dict_geo
(
    `country` String,
    `region` String
)
PRIMARY KEY country
SOURCE(CLICKHOUSE(TABLE 'geo' DB 'analytics'))
LIFETIME(MIN 0 MAX 300)
LAYOUT(COMPLEX_KEY_HASHED())
