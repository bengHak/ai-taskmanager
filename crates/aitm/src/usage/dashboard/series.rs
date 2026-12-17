//! Sparse time series for exactly the rows of a filtered category report.
//! The table may sort independently. Category identity is never a display string.
use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub start: NaiveDate,
    pub end: NaiveDate,
    /// A wall-clock hour in a one-day view, including both offsets on fall-back.
    pub hour: Option<u8>,
}

#[derive(Debug)]
pub struct SeriesCell {
    pub column: u16,
    pub values: Metrics,
}

#[derive(Debug)]
pub struct CategorySeries {
    pub row: Arc<Row>,
    pub row_index: usize,
    pub cells: Vec<SeriesCell>,
    /// Totals that have no observed instant stay in the list, never in a time bin.
    pub unplaced: Metrics,
    pub unplaced_records: usize,
}

#[derive(Debug)]
pub struct CategoryGrid {
    pub intervals: Vec<Interval>,
    pub series: Vec<CategorySeries>,
    pub timezone: Tz,
    pub group: Group,
    /// A common vertical scale across all pages, calculated once off the UI thread.
    pub maxima: [f64; 3],
}

fn intervals(start: NaiveDate, end: NaiveDate) -> Vec<Interval> {
    let days = (end - start).num_days() + 1;
    if days <= 0 {
        return Vec::new();
    }
    if days == 1 {
        return (0..24)
            .map(|hour| Interval {
                start,
                end,
                hour: Some(hour),
            })
            .collect();
    }
    // Every date is covered once. Switch to week-long or wider bins instead
    // of cropping long ranges or compressing thousands of columns into a pixel.
    let stride = match days {
        2..=31 => 1,
        32..=217 => 7,
        _ => (days + 30) / 31,
    };
    (0..days)
        .step_by(stride as usize)
        .map(|offset| Interval {
            start: start + Days::new(offset as u64),
            end: start + Days::new((offset + stride - 1).min(days - 1) as u64),
            hour: None,
        })
        .collect()
}

impl Index {
    /// Use the report's actual rows to inherit search and its complete identities.
    /// One scan, no per-row reports. Only All needs a preliminary extent pass.
    pub fn category_grid(&self, q: &Query, today: NaiveDate, report: &Report) -> CategoryGrid {
        let mut series: Vec<_> = report
            .rows
            .iter()
            .enumerate()
            .map(|(row_index, row)| CategorySeries {
                row: row.clone(),
                row_index,
                cells: Vec::new(),
                unplaced: Metrics::default(),
                unplaced_records: 0,
            })
            .collect();
        series.sort_unstable_by(|a, b| a.row.key.display_order(&b.row.key));
        let mut positions = HashMap::with_capacity(series.len());
        for (idx, item) in series.iter().enumerate() {
            let key = match &item.row.key {
                Key::Agent(c) => (c.as_str(), "", ""),
                Key::Provider(p) => ("", p.as_str(), ""),
                Key::Model(p, m) => ("", p.as_str(), m.as_str()),
                Key::ClientModel(c, p, m) => (c.as_str(), p.as_str(), m.as_str()),
                _ => continue,
            };
            positions.insert(key, idx);
        }
        let matched = || {
            self.matching(q, today).filter_map(|(r, b)| {
                let key = match q.group {
                    Group::Agent => (r.client.as_str(), "", ""),
                    Group::Provider => ("", r.provider.as_str(), ""),
                    Group::Model => ("", r.provider.as_str(), r.model.as_str()),
                    Group::ClientModel => {
                        (r.client.as_str(), r.provider.as_str(), r.model.as_str())
                    }
                    _ => return None,
                };
                Some((*positions.get(&key)?, r, b))
            })
        };
        let (start, end) = q.period.dates(today).unwrap_or_else(|| {
            let mut days = matched().filter_map(|(_, r, b)| (!r.aggregate).then_some(b?.day));
            let first = days.next().unwrap_or(today);
            days.fold((first, first), |(a, b), d| (a.min(d), b.max(d)))
        });
        let intervals = intervals(start, end);
        let stride = intervals
            .first()
            .map_or(1, |i| (i.end - i.start).num_days() + 1);
        let mut bins = HashMap::<(usize, Option<u16>), (Accumulator, usize)>::new();
        for (i, r, b) in matched() {
            let column = b.filter(|_| !r.aggregate).map(|b| {
                if start == end {
                    u16::from(b.hour)
                } else {
                    ((b.day - start).num_days() / stride) as u16
                }
            });
            let (acc, count) = bins.entry((i, column)).or_default();
            acc.add(r);
            *count += 1;
        }
        drop(positions);
        let mut maxima = [0_f64; 3];
        for ((idx, column), (acc, count)) in bins {
            let values = acc.finish();
            if let Some(column) = column {
                maxima[0] = maxima[0].max(values.tokens.unwrap_or_default() as f64);
                maxima[1] = maxima[1].max(values.cost_usd.unwrap_or_default());
                maxima[2] = maxima[2].max(values.messages.unwrap_or_default() as f64);
                series[idx].cells.push(SeriesCell { column, values });
            } else {
                series[idx].unplaced = values;
                series[idx].unplaced_records = count;
            }
        }
        for item in &mut series {
            item.cells.sort_unstable_by_key(|c| c.column);
        }
        CategoryGrid {
            intervals,
            series,
            timezone: self.timezone,
            group: q.group,
            maxima,
        }
    }
}
