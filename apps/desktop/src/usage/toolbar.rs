use super::*;

#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub(super) enum Filter {
    Clients,
    Models,
    Providers,
}

pub(super) enum Menu {
    Filter(Filter),
    Dates(DateEditor),
}

pub(super) struct DateEditor {
    start: Entity<InputState>,
    end: Entity<InputState>,
    error: Option<DateError>,
}

#[derive(Debug, PartialEq, Eq)]
enum DateError {
    InvalidDate,
    ReversedRange,
}

impl DateError {
    fn message(&self) -> &'static str {
        match self {
            Self::InvalidDate => t(
                "시작일과 종료일에 유효한 날짜를 YYYY-MM-DD 형식으로 입력하세요.",
                "Enter valid start and end dates in YYYY-MM-DD format.",
            ),
            Self::ReversedRange => t(
                "시작일은 종료일과 같거나 그보다 이전이어야 합니다.",
                "The start date must be on or before the end date.",
            ),
        }
    }
}

fn custom_period(start: &str, end: &str) -> Result<Period, DateError> {
    let start = start.parse().map_err(|_| DateError::InvalidDate)?;
    let end = end.parse().map_err(|_| DateError::InvalidDate)?;
    if start > end {
        return Err(DateError::ReversedRange);
    }
    Ok(Period::Custom(start, end))
}

pub(super) fn group_name(g: Group) -> &'static str {
    match g {
        Group::Hour => t("시간별", "Hourly"),
        Group::Day => t("일별", "Daily"),
        Group::Month => t("월별", "Monthly"),
        Group::Week => t("주별", "Weekly"),
        Group::Profile => t("24시간 프로필", "24-hour profile"),
        Group::Model => t("모델", "Model"),
        Group::Provider => t("공급자", "Provider"),
        Group::ClientModel => t("에이전트 × 모델", "Agent × model"),
        Group::Project => t("프로젝트", "Projects"),
        Group::Session => t("세션", "Sessions"),
        Group::Agent => t("에이전트", "Agents"),
    }
}
pub(super) fn label(key: &Bucket) -> String {
    match key {
        Bucket::Project(None) => t("프로젝트 미확인", "Unknown project").into(),
        Bucket::UnknownDate => t("날짜 미상", "Unknown date").into(),
        Bucket::Session(c, None) => format!(
            "{} · {}",
            t("세션 미확인", "Unidentified session"),
            client(c)
        ),
        Bucket::Agent(c) => client(c).into(),
        Bucket::Account(c, p) => format!(
            "{} · {}",
            client(c),
            p.as_ref()
                .map_or(t("계정 집계", "Account aggregate"), |(_, name)| name
                    .as_str())
        ),
        _ => key.label(),
    }
}
pub(super) fn client(id: &str) -> &str {
    aitm::monitor_clients::source(id).unwrap_or(id)
}
fn toggle<T: Ord + Clone>(set: &mut BTreeSet<T>, item: &T) {
    if !set.remove(item) {
        set.insert(item.clone());
    }
}

pub(super) fn strip() -> Div {
    row()
        .w_full()
        .flex_none()
        .flex_wrap()
        .gap(px(5.))
        .px(px(density::PAGE_PAD_X))
        .py(px(5.))
}
pub(super) fn compact_button(
    id: impl Into<SharedString>,
    name: impl Into<SharedString>,
    active: bool,
    c: &Context<Board>,
    f: impl Fn(&mut Board, &mut Window, &mut Context<Board>) + 'static,
) -> Control {
    button(id, name, active, c, f)
        .h(px(24.))
        .px(px(8.))
        .text_size(px(11.5))
}

