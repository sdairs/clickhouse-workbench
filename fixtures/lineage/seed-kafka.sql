-- WB-034: run after seed.sql for kafka-mv-chain.json. Kafka DDL needs no broker; `.invalid` never resolves.
CREATE TABLE raw.kafka_events (ts DateTime, user_id UInt64, country String, payload String) ENGINE = Kafka
SETTINGS kafka_broker_list = 'kafka.invalid:9092', kafka_topic_list = 'events', kafka_group_name = 'ch-events',
  kafka_format = 'JSONEachRow';
CREATE MATERIALIZED VIEW raw.mv_kafka TO raw.events_in AS SELECT * FROM raw.kafka_events;
