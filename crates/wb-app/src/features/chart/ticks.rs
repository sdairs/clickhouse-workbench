//! Axis ticks and labels (pure): "nice" numeric ticks at 1/2/5 × 10ⁿ, a time ladder from 1 s to
//! 1 y, compact number labels (`1.2k`, `3.4M`) and time labels by step.

/// About `target` ticks covering `[min, max]` at a 1/2/5 × 10ⁿ step: the first at or below `min`,
/// the last at or above `max`.
pub fn nice_ticks(min: f64, max: f64, target: usize) -> Vec<f64> {
    if !min.is_finite() || !max.is_finite() {
        return Vec::new();
    }
    let (mut lo, mut hi) = if min <= max { (min, max) } else { (max, min) };
    if lo == hi {
        let pad = if lo == 0.0 { 1.0 } else { lo.abs() * 0.1 };
        lo -= pad;
        hi += pad;
    }
    let step = nice_step((hi - lo) / target.max(1) as f64);
    let first = (lo / step).floor();
    let last = (hi / step).ceil();
    let n = (last - first).round() as i64;
    // Snap float noise (0.6000000000000001) to the step's decimals.
    let p = 10f64.powi((-step.log10().floor()).max(0.0) as i32);
    (0..=n.clamp(0, 1000))
        .map(|i| {
            let v = ((first + i as f64) * step * p).round() / p;
            if v == 0.0 { 0.0 } else { v }
        })
        .collect()
}

/// The 1/2/5 × 10ⁿ value nearest `raw` (rounding: < 1.5 → 1, < 3 → 2, < 7 → 5, else 10).
pub fn nice_step(raw: f64) -> f64 {
    if !(raw.is_finite() && raw > 0.0) {
        return 1.0;
    }
    let exp = raw.log10().floor();
    let base = 10f64.powf(exp);
    let f = raw / base;
    let nf = if f < 1.5 {
        1.0
    } else if f < 3.0 {
        2.0
    } else if f < 7.0 {
        5.0
    } else {
        10.0
    };
    nf * base
}

/// A time axis step from the ladder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TimeStep {
    Seconds(u32),
    Minutes(u32),
    Hours(u32),
    Days(u32),
    Months(u32),
    Years,
}

impl TimeStep {
    /// The ladder, smallest first.
    pub const LADDER: [TimeStep; 18] = [
        TimeStep::Seconds(1),
        TimeStep::Seconds(5),
        TimeStep::Seconds(15),
        TimeStep::Seconds(30),
        TimeStep::Minutes(1),
        TimeStep::Minutes(5),
        TimeStep::Minutes(15),
        TimeStep::Minutes(30),
        TimeStep::Hours(1),
        TimeStep::Hours(3),
        TimeStep::Hours(6),
        TimeStep::Hours(12),
        TimeStep::Days(1),
        TimeStep::Days(2),
        TimeStep::Days(7),
        TimeStep::Months(1),
        TimeStep::Months(3),
        TimeStep::Years,
    ];

    /// About how long the step is, in seconds (months as 30 days, years as 365).
    pub fn secs(self) -> f64 {
        match self {
            TimeStep::Seconds(n) => f64::from(n),
            TimeStep::Minutes(n) => f64::from(n) * 60.0,
            TimeStep::Hours(n) => f64::from(n) * 3600.0,
            TimeStep::Days(n) => f64::from(n) * 86_400.0,
            TimeStep::Months(n) => f64::from(n) * 30.0 * 86_400.0,
            TimeStep::Years => 365.0 * 86_400.0,
        }
    }

