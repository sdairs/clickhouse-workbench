//! The streaming row decoder: response body bytes in, [`QueryEvent`]s out.
//!
//! [`RowDecoder`] takes byte chunks in any split and emits the same events for every split. It
//! has no clock: rows are batched into [`Chunk`]s of [`CHUNK_ROWS`] and the transport calls
//! [`RowDecoder::flush`] after a network read when 50 ms have passed since the last chunk.
//! Exceptions that arrive after the rows started (four framings, see [`crate::error`]) end the
//! stream with `Failed(Server { during: AfterRows(n) })`, keeping the rows before them.

use std::fmt;
use std::sync::Arc;

use serde::Deserialize;
use serde::de::{DeserializeSeed, Deserializer, SeqAccess, Visitor};
use serde_json::value::RawValue;

use crate::error::{Phase, QueryError, ServerError, in_format_exception, parse_exception_body};
use crate::progress::parse_progress;
use crate::result::{CHUNK_ROWS, Chunk, ColumnMeta, Schema};
use crate::transport::{Finish, QueryEvent};
use crate::types::parse_type;

mod cells;
use cells::ColBuilder;

/// The row formats the decoder reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WireFormat {
    /// `JSONCompactEachRowWithNamesAndTypes`: names line, types line, one array per row.
    CompactWithNamesAndTypes,
    /// `JSONCompactEachRowWithProgress` (servers ≥ 25.1): one object per line.
    CompactWithProgress,
}

impl WireFormat {
    pub fn name(self) -> &'static str {
        match self {
            WireFormat::CompactWithNamesAndTypes => "JSONCompactEachRowWithNamesAndTypes",
            WireFormat::CompactWithProgress => "JSONCompactEachRowWithProgress",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "JSONCompactEachRowWithNamesAndTypes" => Some(WireFormat::CompactWithNamesAndTypes),
            "JSONCompactEachRowWithProgress" => Some(WireFormat::CompactWithProgress),
            _ => None,
        }
    }
}

/// Tail bytes kept while looking for an exception after a line failed to decode.
const TAIL_LIMIT: usize = 1 << 20;
/// A failed tail this long with no sign of an exception is a decode error at once.
const TAIL_PROBE: usize = 64 << 10;

#[derive(Debug)]
enum State {
    Names,
    Types(Vec<String>),
    Rows,
    /// A line failed; collecting the rest to look for an exception.
    Tail {
        line: u64,
        message: String,
    },
    Done,
}

/// The streaming decoder. See the module docs.
pub struct RowDecoder {
    wire: WireFormat,
    max_rows: usize,
    tag: Option<String>,
    buf: Vec<u8>,
    line: u64,
    state: State,
    schema: Option<Arc<Schema>>,
    cols: Vec<ColBuilder>,
    pending: usize,
    rows: usize,
    /// A one-string row that may be an in-format exception if nothing follows it.
    suspect: Option<Vec<u8>>,
    tail: Vec<u8>,
    totals: Option<Arc<Chunk>>,
}

impl fmt::Debug for RowDecoder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RowDecoder")
            .field("wire", &self.wire)
            .field("rows", &self.rows)
            .field("state", &self.state)
            .finish_non_exhaustive()
    }
}

impl RowDecoder {
    pub fn new(wire: WireFormat, max_rows: usize) -> Self {
        RowDecoder {
            wire,
            max_rows,
            tag: None,
            buf: Vec::new(),
            line: 0,
            state: match wire {
                WireFormat::CompactWithNamesAndTypes => State::Names,
                WireFormat::CompactWithProgress => State::Rows,
            },
            schema: None,
            cols: Vec::new(),
            pending: 0,
            rows: 0,
            suspect: None,
            tail: Vec::new(),
            totals: None,
        }
    }

    /// The response's `X-ClickHouse-Exception-Tag`, so a tagged exception block is matched
    /// exactly.
    pub fn with_exception_tag(mut self, tag: Option<String>) -> Self {
        self.tag = tag;
        self
    }

