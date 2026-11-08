//! The generator (WB-040 "What is generated", "Order", "Header"), pure: a WB-039 [`Comparison`]
//! in, a [`Migration`] out that would make the LEFT database match the RIGHT one (D-14). Nothing
//! here runs anything, and every `DROP` and destructive `ALTER` comes out commented.
//!
//! Statements come from the RIGHT side's normalized definitions (database names already mapped
//! onto the left's, engine families folded, UUIDs and default settings gone) and both sides'
//! `system.columns` rows. They are ordered by a Kahn topological sort over what each object
//! depends on ([`super::ddl::dependencies`]), ties by section, then name.

use std::collections::BTreeSet;
use std::time::SystemTime;

use wb_query::lex::{quote_ident, quote_string};

use super::ddl::{
    block_extras, clauses, create_statement, dependencies, is_refreshable, mv_target, qname,
    renamed_create, select_of, settings,
};
pub use super::safe_types::is_safe_type_change;
use super::types::{
    Disposition, Migration, MigrationOptions, Planned, Section, commented, commented_block,
};
use crate::features::compare::compare::{Category, ColumnDef, Comparison, ObjectComparison};

/// The clauses ClickHouse can't change in place: a difference is a MANUAL copy-and-swap.
const MANUAL_CLAUSES: [&str; 5] = [
    "ENGINE",
    "ORDER BY",
    "PRIMARY KEY",
    "PARTITION BY",
    "SAMPLE BY",
];

/// A statement and the objects it waits for.
struct Item {
    p: Planned,
    deps: Vec<String>,
}

fn item(section: Section, object: &str, disposition: Disposition, sql: String) -> Item {
    Item {
        p: Planned {
            section,
            object: object.to_owned(),
            disposition,
            sql,
        },
        deps: Vec::new(),
    }
}

fn run(section: Section, object: &str, sql: String) -> Item {
    item(section, object, Disposition::Run, sql)
}

/// A commented block: every line starts with `-- `, the first with the disposition's label.
fn not_run(object: &str, d: Disposition, sql: &str) -> Item {
    let text = commented(&d.label(), sql);
    item(Section::Commented, object, d, text)
}

/// The section an object of `engine` is created in.
pub fn section_of(engine: &str) -> Section {
    match engine {
        "MaterializedView" => Section::MaterializedViews,
        "View" | "LiveView" | "WindowView" => Section::Views,
        "Dictionary" => Section::Dictionaries,
        "Distributed" | "Buffer" | "Merge" => Section::Wrappers,
        _ => Section::Tables,
    }
}

/// `DROP TABLE` / `DROP VIEW` / `DROP DICTIONARY` for an object of `engine`.
fn drop_verb(engine: &str) -> &'static str {
    match section_of(engine) {
        Section::MaterializedViews | Section::Views => "DROP VIEW",
        Section::Dictionaries => "DROP DICTIONARY",
        _ => "DROP TABLE",
    }
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The comparison's text for one side of an object: its normalized definition, else the
/// side's own DDL.
fn side_text(o: &ObjectComparison, c: &Comparison, right: bool) -> Option<String> {
    let n = if right { &o.right } else { &o.left };
    let inv = if right { &c.right } else { &c.left };
    n.as_ref()
        .map(|n| n.text.clone())
        .or_else(|| inv.objects.get(&o.name).map(|d| d.ddl.clone()))
}

fn engine_of(c: &Comparison, name: &str, right: bool) -> String {
    let inv = if right { &c.right } else { &c.left };
    inv.objects
        .get(name)
        .map(|d| d.engine.clone())
        .unwrap_or_default()
}

/// Builds the script that changes `c`'s LEFT database to match its RIGHT one. Deterministic for
/// a given `now` (the header's "Compared" time).
pub fn generate(c: &Comparison, opts: &MigrationOptions, now: SystemTime) -> Migration {
    let db = c.pair.left_db.as_str();
    let mut items: Vec<Item> = Vec::new();
    if c.left.db_engine.is_empty() && !c.right.db_engine.is_empty() {
        let ine = if opts.if_not_exists {
            "IF NOT EXISTS "
        } else {
            ""
        };
        items.push(run(
            Section::Database,
            db,
            format!("CREATE DATABASE {ine}{};", quote_ident(db)),
        ));
    }
    let names: Vec<&str> = c.objects.iter().map(|o| o.name.as_str()).collect();
    for o in &c.objects {
        match o.category {
            Category::OnlyRight => items.extend(only_right(c, o, opts, &names)),
            Category::OnlyLeft => {
                let engine = engine_of(c, &o.name, false);
                let sql = format!("{} {};", drop_verb(&engine), qname(db, &o.name));
                items.push(not_run(&o.name, Disposition::Drop, &sql));
            }
            Category::Different => items.extend(different(c, o, opts)),
            Category::ExpectedOnly | Category::Same => {}
        }
    }
    let ignored = ignored(c);
    Migration {
        header: header(c, opts, now),
        planned: order(items),
        ignored_expected: c.expected_objects(),
        ignored_db_engine: c.database_engines_differ(),
    }
    .with_ignored(&ignored)
    .wrapped()
}

