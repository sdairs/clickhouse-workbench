//! Column-typed results: [`Schema`], columnar [`Chunk`]s of at most [`CHUNK_ROWS`] rows, and the
//! [`ResultSet`] the grid reads.
//!
//! Storage per column follows the table in WB-024 ("Decoder"): fixed-width numbers in typed
//! vectors, text in one arena per column, and sort keys beside text whose order is not lexical.
//! No number passes through `f64` unless its column is a float.

use std::cmp::Ordering;
use std::sync::Arc;

use crate::types::ChType;

/// Rows per [`Chunk`] at most.
pub const CHUNK_ROWS: usize = 4096;

/// One result column.
#[derive(Clone, Debug, PartialEq)]
pub struct ColumnMeta {
    pub name: String,
    /// The type as the server printed it.
    pub type_text: String,
    pub ty: ChType,
}

/// A result's columns.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Schema {
    pub columns: Vec<ColumnMeta>,
}

/// A borrowed cell value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CellRef<'a> {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    /// `(U)Int128/256`, exact decimal text.
    Big(&'a str),
    Float(f64),
    Decimal {
        mantissa: i128,
        scale: u8,
    },
    /// Decimal with precision above 38, exact text.
    BigDecimal(&'a str),
    Text(&'a str),
    /// Date, time and date-time text, already in the column's timezone.
    Temporal(&'a str),
    Uuid(&'a str),
    Ip(&'a str),
    Enum(&'a str),
    /// Raw JSON text for composite and unknown types.
    Json(&'a str),
}

/// A bitset over rows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Bits {
    words: Vec<u64>,
    len: usize,
}

impl Bits {
    pub(crate) fn push(&mut self, v: bool) {
        if self.len.is_multiple_of(64) {
            self.words.push(0);
        }
        if v && let Some(w) = self.words.last_mut() {
            *w |= 1 << (self.len % 64);
        }
        self.len += 1;
    }

    pub(crate) fn get(&self, i: usize) -> bool {
        self.words
            .get(i / 64)
            .is_some_and(|w| w & (1 << (i % 64)) != 0)
    }

    fn bytes(&self) -> usize {
        self.words.capacity() * 8
    }
}

/// Text cells: one `String` plus a `[start, end)` span per cell. Spans may repeat (interning).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Arena {
    pub(crate) buf: String,
    pub(crate) spans: Vec<[u32; 2]>,
}

impl Arena {
    pub(crate) fn push(&mut self, s: &str) {
        let start = self.buf.len() as u32;
        self.buf.push_str(s);
        self.spans.push([start, self.buf.len() as u32]);
    }

    /// Push a cell that repeats an earlier span.
    pub(crate) fn push_span(&mut self, span: [u32; 2]) {
        self.spans.push(span);
    }

    pub(crate) fn last_span(&self) -> Option<[u32; 2]> {
        self.spans.last().copied()
    }

    pub(crate) fn get(&self, i: usize) -> &str {
        let [a, b] = self.spans[i];
        &self.buf[a as usize..b as usize]
    }

    fn shrink(&mut self) {
        self.buf.shrink_to_fit();
        self.spans.shrink_to_fit();
    }

    fn bytes(&self) -> usize {
        self.buf.capacity() + self.spans.capacity() * 8
    }
}

/// Column storage.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Data {
    Bool(Bits),
    Int(Vec<i64>),
    UInt(Vec<u64>),
    /// `(U)Int128/256` text.
    Big(Arena),
    Float(Vec<f64>),
    Decimal {
        mantissa: Vec<i128>,
        scale: u8,
    },
    BigDecimal(Arena),
    Text(Arena),
    Temporal {
        text: Arena,
        key: Vec<i64>,
    },
    Uuid {
        text: Arena,
        key: Vec<u128>,
    },
    Ip {
        text: Arena,
        key: Vec<u128>,
    },
    /// Index into `names`; ordered by `values` (the enum's numbers).
    Enum {
        idx: Vec<u16>,
        names: Arc<[String]>,
        values: Arc<[i16]>,
    },
    Json(Arena),
}

/// One column of a chunk.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Column {
    pub(crate) data: Data,
    /// Set for nullable columns; a set bit is NULL.
    pub(crate) nulls: Option<Bits>,
}

impl Column {
    fn cell(&self, row: usize) -> CellRef<'_> {
        if self.nulls.as_ref().is_some_and(|n| n.get(row)) {
            return CellRef::Null;
        }
        match &self.data {
            Data::Bool(b) => CellRef::Bool(b.get(row)),
            Data::Int(v) => CellRef::Int(v[row]),
            Data::UInt(v) => CellRef::UInt(v[row]),
            Data::Big(a) => CellRef::Big(a.get(row)),
            Data::Float(v) => CellRef::Float(v[row]),
            Data::Decimal { mantissa, scale } => CellRef::Decimal {
                mantissa: mantissa[row],
                scale: *scale,
            },
            Data::BigDecimal(a) => CellRef::BigDecimal(a.get(row)),
            Data::Text(a) => CellRef::Text(a.get(row)),
            Data::Temporal { text, .. } => CellRef::Temporal(text.get(row)),
            Data::Uuid { text, .. } => CellRef::Uuid(text.get(row)),
            Data::Ip { text, .. } => CellRef::Ip(text.get(row)),
            Data::Enum { idx, names, .. } => CellRef::Enum(&names[idx[row] as usize]),
            Data::Json(a) => CellRef::Json(a.get(row)),
        }
    }

    fn shrink(&mut self) {
        match &mut self.data {
            Data::Big(a) | Data::BigDecimal(a) | Data::Text(a) | Data::Json(a) => a.shrink(),
            Data::Temporal { text, key } => {
                text.shrink();
                key.shrink_to_fit();
            }
            Data::Uuid { text, key } | Data::Ip { text, key } => {
                text.shrink();
                key.shrink_to_fit();
            }
            Data::Int(v) => v.shrink_to_fit(),
            Data::UInt(v) => v.shrink_to_fit(),
            Data::Float(v) => v.shrink_to_fit(),
            Data::Decimal { mantissa, .. } => mantissa.shrink_to_fit(),
            Data::Enum { idx, .. } => idx.shrink_to_fit(),
            Data::Bool(_) => {}
        }
    }

    fn bytes(&self) -> usize {
        let data = match &self.data {
            Data::Bool(b) => b.bytes(),
            Data::Int(v) => v.capacity() * 8,
            Data::UInt(v) => v.capacity() * 8,
            Data::Float(v) => v.capacity() * 8,
            Data::Decimal { mantissa, .. } => mantissa.capacity() * 16,
            Data::Big(a) | Data::BigDecimal(a) | Data::Text(a) | Data::Json(a) => a.bytes(),
            Data::Temporal { text, key } => text.bytes() + key.capacity() * 8,
            Data::Uuid { text, key } | Data::Ip { text, key } => text.bytes() + key.capacity() * 16,
            Data::Enum { idx, .. } => idx.capacity() * 2,
        };
        data + self.nulls.as_ref().map_or(0, Bits::bytes)
    }
}

/// Up to [`CHUNK_ROWS`] rows, stored by column.
#[derive(Clone, Debug, PartialEq)]
pub struct Chunk {
    pub(crate) rows: usize,
    pub(crate) columns: Vec<Column>,
}

impl Chunk {
    pub(crate) fn new(rows: usize, mut columns: Vec<Column>) -> Self {
        for c in &mut columns {
            c.shrink();
        }
        Chunk { rows, columns }
    }

    pub fn len(&self) -> usize {
        self.rows
    }

    pub fn is_empty(&self) -> bool {
        self.rows == 0
    }

    pub fn width(&self) -> usize {
        self.columns.len()
    }

    /// The cell at `row`, `col` of this chunk. Panics when out of range.
    pub fn cell(&self, row: usize, col: usize) -> CellRef<'_> {
        self.columns[col].cell(row)
    }

    /// Heap bytes held by this chunk's columns.
    pub fn heap_bytes(&self) -> usize {
        self.columns.iter().map(Column::bytes).sum()
    }
}

/// A result: its schema and the chunks received so far. Cloning is cheap (chunks are shared).
#[derive(Clone, Debug, Default)]
pub struct ResultSet {
    schema: Arc<Schema>,
    chunks: Vec<Arc<Chunk>>,
    /// Row index at which each chunk starts.
    starts: Vec<usize>,
    len: usize,
    capped: bool,
}

impl ResultSet {
    pub fn new(schema: Arc<Schema>) -> Self {
        ResultSet {
            schema,
            ..Default::default()
        }
    }

    pub fn push(&mut self, chunk: Arc<Chunk>) {
        if chunk.is_empty() {
            return;
        }
        self.starts.push(self.len);
        self.len += chunk.len();
        self.chunks.push(chunk);
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    pub fn schema_arc(&self) -> &Arc<Schema> {
        &self.schema
    }

    pub fn chunks(&self) -> &[Arc<Chunk>] {
        &self.chunks
    }

    /// Whether the row cap was hit (more rows existed than were kept).
    pub fn is_capped(&self) -> bool {
        self.capped
    }

    pub fn set_capped(&mut self, capped: bool) {
        self.capped = capped;
    }

    fn locate(&self, row: usize) -> (&Chunk, usize) {
        let i = self.starts.partition_point(|&s| s <= row) - 1;
        (&self.chunks[i], row - self.starts[i])
    }

    /// The cell at `row`, `col`. Panics when out of range.
    pub fn cell(&self, row: usize, col: usize) -> CellRef<'_> {
        assert!(row < self.len, "row {row} out of range {}", self.len);
        let (c, r) = self.locate(row);
        c.cell(r, col)
    }

    /// Compare rows `a` and `b` by column `col` in the column's own order; NULLs sort last.
    pub fn cmp_rows(&self, col: usize, a: usize, b: usize) -> Ordering {
        let (ca, ra) = self.locate(a);
        let (cb, rb) = self.locate(b);
        cmp_cells(&ca.columns[col], ra, &cb.columns[col], rb)
    }

    /// Heap bytes held by the chunks.
    pub fn heap_bytes(&self) -> usize {
        self.chunks.iter().map(|c| c.heap_bytes()).sum()
    }
}

fn is_null(c: &Column, r: usize) -> bool {
    c.nulls.as_ref().is_some_and(|n| n.get(r))
}

fn cmp_cells(ca: &Column, ra: usize, cb: &Column, rb: usize) -> Ordering {
    match (is_null(ca, ra), is_null(cb, rb)) {
        (true, true) => return Ordering::Equal,
        (true, false) => return Ordering::Greater,
        (false, true) => return Ordering::Less,
        _ => {}
    }
    match (&ca.data, &cb.data) {
        (Data::Bool(x), Data::Bool(y)) => x.get(ra).cmp(&y.get(rb)),
        (Data::Int(x), Data::Int(y)) => x[ra].cmp(&y[rb]),
        (Data::UInt(x), Data::UInt(y)) => x[ra].cmp(&y[rb]),
        (Data::Big(x), Data::Big(y)) | (Data::BigDecimal(x), Data::BigDecimal(y)) => {
            cmp_decimal_text(x.get(ra), y.get(rb))
        }
        (Data::Float(x), Data::Float(y)) => cmp_f64(x[ra], y[rb]),
        (Data::Decimal { mantissa: x, .. }, Data::Decimal { mantissa: y, .. }) => x[ra].cmp(&y[rb]),
        (Data::Temporal { text: tx, key: kx }, Data::Temporal { text: ty, key: ky }) => {
            kx[ra].cmp(&ky[rb]).then_with(|| {
                let o = tx.get(ra).cmp(ty.get(rb));
                if kx[ra] < 0 { o.reverse() } else { o }
            })
        }
        (Data::Uuid { key: kx, .. }, Data::Uuid { key: ky, .. })
        | (Data::Ip { key: kx, .. }, Data::Ip { key: ky, .. }) => kx[ra].cmp(&ky[rb]),
        (
            Data::Enum {
                idx: ix, values, ..
            },
            Data::Enum { idx: iy, .. },
        ) => values[ix[ra] as usize].cmp(&values[iy[rb] as usize]),
        (Data::Text(x), Data::Text(y)) | (Data::Json(x), Data::Json(y)) => x.get(ra).cmp(y.get(rb)),
        _ => Ordering::Equal,
    }
}

/// Floats in numeric order with NaN after everything else.
fn cmp_f64(a: f64, b: f64) -> Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        _ => a.partial_cmp(&b).unwrap_or(Ordering::Equal),
    }
}