    /// A tick label at `t` (seconds since the epoch, naive): `HH:mm[:ss]`, `MMM d`, `MMM yyyy`
    /// or `yyyy` by step.
    pub fn label(self, t: f64) -> String {
        let c = Civil::from_secs(t);
        match self {
            TimeStep::Seconds(_) => format!("{:02}:{:02}:{:02}", c.hour, c.min, c.sec),
            TimeStep::Minutes(_) | TimeStep::Hours(_) => format!("{:02}:{:02}", c.hour, c.min),
            TimeStep::Days(_) => format!("{} {}", MONTHS[c.month as usize - 1], c.day),
            TimeStep::Months(_) => format!("{} {}", MONTHS[c.month as usize - 1], c.year),
            TimeStep::Years => c.year.to_string(),
        }
    }
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Ticks over `[min_s, max_s]` (seconds since the epoch) at the smallest ladder step whose span
/// holds at most `max_ticks` steps, aligned to the step (midnight, month and year starts).
pub fn time_ticks(min_s: f64, max_s: f64, max_ticks: usize) -> (Vec<f64>, TimeStep) {
    let (lo, hi) = if min_s <= max_s {
        (min_s, max_s)
    } else {
        (max_s, min_s)
    };
    let span = hi - lo;
    let step = TimeStep::LADDER
        .into_iter()
        .find(|s| span / s.secs() <= max_ticks as f64)
        .unwrap_or(TimeStep::Years);
    let ticks = match step {
        TimeStep::Months(n) => month_ticks(lo, hi, n),
        TimeStep::Years => year_ticks(lo, hi),
        s => {
            let d = s.secs();
            let first = (lo / d).ceil() as i64;
            let last = (hi / d).floor() as i64;
            (first..=last.max(first - 1))
                .take(1000)
                .map(|i| i as f64 * d)
                .collect()
        }
    };
    (ticks, step)
}

fn month_ticks(lo: f64, hi: f64, every: u32) -> Vec<f64> {
    let c = Civil::from_secs(lo);
    let mut y = c.year;
    let mut m = c.month;
    let mut out = Vec::new();
    for _ in 0..2400 {
        let t = days_from_civil(y, m, 1) as f64 * 86_400.0;
        if t > hi {
            break;
        }
        if t >= lo && (m - 1).is_multiple_of(every) {
            out.push(t);
        }
        m += 1;
        if m > 12 {
            m = 1;
            y += 1;
        }
    }
    out
}

fn year_ticks(lo: f64, hi: f64) -> Vec<f64> {
    let first = Civil::from_secs(lo).year;
    (first..first + 500)
        .map(|y| days_from_civil(y, 1, 1) as f64 * 86_400.0)
        .skip_while(|&t| t < lo)
        .take_while(|&t| t <= hi)
        .collect()
}

/// A calendar date and time (proleptic Gregorian, naive).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Civil {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
}