/// Header lines are wrapped to this many columns, so none soft-wraps in the query tab (FU-19):
/// at 1280×800 with the Schema pane open the editor shows about 62 mono columns, so the issue's
/// "about 100" would still wrap there. `fu19_tests` checks the scenes' editor fits every line.
pub const HEADER_COLUMNS: usize = 60;

/// `line` (a `-- ` comment) wrapped at word boundaries to [`HEADER_COLUMNS`]; continuation lines
/// keep the comment marker and the line's indent, so every line stays a comment.
pub fn wrap_comment(line: &str) -> Vec<String> {
    if line.chars().count() <= HEADER_COLUMNS || !line.starts_with("--") {
        return vec![line.to_owned()];
    }
    let body = line.trim_start_matches('-');
    let indent = body.len() - body.trim_start().len();
    let lead = format!("--{}", " ".repeat(indent.max(1)));
    let cont = format!("{lead}  ");
    let mut out = Vec::new();
    let mut cur = lead.clone();
    let mut fresh = true;
    for word in body.split_whitespace() {
        let fits =
            cur.chars().count() + usize::from(!fresh) + word.chars().count() <= HEADER_COLUMNS;
        if !fresh && !fits {
            out.push(std::mem::replace(&mut cur, cont.clone()));
            fresh = true;
        }
        if !fresh {
            cur.push(' ');
        }
        cur.push_str(word);
        fresh = false;
    }
    out.push(cur);
    out
}

impl Migration {
    /// The header with every line wrapped to [`HEADER_COLUMNS`].
    fn wrapped(mut self) -> Migration {
        let mut h = String::new();
        for line in self.header.lines() {
            for l in wrap_comment(line) {
                h.push_str(&l);
                h.push('\n');
            }
        }
        self.header = h;
        self
    }

    /// Lists what was ignored as expected under the header.
    fn with_ignored(mut self, ignored: &[String]) -> Migration {
        if !ignored.is_empty() {
            self.header.push_str("-- Ignored as expected:\n");
            for i in ignored {
                self.header.push_str(&format!("--   {i}\n"));
            }
        }
        self
    }
}

/// Each expected-only difference, as the header lists it.
fn ignored(c: &Comparison) -> Vec<String> {
    let mut v = Vec::new();
    for o in c
        .objects
        .iter()
        .filter(|o| o.category == Category::ExpectedOnly)
    {
        v.push(format!("{}: {}", o.name, o.reason));
    }
    // Labelled apart, after the objects the count is about (FU-19).
    if c.database_engines_differ() {
        v.push(format!(
            "database engine: {} vs {}",
            c.left.db_engine, c.right.db_engine
        ));
    }
    v
}

fn header(c: &Comparison, opts: &MigrationOptions, now: SystemTime) -> String {
    let left = format!("{} · database {}", opts.left_label, c.pair.left_db);
    let right = format!("{} · database {}", opts.right_label, c.pair.right_db);
    let w = left.chars().count().max(right.chars().count());
    let diffs = c.objects.iter().filter(|o| o.category.is_drift()).count();
    let mut h = String::from("-- ClickHouse Workbench migration (generated, not run)\n");
    h.push_str(&format!("-- Runs on: {left:<w$} (LEFT)\n"));
    h.push_str(&format!("-- Matches: {right:<w$} (RIGHT, read only)\n"));
    h.push_str(&format!(
        "-- Compared: {} · {} · {} · {} ignored\n",
        wb_core::command_log::utc_iso(now),
        plural(c.objects.len(), "object", "objects"),
        plural(diffs, "difference", "differences"),
        c.expected_label(),
    ));
    h.push_str(
        "-- Nothing in this file has been run. Review every statement, then run it yourself in \
         the query tab.\n",
    );
    h.push_str(
        "-- Commented lines (UNSAFE, DROP, MANUAL, REVIEW) are deliberate. Renamed columns show \
         as add + drop.\n",
    );
    if let Some(cl) = &opts.left_cluster {
        h.push_str(&format!(
            "-- The left runs on cluster {cl}: add `ON CLUSTER {cl}` where needed (not done \
             here).\n"
        ));
    }
    h
}

