//! Export (WB-032): the full result of a statement streamed to a file in a server-side format,
//! never from the capped grid.
//!
//! [`export`] re-runs the statement as `Format::Raw(<wire>)` (`default_format=<wire>` on HTTP,
//! `--format <wire>` on the Query API) with no row cap, and writes the bytes to `<path>.part`
//! through a 1 MiB buffered writer. On success the file is fsynced and renamed to `<path>`; on any
//! failure or cancel the `.part` file is removed, so a failed export never leaves a file.
//!
//! **Mid-stream errors in raw bytes.** A server that fails after the body started appends the
//! exception to the bytes. [`RawSink`] holds back the last 64 KiB until the stream ends, then cuts
//! off a tagged `__exception__` block (with `X-ClickHouse-Exception-Tag`), else a trailing block
//! that starts at a line beginning with `Code: <n>. DB::Exception:` and parses as an exception,
//! and raises it as [`ExportError::Server`]. Data that legitimately ends with such a line is the
//! accepted false positive.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::io::{AsyncWrite, AsyncWriteExt, BufWriter};
use tokio::time::Instant;

use crate::error::{QueryError, ServerError, parse_exception, tagged_exception};
use crate::transport::{Format, QueryEvent, QueryRequest, QueryTransport};

/// The tail [`RawSink`] holds back to look for a trailing exception.
pub const TAIL: usize = 64 << 10;
/// The buffered writer's capacity.
pub const WRITE_BUFFER: usize = 1 << 20;

/// A format the user can export to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ExportFormat {
    Csv,
    Tsv,
    JsonLines,
    Parquet,
}

impl ExportFormat {
    /// Menu order.
    pub const ALL: [ExportFormat; 4] = [
        ExportFormat::Csv,
        ExportFormat::Tsv,
        ExportFormat::JsonLines,
        ExportFormat::Parquet,
    ];

    /// The ClickHouse format name sent as `default_format` / `--format`.
    pub fn wire(self) -> &'static str {
        match self {
            ExportFormat::Csv => "CSVWithNames",
            ExportFormat::Tsv => "TabSeparatedWithNames",
            ExportFormat::JsonLines => "JSONEachRow",
            ExportFormat::Parquet => "Parquet",
        }
    }

    /// The file extension, without the dot.
    pub fn ext(self) -> &'static str {
        match self {
            ExportFormat::Csv => "csv",
            ExportFormat::Tsv => "tsv",
            ExportFormat::JsonLines => "jsonl",
            ExportFormat::Parquet => "parquet",
        }
    }

    /// The menu label.
    pub fn label(self) -> &'static str {
        match self {
            ExportFormat::Csv => "CSV",
            ExportFormat::Tsv => "TSV",
            ExportFormat::JsonLines => "JSON lines",
            ExportFormat::Parquet => "Parquet",
        }
    }

    /// A binary format: HTTP only (the Query API guidance is a native client for those).
    pub fn needs_http(self) -> bool {
        self == ExportFormat::Parquet
    }

    /// The format whose extension is `ext` (case-insensitive).
    pub fn from_ext(ext: &str) -> Option<ExportFormat> {
        Self::ALL
            .into_iter()
            .find(|f| f.ext().eq_ignore_ascii_case(ext))
    }
}

/// Why an export did not produce its file.
#[derive(Debug)]
pub enum ExportError {
    /// The server reported an error, before the body or at the end of the stream.
    Server(ServerError),
    /// Writing the file failed.
    Io(io::Error),
    /// The query itself failed (connect, auth, cancel, a truncated body, chctl).
    Query(QueryError),
    /// The format needs a direct (HTTP) connection.
    NeedsHttp,
}

impl ExportError {
    pub fn is_cancelled(&self) -> bool {
        matches!(self, ExportError::Query(QueryError::Cancelled { .. }))
    }
}

impl fmt::Display for ExportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExportError::Server(e) => write!(f, "Code {}: {}", e.code, e.message),
            ExportError::Io(e) => write!(f, "couldn't write the file: {e}"),
            ExportError::Query(e) => write!(f, "{e}"),
            ExportError::NeedsHttp => {
                f.write_str("Parquet export needs a direct connection; add the service password")
            }
        }
    }
}

