//! Deterministic staged context packager for "Send to agent" (D-21 & D-22).
//!
//! Writes structured, secret-redacted markdown context files into
//! `<project>/.clickhouse/workbench/staged/<kind>-<short-id>.md` (0700 directory, 0600 files),
//! prunes older staged files beyond [`MAX_STAGED_FILES`], and returns a [`StagedPrompt`] whose
//! single-line `draft_text` references `@.clickhouse/workbench/staged/<filename>` with no trailing
//! newline — ready for bracketed paste into a terminal agent without pressing Enter.

use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use wb_core::secrets::Redactor;

use crate::policy;

/// Maximum number of staged markdown files retained in `<project>/.clickhouse/workbench/staged/`.
pub const MAX_STAGED_FILES: usize = 30;
/// Maximum number of sample rows rendered into a staged `QueryResult` file.
pub const MAX_STAGED_ROWS: usize = 50;

static SEQ: AtomicU32 = AtomicU32::new(0);

/// Structured payload to stage for a terminal agent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StagedItem {
    /// A failed query with its SQL, optional error code, and error message.
    QueryError {
        target: String,
        database: Option<String>,
        sql: String,
        error_code: Option<i32>,
        error_message: String,
    },
    /// A query result with schema and bounded sample rows.
    QueryResult {
        target: String,
        database: Option<String>,
        sql: String,
        row_count: u64,
        /// `(column_name, clickhouse_type)` pairs.
        columns: Vec<(String, String)>,
        sample_rows: Vec<Vec<String>>,
    },
    /// Table metadata, columns, and optional DDL.
    Table {
        target: String,
        database: String,
        table: String,
        engine: String,
        ddl: Option<String>,
        /// `(column_name, clickhouse_type)` pairs.
        columns: Vec<(String, String)>,
    },
    /// Lineage neighborhood around a focus node.
    Lineage {
        target: String,
        focus_node: String,
        upstream: Vec<String>,
        downstream: Vec<String>,
        clickpipes: Vec<String>,
    },
    /// Schema comparison summary and unified/DDL diff between two targets.
    CompareDiff {
        left_target: String,
        right_target: String,
        summary: String,
        diff_text: String,
    },
    /// Hybrid local-to-Cloud promotion context (D-21).
    PromoteToCloud {
        project_name: String,
        local_servers: Vec<String>,
        local_postgres: Vec<String>,
        ddls: Vec<String>,
        materialized_views: Vec<String>,
        sources: Vec<String>,
        target_org: Option<String>,
        target_region: Option<String>,
        notes: Option<String>,
    },
}

impl StagedItem {
    /// File name kind prefix (kebab-case).
    pub fn kind_slug(&self) -> &'static str {
        match self {
            Self::QueryError { .. } => "query-error",
            Self::QueryResult { .. } => "query-result",
            Self::Table { .. } => "table",
            Self::Lineage { .. } => "lineage",
            Self::CompareDiff { .. } => "compare-diff",
            Self::PromoteToCloud { .. } => "promote-to-cloud",
        }
    }
}

/// The written staged context file and the ready-to-paste prompt referencing it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedPrompt {
    /// Absolute path to `<project>/.clickhouse/workbench/staged/<kind>-<short-id>.md`.
    pub file_path: PathBuf,
    /// Relative path from the project root, e.g. `.clickhouse/workbench/staged/table-….md`.
    pub relative_ref: String,
    /// Concise single-line prompt referencing `@.clickhouse/workbench/staged/<filename>` with no
    /// `\r` or `\n`, ready for bracketed paste into any terminal agent.
    pub draft_text: String,
}

/// Returns `<project>/.clickhouse/workbench/staged`.
pub fn staged_dir(project_dir: &Path) -> PathBuf {
    project_dir
        .join(".clickhouse")
        .join("workbench")
        .join("staged")
}

