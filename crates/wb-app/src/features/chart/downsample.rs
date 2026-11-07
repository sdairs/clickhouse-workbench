//! Largest-Triangle-Three-Buckets downsampling (pure), per contiguous run so gaps (`NaN` y)
//! survive.

/// Reduce `points` to about `threshold` with LTTB. Below or at the threshold it is the identity.
/// Gapless input longer than the threshold comes back with exactly `threshold` points, keeping
/// the first and last. A gap (`NaN` y) splits the input into runs; each run is reduced on its own
/// to its share of the threshold, and one gap point stays between runs.
pub fn lttb(points: &[[f64; 2]], threshold: usize) -> Vec<[f64; 2]> {
    if points.len() <= threshold {
        return points.to_vec();
    }
    let runs = runs(points);
    if runs.len() <= 1 {
        let r = runs.first().cloned().unwrap_or(0..0);
        return lttb_run(&points[r], threshold);
    }
    let gaps = runs.len() - 1;
    let budget = threshold.saturating_sub(gaps).max(runs.len());
    let total: usize = runs.iter().map(|r| r.len()).sum();
    let mut out = Vec::with_capacity(threshold);
    for (i, r) in runs.iter().enumerate() {
        if i > 0 {
            out.push([points[r.start - 1][0], f64::NAN]);
        }
        let share = ((budget as f64 * r.len() as f64 / total as f64).round() as usize).max(2);
        out.extend(lttb_run(&points[r.clone()], share));
    }
    out
}

/// The index ranges of runs of finite y.
fn runs(points: &[[f64; 2]]) -> Vec<std::ops::Range<usize>> {
    let mut v = Vec::new();
    let mut start = None;
    for (i, p) in points.iter().enumerate() {
        match (p[1].is_finite(), start) {
            (true, None) => start = Some(i),
            (false, Some(s)) => {
                v.push(s..i);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(s) = start {
        v.push(s..points.len());
    }
    v
}

/// LTTB on one gapless run.
fn lttb_run(p: &[[f64; 2]], threshold: usize) -> Vec<[f64; 2]> {
    let n = p.len();
    if n <= threshold || n < 3 {
        return p.to_vec();
    }
    if threshold < 3 {
        return vec![p[0], p[n - 1]];
    }
    let mut out = Vec::with_capacity(threshold);
    out.push(p[0]);
    let every = (n - 2) as f64 / (threshold - 2) as f64;
    let mut a = 0usize;
    for i in 0..threshold - 2 {
        let start = (i as f64 * every).floor() as usize + 1;
        let end = (((i + 1) as f64 * every).floor() as usize + 1).min(n - 1);
        // The next bucket's average (the last point for the final bucket).
        let ns = end;
        let ne = (((i + 2) as f64 * every).floor() as usize + 1).min(n);
        let (mut ax, mut ay) = (0.0, 0.0);
        let cnt = (ne - ns).max(1);
        for q in &p[ns..ne.max(ns + 1).min(n)] {
            ax += q[0];
            ay += q[1];
        }
        ax /= cnt as f64;
        ay /= cnt as f64;
        let (px, py) = (p[a][0], p[a][1]);
        let mut best = start;
        let mut area = -1.0;
        for (j, q) in p.iter().enumerate().take(end.max(start + 1)).skip(start) {
            let s = ((px - ax) * (q[1] - py) - (px - q[0]) * (ay - py)).abs();
            if s > area {
                area = s;
                best = j;
            }
        }
        out.push(p[best]);
        a = best;
    }
    out.push(p[n - 1]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(n: usize) -> Vec<[f64; 2]> {
        (0..n)
            .map(|i| {
                [
                    i as f64,
                    ((i as f64) * 0.37).sin() * 100.0 + (i % 17) as f64,
                ]
            })
            .collect()
    }

    #[test]
    fn keeps_first_and_last_and_returns_exactly_threshold() {
        for (n, t) in [(10_000, 2_000), (5_001, 3), (2_001, 2_000), (100, 10)] {
            let p = wave(n);
            let d = lttb(&p, t);
            assert_eq!(d.len(), t, "n={n} t={t}");
            assert_eq!(d.first(), p.first());
            assert_eq!(d.last(), p.last());
            assert!(
                d.windows(2).all(|w| w[0][0] < w[1][0]),
                "x stays increasing"
            );
        }
    }

    #[test]
    fn is_the_identity_at_or_below_the_threshold() {
        for n in [0, 1, 2, 50, 2_000] {
            let p = wave(n);
            assert_eq!(lttb(&p, 2_000), p);
        }
    }

    #[test]
    fn keeps_peaks() {
        let mut p: Vec<[f64; 2]> = (0..1000).map(|i| [i as f64, 0.0]).collect();
        p[500][1] = 1000.0;
        let d = lttb(&p, 50);
        assert!(d.iter().any(|q| q[1] == 1000.0), "the spike survives");
    }

    #[test]
    fn gaps_split_runs_and_survive() {
        let mut p = wave(6_000);
        for q in &mut p[2_000..2_010] {
            q[1] = f64::NAN;
        }
        let d = lttb(&p, 600);
        let gaps = d.iter().filter(|q| q[1].is_nan()).count();
        assert_eq!(gaps, 1, "one gap point between the two runs");
        assert!(d.len() <= 602 && d.len() >= 590, "{}", d.len());
        assert_eq!(d.first(), p.first());
        assert_eq!(d.last(), p.last());
        // The run ends either side of the gap are kept.
        assert!(d.iter().any(|q| q[0] == 1_999.0));
        assert!(d.iter().any(|q| q[0] == 2_010.0));
    }
}