    /// Rows decoded so far.
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// Feed body bytes; returns the events they complete.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<QueryEvent> {
        let mut out = Vec::new();
        if matches!(self.state, State::Done) {
            return out;
        }
        if matches!(self.state, State::Tail { .. }) {
            self.tail.extend_from_slice(bytes);
            self.check_tail(&mut out);
            return out;
        }
        self.buf.extend_from_slice(bytes);
        let buf = std::mem::take(&mut self.buf);
        let mut start = 0;
        while let Some(nl) = buf[start..].iter().position(|&b| b == b'\n') {
            let end = start + nl + 1;
            self.line += 1;
            self.on_line(&buf[start..end], &mut out);
            start = end;
            if matches!(self.state, State::Done) {
                return out;
            }
            if matches!(self.state, State::Tail { .. }) {
                self.tail.extend_from_slice(&buf[start..]);
                self.check_tail(&mut out);
                return out;
            }
        }
        self.buf = buf;
        self.buf.drain(..start);
        out
    }

    /// Emit the rows decoded since the last chunk, if any.
    pub fn flush(&mut self) -> Option<QueryEvent> {
        if self.pending == 0 {
            return None;
        }
        let rows = std::mem::take(&mut self.pending);
        let columns = self.cols.iter_mut().map(ColBuilder::take).collect();
        Some(QueryEvent::Rows(Arc::new(Chunk::new(rows, columns))))
    }

    /// The body ended: emit what is left and the final `Finished` or `Failed`.
    pub fn finish(mut self) -> Vec<QueryEvent> {
        let mut out = Vec::new();
        if matches!(self.state, State::Done) {
            return out;
        }
        let partial = !self.buf.is_empty() && !matches!(self.state, State::Tail { .. });
        if partial {
            let buf = std::mem::take(&mut self.buf);
            self.line += 1;
            self.on_line(&buf, &mut out);
            if matches!(self.state, State::Done) {
                return out;
            }
        }
        if let State::Tail { line, message } = std::mem::replace(&mut self.state, State::Done) {
            if let Some(s) = self.suspect.take() {
                self.push_cells_line(&s, &mut out);
            }
            let text = String::from_utf8_lossy(&self.tail);
            if let Some(e) = parse_exception_body(&text, self.tag.as_deref()) {
                self.fail(QueryError::Server(e), &mut out);
            } else if partial && !text.trim_end_matches('\r').contains('\n') {
                self.fail(QueryError::Truncated { rows: self.rows }, &mut out);
            } else {
                self.fail(QueryError::Decode { line, message }, &mut out);
            }
            return out;
        }
        if let Some(s) = self.suspect.take() {
            let text = String::from_utf8_lossy(&s);
            if let Some(e) = parse_exception_body(&text, None) {
                self.fail(QueryError::Server(e), &mut out);
                return out;
            }
            self.push_cells_line(&s, &mut out);
        }
        if let State::Types(_) = self.state {
            self.fail(QueryError::Truncated { rows: 0 }, &mut out);
            return out;
        }
        out.extend(self.flush());
        out.push(QueryEvent::Finished(Finish {
            rows: self.rows,
            totals: self.totals.take(),
            summary: None,
        }));
        out
    }

    fn phase(&self) -> Phase {
        if self.schema.is_none() && self.rows == 0 {
            Phase::BeforeRows
        } else {
            Phase::AfterRows(self.rows)
        }
    }

    fn fail(&mut self, e: QueryError, out: &mut Vec<QueryEvent>) {
        out.extend(self.flush());
        let e = match e {
            QueryError::Server(s) => QueryError::Server(ServerError {
                during: self.phase(),
                ..s
            }),
            e => e,
        };
        out.push(QueryEvent::Failed(e));
        self.state = State::Done;
    }

    fn enter_tail(&mut self, line: &[u8], message: String) {
        self.tail.clear();
        self.tail.extend_from_slice(line);
        self.state = State::Tail {
            line: self.line,
            message,
        };
    }

    fn check_tail(&mut self, out: &mut Vec<QueryEvent>) {
        let n = self.tail.len();
        if n < TAIL_PROBE {
            return;
        }
        let hint = |t: &[u8]| {
            t.windows(6).any(|w| w == b"Code: ") || t.windows(13).any(|w| w == b"__exception__")
        };
        if n >= TAIL_LIMIT || !hint(&self.tail) {
            let text = String::from_utf8_lossy(&self.tail).into_owned();
            let State::Tail { line, message } = std::mem::replace(&mut self.state, State::Done)
            else {
                return;
            };
            match parse_exception_body(&text, self.tag.as_deref()) {
                Some(e) => self.fail(QueryError::Server(e), out),
                None => self.fail(QueryError::Decode { line, message }, out),
            }
        }
    }

    fn on_line(&mut self, line: &[u8], out: &mut Vec<QueryEvent>) {
        match self.wire {
            WireFormat::CompactWithNamesAndTypes => self.on_compact(line, out),
            WireFormat::CompactWithProgress => self.on_progress_line(line, out),
        }
    }

    fn on_compact(&mut self, line: &[u8], out: &mut Vec<QueryEvent>) {
        match &mut self.state {
            State::Names => match serde_json::from_slice::<Vec<String>>(line) {
                Ok(names) => self.state = State::Types(names),
                Err(e) => self.enter_tail(line, format!("names line: {e}")),
            },
            State::Types(names) => match serde_json::from_slice::<Vec<String>>(line) {
                Ok(types) if types.len() == names.len() => {
                    let names = std::mem::take(names);
                    let schema = names
                        .into_iter()
                        .zip(types)
                        .map(|(name, type_text)| ColumnMeta {
                            ty: parse_type(&type_text),
                            name,
                            type_text,
                        })
                        .collect();
                    self.set_schema(Schema { columns: schema }, out);
                    self.state = State::Rows;
                }
                Ok(_) => self.enter_tail(line, "types line does not match the names".into()),
                Err(e) => self.enter_tail(line, format!("types line: {e}")),
            },
            State::Rows => {
                if let Some(s) = self.suspect.take() {
                    self.push_cells_line(&s, out);
                }
                if self.cols.len() == 1
                    && line.starts_with(b"[\"Code: ")
                    && std::str::from_utf8(line)
                        .ok()
                        .and_then(|l| in_format_exception(l.trim()))
                        .is_some()
                {
                    self.suspect = Some(line.to_vec());
                    return;
                }
                self.push_cells_line(line, out);
            }
            State::Tail { .. } | State::Done => {}
        }
    }

    fn set_schema(&mut self, schema: Schema, out: &mut Vec<QueryEvent>) {
        self.cols = schema
            .columns
            .iter()
            .map(|c| ColBuilder::new(&c.ty))
            .collect();
        let schema = Arc::new(schema);
        self.schema = Some(schema.clone());
        out.push(QueryEvent::Schema(schema));
    }

    /// Decode one JSON array of cells into the builders (or move to the tail on failure).
    fn push_cells_line(&mut self, line: &[u8], out: &mut Vec<QueryEvent>) {
        if self.rows >= self.max_rows {
            out.extend(self.flush());
            out.push(QueryEvent::Capped { at: self.max_rows });
            self.state = State::Done;
            return;
        }
        let mut cells: Vec<&RawValue> = Vec::with_capacity(self.cols.len());
        if let Err(e) = parse_cells(line, &mut cells) {
            self.enter_tail(line, e);
            return;
        }
        if cells.len() != self.cols.len() {
            let m = format!(
                "row has {} cells, expected {}",
                cells.len(),
                self.cols.len()
            );
            self.enter_tail(line, m);
            return;
        }
        if let Err(e) = push_row(&mut self.cols, &cells) {
            // Columns before the failing one already took a value: drop the partial row.
            let rows = self.pending;
            for c in &mut self.cols {
                c.truncate(rows);
            }
            self.enter_tail(line, e);
            return;
        }
        self.pending += 1;
        self.rows += 1;
        if self.pending == CHUNK_ROWS {
            out.extend(self.flush());
        }
    }

    fn on_progress_line(&mut self, line: &[u8], out: &mut Vec<QueryEvent>) {
        #[derive(Deserialize)]
        struct Meta {
            name: String,
            #[serde(rename = "type")]
            ty: String,
        }
        #[derive(Deserialize)]
        struct Obj<'a> {
            #[serde(borrow, default)]
            row: Option<&'a RawValue>,
            #[serde(default)]
            meta: Option<Vec<Meta>>,
            #[serde(borrow, default)]
            progress: Option<&'a RawValue>,
            #[serde(borrow, default)]
            totals: Option<&'a RawValue>,
            #[serde(default)]
            exception: Option<String>,
        }
        let obj: Obj<'_> = match serde_json::from_slice(line) {
            Ok(o) => o,
            Err(e) => return self.enter_tail(line, e.to_string()),
        };
        if let Some(meta) = obj.meta {
            let columns = meta
                .into_iter()
                .map(|m| ColumnMeta {
                    ty: parse_type(&m.ty),
                    name: m.name,
                    type_text: m.ty,
                })
                .collect();
            self.set_schema(Schema { columns }, out);
        }
        if let Some(p) = obj.progress.and_then(|p| parse_progress(p.get())) {
            out.push(QueryEvent::Progress(p));
        }
        if let Some(row) = obj.row {
            if self.schema.is_none() {
                return self.enter_tail(line, "row before meta".into());
            }
            self.push_cells_line(row.get().as_bytes(), out);
            if let State::Tail { .. } = self.state {
                self.tail.clear();
                self.tail.extend_from_slice(line);
            }
        }
        if let Some(t) = obj.totals {
            let mut cols: Vec<ColBuilder> = self.cols.iter().map(ColBuilder::fresh).collect();
            let mut cells = Vec::new();
            if parse_cells(t.get().as_bytes(), &mut cells).is_ok()
                && cells.len() == cols.len()
                && push_row(&mut cols, &cells).is_ok()
            {
                let columns = cols.iter_mut().map(ColBuilder::take).collect();
                self.totals = Some(Arc::new(Chunk::new(1, columns)));
            }
        }
        if let Some(text) = obj.exception {
            let e = crate::error::parse_exception(&text).unwrap_or(ServerError {
                code: 0,
                name: None,
                message: text.clone(),
                position: None,
                during: Phase::BeforeRows,
                raw: text,
            });
            self.fail(QueryError::Server(e), out);
        }
    }
}

struct CellsSeed<'a, 'de>(&'a mut Vec<&'de RawValue>);

impl<'de> DeserializeSeed<'de> for CellsSeed<'_, 'de> {
    type Value = ();
    fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_seq(self)
    }
}

impl<'de> Visitor<'de> for CellsSeed<'_, 'de> {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON array of cells")
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while let Some(v) = seq.next_element::<&'de RawValue>()? {
            self.0.push(v);
        }
        Ok(())
    }
}

fn parse_cells<'de>(line: &'de [u8], cells: &mut Vec<&'de RawValue>) -> Result<(), String> {
    let mut de = serde_json::Deserializer::from_slice(line);
    CellsSeed(cells)
        .deserialize(&mut de)
        .and_then(|()| de.end())
        .map_err(|e| e.to_string())
}

fn push_row(cols: &mut [ColBuilder], cells: &[&RawValue]) -> Result<(), String> {
    for (i, (c, v)) in cols.iter_mut().zip(cells).enumerate() {
        c.push(v.get())
            .map_err(|e| format!("column {}: {e}", i + 1))?;
    }
    Ok(())
}
