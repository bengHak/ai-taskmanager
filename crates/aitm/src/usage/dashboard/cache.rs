//! Cache a bounded number of filtered groups and their column orderings.
//! Changing a search string can reuse a sorted view of the same observations.
use super::*;

type Rows = Arc<[Arc<Row>]>;

pub(super) struct GroupReport {
    scope: Query,
    today: NaiveDate,
    base: Report,
    orders: VecDeque<(Sort, bool, Rows)>,
}

impl Index {
    pub fn report(&self, q: &Query, today: NaiveDate) -> Report {
        let scope = Query {
            search: String::new(),
            sort: Sort::Name,
            ascending: true,
            ..q.clone()
        };
        let cached = {
            let mut cache = self.grouped.lock().unwrap();
            cache
                .iter()
                .position(|g| g.scope == scope && g.today == today)
                .and_then(|i| cache.remove(i))
                .map(|group| {
                    let order = group
                        .orders
                        .iter()
                        .find(|(s, asc, _)| *s == q.sort && *asc == q.ascending)
                        .map(|(_, _, view)| view.clone());
                    let base = group.base.clone();
                    cache.push_front(group);
                    (base, order)
                })
        };
        let (mut base, order) = cached.unwrap_or_else(|| {
            let report = self.group(&scope, today);
            const MAX_ROWS: usize = 256 * 1024;
            if report.rows.len() <= MAX_ROWS {
                let mut cache = self.grouped.lock().unwrap();
                let mut rows =
                    cache.iter().map(|g| g.base.rows.len()).sum::<usize>() + report.rows.len();
                while cache.len() >= 12 || rows > MAX_ROWS {
                    let Some(old) = cache.pop_back() else { break };
                    rows -= old.base.rows.len();
                }
                cache.push_front(GroupReport {
                    scope: scope.clone(),
                    today,
                    base: report.clone(),
                    orders: VecDeque::new(),
                });
            }
            (report, None)
        });
        base.rows = order.unwrap_or_else(|| {
            let rows = order_rows(&base.rows, q.sort, q.ascending);
            if let Some(group) = self
                .grouped
                .lock()
                .unwrap()
                .iter_mut()
                .find(|g| g.scope == scope && g.today == today)
            {
                group.orders.truncate(2);
                group.orders.push_front((q.sort, q.ascending, rows.clone()));
            }
            rows
        });
        let needle = q.search.trim().to_lowercase();
        if !needle.is_empty() {
            base.rows = base
                .rows
                .iter()
                .filter(|row| row.key.label().to_lowercase().contains(&needle))
                .cloned()
                .collect();
        }
        base
    }
}

fn order_rows(rows: &[Arc<Row>], sort: Sort, ascending: bool) -> Rows {
    if sort == Sort::Name {
        let mut view = rows.to_vec();
        view.sort_unstable_by(|a, b| compare_rows(a, b, sort, ascending));
        return view.into();
    }
    // Keep the sort working set contiguous. The position in the canonical
    // group order breaks ties without revisiting session IDs per comparison.
    let mut order: Vec<_> = rows
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let v = &row.values;
            let value = match sort {
                Sort::Name => unreachable!(),
                Sort::Tokens => v.tokens.and_then(|n| u64::try_from(n).ok()),
                Sort::Cost => v.cost_usd.map(|n| n.max(0.).to_bits()),
                Sort::Messages => v
                    .messages
                    .or(v.requests)
                    .and_then(|n| u64::try_from(n).ok()),
                Sort::Sessions => v.observed_sessions().map(|n| n as u64),
                Sort::CacheHit => v.cache_hit_rate.map(|n| n.to_bits()),
            };
            // Missing data is always last, in either direction.
            let key = value.map_or(u64::MAX, |n| if ascending { n } else { u64::MAX - 1 - n });
            (key, i)
        })
        .collect();
    order.sort_unstable();
    order.into_iter().map(|(_, i)| rows[i].clone()).collect()
}
