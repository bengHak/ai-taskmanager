//! Position observed buckets on a calendar or elapsed-time axis.
use super::{Bucket, Group, Metrics, Row};
use chrono::{DateTime, Datelike, Days, NaiveDate, Offset, TimeZone, Timelike};
use chrono_tz::Tz;
use std::{ops::Range, sync::Arc};

const HOUR: i64 = 3600;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Metric {
    Tokens,
    Cost,
}

impl Metric {
    pub(super) fn value(self, metrics: &Metrics) -> Option<f64> {
        match self {
            Self::Tokens => metrics.tokens.map(|n| n as f64),
            Self::Cost => metrics.cost_usd,
        }
        .filter(|&n| n.is_finite() && n >= 0.)
    }
}

pub(super) struct Point {
    pub key: Bucket,
    pub at: i64,
    row: Option<Arc<Row>>,
}

impl Point {
    pub(super) fn metrics(&self) -> Option<&Metrics> {
        self.row.as_ref().map(|row| &row.values)
    }

    fn value(&self, metric: Metric) -> f64 {
        self.metrics().and_then(|v| metric.value(v)).unwrap_or(-1.)
    }
}

pub(super) struct Timeline {
    pub group: Group,
    pub range: Range<i64>,
    dates: Option<(NaiveDate, NaiveDate)>,
    zone: Tz,
    points: Vec<Point>,
    peaks: [Option<usize>; 2],
}

fn date_coord(group: Group, date: NaiveDate) -> i64 {
    let day = i64::from(date.num_days_from_ce());
    match group {
        Group::Week => (day - 1).div_euclid(7),
        Group::Month => i64::from(date.year()) * 12 + i64::from(date.month0()),
        _ => day,
    }
}

fn calendar_key(group: Group, at: i64) -> Option<Bucket> {
    let date = |day| NaiveDate::from_num_days_from_ce_opt(i32::try_from(day).ok()?);
    Some(match group {
        Group::Week => Bucket::Week(date(at * 7 + 1)?),
        Group::Month => Bucket::Month(NaiveDate::from_ymd_opt(
            i32::try_from(at.div_euclid(12)).ok()?,
            at.rem_euclid(12) as u32 + 1,
            1,
        )?),
        Group::Profile => Bucket::Profile(u8::try_from(at).ok()?),
        _ => Bucket::Day(date(at)?),
    })
}

fn local_boundary(zone: Tz, date: NaiveDate, hour: u32) -> Option<i64> {
    // Some civil days begin after 00:00, and a calendar day can be skipped.
    // Take the earlier instant when the boundary itself occurs twice.
    let mut local = date.and_hms_opt(hour, 0, 0)?;
    loop {
        if let Some(dt) = zone.from_local_datetime(&local).earliest() {
            return Some(dt.timestamp());
        }
        local = local.checked_add_signed(chrono::TimeDelta::minutes(1))?;
    }
}

fn end_of_day(zone: Tz, date: NaiveDate) -> Option<i64> {
    match date.succ_opt() {
        Some(next) => local_boundary(zone, next, 0),
        None => local_boundary(zone, date, 0).map(|start| start + 24 * HOUR),
    }
}