impl Civil {
    pub fn from_secs(t: f64) -> Civil {
        let t = t.floor() as i64;
        let days = t.div_euclid(86_400);
        let rem = t.rem_euclid(86_400) as u32;
        let (year, month, day) = civil_from_days(days);
        Civil {
            year,
            month,
            day,
            hour: rem / 3600,
            min: (rem / 60) % 60,
            sec: rem % 60,
        }
    }
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `YYYY-MM-DD[ hh:mm:ss[.f…]]` (the server's text, already in the column's zone) as naive
/// seconds since the epoch.
pub fn parse_time(s: &str) -> Option<f64> {
    let s = s.trim();
    let (date, time) = match s.split_once([' ', 'T']) {
        Some((d, t)) => (d, Some(t)),
        None => (s, None),
    };
    let mut d = date.splitn(3, '-');
    let y: i64 = d.next()?.parse().ok()?;
    let m: u32 = d.next()?.parse().ok()?;
    let day: u32 = d.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let mut secs = days_from_civil(y, m, day) as f64 * 86_400.0;
    if let Some(t) = time {
        let (hms, frac) = match t.split_once('.') {
            Some((a, b)) => (a, Some(b)),
            None => (t, None),
        };
        let mut p = hms.splitn(3, ':');
        let h: f64 = p.next()?.parse().ok()?;
        let mi: f64 = p.next().unwrap_or("0").parse().ok()?;
        let se: f64 = p.next().unwrap_or("0").parse().ok()?;
        secs += h * 3600.0 + mi * 60.0 + se;
        if let Some(f) = frac.filter(|f| !f.is_empty()) {
            let digits: String = f.chars().take_while(char::is_ascii_digit).collect();
            if !digits.is_empty() {
                secs += format!("0.{digits}").parse::<f64>().unwrap_or(0.0);
            }
        }
    }
    Some(secs)
}

/// A compact number label: `0`, `0.25`, `12`, `950`, `1.2k`, `51k`, `3.4M`, `2B`, `1.5T`.
pub fn compact(v: f64) -> String {
    if !v.is_finite() {
        return String::new();
    }
    let a = v.abs();
    let sign = if v < 0.0 { "-" } else { "" };
    let (n, unit) = if a >= 1e12 {
        (a / 1e12, "T")
    } else if a >= 1e9 {
        (a / 1e9, "B")
    } else if a >= 1e6 {
        (a / 1e6, "M")
    } else if a >= 1e3 {
        (a / 1e3, "k")
    } else {
        (a, "")
    };
    let body = if unit.is_empty() && a < 1.0 && a > 0.0 {
        trim(format!("{n:.3}"))
    } else if n < 10.0 {
        trim(format!("{n:.1}"))
    } else {
        format!("{n:.0}")
    };
    format!("{sign}{body}{unit}")
}

fn trim(s: String) -> String {
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nice_ticks_cover_the_range_at_round_steps() {
        assert_eq!(
            nice_ticks(0.0, 51204.0, 5),
            [0.0, 10000.0, 20000.0, 30000.0, 40000.0, 50000.0, 60000.0]
        );
        assert_eq!(nice_ticks(0.0, 1.0, 5), [0.0, 0.2, 0.4, 0.6, 0.8, 1.0]);
        let t = nice_ticks(-3.0, 7.0, 5);
        assert_eq!(t.first(), Some(&-4.0));
        assert_eq!(t.last(), Some(&8.0));
        assert!(nice_ticks(5.0, 5.0, 5).len() >= 2);
        assert!(nice_ticks(f64::NAN, 1.0, 5).is_empty());
    }

    #[test]
    fn time_ticks_pick_the_smallest_step_that_fits() {
        let (t, step) = time_ticks(0.0, 86_400.0, 8);
        assert_eq!(step, TimeStep::Hours(3));
        assert_eq!(t.len(), 9);
        assert_eq!(step.label(t[1]), "03:00");
        // Hourly rows over a day: 00:00 … 23:00.
        assert_eq!(time_ticks(0.0, 23.0 * 3600.0, 8).1, TimeStep::Hours(3));
        assert_eq!(time_ticks(0.0, 120.0, 8).1, TimeStep::Seconds(15));
        let jan = days_from_civil(2026, 1, 1) as f64 * 86_400.0;
        let dec = days_from_civil(2026, 12, 15) as f64 * 86_400.0;
        let (m, step) = time_ticks(jan, dec, 8);
        assert_eq!(step, TimeStep::Months(3));
        assert_eq!(m.len(), 4);
        assert_eq!(step.label(m[1]), "Apr 2026");
        let (d, step) = time_ticks(jan, jan + 6.0 * 86_400.0, 8);
        assert_eq!(step, TimeStep::Days(1));
        assert_eq!(step.label(d[2]), "Jan 3");
    }

    #[test]
    fn parses_server_time_text() {
        assert_eq!(parse_time("1970-01-02"), Some(86_400.0));
        assert_eq!(
            parse_time("2026-11-06 01:00:00"),
            parse_time("2026-11-06T01:00:00")
        );
        let t = parse_time("2026-11-06 01:02:03.250").unwrap_or_default();
        let c = Civil::from_secs(t);
        assert_eq!(
            (c.year, c.month, c.day, c.hour, c.min, c.sec),
            (2026, 11, 6, 1, 2, 3)
        );
        assert!((t.fract() - 0.25).abs() < 1e-6);
        assert_eq!(parse_time("nope"), None);
        assert_eq!(parse_time("2026-13-01"), None);
    }

    #[test]
    fn compact_labels() {
        let got: Vec<String> = [0.0, 0.25, 12.0, 950.0, 1234.0, 51204.0, 3.4e6, 2e9, -1500.0]
            .into_iter()
            .map(compact)
            .collect();
        assert_eq!(
            got,
            [
                "0", "0.25", "12", "950", "1.2k", "51k", "3.4M", "2B", "-1.5k"
            ]
        );
    }
}