/// An object only the right has: its `CREATE`, and for an MV a commented backfill.
fn only_right(
    c: &Comparison,
    o: &ObjectComparison,
    opts: &MigrationOptions,
    names: &[&str],
) -> Vec<Item> {
    let db = c.pair.left_db.as_str();
    let Some(text) = side_text(o, c, true) else {
        return Vec::new();
    };
    let engine = engine_of(c, &o.name, true);
    let section = section_of(&engine);
    let mut sql = create_statement(&text, opts.if_not_exists);
    if section == Section::MaterializedViews
        && !is_refreshable(&text)
        && let (Some(target), Some(select)) = (mv_target(&text), select_of(&text))
    {
        sql.push_str(
            "\n-- Backfill (optional, once, after the view exists: it only sees new inserts):\n",
        );
        sql.push_str(&commented("", &format!("INSERT INTO {target}\n{select};")));
    }
    let mut it = run(section, &o.name, sql);
    it.deps = dependencies(&text, &engine, db, names)
        .into_iter()
        .filter(|d| *d != o.name)
        .collect();
    vec![it]
}

/// An object both sides have, that differs.
fn different(c: &Comparison, o: &ObjectComparison, opts: &MigrationOptions) -> Vec<Item> {
    let (Some(lt), Some(rt)) = (side_text(o, c, false), side_text(o, c, true)) else {
        return Vec::new();
    };
    let (le, re) = (engine_of(c, &o.name, false), engine_of(c, &o.name, true));
    let (ls, rs) = (section_of(&le), section_of(&re));
    let reason = match (ls, rs) {
        _ if ls != rs => Some("it is a different kind of object on each side".to_owned()),
        (Section::MaterializedViews, _) => {
            Some("inserts are not captured while the view is missing".to_owned())
        }
        (Section::Views, _) => Some("queries fail while the view is missing".to_owned()),
        (Section::Dictionaries, _) => {
            Some("lookups fail while the dictionary is missing".to_owned())
        }
        _ if !is_merge_tree(&le) || !is_merge_tree(&re) => {
            Some("the table is missing between DROP and CREATE".to_owned())
        }
        _ => None,
    };
    match reason {
        Some(r) => {
            let sql = format!(
                "{} {};\n{}",
                drop_verb(&le),
                qname(&c.pair.left_db, &o.name),
                create_statement(&rt, false)
            );
            vec![not_run(&o.name, Disposition::Unsafe(r), &sql)]
        }
        None => table_changes(c, o, &lt, &rt, opts),
    }
}

fn is_merge_tree(engine: &str) -> bool {
    engine.ends_with("MergeTree")
}

/// A MergeTree table on both sides: column changes, TTL, settings, or a MANUAL block.
fn table_changes(
    c: &Comparison,
    o: &ObjectComparison,
    lt: &str,
    rt: &str,
    opts: &MigrationOptions,
) -> Vec<Item> {
    let db = c.pair.left_db.as_str();
    let name = o.name.as_str();
    let t = qname(db, name);
    let (lcl, rcl) = (clauses(lt), clauses(rt));
    let empty = Vec::new();
    let lc = c.left.columns.get(name).unwrap_or(&empty);
    let rc = c.right.columns.get(name).unwrap_or(&empty);
    let manual: Vec<&str> = MANUAL_CLAUSES
        .iter()
        .copied()
        .filter(|k| lcl.get(k) != rcl.get(k))
        .collect();
    if !manual.is_empty() {
        return vec![manual_block(db, name, rt, lc, rc, &manual)];
    }
    let mut out = column_changes(&t, name, lc, rc, opts);
    if lcl.get("TTL") != rcl.get("TTL") {
        let sql = match rcl.get("TTL") {
            Some(ttl) => format!("ALTER TABLE {t} MODIFY TTL {ttl};"),
            None => format!("ALTER TABLE {t} REMOVE TTL;"),
        };
        out.push(not_run(
            name,
            Disposition::Unsafe("MODIFY TTL can rewrite every part".into()),
            &sql,
        ));
    }
    let ls = lcl.get("SETTINGS").map(|s| settings(s)).unwrap_or_default();
    let rs = rcl.get("SETTINGS").map(|s| settings(s)).unwrap_or_default();
    for (k, v) in &rs {
        if ls.get(k) != Some(v) {
            let sql = format!("ALTER TABLE {t} MODIFY SETTING {k} = {v};");
            out.push(not_run(name, Disposition::Review, &sql));
        }
    }
    for k in ls.keys().filter(|k| !rs.contains_key(*k)) {
        let sql = format!("ALTER TABLE {t} RESET SETTING {k};");
        out.push(not_run(name, Disposition::Review, &sql));
    }
    if block_extras(lt) != block_extras(rt) || out.is_empty() {
        let what = if block_extras(lt) != block_extras(rt) {
            "indexes, projections or constraints differ"
        } else {
            "the definitions differ in a way this script does not change"
        };
        let sql = format!("{what}: compare {t} in the Compare tab and change it by hand.");
        out.push(not_run(name, Disposition::Review, &sql));
    }
    out
}