fn hour_start(zone: Tz, day: NaiveDate, hour: u8, offset: i32) -> Option<i64> {
    let nominal = day.and_hms_opt(hour.into(), 0, 0)?.and_utc().timestamp() - i64::from(offset);
    let matches_bucket = |stamp| {
        DateTime::from_timestamp(stamp, 0).is_some_and(|utc| {
            let local = utc.with_timezone(&zone);
            local.date_naive() == day
                && local.hour() == u32::from(hour)
                && local.offset().fix().local_minus_utc() == offset
        })
    };
    if matches_bucket(nominal) {
        return Some(nominal);
    }
    // With a sub-hour DST change, the wall-clock hour can begin partway
    // through the bucket. Use its first actual instant on the elapsed axis.
    let mut low = nominal;
    let mut high = nominal + HOUR - 1;
    if !matches_bucket(high) {
        return None;
    }
    while high - low > 1 {
        let mid = low + (high - low) / 2;
        if matches_bucket(mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    Some(high)
}

impl Timeline {
    pub(super) fn new(
        rows: &[Arc<Row>],
        group: Group,
        dates: Option<(NaiveDate, NaiveDate)>,
        zone: Tz,
    ) -> Option<Self> {
        let mut points: Vec<_> = rows
            .iter()
            .filter_map(|row| {
                let at = match row.key {
                    Bucket::Hour(day, hour, offset) => hour_start(zone, day, hour, offset)?,
                    Bucket::Day(day) | Bucket::Week(day) | Bucket::Month(day) => {
                        date_coord(group, day)
                    }
                    Bucket::Profile(hour) => i64::from(hour),
                    _ => return None,
                };
                // The profile report supplies empty rows for unobserved hours.
                let row = (group != Group::Profile
                    || row.values.messages.is_some()
                    || row.values.requests.is_some()
                    || row.values.tokens.is_some()
                    || row.values.unpriced + row.values.partial > 0)
                    .then(|| row.clone());
                row.map(|row| Point {
                    key: row.key.clone(),
                    at,
                    row: Some(row),
                })
            })
            .collect();
        points.sort_unstable_by_key(|point| point.at);
        let (first, last) = (points.first()?.at, points.last()?.at);
        let range = match (group, dates) {
            (Group::Profile, _) => 0..24,
            (Group::Hour, Some((a, b))) => local_boundary(zone, a, 0)?..end_of_day(zone, b)?,
            (Group::Hour, None) => {
                let a = DateTime::from_timestamp(first, 0)?
                    .with_timezone(&zone)
                    .date_naive();
                let b = DateTime::from_timestamp(last, 0)?
                    .with_timezone(&zone)
                    .date_naive();
                local_boundary(zone, a, 0)?..end_of_day(zone, b)?
            }
            (_, Some((a, b))) => date_coord(group, a)..date_coord(group, b) + 1,
            _ => first..last + 1,
        };
        if range.is_empty() {
            return None;
        }
        let peak = |metric| {
            points
                .iter()
                .enumerate()
                .filter(|(_, point)| point.value(metric) >= 0.)
                .max_by(|(_, a), (_, b)| a.value(metric).total_cmp(&b.value(metric)))
                .map(|(idx, _)| idx)
        };
        let peaks = [peak(Metric::Tokens), peak(Metric::Cost)];
        Some(Self {
            group,
            range,
            dates,
            zone,
            points,
            peaks,
        })
    }

    pub(super) fn peak(&self, metric: Metric) -> Option<&Point> {
        self.peaks[usize::from(metric == Metric::Cost)].map(|idx| &self.points[idx])
    }

    fn duration(&self) -> i64 {
        self.range.end - self.range.start
    }

    fn zoom_span(&self) -> i64 {
        match self.group {
            Group::Hour => 72 * HOUR,
            Group::Week | Group::Month => 24,
            _ => 30,
        }
    }

    pub(super) fn segments(&self) -> usize {
        ((self.duration() + self.zoom_span() - 1) / self.zoom_span()) as usize
    }

    pub(super) fn segment(&self, recent: usize) -> Range<i64> {
        let recent = recent.min(self.segments() - 1) as i64;
        let width = self.zoom_span().min(self.duration());
        let end = self.range.end - recent * width;
        let start = (end - width).max(self.range.start);
        start..start + width
    }

    pub(super) fn seek_segment(&self, index: usize, count: usize) -> usize {
        // Keep both endpoints reachable even for a partial oldest segment.
        let last = count.saturating_sub(1);
        let segments = self.segments() - 1;
        ((last - index) * segments + last / 2) / last.max(1)
    }

    pub(super) fn fraction(range: &Range<i64>, at: i64) -> f32 {
        ((at - range.start) as f64 / (range.end - range.start) as f64) as f32
    }

    pub(super) fn center(&self, range: &Range<i64>, at: i64) -> f32 {
        let span = (range.end - range.start) as f64;
        ((at - range.start) as f64 / span + self.unit() as f64 / (2. * span)).min(1. - 0.5 / span)
            as f32
    }

    pub(super) fn unit(&self) -> i64 {
        if self.group == Group::Hour { HOUR } else { 1 }
    }

    pub(super) fn point_label(&self, point: &Point) -> String {
        if self.group == Group::Hour
            && let Some(local) = self.zone.timestamp_opt(point.at, 0).single()
        {
            // A sub-hour DST transition can start this bucket at :30.
            return local.format("%Y-%m-%d %H:%M %:z").to_string();
        }
        point.key.label()
    }

    pub(super) fn range_label(&self, range: &Range<i64>) -> String {
        if self.group == Group::Week
            && let Some((first, last)) = self.dates
            && let Some(Bucket::Week(start)) = calendar_key(self.group, range.start)
            && let Some(Bucket::Week(end)) = calendar_key(self.group, range.end - 1)
        {
            let end = end.checked_add_days(Days::new(6)).unwrap_or(last);
            return format!("{} – {}", start.max(first), end.min(last));
        }
        if self.group == Group::Hour {
            let local = |at| {
                self.zone
                    .timestamp_opt(at, 0)
                    .single()
                    .map(|dt| dt.format("%Y-%m-%d %H:%M %:z").to_string())
                    .unwrap_or_default()
            };
            return format!("{} – {}", local(range.start), local(range.end - 60));
        }
        let label = |at| calendar_key(self.group, at).map_or_else(String::new, |key| key.label());
        if range.end - range.start == 1 {
            label(range.start)
        } else {
            format!("{} – {}", label(range.start), label(range.end - 1))
        }
    }

    fn observed(&self, range: &Range<i64>) -> &[Point] {
        let start = self.points.partition_point(|point| point.at < range.start);
        let end = self.points.partition_point(|point| point.at < range.end);
        &self.points[start..end]
    }

    fn occupied(points: &[Point], at: i64) -> Option<&Point> {
        points
            .binary_search_by_key(&at, |point| point.at)
            .ok()
            .map(|i| &points[i])
    }

    pub(super) fn marks(&self, range: &Range<i64>, budget: usize, metric: Metric) -> Vec<Point> {
        let observed = self.observed(range);
        let count = range.end - range.start;
        if self.group != Group::Hour && count <= budget as i64 {
            return range
                .clone()
                .filter_map(|at| {
                    if let Some(p) = Self::occupied(observed, at) {
                        return Some(Point {
                            key: p.key.clone(),
                            at,
                            row: p.row.clone(),
                        });
                    }
                    Some(Point {
                        key: calendar_key(self.group, at)?,
                        at,
                        row: None,
                    })
                })
                .collect();
        }

        // A compressed overview keeps the peak observation in each horizontal
        // bin at its actual coordinate. Missing bins stay empty and the table
        // and zoomed sections keep the underlying, unsampled observations.
        let mut buckets = vec![None::<&Point>; budget];
        let compress = observed.len() > budget;
        let iter = observed.iter();
        if compress {
            for p in iter {
                let bin = ((p.at - range.start) * budget as i64 / count) as usize;
                if buckets[bin].is_none_or(|prior| prior.value(metric) <= p.value(metric)) {
                    buckets[bin] = Some(p);
                }
            }
        }
        let copy = |p: &Point| Point {
            key: p.key.clone(),
            at: p.at,
            row: p.row.clone(),
        };
        if compress {
            buckets.into_iter().flatten().map(copy).collect()
        } else {
            observed.iter().map(copy).collect()
        }
    }

    pub(super) fn compressed(&self, range: &Range<i64>, budget: usize) -> bool {
        self.observed(range).len() > budget
    }

    pub(super) fn ticks(&self, range: &Range<i64>, width: f32) -> Vec<Tick> {
        let mut ticks = self.tick_candidates(range, width);
        // Midnight/date labels take precedence. Compare rendered spans: the
        // first and last labels shift inward at the edges of the plot.
        let mut occupied = Vec::new();
        ticks.retain(|tick| {
            let (left, right) = label_span(&tick.label, tick.x, width);
            if occupied
                .iter()
                .any(|&(a, b)| left < b + 5. && a < right + 5.)
            {
                return false;
            }
            occupied.push((left, right));
            true
        });
        ticks
    }

    fn tick_candidates(&self, range: &Range<i64>, width: f32) -> Vec<Tick> {
        if self.group != Group::Hour {
            let slots = range.end - range.start;
            let capacity = (width / 68.).floor().max(2.) as i64;
            let count = slots.min(capacity);
            return (0..count)
                .filter_map(|idx| {
                    let at =
                        range.start + (idx * (slots - 1) + (count - 1) / 2) / (count - 1).max(1);
                    let label = match calendar_key(self.group, at)? {
                        Bucket::Day(d) | Bucket::Week(d)
                            if matches!(self.group, Group::Day) && slots <= 50
                                || matches!(self.group, Group::Week) && slots <= 16 =>
                        {
                            d.format("%m-%d").to_string()
                        }
                        key => key.label(),
                    };
                    Some(Tick {
                        x: self.center(range, at),
                        label,
                        midnight: false,
                    })
                })
                .collect();
        }
        let local_date = |s| {
            self.zone
                .timestamp_opt(s, 0)
                .single()
                .map(|d| d.date_naive())
        };
        let Some((a, b)) = local_date(range.start).zip(local_date(range.end - 1)) else {
            return vec![];
        };
        let days = (b - a).num_days() + 1;
        let capacity = (width / 68.).floor().max(2.) as i64;
        let step = ((days + capacity - 1) / capacity).max(1);
        let mut ticks = Vec::new();
        for i in (0..days).step_by(step as usize) {
            let Some(date) = a.checked_add_days(Days::new(i as u64)) else {
                break;
            };
            if let Some(at) = local_boundary(self.zone, date, 0).filter(|at| range.contains(at)) {
                ticks.push(Tick {
                    x: Self::fraction(range, at),
                    label: date
                        .format(if days > 365 { "%Y-%m-%d" } else { "%m-%d" })
                        .to_string(),
                    midnight: true,
                });
            }
        }
        if days <= 8 {
            // Hour labels only occupy space left by midnight labels.
            let hours: &[u32] = if days <= 2 { &[6, 12, 18] } else { &[12] };
            for day in a.iter_days().take(days as usize) {
                for &hour in hours {
                    let Some(at) =
                        local_boundary(self.zone, day, hour).filter(|at| range.contains(at))
                    else {
                        continue;
                    };
                    let x = Self::fraction(range, at);
                    ticks.push(Tick {
                        x,
                        label: format!("{hour:02}:00"),
                        midnight: false,
                    });
                }
            }
        }
        ticks
    }
}

pub(super) fn label_span(text: &str, x: f32, width: f32) -> (f32, f32) {
    let size = (text.chars().count() as f32 * 6.4 + 5.).min(width);
    let left = (x * width - size / 2.).clamp(0., width - size);
    (left, left + size)
}

pub(super) struct Tick {
    pub x: f32,
    pub label: String,
    pub midnight: bool,
}

pub(super) struct Scale {
    pub step: f64,
    pub divisions: usize,
}

impl Scale {
    pub(super) fn new(max: f64, metric: Metric) -> Self {
        let max = match metric {
            Metric::Tokens => max.max(4.),
            Metric::Cost if max <= 0. => 0.04,
            Metric::Cost => max,
        };
        let raw = max / 4.;
        let order = 10f64.powf(raw.log10().floor().max(-308.));
        let step = [1., 2., 2.5, 5., 10.]
            .into_iter()
            .map(|n| n * order)
            .find(|&n| n >= raw && (metric == Metric::Cost || n.fract() == 0.))
            .unwrap_or_else(|| if metric == Metric::Tokens { 1. } else { raw });
        let divisions = (max / step).ceil() as usize;
        Self { step, divisions }
    }

    pub(super) fn ratio(&self, value: f64) -> f32 {
        ((value / self.step) / self.divisions as f64) as f32
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono_tz::{America::New_York, Asia::Seoul, Australia::Lord_Howe};

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn row(key: Bucket, n: i64) -> Arc<Row> {
        Arc::new(Row {
            key,
            values: Metrics {
                tokens: Some(n),
                cost_usd: Some(n as f64 * 0.000002),
                sessions: 1,
                messages: Some(1),
                ..Metrics::default()
            },
            ..Row::default()
        })
    }

    #[test]
    fn daily_slots_distinguish_absent_zero_and_linear_small_values() {
        let first = date(2026, 12, 9);
        let days: Vec<_> = first.iter_days().take(7).collect();
        let rows: Vec<_> = [
            Some(100),
            None,
            Some(0),
            Some(1),
            Some(100),
            Some(10_100),
            Some(100),
        ]
        .into_iter()
        .zip(&days)
        .filter_map(|(n, &day)| n.map(|n| row(Bucket::Day(day), n)))
        .collect();
        let timeline = Timeline::new(&rows, Group::Day, Some((first, days[6])), Seoul).unwrap();
        let marks = timeline.marks(&timeline.range, 30, Metric::Tokens);
        assert_eq!(marks.len(), 7);
        assert_eq!(marks[1].key, Bucket::Day(days[1]));
        assert!(marks[1].metrics().is_none());
        assert_eq!(marks[2].metrics().unwrap().tokens, Some(0));
        assert_eq!(marks[3].metrics().unwrap().cost_usd, Some(0.000002));
        assert_eq!(timeline.peak(Metric::Tokens).unwrap().key, marks[5].key);
        let scale = Scale::new(10_100., Metric::Tokens);
        assert_eq!(scale.ratio(0.), 0.);
        assert!((scale.ratio(100.) / scale.ratio(1.) - 100.).abs() < 1e-4);
        assert!(scale.ratio(10_100.) <= 1.);
        assert_eq!(scale.divisions, 3);
        assert_eq!(scale.step, 5_000.);
        assert!(
            (timeline.center(&timeline.range, marks[2].at)
                - timeline.center(&timeline.range, marks[1].at)
                - 1. / 7.)
                .abs()
                < 1e-6
        );
    }

    #[test]
    fn flat_and_empty_ranges_have_defined_scales() {
        let day = date(2026, 12, 9);
        assert!(Timeline::new(&[], Group::Day, Some((day, day)), Seoul).is_none());
        let rows: Vec<_> = day
            .iter_days()
            .take(7)
            .map(|d| row(Bucket::Day(d), 100))
            .collect();
        let timeline = Timeline::new(&rows, Group::Day, None, Seoul).unwrap();
        let scale = Scale::new(100., Metric::Tokens);
        assert_eq!(scale.step, 25.);
        assert!(
            timeline
                .marks(&timeline.range, 30, Metric::Tokens)
                .iter()
                .all(|p| { scale.ratio(p.value(Metric::Tokens)) == 1. })
        );
        assert_eq!(Scale::new(0., Metric::Tokens).ratio(0.), 0.);
        assert_eq!(Scale::new(0., Metric::Cost).ratio(0.), 0.);
    }

    #[test]
    fn hours_keep_elapsed_gaps_midnight_and_the_offset() {
        let day = |d| date(2026, 12, d);
        let hour = |d, h, n| row(Bucket::Hour(day(d), h, 9 * HOUR as i32), n);
        let rows = [
            hour(9, 12, 100),
            hour(11, 12, 0),
            hour(13, 23, 99),
            hour(14, 0, 10_000),
        ];
        let timeline = Timeline::new(&rows, Group::Hour, Some((day(9), day(15))), Seoul).unwrap();
        let samples = timeline.marks(&timeline.range, 72, Metric::Tokens);
        assert_eq!(samples.len(), 4);
        assert_eq!(samples[1].at - samples[0].at, 48 * HOUR);
        assert_eq!(samples[3].at - samples[2].at, HOUR);
        assert!(samples[3].key.label().ends_with("00:00 +09:00"));
        let ticks = timeline.ticks(&timeline.range, 705.);
        let midnight = ticks.iter().find(|t| t.label == "12-14").unwrap();
        assert!(midnight.midnight);
        assert!(timeline.center(&timeline.range, samples[2].at) < midnight.x);
        assert!(timeline.center(&timeline.range, samples[3].at) > midnight.x);
        assert!(ticks.iter().any(|t| t.label == "12:00"));
        for width in [705., 1320.] {
            let mut occupied = Vec::new();
            for tick in timeline.ticks(&timeline.range, width) {
                let (left, right) = label_span(&tick.label, tick.x, width);
                assert!(left >= 0. && right <= width);
                assert!(
                    occupied
                        .iter()
                        .all(|&(a, b)| right + 5. <= a || left >= b + 5.)
                );
                occupied.push((left, right));
            }
        }
    }

    #[test]
    fn daylight_changes_keep_repeated_hours_and_real_day_lengths() {
        let fall = date(2026, 11, 1);
        let earlier = Bucket::Hour(fall, 1, -4 * HOUR as i32);
        let later = Bucket::Hour(fall, 1, -5 * HOUR as i32);
        let rows = [row(later.clone(), 100), row(earlier.clone(), 1)];
        let timeline = Timeline::new(&rows, Group::Hour, Some((fall, fall)), New_York).unwrap();
        assert_eq!(timeline.duration(), 25 * HOUR);
        let marks = timeline.marks(&timeline.range, 72, Metric::Tokens);
        assert_eq!((&marks[0].key, &marks[1].key), (&earlier, &later));
        assert_eq!(marks[1].at - marks[0].at, HOUR);

        let spring = date(2026, 3, 8);
        let rows = [
            row(Bucket::Hour(spring, 1, -5 * HOUR as i32), 10),
            row(Bucket::Hour(spring, 3, -4 * HOUR as i32), 20),
        ];
        let timeline = Timeline::new(&rows, Group::Hour, Some((spring, spring)), New_York).unwrap();
        assert_eq!(timeline.duration(), 23 * HOUR);
        assert_eq!(timeline.points[1].at - timeline.points[0].at, HOUR);

        let half_hour_spring = date(2026, 10, 4);
        let at = hour_start(Lord_Howe, half_hour_spring, 2, 11 * HOUR as i32).unwrap();
        let local = Lord_Howe.timestamp_opt(at, 0).unwrap();
        assert_eq!((local.hour(), local.minute()), (2, 30));
        let rows = [row(Bucket::Hour(half_hour_spring, 2, 39_600), 1)];
        let timeline = Timeline::new(&rows, Group::Hour, None, Lord_Howe).unwrap();
        assert_eq!(
            timeline.point_label(&timeline.points[0]),
            "2026-10-04 02:30 +11:00"
        );
        assert_eq!(timeline.duration(), 23 * HOUR + 1800);
    }

    #[test]
    fn overview_contains_thirty_days_and_zoom_preserves_the_global_scale() {
        let first = date(2026, 11, 16);
        let end = first + Days::new(29);
        let spike = row(Bucket::Day(end - Days::new(1)), 10_100);
        let rows = [row(Bucket::Day(first), 100), spike.clone()];
        let timeline = Timeline::new(&rows, Group::Day, Some((first, end)), Seoul).unwrap();
        let marks = timeline.marks(&timeline.range, 72, Metric::Tokens);
        assert_eq!(marks.len(), 30);
        assert_eq!(marks[28].key, spike.key);
        assert_eq!(timeline.segments(), 1);

        let long_start = first - Days::new(390);
        let timeline = Timeline::new(&rows, Group::Day, Some((long_start, end)), Seoul).unwrap();
        let recent = timeline.segment(0);
        let oldest = timeline.segment(timeline.segments() - 1);
        assert_eq!(recent.end, timeline.range.end);
        assert_eq!(oldest.start, timeline.range.start);
        assert_eq!(recent.end - recent.start, oldest.end - oldest.start);
        assert_eq!(timeline.seek_segment(13, 14), 0);
        assert_eq!(timeline.seek_segment(0, 14), timeline.segments() - 1);
        assert!(
            timeline
                .marks(&oldest, 72, Metric::Tokens)
                .iter()
                .all(|p| p.metrics().is_none())
        );
        assert_eq!(timeline.peak(Metric::Tokens).unwrap().key, spike.key);
        assert!(timeline.ticks(&timeline.range, 700.).len() > 2);
    }

    #[test]
    fn large_sparse_and_dense_ranges_keep_peak_geometry_and_bound_output() {
        let day = date(2000, 1, 1);
        let rows: Vec<_> = day
            .iter_days()
            .take(100_000)
            .enumerate()
            .map(|(i, d)| row(Bucket::Day(d), if i == 96_713 { 10_100 } else { 1 }))
            .collect();
        let timeline = Timeline::new(&rows, Group::Day, None, Seoul).unwrap();
        assert!(timeline.compressed(&timeline.range, 80));
        let marks = timeline.marks(&timeline.range, 80, Metric::Tokens);
        assert_eq!(marks.len(), 80);
        let peak = timeline.peak(Metric::Tokens).unwrap();
        assert!(
            marks
                .iter()
                .any(|sample| sample.key == peak.key && sample.at == peak.at)
        );
        assert!(timeline.ticks(&timeline.range, 700.).len() <= 11);

        let sparse = [rows[0].clone(), rows[96_713].clone(), rows[99_999].clone()];
        let timeline = Timeline::new(&sparse, Group::Day, None, Seoul).unwrap();
        let marks = timeline.marks(&timeline.range, 80, Metric::Tokens);
        assert_eq!(marks.len(), 3);
        assert_eq!(marks[1].at, peak.at);
        assert!((timeline.center(&timeline.range, marks[1].at) - 0.967135).abs() < 1e-6);
    }
}
