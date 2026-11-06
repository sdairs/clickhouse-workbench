//! ClickHouse type names, as the server prints them in the second header line of
//! `JSONCompactEachRowWithNamesAndTypes` and in the `meta` row of `…WithProgress`.
//!
//! [`parse_type`] never fails: anything it does not know becomes [`ChType::Other`] with the
//! original text. [`ChType`]'s `Display` prints the server's canonical spelling, so a type the
//! server printed round-trips (`parse_type(s).to_string() == s`), except for the aliases that
//! parse to something else (`SimpleAggregateFunction(f, T)` is `T`, `Decimal32(S)` is
//! `Decimal(9, S)`). Callers pass the unescaped text: the decoder reads type names as JSON
//! strings, which turns `'Europe\/Berlin'` into `'Europe/Berlin'`.

use std::fmt;

/// A parsed ClickHouse column type.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChType {
    Nullable(Box<ChType>),
    LowCardinality(Box<ChType>),
    Bool,
    /// `Int8` … `Int256` and `UInt8` … `UInt256`.
    Int {
        signed: bool,
        bits: u16,
    },
    Float32,
    Float64,
    BFloat16,
    Decimal {
        precision: u8,
        scale: u8,
    },
    String,
    FixedString(usize),
    Date,
    Date32,
    DateTime {
        tz: Option<String>,
    },
    DateTime64 {
        precision: u8,
        tz: Option<String>,
    },
    Time,
    Time64(u8),
    Uuid,
    IPv4,
    IPv6,
    /// `Enum8` (`bits` 8) or `Enum16` (`bits` 16), names in declaration order.
    Enum {
        bits: u8,
        variants: Vec<(String, i16)>,
    },
    Array(Box<ChType>),
    Map(Box<ChType>, Box<ChType>),
    /// Unnamed elements have `None` names.
    Tuple(Vec<(Option<String>, ChType)>),
    Nested(Vec<(String, ChType)>),
    /// `JSON` with its argument text (`""` when bare).
    Json(String),
    /// `Object('json')`: the argument text.
    Object(String),
    /// `Dynamic` with its argument text (`""` when bare).
    Dynamic(String),
    Variant(Vec<ChType>),
    /// `IntervalDay` etc.: the unit (`Day`).
    Interval(String),
    Nothing,
    /// `AggregateFunction(…)`: the argument text.
    AggregateFunction(String),
    /// `Point`, `Ring`, `LineString`, `MultiLineString`, `Polygon`, `MultiPolygon`.
    Geo(Geo),
    Other(String),
}

/// The geo type aliases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Geo {
    Point,
    Ring,
    LineString,
    MultiLineString,
    Polygon,
    MultiPolygon,
}

impl Geo {
    fn name(self) -> &'static str {
        match self {
            Geo::Point => "Point",
            Geo::Ring => "Ring",
            Geo::LineString => "LineString",
            Geo::MultiLineString => "MultiLineString",
            Geo::Polygon => "Polygon",
            Geo::MultiPolygon => "MultiPolygon",
        }
    }
}

impl ChType {
    /// The type with `Nullable` and `LowCardinality` wrappers removed, and whether it was nullable.
    pub fn base(&self) -> (&ChType, bool) {
        match self {
            ChType::Nullable(t) => (t.base().0, true),
            ChType::LowCardinality(t) => t.base(),
            t => (t, false),
        }
    }

    /// Whether values of this type sort and display as numbers (right-aligned in grids).
    pub fn is_numeric(&self) -> bool {
        matches!(
            self.base().0,
            ChType::Int { .. }
                | ChType::Float32
                | ChType::Float64
                | ChType::BFloat16
                | ChType::Decimal { .. }
                | ChType::Interval(_)
        )
    }
}

/// Parse a type name. Never fails and never panics; unknown names become [`ChType::Other`].
pub fn parse_type(s: &str) -> ChType {
    let mut p = Parser {
        s,
        pos: 0,
        depth: 0,
    };
    match p.ty() {
        Some(t) if p.at_end() => t,
        _ => ChType::Other(s.to_string()),
    }
}

