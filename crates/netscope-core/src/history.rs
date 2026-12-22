//! Pure history maths for the week grid and latency by time of day.

use serde::Serialize;

use crate::store::HOUR_MS;

/// A minute with more than this fraction of samples lost counts as an outage.
pub const DOWN_LOSS: f64 = 0.20;
/// Evening band, local hours: start inclusive, end exclusive.
pub const EVENING: (u8, u8) = (19, 23);
/// Daytime band, local hours: start inclusive, end exclusive.
pub const DAYTIME: (u8, u8) = (9, 17);

/// `v` in ascending order (total order, so NaN sorts last).
pub(crate) fn sorted(mut v: Vec<f64>) -> Vec<f64> {
    v.sort_by(|a, b| a.total_cmp(b));
    v
}

/// Nearest-rank percentile over an ascending slice; `pct` is 1..=100.
pub(crate) fn nearest_rank(sorted: &[f64], pct: usize) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (pct * sorted.len()).div_ceil(100).max(1);
    Some(sorted[rank - 1])
}

/// True only when the worst minute lost more than [`DOWN_LOSS`] of its samples.
pub fn is_outage(worst_minute_loss: Option<f64>) -> bool {
    worst_minute_loss.is_some_and(|x| x > DOWN_LOSS)
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum CellState {
    Outage,
    Slow,
    Normal,
    NotRecorded,
    Future,
}

/// An incident interval; an open incident passes `now_ms` as `end_ms`.
#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Span {
    pub start_ms: i64,
    pub end_ms: i64,
    pub outage: bool,
}

impl Span {
    /// True when the span overlaps `[start_ms, end_ms)`; touching ends do not.
    pub fn overlaps(&self, start_ms: i64, end_ms: i64) -> bool {
        self.start_ms < end_ms && self.end_ms > start_ms
    }
}

/// One state per hour cell `[from + i·H, from + (i+1)·H)`.
pub fn grid_states(
    from_ms: i64,
    hours: usize,
    now_ms: i64,
    spans: &[Span],
    minutes: &[u32],
) -> Vec<CellState> {
    (0..hours)
        .map(|i| {
            let start = from_ms + i as i64 * HOUR_MS;
            let end = start + HOUR_MS;
            if start > now_ms {
                return CellState::Future;
            }
            let hits = || spans.iter().filter(|s| s.overlaps(start, end));
            if hits().any(|s| s.outage) {
                CellState::Outage
            } else if hits().next().is_some() {
                CellState::Slow
            } else if minutes.get(i).copied().unwrap_or(0) > 0 {
                CellState::Normal
            } else {
                CellState::NotRecorded
            }
        })
        .collect()
}

/// The local hour (0-23) of a UTC timestamp.
pub fn local_hour(ms: i64, tz_offset_min: i32) -> u8 {
    (ms + i64::from(tz_offset_min) * 60_000)
        .div_euclid(HOUR_MS)
        .rem_euclid(24) as u8
}

#[cfg_attr(feature = "specta", derive(specta::Type))]
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HourPoint {
    pub hour: u8,
    pub p95_ms: Option<f64>,
    pub minutes: u32,
}

/// Nearest-rank p95 of the per-minute p95s, per local hour; always 24 points.
pub fn hour_profile(minute_p95s: &[(i64, f64)], tz_offset_min: i32) -> Vec<HourPoint> {
    let mut buckets: Vec<Vec<f64>> = vec![Vec::new(); 24];
    for &(ms, v) in minute_p95s {
        buckets[usize::from(local_hour(ms, tz_offset_min))].push(v);
    }
    buckets
        .into_iter()
        .enumerate()
        .map(|(h, vals)| HourPoint {
            hour: h as u8,
            minutes: vals.len() as u32,
            p95_ms: nearest_rank(&sorted(vals), 95),
        })
        .collect()
}

