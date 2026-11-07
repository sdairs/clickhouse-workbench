//! WB-038 unit checks of `wb_lineage::overlay`'s formatting and parsing helpers.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use wb_lineage::overlay::{
    Availability, PartLogRow, clock, edge_width, format_ms, format_rate, short_schedule,
    split_qualified,
};
#[test]
fn rates_format_compactly() {
    assert_eq!(format_rate(None), "—");
    assert_eq!(format_rate(Some(0.0)), "0/s");
    assert_eq!(format_rate(Some(0.4)), "<1/s");
    assert_eq!(format_rate(Some(210.2)), "210/s");
    assert_eq!(format_rate(Some(12_300.0)), "12.3k/s");
    assert_eq!(format_rate(Some(12_000.0)), "12k/s");
    assert_eq!(format_rate(Some(123_456.0)), "123k/s");
    assert_eq!(format_rate(Some(4_500_000.0)), "4.5M/s");
    assert_eq!(edge_width(None), 1.5);
    assert!((edge_width(Some(1e6)) - 5.0).abs() < 1e-6);
    assert!(edge_width(Some(1000.0)) > 3.0 && edge_width(Some(1000.0)) < 3.5);
}

#[test]
fn schedules_and_times_shorten() {
    assert_eq!(short_schedule("EVERY 1 HOUR"), "every 1h");
    assert_eq!(
        short_schedule("AFTER 30 MINUTES OFFSET 5 SECOND"),
        "after 30min offset 5s"
    );
    assert_eq!(clock("2026-11-07 13:00:00").as_deref(), Some("13:00"));
    assert_eq!(clock("1970-01-01 00:00:00"), None);
    assert_eq!(format_ms(37), "37 ms");
    assert_eq!(format_ms(2100), "2.1 s");
}

#[test]
fn qualified_names_split_on_unquoted_dots() {
    assert_eq!(
        split_qualified("mart.`.inner_id.01`"),
        Some(("mart".into(), ".inner_id.01".into()))
    );
    assert_eq!(
        split_qualified("raw.mv_geo"),
        Some(("raw".into(), "mv_geo".into()))
    );
    assert_eq!(
        split_qualified("`a``b`.c"),
        Some(("a`b".into(), "c".into()))
    );
    assert_eq!(split_qualified("nodot"), None);
}

#[test]
fn probe_needs_both_the_views_table_and_the_setting() {
    let all = [
        "part_log",
        "query_views_log",
        "kafka_consumers",
        "s3queue_metadata_cache",
        "s3_queue_settings",
    ];
    let a = Availability::from_probe(all, Some("1"));
    assert!(a.part_log && a.query_views_log && a.kafka_consumers && a.s3queue);
    assert!(!a.azure_queue);
    assert!(!Availability::from_probe(all, Some("0")).query_views_log);
    assert!(Availability::from_probe(all, None).query_views_log);
    assert!(!Availability::from_probe(["s3queue_metadata_cache"], None).s3queue);
}

#[test]
fn numbers_decode_quoted_or_not() {
    let r: PartLogRow = serde_json::from_str(
        r#"{"database":"a","table":"b","rows":"300000","bytes":12,"parts":null}"#,
    )
    .unwrap_or_default();
    assert_eq!((r.rows, r.bytes, r.parts), (300_000, 12, 0));
}