impl Board {
    pub(super) fn usage_header(&self, c: &Context<Self>) -> Div {
        let v = &self.usage;
        let mut header = strip()
            .bg(rgb(SURFACE_DIM))
            .gap(px(8.))
            .child(icon_badge(
                "database",
                VIOLET,
                density::ICON_BADGE_ROW,
                density::ICON_GLYPH_ROW,
            ))
            .child(title(t("로컬 사용량", "Local usage")));
        if v.location.screen != Screen::Subscriptions {
            if let Some((revision, index)) = &v.index {
                header = header.child(mono(
                    format!("{}  ·  {}", clock(*revision), index.timezone),
                    11.,
                    SUB,
                ));
            }
            header = header.child(div().flex_1());
            if self
                .usage_query_key(c)
                .is_some_and(|key| v.results.as_ref().is_some_and(|r| r.key == key))
            {
                for (id, csv) in [("CSV", true), ("JSON", false)] {
                    header = header.child(compact_button(
                        format!("usage-export-{id}"),
                        id,
                        false,
                        c,
                        move |b, _, c| b.export_usage(csv, c),
                    ));
                }
            }
            let recollect = t("새로 수집", "Recollect");
            header = header.child(
                gpui::base::Button::new("usage-refresh")
                    .accessibility_id("usage-refresh")
                    .accessibility_label(recollect)
                    .disabled(self.status.is_some())
                    .h(px(24.))
                    .px(px(8.))
                    .flex_none()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(rgb(CONTROL_BORDER))
                    .bg(rgb(RAISED))
                    .text_size(px(11.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(TEXT_SOFT))
                    .when(self.status.is_none(), |button| button.cursor_pointer())
                    .focus_visible(|s| s.border_color(rgb(ACCENT)))
                    .hover(|s| s.bg(rgb(HOVER)).text_color(rgb(TEXT)))
                    .styles(|s| s.disabled(|s| s.bg(rgb(SURFACE_DIM)).text_color(rgb(MUTED))))
                    .child(recollect)
                    .on_click(c.listener(|b, _, _, c| {
                        if b.status.is_none() {
                            b.usage.refresh = true;
                            c.notify();
                        }
                    })),
            );
        }
        let mut nav = strip().bg(rgb(SURFACE)).gap(px(5.));
        if !self.usage.history.is_empty() {
            nav = nav.child(compact_button(
                "usage-back",
                t("뒤로", "Back"),
                false,
                c,
                |b, w, c| b.back_usage(w, c),
            ));
        }
        for screen in [
            Screen::Overview,
            Screen::Time,
            Screen::Models,
            Screen::Agents,
            Screen::Projects,
            Screen::Activity,
            Screen::Subscriptions,
        ] {
            nav = nav.child(compact_button(
                format!("usage-{screen:?}"),
                screen.name(),
                v.location.screen == screen,
                c,
                move |b, w, c| b.usage_screen(screen, w, c),
            ));
        }
        col().flex_none().child(header).child(line()).child(nav)
    }

    pub(super) fn usage_controls(&self, c: &Context<Self>) -> Div {
        let q = &self.usage.location.query;
        let mut bar = strip().bg(rgb(SURFACE_DIM));
        for (p, name) in [
            (Period::Today, t("오늘", "Today")),
            (Period::Week, t("7일", "7d")),
            (Period::ThirtyDays, t("30일", "30d")),
            (Period::Month, t("이번 달", "This month")),
            (Period::All, t("전체", "All")),
        ] {
            bar = bar.child(compact_button(
                format!("usage-period-{p:?}"),
                name,
                q.period == p,
                c,
                move |b, _, _| b.usage_period(p),
            ));
        }
        bar = bar
            .child(compact_button(
                "usage-date",
                t("직접 선택", "Custom"),
                matches!(q.period, Period::Custom(..)),
                c,
                |b, w, c| b.usage_dates(w, c),
            ))
            .child(div().w(px(1.)).h(px(16.)).mx(px(3.)).bg(rgb(LINE)));
        for (menu, name, count) in [
            (Filter::Clients, t("클라이언트", "Client"), q.clients.len()),
            (Filter::Models, t("모델", "Model"), q.models.len()),
            (
                Filter::Providers,
                t("공급자", "Provider"),
                q.providers.len(),
            ),
        ] {
            let name = if count > 0 {
                format!("{name} · {count}")
            } else {
                name.to_owned()
            };
            bar = bar.child(
                compact_button(
                    format!("usage-filter-{menu:?}"),
                    name,
                    count > 0 || matches!(&self.usage.menu, Some(Menu::Filter(f)) if *f == menu),
                    c,
                    move |b, _, _| {
                        b.usage.menu = if matches!(&b.usage.menu, Some(Menu::Filter(f)) if *f == menu) {
                            None
                        } else {
                            Some(Menu::Filter(menu))
                        };
                    },
                )
                .gap(px(5.))
                .child(glyph("chevron-down", SUB, 10.)),
            );
        }
        if self.usage.location.screen == Screen::Models {
            let compare = self.usage.location.compare;
            bar = bar.child(
                compact_button(
                    "usage-compare",
                    if compare {
                        t("비교 숨기기", "Hide comparison")
                    } else {
                        t("이전 기간 비교", "Compare previous")
                    },
                    compare,
                    c,
                    |b, _, _| b.toggle_usage_comparison(),
                )
                .aria_keyshortcuts("C")
                .tooltip(tip(t("키보드 단축키 C", "Keyboard shortcut C"))),
            );
        }
        let mut result = col().flex_none().child(bar);
        if let Some(menu) = &self.usage.menu {
            result = result.child(self.usage_menu(menu, c));
        }
        let mut chips = strip();
        if let Period::Custom(a, b) = q.period {
            chips = chips.child(mono(format!("{a} – {b}"), 11.5, SUB));
        }
        for (i, k) in q.scope.iter().enumerate() {
            chips = chips.child(compact_button(
                format!("scope-{i}"),
                format!("{}  ×", label(k)),
                true,
                c,
                move |b, _, _| {
                    b.dismiss_usage_dates();
                    b.usage.location.query.scope.remove(i);
                    b.usage.location.page = 0;
                    b.usage.location.chart_zoom = None;
                    b.usage.location.selected = None;
                },
            ));
        }
        for k in q
            .clients
            .iter()
            .map(|c| Bucket::Agent(c.clone()))
            .chain(
                q.models
                    .iter()
                    .map(|(p, m)| Bucket::Model(p.clone(), m.clone())),
            )
            .chain(q.providers.iter().cloned().map(Bucket::Provider))
        {
            chips = chips.child(compact_button(
                format!("applied-{k:?}"),
                format!("{}  ×", label(&k)),
                true,
                c,
                move |b, _, _| {
                    b.dismiss_usage_dates();
                    b.toggle_usage_filter(&k);
                },
            ));
        }
        if !q.scope.is_empty()
            || !q.clients.is_empty()
            || !q.models.is_empty()
            || !q.providers.is_empty()
            || matches!(q.period, Period::Custom(..))
        {
            result = result.child(chips);
        }
        if !self.usage.hint.is_empty() {
            result = result.child(txt(self.usage.hint.clone(), 11.5, AMBER).px(px(14.)));
        }
        result
    }

    fn toggle_usage_filter(&mut self, key: &Bucket) {
        let q = &mut self.usage.location.query;
        match key {
            Bucket::Agent(c) => toggle(&mut q.clients, c),
            Bucket::Model(p, m) => toggle(&mut q.models, &(p.clone(), m.clone())),
            Bucket::Provider(p) => toggle(&mut q.providers, p),
            _ => return,
        }
        self.usage.location.page = 0;
        self.usage.location.chart_zoom = None;
        self.usage.location.selected = None;
    }
    fn usage_menu(&self, menu: &Menu, c: &Context<Self>) -> Div {
        let mut bar = strip();
        if let Menu::Dates(editor) = menu {
            for (input, name) in [
                (&editor.start, t("시작일", "Start date")),
                (&editor.end, t("종료일", "End date")),
            ] {
                bar = bar.child(
                    row()
                        .flex_none()
                        .gap(px(5.))
                        .child(txt(name, 11., SUB))
                        .child(
                            div()
                                .w(px(130.))
                                .child(Input::new(input).small().aria_label(name)),
                        ),
                );
            }
            bar = bar.child(compact_button(
                "apply-period",
                t("적용", "Apply"),
                true,
                c,
                |b, w, c| {
                    let Some(Menu::Dates(editor)) = b.usage.menu.as_mut() else {
                        return;
                    };
                    match custom_period(&editor.start.read(c).value(), &editor.end.read(c).value())
                    {
                        Ok(period) => {
                            b.usage_period(period);
                            b.root.focus(w, c);
                        }
                        Err(error) => editor.error = Some(error),
                    }
                },
            ));
        } else if let Menu::Filter(filter) = menu
            && let Some((_, idx)) = &self.usage.index
        {
            let q = &self.usage.location.query;
            let values: Vec<(Bucket, bool)> = match filter {
                Filter::Clients => idx
                    .choices
                    .clients
                    .iter()
                    .map(|v| (Bucket::Agent(v.clone()), q.clients.contains(v)))
                    .collect(),
                Filter::Models => idx
                    .choices
                    .models
                    .iter()
                    .map(|v| {
                        (
                            Bucket::Model(v.0.clone(), v.1.clone()),
                            q.models.contains(v),
                        )
                    })
                    .collect(),
                Filter::Providers => idx
                    .choices
                    .providers
                    .iter()
                    .map(|v| (Bucket::Provider(v.clone()), q.providers.contains(v)))
                    .collect(),
            };
            for (i, (key, active)) in values.into_iter().enumerate() {
                bar = bar.child(compact_button(
                    format!("usage-choice-{i}"),
                    label(&key),
                    active,
                    c,
                    move |b, _, _| b.toggle_usage_filter(&key),
                ));
            }
        }
        bar = bar.child(compact_button(
            "usage-menu-done",
            t("닫기", "Done"),
            false,
            c,
            |b, w, c| {
                if matches!(b.usage.menu.take(), Some(Menu::Dates(_))) {
                    b.root.focus(w, c);
                }
            },
        ));
        let mut content = col().bg(rgb(RAISED)).child(bar);
        if let Menu::Dates(DateEditor {
            error: Some(error), ..
        }) = menu
        {
            content = content.child(
                txt(error.message(), 11.5, AMBER)
                    .px(px(density::PAGE_PAD_X))
                    .pb(px(5.)),
            );
        }
        div().max_h(px(160.)).child(
            div()
                .id("usage-menu-scroll")
                .max_h(px(160.))
                .overflow_y_scroll()
                .child(content),
        )
    }
    fn usage_dates(&mut self, w: &mut Window, c: &mut Context<Self>) {
        if matches!(self.usage.menu, Some(Menu::Dates(_))) {
            return;
        }
        let today = chrono::Local::now().date_naive();
        let (a, b) = self
            .usage
            .location
            .query
            .period
            .dates(today)
            .unwrap_or((today, today));
        let start = c.new(|c| {
            let mut input = InputState::new(w, c);
            input.set_value(a.to_string(), w, c);
            input
        });
        let end = c.new(|c| {
            let mut input = InputState::new(w, c);
            input.set_value(b.to_string(), w, c);
            input
        });
        self.usage.menu = Some(Menu::Dates(DateEditor {
            start,
            end,
            error: None,
        }));
    }
    fn export_usage(&mut self, csv: bool, c: &mut Context<Self>) {
        let Some(report) = self
            .usage
            .results
            .clone()
            .filter(|r| Some(&r.key) == self.usage_query_key(c).as_ref())
        else {
            return;
        };
        let Some((rev, index)) = &self.usage.index else {
            return;
        };
        let rev = *rev;
        let zone = index.timezone.to_string();
        let name = format!(
            "aitm-usage-{}.{}",
            report.key.today,
            if csv { "csv" } else { "json" }
        );
        let pick = c.prompt_for_new_path(std::path::Path::new("."), Some(&name));
        c.spawn(async move |this, c| {
            let Ok(Ok(Some(path))) = pick.await else {
                return;
            };
            let saved = c
                .background_executor()
                .spawn(async move {
                    dashboard::Export {
                        rows: &report.main.rows,
                        query: &report.key.query,
                        timezone: &zone,
                        collected: rev,
                        today: report.key.today,
                    }
                    .save(&path, csv)
                    .is_ok()
                })
                .await;
            let _ = this.update(c, |b, c| {
                b.usage.hint = if saved {
                    t("내보내기 완료", "Export saved")
                } else {
                    t("파일을 저장할 수 없습니다", "Could not save file")
                }
                .into();
                c.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::{DateError, Period, custom_period};
    use chrono::NaiveDate;

    #[test]
    fn custom_dates_distinguish_invalid_dates_and_reversed_ranges() {
        assert_eq!(
            custom_period("invalid", "2026-12-10"),
            Err(DateError::InvalidDate)
        );
        assert_eq!(
            custom_period("2026-12-09", "2026-02-30"),
            Err(DateError::InvalidDate)
        );
        assert_eq!(
            custom_period("2026-12-11", "2026-12-10"),
            Err(DateError::ReversedRange)
        );
        let start = NaiveDate::from_ymd_opt(2026, 12, 9).unwrap();
        let end = NaiveDate::from_ymd_opt(2026, 12, 10).unwrap();
        assert_eq!(
            custom_period("2026-12-09", "2026-12-10"),
            Ok(Period::Custom(start, end))
        );
        assert_eq!(
            custom_period("2026-12-10", "2026-12-10"),
            Ok(Period::Custom(end, end))
        );
    }
}