/// `` `name` Type [DEFAULT …] [COMMENT '…'] [CODEC(…)] ``.
fn column_spec(c: &ColumnDef) -> String {
    let mut s = format!("{} {}", quote_ident(&c.name), c.ty);
    if !c.default_kind.is_empty() {
        s.push_str(&format!(" {} {}", c.default_kind, c.default_expression));
    }
    // The server's own order (`formatQuery`): default, comment, codec.
    if !c.comment.is_empty() {
        s.push_str(&format!(" COMMENT {}", quote_string(&c.comment)));
    }
    if !c.compression_codec.is_empty() {
        s.push_str(&format!(" {}", codec(&c.compression_codec)));
    }
    s
}

/// `system.columns.compression_codec` as a clause (it already reads `CODEC(…)`).
fn codec(c: &str) -> String {
    if c.starts_with("CODEC(") {
        c.to_owned()
    } else {
        format!("CODEC({c})")
    }
}

/// Column adds, changes and (commented) drops of table `t`, in the right's column order.
fn column_changes(
    t: &str,
    object: &str,
    lc: &[ColumnDef],
    rc: &[ColumnDef],
    opts: &MigrationOptions,
) -> Vec<Item> {
    let mut out = Vec::new();
    let ine = if opts.if_not_exists {
        "IF NOT EXISTS "
    } else {
        ""
    };
    for (i, r) in rc.iter().enumerate() {
        let col = quote_ident(&r.name);
        let Some(l) = lc.iter().find(|l| l.name == r.name) else {
            let at = match i.checked_sub(1).and_then(|p| rc.get(p)) {
                Some(p) => format!("AFTER {}", quote_ident(&p.name)),
                None => "FIRST".to_owned(),
            };
            let sql = format!("ALTER TABLE {t} ADD COLUMN {ine}{} {at};", column_spec(r));
            out.push(run(Section::Columns, object, sql));
            continue;
        };
        if l.ty != r.ty {
            let modify = format!("ALTER TABLE {t} MODIFY COLUMN {col} {};", r.ty);
            let key =
                l.is_in_sorting_key != 0 || l.is_in_primary_key != 0 || l.is_in_partition_key != 0;
            if key {
                let why = format!(
                    "{} is in the table's key; its type can't change in place",
                    r.name
                );
                out.push(not_run(object, Disposition::Unsafe(why), &modify));
            } else if is_safe_type_change(&l.ty, &r.ty) {
                let sql = format!("-- safe: {} → {}\n{modify}", l.ty, r.ty);
                out.push(run(Section::Columns, object, sql));
            } else {
                let why = format!("{} → {} is not on the safe list", l.ty, r.ty);
                out.push(not_run(object, Disposition::Unsafe(why), &modify));
            }
        }
        if (&l.default_kind, &l.default_expression) != (&r.default_kind, &r.default_expression) {
            let alias = (l.default_kind == "ALIAS") != (r.default_kind == "ALIAS");
            let sql = if r.default_kind.is_empty() {
                format!(
                    "ALTER TABLE {t} MODIFY COLUMN {col} REMOVE {};",
                    l.default_kind
                )
            } else {
                format!(
                    "ALTER TABLE {t} MODIFY COLUMN {col} {} {};",
                    r.default_kind, r.default_expression
                )
            };
            if alias {
                let why = "an ALIAS column holds no data, so this changes what it stores".into();
                out.push(not_run(object, Disposition::Unsafe(why), &sql));
            } else {
                out.push(run(Section::Columns, object, sql));
            }
        }
        if l.compression_codec != r.compression_codec {
            let sql = if r.compression_codec.is_empty() {
                format!("ALTER TABLE {t} MODIFY COLUMN {col} REMOVE CODEC;")
            } else {
                format!(
                    "ALTER TABLE {t} MODIFY COLUMN {col} {};",
                    codec(&r.compression_codec)
                )
            };
            out.push(run(Section::Columns, object, sql));
        }
        if l.comment != r.comment {
            let sql = format!(
                "ALTER TABLE {t} COMMENT COLUMN {col} {};",
                quote_string(&r.comment)
            );
            out.push(run(Section::Columns, object, sql));
        }
    }
    for l in lc.iter().filter(|l| !rc.iter().any(|r| r.name == l.name)) {
        let sql = format!("ALTER TABLE {t} DROP COLUMN {};", quote_ident(&l.name));
        out.push(not_run(object, Disposition::Drop, &sql));
    }
    out
}

