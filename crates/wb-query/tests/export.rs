//! Export (WB-032) against `FakeClickHouse`: a 1 M-row Parquet export writes exactly the served
//! bytes and leaves no `.part`; a server error mid-stream (tagged or plain) leaves no file.

#![allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use wb_query::export::{ExportError, ExportFormat, export, part_path};
use wb_query::fake::FakeClickHouse;
use wb_query::fake::cassette::{self, generate};
use wb_query::http::{HttpDirect, HttpEndpoint};
use wb_query::transport::QueryRequest;

fn file(case: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/http/handwritten")
        .join(format!("{case}.json"))
}

async fn fake(case: &str) -> (FakeClickHouse, HttpDirect) {
    let f = FakeClickHouse::with(cassette::load(&file(case)).unwrap()).await;
    let t = HttpDirect::new(HttpEndpoint::local(f.port())).unwrap();
    (f, t)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_million_rows_to_parquet_writes_the_served_bytes() {
    let (f, t) = fake("export-parquet-1m").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("numbers.parquet");
    let seen = Arc::new(AtomicU64::new(0));
    let s = seen.clone();
    let q = QueryRequest::user("SELECT number AS n FROM numbers(1000000)");
    let done = export(&t, q, ExportFormat::Parquet, &path, move |p| {
        s.store(p.bytes, Ordering::Relaxed);
    })
    .await
    .unwrap();

    let c = cassette::load(&file("export-parquet-1m")).unwrap();
    let g = c[0].response.generate.as_ref().unwrap();
    let served = generate(g, "Parquet").concat().into_bytes();
    let wrote = std::fs::read(&path).unwrap();
    assert_eq!(wrote.len(), served.len());
    assert!(wrote == served, "the file is the served bytes");
    assert_eq!(done.bytes, served.len() as u64);
    assert_eq!(seen.load(Ordering::Relaxed), served.len() as u64);
    assert!(!part_path(&path).exists(), "no .part remains");

    let req = f
        .requests()
        .into_iter()
        .find(|r| r.body.contains("numbers(1000000)"))
        .unwrap();
    assert_eq!(req.param("default_format"), Some("Parquet"));
    assert_eq!(req.param("max_result_rows"), None);
    assert_eq!(req.param("session_id"), None, "exports are sessionless");
    assert!(
        req.param("output_format_json_quote_denormals").is_none(),
        "raw exports get the server's own output settings"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tagged_exception_mid_stream_leaves_no_file() {
    let (_f, t) = fake("export-midstream-tagged").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("boom.csv");
    let q = QueryRequest::user(
        "SELECT number, throwIf(number = 300, 'boom') AS x FROM system.numbers LIMIT 1000",
    );
    let r = export(&t, q, ExportFormat::Csv, &path, |_| {}).await;
    let Err(ExportError::Server(e)) = r else {
        panic!("expected a server error, got {r:?}");
    };
    assert_eq!(e.code, 395);
    assert!(!path.exists() && !part_path(&path).exists(), "no file left");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plain_trailing_exception_leaves_no_file() {
    let (_f, t) = fake("export-midstream-plain").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("boom.tsv");
    let q = QueryRequest::user(
        "SELECT number, throwIf(number = 301, 'boom') AS x FROM system.numbers LIMIT 1000",
    );
    let r = export(&t, q, ExportFormat::Tsv, &path, |_| {}).await;
    let Err(ExportError::Server(e)) = r else {
        panic!("expected a server error, got {r:?}");
    };
    assert_eq!(e.code, 395);
    assert!(!path.exists() && !part_path(&path).exists(), "no file left");
}