const MAX_DEPTH: u32 = 64;

struct Parser<'a> {
    s: &'a str,
    pos: usize,
    depth: u32,
}

impl<'a> Parser<'a> {
    fn at_end(&mut self) -> bool {
        self.ws();
        self.pos == self.s.len()
    }

    fn rest(&self) -> &'a str {
        &self.s[self.pos..]
    }

    fn ws(&mut self) {
        let r = self.rest();
        self.pos += r.len() - r.trim_start().len();
    }

    fn eat(&mut self, c: char) -> bool {
        self.ws();
        if self.rest().starts_with(c) {
            self.pos += c.len_utf8();
            true
        } else {
            false
        }
    }

    fn word(&mut self) -> Option<&'a str> {
        self.ws();
        let r = self.rest();
        let n = r
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'_')
            .count();
        if n == 0 {
            return None;
        }
        self.pos += n;
        Some(&r[..n])
    }

    fn number<T: std::str::FromStr>(&mut self) -> Option<T> {
        self.ws();
        let r = self.rest();
        let n = r
            .bytes()
            .enumerate()
            .take_while(|(i, b)| b.is_ascii_digit() || (*i == 0 && *b == b'-'))
            .count();
        let v = r[..n].parse().ok()?;
        self.pos += n;
        Some(v)
    }

    /// A single-quoted literal with `\` escapes (and `''`), unescaped.
    fn quoted(&mut self) -> Option<String> {
        self.ws();
        let r = self.rest();
        let mut chars = r.char_indices();
        if chars.next()?.1 != '\'' {
            return None;
        }
        let mut out = String::new();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => out.push(chars.next()?.1),
                '\'' => {
                    if r[i + 1..].starts_with('\'') {
                        chars.next();
                        out.push('\'');
                    } else {
                        self.pos += i + 1;
                        return Some(out);
                    }
                }
                c => out.push(c),
            }
        }
        None
    }

    /// The raw text of balanced parenthesised arguments, after the opening `(` was eaten;
    /// consumes the closing `)`.
    fn raw_args(&mut self) -> Option<&'a str> {
        let r = self.rest();
        let mut depth = 0u32;
        let mut quote: Option<char> = None;
        let mut escaped = false;
        for (i, c) in r.char_indices() {
            if let Some(q) = quote {
                if escaped {
                    escaped = false;
                } else if c == '\\' {
                    escaped = true;
                } else if c == q {
                    quote = None;
                }
                continue;
            }
            match c {
                '\'' | '"' | '`' => quote = Some(c),
                '(' => depth += 1,
                ')' if depth == 0 => {
                    self.pos += i + 1;
                    return Some(&r[..i]);
                }
                ')' => depth -= 1,
                _ => {}
            }
        }
        None
    }

    fn args<T>(&mut self, mut one: impl FnMut(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        let mut out = Vec::new();
        if self.eat(')') {
            return Some(out);
        }
        loop {
            out.push(one(self)?);
            if self.eat(')') {
                return Some(out);
            }
            if !self.eat(',') {
                return None;
            }
        }
    }

    fn inner(&mut self) -> Option<Box<ChType>> {
        let t = self.ty()?;
        self.eat(')').then(|| Box::new(t))
    }

    fn ty(&mut self) -> Option<ChType> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let t = self.ty_inner();
        self.depth -= 1;
        t
    }

    fn ty_inner(&mut self) -> Option<ChType> {
        let name = self.word()?;
        let open = self.eat('(');
        let t = match (name, open) {
            ("Nullable", true) => ChType::Nullable(self.inner()?),
            ("LowCardinality", true) => ChType::LowCardinality(self.inner()?),
            ("Bool", false) => ChType::Bool,
            ("Float32", false) => ChType::Float32,
            ("Float64", false) => ChType::Float64,
            ("BFloat16", false) => ChType::BFloat16,
            ("String", false) => ChType::String,
            ("FixedString", true) => {
                let n = self.number()?;
                self.eat(')').then_some(ChType::FixedString(n))?
            }
            ("Decimal", true) => {
                let precision: u8 = self.number()?;
                let scale = if self.eat(',') { self.number()? } else { 0 };
                (self.eat(')') && (1..=76).contains(&precision) && scale <= precision)
                    .then_some(ChType::Decimal { precision, scale })?
            }
            ("Decimal32" | "Decimal64" | "Decimal128" | "Decimal256", true) => {
                let precision = match name {
                    "Decimal32" => 9,
                    "Decimal64" => 18,
                    "Decimal128" => 38,
                    _ => 76,
                };
                let scale: u8 = self.number()?;
                (self.eat(')') && scale <= precision)
                    .then_some(ChType::Decimal { precision, scale })?
            }
            ("Date", false) => ChType::Date,
            ("Date32", false) => ChType::Date32,
            ("DateTime", false) => ChType::DateTime { tz: None },
            ("DateTime", true) => {
                let tz = self.quoted()?;
                self.eat(')').then_some(ChType::DateTime { tz: Some(tz) })?
            }
            ("DateTime64", true) => {
                let precision: u8 = self.number()?;
                let tz = if self.eat(',') {
                    Some(self.quoted()?)
                } else {
                    None
                };
                (self.eat(')') && precision <= 9).then_some(ChType::DateTime64 { precision, tz })?
            }
            ("Time", false) => ChType::Time,
            ("Time64", true) => {
                let p: u8 = self.number()?;
                (self.eat(')') && p <= 9).then_some(ChType::Time64(p))?
            }
            ("UUID", false) => ChType::Uuid,
            ("IPv4", false) => ChType::IPv4,
            ("IPv6", false) => ChType::IPv6,
            ("Enum8" | "Enum16", true) => {
                let bits = if name == "Enum8" { 8 } else { 16 };
                let variants = self.args(|p| {
                    let n = p.quoted()?;
                    p.eat('=').then_some(())?;
                    let v: i16 = p.number()?;
                    (bits == 16 || i8::try_from(v).is_ok()).then_some((n, v))
                })?;
                ChType::Enum { bits, variants }
            }
            ("Array", true) => ChType::Array(self.inner()?),
            ("Map", true) => {
                let k = self.ty()?;
                self.eat(',').then_some(())?;
                ChType::Map(Box::new(k), self.inner()?)
            }
            ("Tuple", true) => ChType::Tuple(self.args(Self::tuple_elem)?),
            ("Nested", true) => ChType::Nested(self.args(|p| {
                let (n, t) = p.tuple_elem()?;
                Some((n?, t))
            })?),
            ("JSON", false) => ChType::Json(String::new()),
            ("JSON", true) => ChType::Json(self.raw_args()?.to_string()),
            ("Object", true) => ChType::Object(self.raw_args()?.to_string()),
            ("Dynamic", false) => ChType::Dynamic(String::new()),
            ("Dynamic", true) => ChType::Dynamic(self.raw_args()?.to_string()),
            ("Variant", true) => ChType::Variant(self.args(Self::ty)?),
            ("Nothing", false) => ChType::Nothing,
            ("SimpleAggregateFunction", true) => {
                self.raw_func()?;
                self.eat(',').then_some(())?;
                *self.inner()?
            }
            ("AggregateFunction", true) => ChType::AggregateFunction(self.raw_args()?.to_string()),
            ("Point", false) => ChType::Geo(Geo::Point),
            ("Ring", false) => ChType::Geo(Geo::Ring),
            ("LineString", false) => ChType::Geo(Geo::LineString),
            ("MultiLineString", false) => ChType::Geo(Geo::MultiLineString),
            ("Polygon", false) => ChType::Geo(Geo::Polygon),
            ("MultiPolygon", false) => ChType::Geo(Geo::MultiPolygon),
            (n, false) if n.len() > 8 && n.starts_with("Interval") => {
                ChType::Interval(n["Interval".len()..].to_string())
            }
            (n, false) => int_type(n)?,
            _ => return None,
        };
        Some(t)
    }

    /// A tuple element: `T` or `name T`.
    fn tuple_elem(&mut self) -> Option<(Option<String>, ChType)> {
        self.ws();
        if self.rest().starts_with('`') {
            let name = self.backquoted()?;
            return Some((Some(name), self.ty()?));
        }
        let save = self.pos;
        if let Some(name) = self.word() {
            self.ws();
            // `name T`: a word followed by another word (not `(`, `,` or `)`).
            if self.rest().starts_with(|c: char| c.is_ascii_alphabetic()) {
                return Some((Some(name.to_string()), self.ty()?));
            }
        }
        self.pos = save;
        Some((None, self.ty()?))
    }

    fn backquoted(&mut self) -> Option<String> {
        let r = self.rest();
        let mut chars = r.char_indices().skip(1);
        let mut out = String::new();
        while let Some((i, c)) = chars.next() {
            match c {
                '\\' => out.push(chars.next()?.1),
                '`' => {
                    self.pos += i + 1;
                    return Some(out);
                }
                c => out.push(c),
            }
        }
        None
    }

    /// The function part of `SimpleAggregateFunction(f, T)`: a name with optional parameters.
    fn raw_func(&mut self) -> Option<&'a str> {
        self.ws();
        let start = self.pos;
        self.word()?;
        if self.eat('(') {
            self.raw_args()?;
        }
        Some(&self.s[start..self.pos])
    }
}