/// A commented copy-and-swap: the right's definition as `<t>_new`, the shared columns copied,
/// `EXCHANGE TABLES`, and the old table left to check and drop by hand.
fn manual_block(
    db: &str,
    name: &str,
    rt: &str,
    lc: &[ColumnDef],
    rc: &[ColumnDef],
    what: &[&str],
) -> Item {
    let t = qname(db, name);
    let new = format!("{name}_new");
    let tn = qname(db, &new);
    let cols: Vec<String> = rc
        .iter()
        .filter(|r| {
            !matches!(
                r.default_kind.as_str(),
                "MATERIALIZED" | "ALIAS" | "EPHEMERAL"
            )
        })
        .filter(|r| lc.iter().any(|l| l.name == r.name))
        .map(|r| quote_ident(&r.name).into_owned())
        .collect();
    let copy = if cols.is_empty() {
        format!("INSERT INTO {tn} SELECT * FROM {t};")
    } else {
        let list = cols.join(", ");
        format!("INSERT INTO {tn} ({list}) SELECT {list} FROM {t};")
    };
    let body = format!(
        "{}\n{copy}\nEXCHANGE TABLES {t} AND {tn};\nOnce checked, {tn} holds the old rows: DROP TABLE {tn};",
        renamed_create(rt, db, &new)
    );
    let label = format!(
        "MANUAL ({} {}; ClickHouse can't change that in place: copy into a new table and swap)",
        what.join(", "),
        if what.len() == 1 { "differs" } else { "differ" }
    );
    item(
        Section::Commented,
        name,
        Disposition::Manual,
        commented_block(&label, &body),
    )
}

/// An item and the order it was made in.
type Numbered = (usize, Item);

/// Script order: runnable statements by a Kahn sort over their dependencies (ties by section,
/// then name, then the order they were made in); a cycle's members in name order under a
/// warning; then the commented blocks by name.
fn order(items: Vec<Item>) -> Vec<Planned> {
    let (runs, rest): (Vec<Numbered>, Vec<Numbered>) = items
        .into_iter()
        .enumerate()
        .partition(|(_, it)| it.p.disposition == Disposition::Run);
    let n = runs.len();
    let mut indeg = vec![0usize; n];
    let mut next: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, (_, it)) in runs.iter().enumerate() {
        for d in &it.deps {
            for (j, (_, other)) in runs.iter().enumerate() {
                if j != i && other.p.object == *d && other.p.object != it.p.object {
                    next[j].push(i);
                    indeg[i] += 1;
                }
            }
        }
    }
    let key = |i: usize| {
        let (seq, it) = &runs[i];
        (it.p.section, it.p.object.clone(), *seq, i)
    };
    let mut ready: BTreeSet<(Section, String, usize, usize)> =
        (0..n).filter(|i| indeg[*i] == 0).map(key).collect();
    let mut done = vec![false; n];
    let mut out: Vec<Planned> = Vec::new();
    while let Some((.., i)) = ready.pop_first() {
        done[i] = true;
        out.push(runs[i].1.p.clone());
        for &j in &next[i] {
            indeg[j] -= 1;
            if indeg[j] == 0 {
                ready.insert(key(j));
            }
        }
    }
    let mut cycle: Vec<usize> = (0..n).filter(|i| !done[*i]).collect();
    cycle.sort_by_key(|i| (runs[*i].1.p.object.clone(), runs[*i].0));
    for (k, i) in cycle.into_iter().enumerate() {
        let mut p = runs[i].1.p.clone();
        if k == 0 {
            p.sql = format!(
                "-- WARNING: dependency cycle, order may need editing\n{}",
                p.sql
            );
        }
        out.push(p);
    }
    let mut rest = rest;
    rest.sort_by(|a, b| a.1.p.object.cmp(&b.1.p.object).then(a.0.cmp(&b.0)));
    out.extend(rest.into_iter().map(|(_, it)| it.p));
    out
}

#[cfg(test)]
#[path = "generate_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "apply_tests.rs"]
mod apply_tests;