impl std::error::Error for ExportError {}

impl From<io::Error> for ExportError {
    fn from(e: io::Error) -> Self {
        ExportError::Io(e)
    }
}

impl From<QueryError> for ExportError {
    fn from(e: QueryError) -> Self {
        match e {
            QueryError::Server(s) => ExportError::Server(s),
            e => ExportError::Query(e),
        }
    }
}

/// A writer that holds back the last [`TAIL`] bytes until the stream ends, so a trailing server
/// exception never reaches the file.
pub struct RawSink<W> {
    w: W,
    tag: Option<String>,
    tail: Vec<u8>,
    written: u64,
    /// The last byte written through to `w` (a line start check for the tail's first byte).
    last: Option<u8>,
}

impl<W: AsyncWrite + Unpin> RawSink<W> {
    /// `exception_tag`: the response's `X-ClickHouse-Exception-Tag`, if any.
    pub fn new(w: W, exception_tag: Option<String>) -> Self {
        RawSink {
            w,
            tag: exception_tag,
            tail: Vec::new(),
            written: 0,
            last: None,
        }
    }

    /// Bytes so far (written through plus held back).
    pub fn bytes(&self) -> u64 {
        self.written + self.tail.len() as u64
    }

    pub async fn write(&mut self, b: &[u8]) -> io::Result<()> {
        self.tail.extend_from_slice(b);
        // Write through in batches: keep at most 2 × TAIL, so small writes don't move the tail
        // each time.
        if self.tail.len() > 2 * TAIL {
            let n = self.tail.len() - TAIL;
            self.w.write_all(&self.tail[..n]).await?;
            self.last = Some(self.tail[n - 1]);
            self.written += n as u64;
            self.tail.drain(..n);
        }
        Ok(())
    }

    /// The stream ended: raise a trailing exception, else write the tail and flush. Returns the
    /// bytes written.
    pub async fn finish(self) -> Result<u64, ExportError> {
        self.finish_into().await.map(|(n, _)| n)
    }

    /// [`finish`](Self::finish), handing the writer back (to fsync the file).
    pub async fn finish_into(mut self) -> Result<(u64, W), ExportError> {
        let line_start = self.last.is_none_or(|b| b == b'\n');
        if let Some((_, e)) = trailing_exception(&self.tail, self.tag.as_deref(), line_start) {
            return Err(ExportError::Server(e));
        }
        self.w.write_all(&self.tail).await?;
        self.written += self.tail.len() as u64;
        self.w.flush().await?;
        Ok((self.written, self.w))
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Whether `b` starts `Code: <digits>. DB::Exception:`.
fn starts_exception(b: &[u8]) -> bool {
    let Some(rest) = b.strip_prefix(b"Code: ") else {
        return false;
    };
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    digits > 0 && rest[digits..].starts_with(b". DB::Exception:")
}

/// The exception at the end of `tail`: where it starts and what it says. A tagged block for
/// `tag`, else the last line (a line start; `line_start` says whether byte 0 is one) beginning
/// `Code: <n>. DB::Exception:` from which the rest parses as an exception.
pub fn trailing_exception(
    tail: &[u8],
    tag: Option<&str>,
    line_start: bool,
) -> Option<(usize, ServerError)> {
    if let Some(tag) = tag {
        let needle = format!("__exception__\r\n{tag}\r\n");
        if let Some(i) = find(tail, needle.as_bytes()) {
            let at = if i >= 2 && &tail[i - 2..i] == b"\r\n" {
                i - 2
            } else {
                i
            };
            let text = String::from_utf8_lossy(&tail[at..]);
            if let Some(e) = tagged_exception(&text, Some(tag)).and_then(parse_exception) {
                return Some((at, e));
            }
        }
    }
    let mut starts = (0..tail.len())
        .filter(|&i| {
            if i == 0 {
                line_start
            } else {
                tail[i - 1] == b'\n'
            }
        })
        .filter(|&i| starts_exception(&tail[i..]));
    let last = starts.next_back()?;
    let e = parse_exception(&String::from_utf8_lossy(&tail[last..]))?;
    Some((last, e))
}

/// Where an export stands, for the job row.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExportProgress {
    pub bytes: u64,
    /// Rows the server read, when the transport reports progress.
    pub read_rows: Option<u64>,
    pub elapsed: Duration,
}

/// A finished export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportDone {
    pub path: PathBuf,
    pub bytes: u64,
    /// Rows in the result, when the server said (`X-ClickHouse-Summary` or progress).
    pub rows: Option<u64>,
    pub elapsed: Duration,
}

