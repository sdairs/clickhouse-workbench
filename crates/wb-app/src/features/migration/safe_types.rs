//! The safe-type-change allow-list (WB-040 "Safe type changes"). Conservative on purpose:
//! ClickHouse accepts many more `MODIFY COLUMN` conversions, but some rewrite every part or fail
//! midway on bad values. Extend it from real cases, one test each.

/// Whether `MODIFY COLUMN` from type `from` to `to` is on the allow-list:
/// - widening an integer of the same signedness (`UInt8 → … → UInt256`, likewise `Int*`);
/// - `UIntN → IntM` with `M > N`;
/// - `Float32 → Float64`;
/// - `String ↔ LowCardinality(String)`;
/// - `T → LowCardinality(T)` for a string or number `T`;
/// - `T → Nullable(T)`;
/// - `Enum8`/`Enum16` where every left name keeps its value and the right only adds names.
pub fn is_safe_type_change(from: &str, to: &str) -> bool {
    let (f, t) = (from.trim(), to.trim());
    if f == t {
        return true;
    }
    if wrapped(t, "Nullable") == Some(f) {
        return true;
    }
    if wrapped(t, "LowCardinality") == Some(f) && (is_stringish(f) || is_number(f)) {
        return true;
    }
    if wrapped(f, "LowCardinality") == Some("String") && t == "String" {
        return true;
    }
    if let (Some((fs, fb)), Some((ts, tb))) = (int(f), int(t)) {
        return tb > fb && (fs == ts || (!fs && ts));
    }
    if f == "Float32" && t == "Float64" {
        return true;
    }
    if let (Some((fb, fv)), Some((tb, tv))) = (enumeration(f), enumeration(t)) {
        return tb >= fb && fv.iter().all(|pair| tv.contains(pair));
    }
    false
}

/// `inner` of `Name(inner)`.
fn wrapped<'a>(ty: &'a str, name: &str) -> Option<&'a str> {
    ty.strip_prefix(name)?
        .strip_prefix('(')?
        .strip_suffix(')')
        .map(str::trim)
}

fn is_stringish(ty: &str) -> bool {
    ty == "String" || wrapped(ty, "FixedString").is_some_and(|n| n.parse::<u32>().is_ok())
}

fn is_number(ty: &str) -> bool {
    int(ty).is_some() || ty == "Float32" || ty == "Float64"
}

/// `(signed, bits)` of an integer type.
fn int(ty: &str) -> Option<(bool, u32)> {
    let (signed, bits) = match ty.strip_prefix("UInt") {
        Some(b) => (false, b),
        None => (true, ty.strip_prefix("Int")?),
    };
    let bits: u32 = bits.parse().ok()?;
    [8, 16, 32, 64, 128, 256]
        .contains(&bits)
        .then_some((signed, bits))
}

/// `(bits, [(name, value)])` of `Enum8('a' = 1, …)` / `Enum16(…)`.
fn enumeration(ty: &str) -> Option<(u32, Vec<(String, i32)>)> {
    let (bits, inner) = match wrapped(ty, "Enum8") {
        Some(i) => (8, i),
        None => (16, wrapped(ty, "Enum16")?),
    };
    let mut out = Vec::new();
    let mut chars = inner.chars().peekable();
    loop {
        while chars.peek().is_some_and(|c| c.is_whitespace() || *c == ',') {
            chars.next();
        }
        let Some(q) = chars.next() else { break };
        if q != '\'' {
            return None;
        }
        let mut name = String::new();
        loop {
            match chars.next()? {
                '\\' => name.push(chars.next()?),
                '\'' => break,
                c => name.push(c),
            }
        }
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        if chars.next()? != '=' {
            return None;
        }
        let mut num = String::new();
        while chars.peek().is_some_and(|c| c.is_whitespace()) {
            chars.next();
        }
        while let Some(c) = chars
            .peek()
            .copied()
            .filter(|c| *c == '-' || c.is_ascii_digit())
        {
            num.push(c);
            chars.next();
        }
        out.push((name, num.parse().ok()?));
    }
    (!out.is_empty()).then_some((bits, out))
}

#[cfg(test)]
mod tests {
    use super::is_safe_type_change;

    /// The allow-list and its negatives: 40 pairs.
    const PAIRS: [(&str, &str, bool); 40] = [
        // Integers, same signedness, wider.
        ("UInt8", "UInt16", true),
        ("UInt16", "UInt32", true),
        ("UInt32", "UInt64", true),
        ("UInt64", "UInt128", true),
        ("UInt128", "UInt256", true),
        ("UInt8", "UInt64", true),
        ("Int8", "Int16", true),
        ("Int32", "Int64", true),
        ("Int64", "Int256", true),
        // Unsigned into a wider signed.
        ("UInt8", "Int16", true),
        ("UInt32", "Int64", true),
        // Narrowing, same width across signedness, signed into unsigned.
        ("UInt64", "UInt32", false),
        ("Int16", "Int8", false),
        ("UInt32", "Int32", false),
        ("Int32", "UInt32", false),
        ("Int8", "UInt64", false),
        // Floats.
        ("Float32", "Float64", true),
        ("Float64", "Float32", false),
        ("UInt32", "Float64", false),
        ("Float64", "Decimal(18, 2)", false),
        // Strings and LowCardinality.
        ("String", "LowCardinality(String)", true),
        ("LowCardinality(String)", "String", true),
        ("FixedString(2)", "LowCardinality(FixedString(2))", true),
        ("UInt32", "LowCardinality(UInt32)", true),
        ("Date", "LowCardinality(Date)", false),
        ("LowCardinality(UInt32)", "UInt32", false),
        ("String", "FixedString(8)", false),
        ("String", "UInt64", false),
        ("UInt64", "String", false),
        // Nullable.
        ("String", "Nullable(String)", true),
        ("DateTime", "Nullable(DateTime)", true),
        ("Nullable(String)", "String", false),
        ("UInt8", "Nullable(UInt16)", false),
        // Enums.
        (
            "Enum8('a' = 1, 'b' = 2)",
            "Enum8('a' = 1, 'b' = 2, 'c' = 3)",
            true,
        ),
        ("Enum8('a' = 1)", "Enum16('a' = 1, 'z' = 300)", true),
        ("Enum8('a' = 1, 'b' = 2)", "Enum8('a' = 1)", false),
        ("Enum8('a' = 1, 'b' = 2)", "Enum8('a' = 1, 'b' = 3)", false),
        ("Enum16('a' = 1)", "Enum8('a' = 1)", false),
        // Other types.
        ("DateTime", "DateTime64(3)", false),
        ("Date", "DateTime", false),
    ];

    #[test]
    fn the_safe_list_and_its_negatives() {
        for (from, to, want) in PAIRS {
            assert_eq!(is_safe_type_change(from, to), want, "{from} → {to}");
        }
    }

    #[test]
    fn an_unchanged_type_is_safe() {
        assert!(is_safe_type_change("String", "String"));
    }
}