/// Writes a structured, redacted markdown file for `item` into
/// `<project_dir>/.clickhouse/workbench/staged/<kind>-<short-id>.md`, prunes older staged files
/// beyond [`MAX_STAGED_FILES`], and returns the [`StagedPrompt`] for bracketed paste.
pub fn stage_for_agent(project_dir: &Path, item: &StagedItem) -> io::Result<StagedPrompt> {
    let dir = staged_dir(project_dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;

    let short_id = next_short_id();
    let filename = format!("{}-{short_id}.md", item.kind_slug());
    let file_path = dir.join(&filename);
    let relative_ref = format!(".clickhouse/workbench/staged/{filename}");
    let markdown = render_markdown(item);

    // Atomic write (temp file + rename) with 0600 permissions so partial files are never read.
    let tmp = dir.join(format!(".{filename}.tmp-{}", std::process::id()));
    {
        let mut f = std::fs::File::create(&tmp)?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))?;
        f.write_all(markdown.as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &file_path)?;

    let _ = prune_staged_dir(&dir, MAX_STAGED_FILES);

    let draft_text = build_draft_text(item, &relative_ref);
    Ok(StagedPrompt {
        file_path,
        relative_ref,
        draft_text,
    })
}

/// Renders `item` to redacted markdown (pure helper, useful for inspection and tests).
pub fn render_markdown(item: &StagedItem) -> String {
    let mut s = String::new();
    s.push_str("<!-- Staged by ClickHouse Workbench for agent handoff; secrets redacted. -->\n\n");

    match item {
        StagedItem::QueryError {
            target,
            database,
            sql,
            error_code,
            error_message,
        } => {
            s.push_str("# Query Error\n\n");
            let _ = writeln!(s, "- **Target:** `{}`", single_line(target));
            if let Some(db) = database
                && !db.is_empty()
            {
                let _ = writeln!(s, "- **Database:** `{}`", single_line(db));
            }
            if let Some(code) = error_code {
                let _ = writeln!(s, "- **Error code:** `{code}`");
            }
            s.push_str("\n## Error Message\n\n");
            push_fenced(&mut s, "text", error_message);
            s.push_str("## SQL\n\n");
            let safe_sql = policy::redact_sql(sql);
            push_fenced(&mut s, "sql", &safe_sql);
        }
        StagedItem::QueryResult {
            target,
            database,
            sql,
            row_count,
            columns,
            sample_rows,
        } => {
            s.push_str("# Query Result\n\n");
            let _ = writeln!(s, "- **Target:** `{}`", single_line(target));
            if let Some(db) = database
                && !db.is_empty()
            {
                let _ = writeln!(s, "- **Database:** `{}`", single_line(db));
            }
            let _ = writeln!(s, "- **Row count:** {row_count}");
            s.push_str("\n## SQL\n\n");
            let safe_sql = policy::redact_sql(sql);
            push_fenced(&mut s, "sql", &safe_sql);
            if !columns.is_empty() {
                s.push_str("## Columns\n\n");
                for (name, ty) in columns {
                    let _ = writeln!(s, "- `{}` `{}`", single_line(name), single_line(ty));
                }
                s.push('\n');
            }
            if !sample_rows.is_empty() && !columns.is_empty() {
                s.push_str("## Sample Rows\n\n");
                let headers: Vec<String> = columns.iter().map(|(n, _)| escape_md_cell(n)).collect();
                let _ = writeln!(s, "| {} |", headers.join(" | "));
                let sep: Vec<&str> = columns.iter().map(|_| "---").collect();
                let _ = writeln!(s, "| {} |", sep.join(" | "));
                for row in sample_rows.iter().take(MAX_STAGED_ROWS) {
                    let cells: Vec<String> = (0..columns.len())
                        .map(|idx| {
                            row.get(idx)
                                .map(|c| escape_md_cell(&policy::cut_cell(c)))
                                .unwrap_or_default()
                        })
                        .collect();
                    let _ = writeln!(s, "| {} |", cells.join(" | "));
                }
                if sample_rows.len() > MAX_STAGED_ROWS {
                    let _ = writeln!(
                        s,
                        "\n_Showing first {MAX_STAGED_ROWS} of {} sampled rows._",
                        sample_rows.len()
                    );
                }
                s.push('\n');
            }
        }
        StagedItem::Table {
            target,
            database,
            table,
            engine,
            ddl,
            columns,
        } => {
            let _ = writeln!(
                s,
                "# Table `{}.{}`\n",
                single_line(database),
                single_line(table)
            );
            let _ = writeln!(s, "- **Target:** `{}`", single_line(target));
            let _ = writeln!(s, "- **Database:** `{}`", single_line(database));
            let _ = writeln!(s, "- **Table:** `{}`", single_line(table));
            let _ = writeln!(s, "- **Engine:** `{}`\n", single_line(engine));
            if !columns.is_empty() {
                s.push_str("## Columns\n\n");
                s.push_str("| Column | Type |\n| --- | --- |\n");
                for (name, ty) in columns {
                    let _ = writeln!(s, "| {} | {} |", escape_md_cell(name), escape_md_cell(ty));
                }
                s.push('\n');
            }
            if let Some(ddl_text) = ddl
                && !ddl_text.trim().is_empty()
            {
                s.push_str("## DDL\n\n");
                let safe_ddl = policy::redact_sql(ddl_text);
                push_fenced(&mut s, "sql", &safe_ddl);
            }
        }
        StagedItem::Lineage {
            target,
            focus_node,
            upstream,
            downstream,
            clickpipes,
        } => {
            let _ = writeln!(s, "# Lineage: `{}`\n", single_line(focus_node));
            let _ = writeln!(s, "- **Target:** `{}`", single_line(target));
            let _ = writeln!(s, "- **Focus node:** `{}`\n", single_line(focus_node));
            push_bullet_section(&mut s, "Upstream", upstream);
            push_bullet_section(&mut s, "Downstream", downstream);
            push_bullet_section(&mut s, "ClickPipes", clickpipes);
        }
        StagedItem::CompareDiff {
            left_target,
            right_target,
            summary,
            diff_text,
        } => {
            s.push_str("# Schema Comparison Diff\n\n");
            let _ = writeln!(s, "- **Left target:** `{}`", single_line(left_target));
            let _ = writeln!(s, "- **Right target:** `{}`\n", single_line(right_target));
            if !summary.trim().is_empty() {
                s.push_str("## Summary\n\n");
                let _ = writeln!(s, "{}\n", summary.trim());
            }
            s.push_str("## Diff\n\n");
            let safe_diff = policy::redact_sql(diff_text);
            push_fenced(&mut s, "diff", &safe_diff);
        }
        StagedItem::PromoteToCloud {
            project_name,
            local_servers,
            local_postgres,
            ddls,
            materialized_views,
            sources,
            target_org,
            target_region,
            notes,
        } => {
            let _ = writeln!(
                s,
                "# Promote Local Project `{}` to ClickHouse Cloud\n",
                single_line(project_name)
            );
            s.push_str("Use `clickhousectl` under user supervision to provision and migrate this project. Never auto-apply destructive changes without confirmation.\n\n");
            if let Some(org) = target_org
                && !org.is_empty()
            {
                let _ = writeln!(s, "- **Target Cloud organization:** `{}`", single_line(org));
            }
            if let Some(region) = target_region
                && !region.is_empty()
            {
                let _ = writeln!(s, "- **Target Cloud region:** `{}`", single_line(region));
            }
            if target_org.is_some() || target_region.is_some() {
                s.push('\n');
            }
            push_bullet_section(&mut s, "Local ClickHouse Servers", local_servers);
            push_bullet_section(&mut s, "Local Postgres Instances", local_postgres);
            push_bullet_section(&mut s, "External Sources & Ingestion", sources);

            if !ddls.is_empty() {
                s.push_str("## Local Table DDLs\n\n");
                for ddl in ddls {
                    let safe_ddl = policy::redact_sql(ddl);
                    push_fenced(&mut s, "sql", &safe_ddl);
                }
            }
            if !materialized_views.is_empty() {
                s.push_str("## Materialized Views\n\n");
                for mv in materialized_views {
                    let safe_mv = policy::redact_sql(mv);
                    push_fenced(&mut s, "sql", &safe_mv);
                }
            }
            if let Some(note_text) = notes
                && !note_text.trim().is_empty()
            {
                s.push_str("## Notes\n\n");
                let _ = writeln!(s, "{}\n", note_text.trim());
            }

            s.push_str("## Promotion Checklist (D-21)\n\n");
            s.push_str("- Rewrite local `*MergeTree` table engines to Cloud-compatible `SharedMergeTree` (or verify default Cloud engine behavior).\n");
            s.push_str("- Replace local Kafka, S3, or Postgres ingestion engines with ClickPipes or Cloud-native equivalents where needed.\n");
            s.push_str("- Plan Cloud service provisioning, network/IP access, and IAM/credentials via `clickhousectl`.\n");
            s.push_str("- Verify materialized view dependencies and target tables before enabling ingestion.\n");
        }
    }

    // Final defense-in-depth pass: ensure no registered secrets, URL userinfo, secret flags,
    // or secret key=value pairs survive anywhere in the staged file.
    Redactor::global().redact(&s).into_owned()
}

