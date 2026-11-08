//! What a migration is (WB-040 "Data and commands"): the options, the sections a statement sits
//! in, what each statement is ([`Disposition`]), and the script ([`Migration::to_sql`]). Pure.

use crate::features::compare::compare::expected_label;
use std::collections::BTreeMap;

/// How the script is written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MigrationOptions {
    /// `CREATE … IF NOT EXISTS` and `ADD COLUMN IF NOT EXISTS` (default true).
    pub if_not_exists: bool,
    /// The LEFT target as the header names it (`local default`); the database follows it.
    pub left_label: String,
    /// The RIGHT target as the header names it (`prod-eu`).
    pub right_label: String,
    /// The LEFT target's cluster, when it has one: the header says to add `ON CLUSTER` (the
    /// generator does not).
    pub left_cluster: Option<String>,
}

impl Default for MigrationOptions {
    fn default() -> Self {
        MigrationOptions {
            if_not_exists: true,
            left_label: String::new(),
            right_label: String::new(),
            left_cluster: None,
        }
    }
}

/// Where a statement goes, in script order (WB-040 "Order").
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    Database,
    /// Plain tables: the MergeTree family, Memory, Null, external engines.
    Tables,
    /// Column changes on tables both sides have.
    Columns,
    /// Tables that point at others: Distributed, Buffer, Merge.
    Wrappers,
    Dictionaries,
    MaterializedViews,
    Views,
    /// Commented UNSAFE, DROP, MANUAL and REVIEW blocks.
    Commented,
}

impl Section {
    /// The heading in the script and the preview's count badges.
    pub fn title(self) -> &'static str {
        match self {
            Section::Database => "Database",
            Section::Tables => "Tables",
            Section::Columns => "Column changes",
            Section::Wrappers => "Distributed, Buffer and Merge tables",
            Section::Dictionaries => "Dictionaries",
            Section::MaterializedViews => "Materialized views",
            Section::Views => "Views",
            Section::Commented => "Not run: UNSAFE, DROP, MANUAL and REVIEW",
        }
    }

    /// The badge's text for `n` statements: `3 tables`, `1 dictionary`.
    pub fn count_label(self, n: usize) -> String {
        let (one, many) = match self {
            Section::Database => ("database", "databases"),
            Section::Tables => ("table", "tables"),
            Section::Columns => ("column change", "column changes"),
            Section::Wrappers => ("wrapper", "wrappers"),
            Section::Dictionaries => ("dictionary", "dictionaries"),
            Section::MaterializedViews => ("MV", "MVs"),
            Section::Views => ("view", "views"),
            Section::Commented => ("commented", "commented"),
        };
        format!("{n} {}", if n == 1 { one } else { many })
    }

    pub fn id(self) -> &'static str {
        match self {
            Section::Database => "database",
            Section::Tables => "tables",
            Section::Columns => "columns",
            Section::Wrappers => "wrappers",
            Section::Dictionaries => "dictionaries",
            Section::MaterializedViews => "materialized-views",
            Section::Views => "views",
            Section::Commented => "commented",
        }
    }
}

/// What a statement is. Everything but `Run` is commented out in the script, every line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// Runs as written, once the person runs it.
    Run,
    /// Would work but can rewrite data, fail midway or lose inserts: the reason.
    Unsafe(String),
    /// Something only the left has.
    Drop,
    /// A change ClickHouse can't make in place: a commented copy-and-swap recipe.
    Manual,
    /// Worth a look before running by hand (a table setting, a difference not scripted).
    Review,
}

impl Disposition {
    /// The label a commented block starts with.
    pub fn label(&self) -> String {
        match self {
            Disposition::Run => String::new(),
            Disposition::Unsafe(r) => format!("UNSAFE ({r})"),
            Disposition::Drop => "DROP (only on left)".to_owned(),
            Disposition::Manual => "MANUAL".to_owned(),
            Disposition::Review => "REVIEW".to_owned(),
        }
    }
}

/// One statement (or commented block) of the script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planned {
    pub section: Section,
    /// The object it is about (a table's name; the database's name for `Database`).
    pub object: String,
    pub disposition: Disposition,
    /// The text as written to the script: for anything but `Run`, every line starts with `-- `.
    pub sql: String,
}

/// A generated script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Migration {
    /// Comment lines, each starting with `-- `.
    pub header: String,
    /// In script order.
    pub planned: Vec<Planned>,
    /// Objects that differ only in expected ways (the Compare chip's count): nothing generated.
    pub ignored_expected: usize,
    /// The databases' engines differ too (an expected difference, labelled apart: FU-19).
    pub ignored_db_engine: bool,
}

impl Migration {
    /// The `.sql` file: the header, then each section's statements under a heading.
    pub fn to_sql(&self) -> String {
        let mut out = self.header.clone();
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if self.planned.is_empty() {
            out.push_str("\n-- Left already matches right: there is nothing to run.\n");
            return out;
        }
        let mut last: Option<Section> = None;
        for p in &self.planned {
            if last != Some(p.section) {
                out.push_str(&format!("\n-- ---- {} ----\n", p.section.title()));
                last = Some(p.section);
            }
            out.push('\n');
            out.push_str(p.sql.trim_end());
            out.push('\n');
        }
        out
    }

    /// Statements per section (sections with none are left out).
    pub fn counts(&self) -> BTreeMap<Section, usize> {
        let mut m = BTreeMap::new();
        for p in &self.planned {
            *m.entry(p.section).or_insert(0) += 1;
        }
        m
    }

    /// The ignored expected differences in Compare's words ([`expected_label`]).
    pub fn ignored_label(&self) -> String {
        expected_label(self.ignored_expected, self.ignored_db_engine)
    }

    /// Statements that would run (the rest are commented).
    pub fn runnable(&self) -> usize {
        self.planned
            .iter()
            .filter(|p| p.disposition == Disposition::Run)
            .count()
    }
}

/// `text` with every line commented: `-- <label>: <first line>`, then `-- <line>`.
pub fn commented(label: &str, text: &str) -> String {
    let mut out = String::new();
    for (i, line) in text.trim_end().lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        match (i, label.is_empty()) {
            (0, false) => out.push_str(&format!("-- {label}: {line}")),
            _ if line.is_empty() => out.push_str("--"),
            _ => out.push_str(&format!("-- {line}")),
        }
    }
    out
}

/// A commented block under its own label line: `-- <label>:`, then every line of `text` as `-- …`.
pub fn commented_block(label: &str, text: &str) -> String {
    format!("-- {label}:\n{}", commented("", text))
}
