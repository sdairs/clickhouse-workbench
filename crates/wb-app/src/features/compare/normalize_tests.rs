//! `normalize` over `fixtures/compare/normalize/`: each `<case>.in.sql` with its side facts in
//! `<case>.toml` (`[merge_tree_settings]`, optional `map = [from, to]`) gives `<case>.out.sql`
//! and the `expected` annotation list in `<case>.toml`. `WB_BLESS=1` writes the outputs.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::collections::BTreeMap;
use std::path::PathBuf;

use super::*;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/compare/normalize")
}

#[derive(serde::Deserialize, Default)]
struct Facts {
    #[serde(default)]
    merge_tree_settings: BTreeMap<String, String>,
    #[serde(default)]
    map: Option<(String, String)>,
    #[serde(default)]
    expected: Option<Vec<String>>,
}

fn label((line, e): &(usize, Expected)) -> String {
    format!("{line}: {e:?}")
}

const CASES: [&str; 9] = [
    "database-mapping",
    "default-setting",
    "definer",
    "dictionary-mapping",
    "inner-id",
    "literal",
    "replicated",
    "shared",
    "uuid",
];

#[test]
fn fixtures_normalize_to_their_outputs() {
    let bless = std::env::var_os("WB_BLESS").is_some();
    let mut seen: Vec<String> = std::fs::read_dir(dir())
        .unwrap()
        .filter_map(|e| {
            let n = e.unwrap().file_name().into_string().unwrap();
            n.strip_suffix(".in.sql").map(str::to_owned)
        })
        .collect();
    seen.sort();
    assert_eq!(seen, CASES, "every case is listed");
    for case in CASES {
        let input = std::fs::read_to_string(dir().join(format!("{case}.in.sql"))).unwrap();
        let facts_path = dir().join(format!("{case}.toml"));
        let facts_text = std::fs::read_to_string(&facts_path).unwrap();
        let facts: Facts = toml::from_str(&facts_text).unwrap();
        let map = facts.map.as_ref().map(|(a, b)| (a.as_str(), b.as_str()));
        let n = normalize(&input, &facts.merge_tree_settings, map);
        let labels: Vec<String> = n.expected.iter().map(label).collect();
        let out_path = dir().join(format!("{case}.out.sql"));
        if bless {
            std::fs::write(&out_path, &n.text).unwrap();
            if facts.expected.is_none() {
                // Top-level, before any table.
                let t = format!(
                    "expected = [\n{}]\n{facts_text}",
                    labels
                        .iter()
                        .map(|l| format!("    {},\n", toml::Value::from(l.as_str())))
                        .collect::<String>()
                );
                std::fs::write(&facts_path, t).unwrap();
            }
            continue;
        }
        let want = std::fs::read_to_string(&out_path).unwrap();
        assert_eq!(n.text, want, "{case}: text");
        assert_eq!(Some(labels), facts.expected, "{case}: annotations");
        // Normalizing twice changes nothing more.
        let again = normalize(&n.text, &facts.merge_tree_settings, map);
        assert_eq!(again.text, n.text, "{case}: idempotent");
    }
}

#[test]
fn literals_and_quoted_names_holding_the_database_are_not_rewritten() {
    let ddl = "CREATE VIEW p.v (`p.x` String) AS SELECT 'p.events' AS `p.x`, dictGetOrDefault('p.d', 'a', 1, '') AS y FROM `p`.events JOIN p2.t USING id COMMENT 'from p.events'";
    let n = normalize(ddl, &BTreeMap::new(), Some(("p", "q")));
    assert!(
        n.text.starts_with("CREATE VIEW q.v (`p.x` String)"),
        "{}",
        n.text
    );
    assert!(n.text.contains("SELECT 'p.events' AS `p.x`"), "{}", n.text);
    assert!(n.text.contains("dictGetOrDefault('q.d'"), "{}", n.text);
    assert!(n.text.contains("FROM `q`.events JOIN p2.t"), "{}", n.text);
    assert!(n.text.contains("COMMENT 'from p.events'"), "{}", n.text);
    assert_eq!(n.expected, vec![(1, Expected::DatabaseRenamed)]);
    // Without a mapping nothing is renamed.
    let same = normalize(ddl, &BTreeMap::new(), Some(("p", "p")));
    assert!(same.expected.is_empty());
}

#[test]
fn engines_settings_and_fallbacks() {
    let facts = BTreeMap::from([("index_granularity".to_owned(), "8192".to_owned())]);
    let n = normalize(
        "CREATE TABLE a.t (x UInt8) ENGINE = SharedReplacingMergeTree(ver) ORDER BY x SETTINGS index_granularity = 4096",
        &facts,
        None,
    );
    // A Shared engine with no path keeps its own arguments; a non-default setting stays.
    assert!(
        n.text.contains("ENGINE = ReplacingMergeTree(ver)"),
        "{}",
        n.text
    );
    assert!(
        n.text.contains("SETTINGS index_granularity = 4096"),
        "{}",
        n.text
    );
    // `SETTINGS` of an MV's query is not the table's.
    let mv =
        "CREATE MATERIALIZED VIEW a.m TO a.t AS SELECT 1 AS x SETTINGS index_granularity = 8192";
    assert_eq!(normalize(mv, &facts, None).text, format!("{mv}\n"));
    assert_eq!(
        collapse_whitespace("CREATE  TABLE a.t\n(\n  x  String DEFAULT 'a  b'\n)  "),
        "CREATE TABLE a.t ( x String DEFAULT 'a  b' )\n"
    );
    assert_eq!(unquote(r"'it\'s'"), "it's");
    assert!(is_expected(&n, &n.clone()));
}