fn build_draft_text(item: &StagedItem, relative_ref: &str) -> String {
    let raw = match item {
        StagedItem::QueryError { target, .. } => format!(
            "Help debug the ClickHouse query error on {} using @{relative_ref}",
            single_line(target)
        ),
        StagedItem::QueryResult {
            target, row_count, ..
        } => format!(
            "Analyze the ClickHouse query result ({row_count} rows) from {} in @{relative_ref}",
            single_line(target)
        ),
        StagedItem::Table {
            target,
            database,
            table,
            ..
        } => format!(
            "Inspect table {}.{} on {} described in @{relative_ref}",
            single_line(database),
            single_line(table),
            single_line(target)
        ),
        StagedItem::Lineage {
            target, focus_node, ..
        } => format!(
            "Review the ClickHouse lineage around {} on {} in @{relative_ref}",
            single_line(focus_node),
            single_line(target)
        ),
        StagedItem::CompareDiff {
            left_target,
            right_target,
            ..
        } => format!(
            "Review the schema diff between {} and {} in @{relative_ref}",
            single_line(left_target),
            single_line(right_target)
        ),
        StagedItem::PromoteToCloud { project_name, .. } => format!(
            "Plan promoting local project {} to ClickHouse Cloud using @{relative_ref}",
            single_line(project_name)
        ),
    };
    let redacted = Redactor::global().redact(&raw);
    single_line(&redacted)
}