/// `<path>.part`: where the bytes go until the export succeeds.
pub fn part_path(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(".part");
    PathBuf::from(s)
}

/// The request [`export`] sends for `q`: `Format::Raw(<wire>)`, no row cap, sessionless.
pub fn request(mut q: QueryRequest, f: ExportFormat) -> QueryRequest {
    q.format = Format::Raw(f.wire().to_owned());
    q.max_rows = 0;
    q.session = None;
    q
}

/// Run `q` as an export to `path` (see the module docs). `progress` is called after every chunk
/// written and every progress event.
pub async fn export(
    t: &dyn QueryTransport,
    q: QueryRequest,
    f: ExportFormat,
    path: &Path,
    progress: impl Fn(ExportProgress) + Send,
) -> Result<ExportDone, ExportError> {
    if f.needs_http() && !t.capabilities().binary_formats {
        return Err(ExportError::NeedsHttp);
    }
    let part = part_path(path);
    let r = run(t, request(q, f), &part, path, &progress).await;
    if r.is_err() {
        let _ = tokio::fs::remove_file(&part).await;
    }
    r
}

async fn run(
    t: &dyn QueryTransport,
    q: QueryRequest,
    part: &Path,
    path: &Path,
    progress: &(impl Fn(ExportProgress) + Send),
) -> Result<ExportDone, ExportError> {
    let started = Instant::now();
    let mut stream = t.execute(q).await?;
    let file = tokio::fs::File::create(part).await?;
    let mut sink: Option<RawSink<BufWriter<tokio::fs::File>>> = None;
    let mut file = Some(file);
    let mut p = ExportProgress::default();
    let mut rows = None;
    let mut ended = false;
    let mut open = |tag: Option<String>, sink: &mut Option<RawSink<_>>| {
        if let Some(f) = file.take() {
            *sink = Some(RawSink::new(BufWriter::with_capacity(WRITE_BUFFER, f), tag));
        }
    };
    while let Some(ev) = stream.next().await {
        match ev {
            QueryEvent::Started(h) => {
                if let Some(s) = h.summary.as_ref().filter(|s| s.result_rows > 0) {
                    rows = Some(s.result_rows);
                }
                open(h.exception_tag, &mut sink);
            }
            QueryEvent::Bytes(b) => {
                open(None, &mut sink);
                if let Some(s) = sink.as_mut() {
                    s.write(&b).await?;
                    p.bytes = s.bytes();
                }
                p.elapsed = started.elapsed();
                progress(p);
            }
            QueryEvent::Progress(pr) => {
                p.read_rows = Some(pr.read_rows);
                if pr.result_rows > 0 {
                    rows = Some(pr.result_rows);
                }
                p.elapsed = started.elapsed();
                progress(p);
            }
            QueryEvent::Failed(e) => return Err(e.into()),
            QueryEvent::Finished(fin) => {
                if let Some(s) = fin.summary.as_ref().filter(|s| s.result_rows > 0) {
                    rows = Some(s.result_rows);
                }
                ended = true;
                break;
            }
            QueryEvent::Capped { .. } => {
                ended = true;
                break;
            }
            QueryEvent::Schema(_) | QueryEvent::Rows(_) => {}
        }
    }
    if !ended {
        return Err(ExportError::Query(QueryError::Truncated { rows: 0 }));
    }
    open(None, &mut sink);
    let Some(sink) = sink else {
        return Err(ExportError::Io(io::Error::other("no file")));
    };
    let (bytes, mut w) = sink.finish_into().await?;
    w.flush().await?;
    w.get_ref().sync_all().await?;
    drop(w);
    tokio::fs::rename(part, path).await?;
    Ok(ExportDone {
        path: path.to_path_buf(),
        bytes,
        rows,
        elapsed: started.elapsed(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    async fn sink_all(chunks: &[&[u8]], tag: Option<&str>) -> (Result<u64, ExportError>, Vec<u8>) {
        let mut out = Vec::new();
        let r = {
            let mut s = RawSink::new(&mut out, tag.map(str::to_owned));
            for c in chunks {
                s.write(c).await.unwrap();
            }
            s.finish().await
        };
        (r, out)
    }

    #[tokio::test]
    async fn clean_streams_pass_byte_for_byte() {
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let parts: Vec<&[u8]> = big.chunks(7_001).collect();
        let (r, out) = sink_all(&parts, Some("wbtag")).await;
        assert_eq!(r.unwrap(), big.len() as u64);
        assert_eq!(out, big);
        let csv = b"\"n\",\"s\"\n1,\"Code: 241. DB::Exception: in a cell\"\n";
        let (r, out) = sink_all(&[csv], None).await;
        assert_eq!(r.unwrap(), csv.len() as u64);
        assert_eq!(out, csv);
    }

    #[tokio::test]
    async fn cuts_a_tagged_exception_block() {
        let body = b"1\n2\n\r\n__exception__\r\nwbtag\r\nCode: 241. DB::Exception: Memory limit exceeded. (MEMORY_LIMIT_EXCEEDED) (version 26.9.1.1312 (official build))\n140 wbtag\r\n__exception__\r\n";
        let (r, out) = sink_all(&[&body[..3], &body[3..]], Some("wbtag")).await;
        let Err(ExportError::Server(e)) = r else {
            panic!("expected a server error, got {r:?}");
        };
        assert_eq!(e.code, 241);
        assert_eq!(e.name.as_deref(), Some("MEMORY_LIMIT_EXCEEDED"));
        assert!(out.is_empty(), "nothing reaches the file");
        let (at, _) = trailing_exception(body, Some("wbtag"), true).unwrap();
        assert_eq!(&body[..at], b"1\n2\n");
    }

    #[tokio::test]
    async fn cuts_a_plain_trailing_exception() {
        let rows: String = (0..20_000).map(|i| format!("{i},row{i}\n")).collect();
        let exc = "Code: 241. DB::Exception: Memory limit (total) exceeded: would use 9.31 GiB. (MEMORY_LIMIT_EXCEEDED) (version 24.10.4.191 (official build))\n";
        let body = format!("{rows}{exc}");
        let (r, out) = sink_all(&[body.as_bytes()], None).await;
        let Err(ExportError::Server(e)) = r else {
            panic!("expected a server error, got {r:?}");
        };
        assert_eq!(e.code, 241);
        assert!(
            out.len() < rows.len(),
            "the held-back tail never reached the file"
        );
        let (at, _) = trailing_exception(body.as_bytes(), None, true).unwrap();
        assert_eq!(at, rows.len());
        // Not at a line start: data.
        let mid = format!("x,{exc}");
        assert!(trailing_exception(mid.as_bytes(), None, true).is_none());
        assert!(trailing_exception(exc.as_bytes(), None, false).is_none());
    }

    #[test]
    fn formats_and_paths() {
        assert_eq!(ExportFormat::Parquet.wire(), "Parquet");
        assert_eq!(ExportFormat::JsonLines.ext(), "jsonl");
        assert!(ExportFormat::Parquet.needs_http() && !ExportFormat::Csv.needs_http());
        assert_eq!(ExportFormat::from_ext("TSV"), Some(ExportFormat::Tsv));
        assert_eq!(
            part_path(Path::new("/x/orders.parquet")),
            PathBuf::from("/x/orders.parquet.part")
        );
        let q = request(QueryRequest::user("SELECT 1"), ExportFormat::Csv);
        assert_eq!(q.format, Format::Raw("CSVWithNames".into()));
        assert_eq!(q.max_rows, 0);
        assert!(q.session.is_none());
    }
}