/// Compare exact decimal texts (`-12.5`, `340282366920938463463374607431768211455`) numerically.
pub(crate) fn cmp_decimal_text(a: &str, b: &str) -> Ordering {
    let (na, a) = a.strip_prefix('-').map_or((false, a), |r| (true, r));
    let (nb, b) = b.strip_prefix('-').map_or((false, b), |r| (true, r));
    let zero = |s: &str| s.bytes().all(|c| c == b'0' || c == b'.');
    let (na, nb) = (na && !zero(a), nb && !zero(b));
    match (na, nb) {
        (true, false) => return Ordering::Less,
        (false, true) => return Ordering::Greater,
        _ => {}
    }
    let split = |s: &'_ str| -> (String, String) {
        let (i, f) = s.split_once('.').unwrap_or((s, ""));
        let i = i.trim_start_matches('0');
        (i.to_string(), f.trim_end_matches('0').to_string())
    };
    let (ia, fa) = split(a);
    let (ib, fb) = split(b);
    let mag = ia
        .len()
        .cmp(&ib.len())
        .then_with(|| ia.cmp(&ib))
        .then_with(|| fa.cmp(&fb));
    if na { mag.reverse() } else { mag }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    #[test]
    fn decimal_text_order() {
        let mut v = vec![
            "10",
            "-3.5",
            "2",
            "-10",
            "0.25",
            "0",
            "-0",
            "340282366920938463463374607431768211455",
            "9.999",
        ];
        v.sort_by(|a, b| cmp_decimal_text(a, b));
        assert_eq!(
            v,
            vec![
                "-10",
                "-3.5",
                "0",
                "-0",
                "0.25",
                "2",
                "9.999",
                "10",
                "340282366920938463463374607431768211455"
            ]
        );
    }

    #[test]
    fn bits() {
        let mut b = Bits::default();
        for i in 0..130 {
            b.push(i % 3 == 0);
        }
        assert!(b.get(0) && !b.get(1) && b.get(129) && !b.get(128) && !b.get(500));
    }

    #[test]
    fn floats_nan_last() {
        let mut v = [f64::NAN, 1.0, f64::NEG_INFINITY, f64::INFINITY, -2.0];
        v.sort_by(|a, b| cmp_f64(*a, *b));
        assert_eq!(v[..4], [f64::NEG_INFINITY, -2.0, 1.0, f64::INFINITY]);
        assert!(v[4].is_nan());
    }
}