fn single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn escape_md_cell(s: &str) -> String {
    single_line(s).replace('|', "\\|")
}

fn push_fenced(out: &mut String, lang: &str, body: &str) {
    let trimmed = body.trim_end();
    let fence = if trimmed.contains("```") {
        "````"
    } else {
        "```"
    };
    let _ = writeln!(out, "{fence}{lang}\n{trimmed}\n{fence}\n");
}

fn push_bullet_section(out: &mut String, heading: &str, items: &[String]) {
    let _ = writeln!(out, "## {heading}\n");
    if items.is_empty() {
        out.push_str("_None._\n\n");
        return;
    }
    for item in items {
        let _ = writeln!(out, "- {}", single_line(item));
    }
    out.push('\n');
}

/// Generates a compact, lexicographically sortable unique ID (unix seconds + monotonic counter
/// + 2 random bytes, all lowercase hex, no hyphens).
fn next_short_id() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) & 0xffff;
    let mut rnd = [0u8; 2];
    let _ = getrandom::fill(&mut rnd);
    format!("{secs:08x}{seq:04x}{:02x}{:02x}", rnd[0], rnd[1])
}

/// Keeps at most `keep` most-recent `.md` files in `dir`, deleting older ones.
fn prune_staged_dir(dir: &Path, keep: usize) -> io::Result<()> {
    let mut entries: Vec<(SystemTime, String, PathBuf)> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with('.') || !name.ends_with(".md") {
            continue;
        }
        let mtime = entry
            .metadata()
            .and_then(|m| m.modified())
            .unwrap_or(UNIX_EPOCH);
        let stem = name.strip_suffix(".md").unwrap_or(name);
        let id_key = stem.rsplit_once('-').map_or(stem, |(_, id)| id).to_owned();
        entries.push((mtime, id_key, path));
    }
    if entries.len() <= keep {
        return Ok(());
    }
    // Sort newest first: compare mtime descending, then monotonic short-id descending so rapid
    // creations within the same coarse filesystem timestamp tick still prune oldest-first.
    entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    for (_, _, old_path) in entries.into_iter().skip(keep) {
        let _ = std::fs::remove_file(old_path);
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn stages_all_variants_with_valid_single_line_drafts_and_0700_dir() {
        let dir = tempfile::tempdir().unwrap();
        let items = [
            StagedItem::QueryError {
                target: "dev-local".into(),
                database: Some("analytics".into()),
                sql: "SELECT * FROM missing_tbl".into(),
                error_code: Some(60),
                error_message: "Table analytics.missing_tbl does not exist".into(),
            },
            StagedItem::QueryResult {
                target: "dev-local".into(),
                database: Some("analytics".into()),
                sql: "SELECT id, name FROM events LIMIT 2".into(),
                row_count: 2,
                columns: vec![
                    ("id".into(), "UInt64".into()),
                    ("name".into(), "String".into()),
                ],
                sample_rows: vec![
                    vec!["1".into(), "signup".into()],
                    vec!["2".into(), "purchase|card".into()],
                ],
            },
            StagedItem::Table {
                target: "prod-eu".into(),
                database: "analytics".into(),
                table: "events".into(),
                engine: "MergeTree".into(),
                ddl: Some(
                    "CREATE TABLE analytics.events (id UInt64, ts DateTime) ENGINE = MergeTree ORDER BY id"
                        .into(),
                ),
                columns: vec![
                    ("id".into(), "UInt64".into()),
                    ("ts".into(), "DateTime".into()),
                ],
            },
            StagedItem::Lineage {
                target: "prod-eu".into(),
                focus_node: "analytics.events_mv".into(),
                upstream: vec!["analytics.raw_events".into()],
                downstream: vec!["mart.daily_rollups".into()],
                clickpipes: vec!["pipe-kafka-events".into()],
            },
            StagedItem::CompareDiff {
                left_target: "prod-eu".into(),
                right_target: "local-dev".into(),
                summary: "1 table modified, 1 table added".into(),
                diff_text: "- ENGINE = MergeTree\n+ ENGINE = ReplacingMergeTree\n".into(),
            },
            StagedItem::PromoteToCloud {
                project_name: "acme-analytics".into(),
                local_servers: vec!["default (ClickHouse 25.8, port 8123)".into()],
                local_postgres: vec!["pg-orders (Postgres 17, port 5432)".into()],
                ddls: vec![
                    "CREATE TABLE analytics.events (id UInt64) ENGINE = MergeTree ORDER BY id"
                        .into(),
                ],
                materialized_views: vec![
                    "CREATE MATERIALIZED VIEW analytics.events_mv TO mart.events_agg AS SELECT id FROM analytics.events"
                        .into(),
                ],
                sources: vec!["Kafka topic orders.v1".into(), "Postgres CDC pg-orders".into()],
                target_org: Some("acme-cloud".into()),
                target_region: Some("us-east-1".into()),
                notes: Some("Keep retention at 90 days".into()),
            },
        ];

        for item in &items {
            let staged = stage_for_agent(dir.path(), item).unwrap();
            assert!(staged.file_path.exists());
            assert!(
                staged.relative_ref.starts_with(&format!(
                    ".clickhouse/workbench/staged/{}-",
                    item.kind_slug()
                )),
                "{}",
                staged.relative_ref
            );
            assert!(staged.relative_ref.ends_with(".md"));
            assert!(
                staged
                    .draft_text
                    .contains(&format!("@{}", staged.relative_ref)),
                "{}",
                staged.draft_text
            );
            assert!(
                !staged.draft_text.contains('\n') && !staged.draft_text.contains('\r'),
                "draft must be single-line with no trailing Enter: {:?}",
                staged.draft_text
            );
            let content = std::fs::read_to_string(&staged.file_path).unwrap();
            assert!(content.contains("Staged by ClickHouse Workbench"));
        }

        // Verify directory permissions (0700) and PromoteToCloud checklist content.
        let sdir = staged_dir(dir.path());
        let dir_mode = std::fs::metadata(&sdir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);

        let promote_md = render_markdown(items.last().unwrap());
        assert!(promote_md.contains("acme-analytics"));
        assert!(promote_md.contains("SharedMergeTree"));
        assert!(promote_md.contains("ClickPipes"));
        assert!(promote_md.contains("us-east-1"));
        assert!(promote_md.contains("pg-orders"));
    }

    #[test]
    fn redacts_passwords_and_api_secrets_from_staged_files_and_drafts() {
        let dir = tempfile::tempdir().unwrap();
        let item = StagedItem::PromoteToCloud {
            project_name: "acme\nsecret=projSec1".into(),
            local_servers: vec!["https://default:srvPass22@localhost:8123".into()],
            local_postgres: vec!["postgres://pguser:pgPass33@localhost:5432/app".into()],
            ddls: vec![
                "CREATE TABLE t ENGINE = S3('https://b.example/f.parquet', 'AKIASTAGE44', 's3StageSecret55', 'Parquet')".into(),
                "CREATE USER bob IDENTIFIED WITH sha256_password BY 'bobPass66'".into(),
            ],
            materialized_views: vec![
                "SELECT * FROM postgresql('pg:5432', 'app', 'orders', 'u', 'pgMvPass77')".into(),
            ],
            sources: vec!["chctl cloud auth login --api-key K88 --api-secret S99".into()],
            target_org: Some("acme".into()),
            target_region: None,
            notes: Some("api_secret=noteSecret100 password=notePass101".into()),
        };

        let staged = stage_for_agent(dir.path(), &item).unwrap();
        let body = std::fs::read_to_string(&staged.file_path).unwrap();
        for secret in [
            "projSec1",
            "srvPass22",
            "pgPass33",
            "AKIASTAGE44",
            "s3StageSecret55",
            "bobPass66",
            "pgMvPass77",
            "K88",
            "S99",
            "noteSecret100",
            "notePass101",
        ] {
            assert!(!body.contains(secret), "{secret} leaked in body:\n{body}");
            assert!(
                !staged.draft_text.contains(secret),
                "{secret} leaked in draft: {}",
                staged.draft_text
            );
        }
        assert!(!staged.draft_text.contains('\n'));
    }

    #[test]
    fn prunes_staged_files_beyond_max_limit() {
        let dir = tempfile::tempdir().unwrap();
        let mut created = Vec::new();
        for i in 0..(MAX_STAGED_FILES + 5) {
            let item = StagedItem::QueryError {
                target: format!("t-{i}"),
                database: None,
                sql: format!("SELECT {i}"),
                error_code: Some(1),
                error_message: format!("err {i}"),
            };
            let staged = stage_for_agent(dir.path(), &item).unwrap();
            created.push(staged.file_path);
        }

        let sdir = staged_dir(dir.path());
        let remaining: Vec<_> = std::fs::read_dir(&sdir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(remaining.len(), MAX_STAGED_FILES);
        // The oldest 5 were pruned, and the newest 30 remain.
        for old in &created[..5] {
            assert!(!old.exists(), "expected {} to be pruned", old.display());
        }
        for recent in &created[5..] {
            assert!(recent.exists(), "expected {} to remain", recent.display());
        }
    }
}