/// Nearest-rank p95 over the union of a band's hours (start inclusive, end exclusive).
pub fn band_p95(minute_p95s: &[(i64, f64)], tz_offset_min: i32, band: (u8, u8)) -> Option<f64> {
    let vals = minute_p95s
        .iter()
        .filter(|&&(ms, _)| {
            let h = local_hour(ms, tz_offset_min);
            h >= band.0 && h < band.1
        })
        .map(|&(_, v)| v)
        .collect();
    nearest_rank(&sorted(vals), 95)
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: i64 = HOUR_MS;
    const M: i64 = 60_000;

    fn span(s: i64, e: i64, outage: bool) -> Span {
        Span {
            start_ms: s,
            end_ms: e,
            outage,
        }
    }

    #[test]
    fn outage_needs_more_than_twenty_percent_lost() {
        assert!(!is_outage(None));
        assert!(!is_outage(Some(0.20)));
        assert!(is_outage(Some(0.21)));
    }

    #[test]
    fn incident_across_midnight_marks_every_hour_it_touches() {
        let from = 0; // cell 0 = 00:00 of day 0
        let s = [span(23 * H + 30 * M, 25 * H + 10 * M, false)];
        let g = grid_states(from, 27, 100 * H, &s, &[1; 27]);
        assert_eq!(g[22], CellState::Normal);
        assert_eq!(g[23], CellState::Slow);
        assert_eq!(g[24], CellState::Slow);
        assert_eq!(g[25], CellState::Slow);
        assert_eq!(g[26], CellState::Normal);
    }

    #[test]
    fn outage_beats_slow_in_a_shared_hour() {
        let s = [span(10 * M, 20 * M, false), span(30 * M, 40 * M, true)];
        assert_eq!(grid_states(0, 1, 2 * H, &s, &[1]), vec![CellState::Outage]);
    }

    #[test]
    fn hours_without_rollups_are_not_recorded() {
        let g = grid_states(0, 2, 5 * H, &[], &[0, 1]);
        assert_eq!(g, vec![CellState::NotRecorded, CellState::Normal]);
    }

    #[test]
    fn hours_after_now_are_future() {
        let g = grid_states(0, 3, H + 5 * M, &[], &[1, 1, 1]);
        assert_eq!(
            g,
            vec![CellState::Normal, CellState::Normal, CellState::Future]
        );
    }

    #[test]
    fn local_hour_handles_half_hour_offsets_and_negative_zones() {
        let t = 10 * M; // 00:10 UTC
        assert_eq!(local_hour(t, 330), 5);
        assert_eq!(local_hour(t, -300), 19);
        assert_eq!(local_hour(-M, 0), 23);
    }

    #[test]
    fn hour_profile_has_24_points_and_gaps_are_none() {
        let p = hour_profile(&[(3 * H, 10.0)], 0);
        assert_eq!(p.len(), 24);
        assert_eq!(p[3].p95_ms, Some(10.0));
        assert_eq!(p[3].minutes, 1);
        assert_eq!(p[4].p95_ms, None);
        assert_eq!(p[4].minutes, 0);
        assert_eq!(p[23].hour, 23);
    }

    #[test]
    fn hour_profile_takes_nearest_rank_p95_per_local_hour() {
        let v: Vec<(i64, f64)> = (1..=20).map(|i| (i * M, i as f64)).collect();
        let p = hour_profile(&v, 0);
        assert_eq!(p[0].p95_ms, Some(19.0));
        assert_eq!(p[0].minutes, 20);
    }

    #[test]
    fn band_p95_uses_start_inclusive_end_exclusive_hours() {
        let v = [
            (19 * H, 50.0),
            (22 * H, 7.0),
            (23 * H, 900.0),
            (18 * H, 800.0),
        ];
        assert_eq!(band_p95(&v, 0, EVENING), Some(50.0));
        assert_eq!(band_p95(&v, 0, DAYTIME), None);
    }

    #[test]
    fn grid_span_ends_are_exclusive_and_now_is_inclusive() {
        // Cell 1 is [H, 2H). A span ending at H or starting at 2H misses it.
        let s = [span(0, H, false), span(2 * H, 3 * H, true)];
        let g = grid_states(0, 3, 10 * H, &s, &[1, 1, 1]);
        assert_eq!(g[0], CellState::Slow);
        assert_eq!(g[1], CellState::Normal);
        assert_eq!(g[2], CellState::Outage);
        // A cell starting exactly at now is not Future.
        let g = grid_states(0, 3, H, &[], &[1, 1, 1]);
        assert_eq!(g[1], CellState::Normal);
        assert_eq!(g[2], CellState::Future);
    }

    #[test]
    fn profile_and_band_bucket_by_local_hour_with_offsets() {
        let t = 13 * H + 40 * M; // 13:40 UTC
        let p = hour_profile(&[(t, 42.0)], 330);
        assert_eq!(p[19].p95_ms, Some(42.0));
        assert_eq!(p[13].p95_ms, None);
        assert_eq!(band_p95(&[(t, 42.0)], 330, EVENING), Some(42.0));
        assert_eq!(band_p95(&[(t, 42.0)], 0, EVENING), None);
        // At -300, 13:40 UTC is 08:40 local.
        let p = hour_profile(&[(t, 42.0)], -300);
        assert_eq!(p[8].p95_ms, Some(42.0));
        assert_eq!(band_p95(&[(t, 42.0)], -300, EVENING), None);
        // 00:10 UTC at -300 is 19:10 local the previous day.
        assert_eq!(band_p95(&[(10 * M, 9.0)], -300, EVENING), Some(9.0));
    }
}
