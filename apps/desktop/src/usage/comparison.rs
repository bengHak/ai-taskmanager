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
                return notice(t(
                    "이전 기간과 비교하려면 시작일과 종료일이 있는 기간을 선택하세요.",
                    "Choose a period with a start and end date to compare.",
                ));
            }
            Self::DateScope => {
                return notice(t(
                    "이전 기간과 비교하려면 날짜 또는 시간 구간 필터를 지우세요.",
                    "Clear the specific date or hour filter to compare with the previous period.",
                ));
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
                t("현재", "Current"),
                key.query.period,
                report.current_total,
            ))
            .child(window(
                t("이전", "Previous"),
                report.period,
                report.prior_total,
            ))
            .child(
                row()
                    .gap(px(6.))
                    .child(txt(t("총 토큰 증감", "Total token change"), 11.5, SUB))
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
            t(
                "두 기간에 관측된 토큰 수가 없습니다. 날짜 미상 기록은 제외됩니다.",
                "No token counts observed in either period. Undated records are excluded.",
            )
        } else {
            t(
                "날짜가 있는 관측 토큰만 비교 · — 관측된 토큰 수 없음",
                "Changes compare dated, observed tokens · — no token count",
            )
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