fn int_type(n: &str) -> Option<ChType> {
    let (signed, digits) = match n.strip_prefix("UInt") {
        Some(d) => (false, d),
        None => (true, n.strip_prefix("Int")?),
    };
    let bits = match digits {
        "8" => 8,
        "16" => 16,
        "32" => 32,
        "64" => 64,
        "128" => 128,
        "256" => 256,
        _ => return None,
    };
    Some(ChType::Int { signed, bits })
}

fn write_quoted(f: &mut fmt::Formatter<'_>, s: &str) -> fmt::Result {
    f.write_str("'")?;
    for c in s.chars() {
        match c {
            '\'' => f.write_str("\\'")?,
            '\\' => f.write_str("\\\\")?,
            c => write!(f, "{c}")?,
        }
    }
    f.write_str("'")
}

fn write_list<T>(
    f: &mut fmt::Formatter<'_>,
    items: &[T],
    mut one: impl FnMut(&mut fmt::Formatter<'_>, &T) -> fmt::Result,
) -> fmt::Result {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            f.write_str(", ")?;
        }
        one(f, item)?;
    }
    Ok(())
}

/// Whether a tuple element name prints bare (else it is backquoted).
fn plain_name(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

fn write_name(f: &mut fmt::Formatter<'_>, n: &str) -> fmt::Result {
    if plain_name(n) {
        return f.write_str(n);
    }
    f.write_str("`")?;
    for c in n.chars() {
        if c == '`' || c == '\\' {
            f.write_str("\\")?;
        }
        write!(f, "{c}")?;
    }
    f.write_str("`")
}

impl fmt::Display for ChType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChType::Nullable(t) => write!(f, "Nullable({t})"),
            ChType::LowCardinality(t) => write!(f, "LowCardinality({t})"),
            ChType::Bool => f.write_str("Bool"),
            ChType::Int { signed, bits } => {
                write!(f, "{}Int{bits}", if *signed { "" } else { "U" })
            }
            ChType::Float32 => f.write_str("Float32"),
            ChType::Float64 => f.write_str("Float64"),
            ChType::BFloat16 => f.write_str("BFloat16"),
            ChType::Decimal { precision, scale } => write!(f, "Decimal({precision}, {scale})"),
            ChType::String => f.write_str("String"),
            ChType::FixedString(n) => write!(f, "FixedString({n})"),
            ChType::Date => f.write_str("Date"),
            ChType::Date32 => f.write_str("Date32"),
            ChType::DateTime { tz: None } => f.write_str("DateTime"),
            ChType::DateTime { tz: Some(tz) } => {
                f.write_str("DateTime(")?;
                write_quoted(f, tz)?;
                f.write_str(")")
            }
            ChType::DateTime64 { precision, tz } => {
                write!(f, "DateTime64({precision}")?;
                if let Some(tz) = tz {
                    f.write_str(", ")?;
                    write_quoted(f, tz)?;
                }
                f.write_str(")")
            }
            ChType::Time => f.write_str("Time"),
            ChType::Time64(p) => write!(f, "Time64({p})"),
            ChType::Uuid => f.write_str("UUID"),
            ChType::IPv4 => f.write_str("IPv4"),
            ChType::IPv6 => f.write_str("IPv6"),
            ChType::Enum { bits, variants } => {
                write!(f, "Enum{bits}(")?;
                write_list(f, variants, |f, (n, v)| {
                    write_quoted(f, n)?;
                    write!(f, " = {v}")
                })?;
                f.write_str(")")
            }
            ChType::Array(t) => write!(f, "Array({t})"),
            ChType::Map(k, v) => write!(f, "Map({k}, {v})"),
            ChType::Tuple(items) => {
                f.write_str("Tuple(")?;
                write_list(f, items, |f, (n, t)| match n {
                    Some(n) => {
                        write_name(f, n)?;
                        write!(f, " {t}")
                    }
                    None => write!(f, "{t}"),
                })?;
                f.write_str(")")
            }
            ChType::Nested(items) => {
                f.write_str("Nested(")?;
                write_list(f, items, |f, (n, t)| {
                    write_name(f, n)?;
                    write!(f, " {t}")
                })?;
                f.write_str(")")
            }
            ChType::Json(a) if a.is_empty() => f.write_str("JSON"),
            ChType::Json(a) => write!(f, "JSON({a})"),
            ChType::Object(a) => write!(f, "Object({a})"),
            ChType::Dynamic(a) if a.is_empty() => f.write_str("Dynamic"),
            ChType::Dynamic(a) => write!(f, "Dynamic({a})"),
            ChType::Variant(items) => {
                f.write_str("Variant(")?;
                write_list(f, items, |f, t| write!(f, "{t}"))?;
                f.write_str(")")
            }
            ChType::Interval(unit) => write!(f, "Interval{unit}"),
            ChType::Nothing => f.write_str("Nothing"),
            ChType::AggregateFunction(a) => write!(f, "AggregateFunction({a})"),
            ChType::Geo(g) => f.write_str(g.name()),
            ChType::Other(s) => f.write_str(s),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // tests panic on failure by design
mod tests {
    use super::*;

    /// Canonical spellings that must round-trip through `parse_type` and `Display`.
    pub(crate) const CANONICAL: &[&str] = &[
        "Bool",
        "Int8",
        "Int16",
        "Int32",
        "Int64",
        "Int128",
        "Int256",
        "UInt8",
        "UInt16",
        "UInt32",
        "UInt64",
        "UInt128",
        "UInt256",
        "Float32",
        "Float64",
        "BFloat16",
        "Decimal(9, 2)",
        "Decimal(38, 1)",
        "Decimal(76, 2)",
        "String",
        "FixedString(3)",
        "Date",
        "Date32",
        "DateTime",
        "DateTime('UTC')",
        "DateTime64(3)",
        "DateTime64(3, 'Europe/Berlin')",
        "Time",
        "Time64(3)",
        "UUID",
        "IPv4",
        "IPv6",
        "Enum8('a' = 1, 'b' = 2, 'it\\'s' = 3)",
        "Enum16('x' = -1000, 'y' = 1000)",
        "Array(UInt8)",
        "Array(Nullable(String))",
        "Map(String, UInt8)",
        "Map(LowCardinality(String), Array(Tuple(UInt8, String)))",
        "Tuple(UInt8, String)",
        "Tuple(a UInt8, b String)",
        "Tuple(`a b` UInt8)",
        "Nested(a UInt8, b String)",
        "JSON",
        "JSON(max_dynamic_paths = 10, a.b UInt32, SKIP c)",
        "Object('json')",
        "Dynamic",
        "Dynamic(max_types = 3)",
        "Variant(String, UInt64)",
        "IntervalDay",
        "IntervalNanosecond",
        "Nothing",
        "Nullable(Nothing)",
        "AggregateFunction(uniq, UInt64)",
        "AggregateFunction(quantiles(0.5, 0.9), Float64)",
        "Point",
        "Ring",
        "LineString",
        "MultiLineString",
        "Polygon",
        "MultiPolygon",
        "Nullable(Float64)",
        "LowCardinality(String)",
        "LowCardinality(Nullable(String))",
    ];

    #[test]
    fn canonical_round_trip() {
        for s in CANONICAL {
            let t = parse_type(s);
            assert!(!matches!(t, ChType::Other(_)), "{s} parsed as Other");
            assert_eq!(t.to_string(), *s);
        }
    }

    #[test]
    fn aliases() {
        assert_eq!(
            parse_type("SimpleAggregateFunction(sum, UInt64)"),
            ChType::Int {
                signed: false,
                bits: 64
            }
        );
        assert_eq!(
            parse_type("SimpleAggregateFunction(anyLast, Nullable(String))"),
            ChType::Nullable(Box::new(ChType::String))
        );
        assert_eq!(
            parse_type("SimpleAggregateFunction(groupArrayArray(10), Array(UInt8))").to_string(),
            "Array(UInt8)"
        );
        assert_eq!(parse_type("Decimal32(4)").to_string(), "Decimal(9, 4)");
        assert_eq!(parse_type("Decimal256(10)").to_string(), "Decimal(76, 10)");
        assert_eq!(parse_type("Decimal(10)").to_string(), "Decimal(10, 0)");
    }

    #[test]
    fn values() {
        assert_eq!(
            parse_type("Enum8('it\\'s' = 3)"),
            ChType::Enum {
                bits: 8,
                variants: vec![("it's".into(), 3)]
            }
        );
        assert_eq!(
            parse_type("DateTime64(3, 'Europe/Berlin')"),
            ChType::DateTime64 {
                precision: 3,
                tz: Some("Europe/Berlin".into())
            }
        );
        let ChType::Tuple(items) = parse_type("Tuple(a UInt8, `b c` String, Array(UInt8))") else {
            panic!("tuple");
        };
        assert_eq!(items[0].0.as_deref(), Some("a"));
        assert_eq!(items[1].0.as_deref(), Some("b c"));
        assert_eq!(items[2].0, None);
        assert_eq!(
            parse_type("LowCardinality(Nullable(String))").base(),
            (&ChType::String, true)
        );
    }

    #[test]
    fn unknown_becomes_other() {
        for s in [
            "",
            "Foo",
            "Array(",
            "Array(UInt8",
            "Array(UInt8))",
            "UInt7",
            "Decimal(99, 1)",
            "DateTime64(12)",
            "Enum8('a' = 999)",
            "Map(String)",
            "Nullable(Foo)",
        ] {
            assert_eq!(parse_type(s), ChType::Other(s.to_string()), "{s}");
        }
        let deep = "Array(".repeat(200) + "UInt8" + &")".repeat(200);
        assert!(matches!(parse_type(&deep), ChType::Other(_)));
    }

    proptest::proptest! {
        #[test]
        fn never_panics(s in "\\PC{0,40}") {
            let _ = parse_type(&s);
        }

        #[test]
        fn type_like_strings_reparse(s in "[A-Za-z0-9(), '=\\\\_`]{0,60}") {
            let t = parse_type(&s);
            if !matches!(t, ChType::Other(_)) {
                proptest::prop_assert_eq!(parse_type(&t.to_string()), t);
            }
        }
    }
}
