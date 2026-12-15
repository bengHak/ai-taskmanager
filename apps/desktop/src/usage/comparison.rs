use super::*;
use std::collections::{HashMap, HashSet};

pub(super) enum State {
    ChooseDates,
    DateScope,
    Ready(Comparison),
}

pub(super) struct Comparison {
    pub(super) period: Period,
    pub(super) prior_only: Vec<Arc<Row>>,
    prior_tokens: HashMap<Bucket, Option<i64>>,
    current_total: Option<i128>,
    prior_total: Option<i128>,
}

impl State {
    pub(super) fn calculate(index: &Index, key: &QueryKey, current: &Report) -> Self {
        let Some(period) = key.query.period.preceding(key.today) else {
            return Self::ChooseDates;
        };
        if key.query.scope.iter().any(|scope| {
            matches!(
                scope,
                Bucket::Day(_)
                    | Bucket::Week(_)
                    | Bucket::Month(_)
                    | Bucket::Hour(..)
                    | Bucket::UnknownDate
            )
        }) {
            return Self::DateScope;
        }
        let mut query = key.query.clone();
        query.period = period;
        let prior = index.report(&query, key.today);
        let current_keys: HashSet<_> = current.rows.iter().map(|row| &row.key).collect();
        Self::Ready(Comparison {
            period,
            prior_only: prior
                .rows
                .iter()
                .filter(|row| !current_keys.contains(&row.key))
                .cloned()
                .collect(),
            prior_tokens: prior
                .rows
                .iter()
                .map(|row| (row.key.clone(), row.values.tokens))
                .collect(),
            current_total: observed_total(current),
            prior_total: observed_total(&prior),
        })
    }

    pub(super) fn report(&self) -> Option<&Comparison> {
        match self {
            Self::Ready(report) => Some(report),
            _ => None,
        }
    }

    pub(super) fn banner(&self, key: &QueryKey) -> Div {
        let report = match self {
            Self::ChooseDates => {
                return notice(tr(Msg::UsageComparisonNeedRange));
            }
            Self::DateScope => {
                return notice(tr(Msg::UsageComparisonClearSpecificFilter));
            }
            Self::Ready(report) => report,
        };
        let window = |label: &str, period: Period, total: Option<i128>| {
            let (start, end) = period.dates(key.today).expect("bounded comparison period");
            row()
                .gap(px(6.))
                .child(txt(label.to_owned(), 11.5, SUB))
                .child(mono(format!("{start} – {end}"), 11.5, SUB))
                .child(mono(value(total), 12., TEXT).font_weight(FontWeight::SEMIBOLD))
        };
        let summary = toolbar::strip()
            .gap(px(14.))
            .child(window(
                tr(Msg::CommonCurrent),
                key.query.period,
                report.current_total,
            ))
            .child(window(
                tr(Msg::CommonPrevious),
                report.period,
                report.prior_total,
            ))
            .child(
                row()
                    .gap(px(6.))
                    .child(txt(tr(Msg::UsageComparisonTotalTokenChange), 11.5, SUB))
                    .child(
                        mono(
                            signed_change(report.current_total, report.prior_total),
                            12.,
                            TEXT,
                        )
                        .font_weight(FontWeight::SEMIBOLD),
                    ),
            );
        let note = if report.current_total.is_none() && report.prior_total.is_none() {
            tr(Msg::UsageComparisonNoTokensEither)
        } else {
            tr(Msg::UsageComparisonNote)
        };
        col()
            .bg(rgb(SURFACE_DIM))
            .child(summary)
            .child(txt(note, 11., SUB).px(px(density::PAGE_PAD_X)).pb(px(5.)))
            .child(line())
    }
}

impl Comparison {
    pub(super) fn change(&self, key: &Bucket, current: Option<i64>) -> String {
        signed_change(
            current.map(i128::from),
            self.prior_tokens
                .get(key)
                .copied()
                .flatten()
                .map(i128::from),
        )
    }
}

fn observed_total(report: &Report) -> Option<i128> {
    // Search narrows the visible groups, while the existing summary covers the period.
    let mut tokens = report
        .rows
        .iter()
        .filter_map(|row| row.values.tokens.map(i128::from));
    tokens.next().map(|first| first + tokens.sum::<i128>())
}

fn value(tokens: Option<i128>) -> String {
    tokens.map_or_else(|| "—".into(), |n| n.to_string())
}

fn signed_change(current: Option<i128>, prior: Option<i128>) -> String {
    // Missing counts make no contribution to the observed difference.
    if current.is_none() && prior.is_none() {
        return "—".into();
    }
    let delta = current.unwrap_or_default() - prior.unwrap_or_default();
    if delta == 0 {
        "0".into()
    } else {
        format!("{delta:+}")
    }
}

fn notice(message: &'static str) -> Div {
    col()
        .bg(rgb(SURFACE_DIM))
        .child(
            txt(message, 11.5, SUB)
                .px(px(density::PAGE_PAD_X))
                .py(px(6.)),
        )
        .child(line())
}
