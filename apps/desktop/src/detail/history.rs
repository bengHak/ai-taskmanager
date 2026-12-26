use super::*;

const CHUNK: usize = 128;

struct Event {
    session: usize,
    index: usize,
    at: i64,
    heading: Option<chrono::NaiveDate>,
    top: f32,
}

#[derive(Default)]
pub(crate) struct History {
    sessions: Rc<Vec<Rc<Session>>>,
    query: String,
    filter: Option<HistoryFilter>,
    events: Rc<Vec<Event>>,
    revealed: usize,
    pub(crate) scroll: ScrollHandle,
    indexing: Option<Task<()>>,
}

fn top(events: &[Event], i: usize) -> f32 {
    events.get(i).map_or_else(
        || events.last().map_or(0., |e| e.top + event_height(e)),
        |e| e.top,
    )
}

fn event_height(e: &Event) -> f32 {
    density::HISTORY_ROW_H
        + if e.heading.is_some() {
            density::HISTORY_DATE_H
        } else {
            0.
        }
}

fn order(mut events: Vec<Event>) -> Vec<Event> {
    // Match the feed order for equal timestamps, including repeated marks
    // from one session. Compute date breaks only once per snapshot.
    events.sort_unstable_by_key(|e| (std::cmp::Reverse(e.at), e.session, e.index));
    let mut day = None;
    let mut y = 0.;
    for e in &mut events {
        let date = chrono::DateTime::from_timestamp_millis(e.at)
            .map(|t| t.with_timezone(&chrono::Local).date_naive());
        if date != day {
            e.heading = date;
            day = date;
        }
        e.top = y;
        y += event_height(e);
    }
    events
}

impl History {
    pub(crate) fn key(&mut self, key: &str) -> bool {
        if key == "end" {
            self.revealed = self.events.len();
            self.scroll.scroll_to_bottom();
            return true;
        }
        virtual_rows::scroll_key(&self.scroll, key)
    }

    fn replace(&mut self, sessions: Rc<Vec<Rc<Session>>>, events: Vec<Event>) {
        let y = -f32::from(self.scroll.offset().y);
        let old = self
            .events
            .partition_point(|e| e.top + event_height(e) <= y);
        if y > 0.
            && let Some(anchor) = self.events.get(old)
        {
            let s = &self.sessions[anchor.session];
            let start = events.partition_point(|e| e.at > anchor.at);
            let tied = events[start..].iter().take_while(|e| e.at == anchor.at);
            let mut matched = None;
            for (n, item) in tied.enumerate() {
                let next = &sessions[item.session];
                if s.id == next.id && s.source == next.source {
                    matched.get_or_insert(start + n);
                    if item.index == anchor.index {
                        matched = Some(start + n);
                        break;
                    }
                }
            }
            let i = matched.unwrap_or(start);
            self.revealed = self.revealed.max(i + CHUNK);
            if let Some(next) = events.get(i) {
                let delta = next.top + event_height(next) - anchor.top - event_height(anchor);
                self.scroll
                    .set_offset(point(px(0.), px(-(y + delta).max(0.))));
            }
        }
        self.sessions = sessions;
        self.revealed = self.revealed.max(CHUNK).min(events.len());
        self.events = Rc::new(events);
    }
}

impl Board {
    fn sync_history(&mut self, query: &str, c: &mut Context<Self>) {
        let state = &mut self.history;
        let filter = self.history_filter;
        if state.query != query || state.filter != filter {
            // Dropping the task cancels delivery of an obsolete search.
            *state = History {
                query: query.into(),
                filter,
                ..Default::default()
            };
        }
        let sessions = self.data.sessions.clone();
        if state.indexing.is_some() || Rc::ptr_eq(&sessions, &state.sessions) {
            return;
        }
        let query = query.to_owned();
        state.indexing = Some(c.spawn(async move |this, c| {
            // The feed owns Rc sessions. Copy just the keys, yielding during
            // large scans, then sort and resolve local dates off the UI thread.
            let mut events = Vec::new();
            let mut slice = Instant::now();
            for (session, s) in sessions.iter().enumerate() {
                if s.matches_search(&query) {
                    for (index, m) in s.activity_marks().filter(|(_, m)| m.phase != Phase::Gap) {
                        if filter.is_none_or(|f| f.includes(m.phase)) {
                            events.push(Event {
                                session,
                                index,
                                at: m.at,
                                heading: None,
                                top: 0.,
                            });
                        }
                        if index % 512 == 511 && slice.elapsed() >= Duration::from_millis(2) {
                            c.background_executor()
                                .timer(Duration::from_millis(1))
                                .await;
                            slice = Instant::now();
                        }
                    }
                }
                if slice.elapsed() >= Duration::from_millis(2) {
                    c.background_executor()
                        .timer(Duration::from_millis(1))
                        .await;
                    slice = Instant::now();
                }
            }
            let events = c
                .background_executor()
                .spawn(async move { order(events) })
                .await;
            let _ = this.update(c, |b, c| {
                b.history.indexing = None;
                if b.history_filter == filter && b.query(c) == query {
                    b.history.replace(sessions, events);
                }
                c.notify();
            });
        }));
    }

    pub(crate) fn history(&mut self, compact: bool, c: &mut Context<Self>) -> Div {
        let query = self.query(c);
        self.sync_history(&query, c);
        let events = self.history.events.clone();
        let pad_x = if compact {
            density::PAGE_PAD_X_COMPACT
        } else {
            density::PAGE_PAD_X
        };
        let status_col = if locale().is_cjk() { 84. } else { 124. };
        let source_col = if locale().is_cjk() { 172. } else { 184. };
        let heading = (!events.is_empty()).then(|| {
            table_heading()
                .px(px(pad_x))
                .gap(px(8.))
                .child(
                    txt(tr(Msg::CommonTime), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(64.)),
                )
                .child(
                    txt(tr(Msg::CommonStatus), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(status_col)),
                )
                .child(
                    txt(tr(Msg::CommonSession), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_1(),
                )
                .child(
                    txt(tr(Msg::CommonSource), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .w(px(source_col)),
                )
                .child(
                    txt(tr(Msg::DetailEvidenceCall), 11., MUTED)
                        .font_weight(FontWeight::SEMIBOLD)
                        .flex_1(),
                )
        });
        let mut body = col().w_full().gap_0();
        if events.is_empty() {
            body = body.child(
                col()
                    .mt(px(72.))
                    .items_center()
                    .gap(px(10.))
                    .child(glyph("clock-3", MUTED, 26.))
                    .child(title(if self.history.indexing.is_some() {
                        tr(Msg::CommonLoading)
                    } else if !query.is_empty() {
                        tr(Msg::DetailNoMatchingEvents)
                    } else if self.history_filter.is_some() {
                        tr(Msg::DetailNoEventsMatchFilter)
                    } else {
                        tr(Msg::DetailNoEventsRecorded)
                    }))
                    .when(!query.is_empty() && self.history_filter.is_some(), |p| {
                        p.child(button(
                            "history-clear-search",
                            tr(Msg::CommonClearSearch),
                            false,
                            c,
                            |b, w, c| b.search.update(c, |s, c| s.set_value("", w, c)),
                        ))
                    })
                    .when(!query.is_empty() || self.history_filter.is_some(), |p| {
                        p.child(button(
                            "clear-history",
                            tr(Msg::DetailShowAllHistory),
                            false,
                            c,
                            |b, w, c| {
                                b.history_filter = None;
                                b.search.update(c, |s, c| s.set_value("", w, c));
                            },
                        ))
                    }),
            );
        }

        if !events.is_empty() {
            let count = self.history.revealed;
            body = body.child(virtual_rows::rows(
                c,
                0..count,
                move |i| top(&events, i),
                move |b, range, c| {
                    let history = &mut b.history;
                    if range.end + 24 >= count && count < history.events.len() {
                        history.revealed = (count + CHUNK).min(history.events.len());
                        c.notify();
                    }
                    let mut body = col().w_full();
                    for position in range {
                        let e = &history.events[position];
                        let s = &history.sessions[e.session];
                        let index = e.index;
                        let m = &s.marks[index];
                        let n = session_label(s);
                        let time = clock(m.at);
                        if let Some(day) = e.heading {
                            body = body.child(
                                row()
                                    .h(px(density::HISTORY_DATE_H))
                                    .px(px(pad_x))
                                    .gap(px(6.))
                                    .bg(rgb(SURFACE_DIM))
                                    .border_b_1()
                                    .border_color(rgb(BORDER_SUBTLE))
                                    .child(glyph("calendar", MUTED, 12.))
                                    .child(
                                        mono(day.to_string(), 11.5, SUB)
                                            .font_weight(FontWeight::SEMIBOLD),
                                    ),
                            );
                        }
                        let k = (s.source.clone(), s.id.clone());
                        let observed_at = m.at;
                        let selected = b.detail
                            && b.selected.as_ref() == Some(&k)
                            && b.inspected_step == Some(StepId::Mark(index, observed_at));
                        let ev_text = display_evidence(&m.evidence);
                        let call_suffix = m.call.trim();
                        let ev_display = if call_suffix.is_empty() {
                            ev_text.to_string()
                        } else {
                            format!("{ev_text} · {call_suffix}")
                        };
                        body = body.child(
                            raw_control(
                                format!("event-{}-{}-{index}", s.source, s.id),
                                format!(
                                    "{} · {} · {} · {} · {}",
                                    n,
                                    time,
                                    m.phase.label(),
                                    display_service_name(&s.source),
                                    ev_text
                                ),
                                false,
                                c,
                                move |b, w, c| {
                                    b.select(k.clone());
                                    b.inspected_step = Some(StepId::Mark(index, observed_at));
                                    b.chat.activity = true;
                                    if f32::from(w.viewport_size().width) < COMPACT_BREAKPOINT {
                                        b.root.focus(w, c);
                                    }
                                },
                            )
                            .h(px(density::HISTORY_ROW_H))
                            .map(|row| data_row(row, position, selected))
                            .px(px(pad_x))
                            .gap(px(8.))
                            .child(mono(time, 11.5, MUTED).w(px(64.)))
                            .child(
                                row()
                                    .w(px(status_col))
                                    .flex_none()
                                    .overflow_hidden()
                                    .gap(px(5.))
                                    .min_w_0()
                                    .child(dot(tone(m.phase)))
                                    .child(
                                        txt(m.phase.label(), 11.5, tone(m.phase))
                                            .min_w_0()
                                            .truncate(),
                                    ),
                            )
                            .child(txt(n, 12.5, TEXT).flex_1().min_w_0().truncate())
                            .child(provider_icon::history_source_cell(s, source_col))
                            .child(txt(ev_display, 11.5, MUTED).flex_1().min_w_0().truncate()),
                        );
                    }

                    body
                },
            ));
        }
        panel()
            .flex_1()
            .child(
                row()
                    .px(px(pad_x))
                    .min_h(px(density::SUBHEADER_H))
                    .flex_wrap()
                    .flex_none()
                    .gap(px(8.))
                    .bg(rgb(SURFACE_DIM))
                    .border_b_1()
                    .border_color(rgb(BORDER_SUBTLE))
                    .child(icon_badge(
                        "clock-3",
                        VIOLET,
                        density::ICON_BADGE_ROW,
                        density::ICON_GLYPH_ROW,
                    ))
                    .child(
                        title(tr(Msg::HistorySessionEvents))
                            .flex_1()
                            .min_w_0()
                            .truncate(),
                    )
                    .child(
                        button(
                            "history-failed-calls",
                            tr(Msg::HistoryFailedCalls),
                            false,
                            c,
                            |b, w, c| b.open_failed_calls(w, c),
                        )
                        .bg(gpui::transparent_black())
                        .text_color(rgb(ACCENT))
                        .text_size(px(11.5)),
                    )
                    .child(div().w(px(1.)).h(px(16.)).bg(rgb(LINE)))
                    .children(HistoryFilter::ALL.into_iter().map(|filter| {
                        let on = self.history_filter == Some(filter);
                        button(filter.label(), filter.label(), on, c, move |b, _, _| {
                            b.history_filter = (b.history_filter != Some(filter)).then_some(filter);
                        })
                        .aria_selected(on)
                    })),
            )
            .children(heading)
            .child(
                scroll("history", body)
                    .track_scroll(&self.history.scroll)
                    .on_scroll(|_, _, c| c.stop_propagation()),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn history_preserves_live_anchor_and_checks_filters_across_days() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let mark = |i: i64| aitm::Mark {
            at: 1_750_000_000_000 - (i / 3) * 2_000_000,
            run: String::new(),
            call: format!("call-{i}"),
            evidence: "synthetic".into(),
            phase: if i % 2 == 0 {
                Phase::Completed
            } else {
                Phase::Failed
            },
        };
        let window = app.open_window(size(px(1200.), px(760.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.status = Some("Synthetic".into());
            b.page = Page::History;
            b.data = Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                sessions: ["alpha", "beta"]
                    .into_iter()
                    .map(|id| Session {
                        source: "Codex".into(),
                        id: id.into(),
                        marks: (0..503).map(mark).collect(),
                        ..Default::default()
                    })
                    .collect(),
                ..Default::default()
            }));
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let draw = |cx: &mut VisualTestContext| {
            cx.update(|w, c| w.draw(c).clear(c));
            cx.run_until_parked();
            cx.executor().advance_clock(Duration::from_millis(5));
            cx.update(|w, c| w.draw(c).clear(c));
        };
        draw(&mut cx);
        let scroll = app.read(|c| {
            let h = &board.read(c).history;
            assert_eq!(h.events.len(), 1006);
            assert!(h.events.iter().filter(|e| e.heading.is_some()).count() > 3);
            let mut seen = std::collections::HashSet::new();
            for (i, e) in h.events.iter().enumerate() {
                assert!(seen.insert((e.session, e.index)));
                assert_eq!(e.top + event_height(e), top(&h.events, i + 1));
                if i > 0 {
                    let prev = &h.events[i - 1];
                    assert!(
                        (std::cmp::Reverse(prev.at), prev.session, prev.index)
                            < (std::cmp::Reverse(e.at), e.session, e.index)
                    );
                }
            }
            assert_eq!(h.revealed, CHUNK);
            h.scroll.clone()
        });
        // Reach the final partial chunk without any keyboard shortcuts.
        for _ in 0..8 {
            scroll.set_offset(point(px(0.), -scroll.max_offset().y + px(12.)));
            draw(&mut cx);
        }
        assert_eq!(app.read(|c| board.read(c).history.revealed), 1006);
        let y = app.read(|c| board.read(c).history.events[704].top + 7.);
        scroll.set_offset(point(px(0.), px(-y)));
        draw(&mut cx);
        board.update(&mut app, |b, c| {
            b.data = Rc::new(
                b.data
                    .edit_session("Codex", "beta", |s| s.marks.push(mark(-6))),
            );
            c.notify();
        });
        draw(&mut cx);
        app.read(|c| {
            let h = &board.read(c).history;
            assert_eq!(h.events.len(), 1007);
            assert_eq!(scroll.offset().y, px(-h.events[705].top - 7.));
        });
        cx.update(|w, c| {
            board.update(c, |b, c| {
                b.history_filter = Some(HistoryFilter::Results);
                b.sync_history("", c);
                b.history_filter = Some(HistoryFilter::Issues);
                b.search.update(c, |s, c| s.set_value("ALPHA", w, c));
                c.notify();
            })
        });
        draw(&mut cx);
        app.read(|c| {
            let h = &board.read(c).history;
            assert_eq!(h.events.len(), 251);
            assert_eq!(h.scroll.offset(), Point::default());
            assert!(h.events.iter().all(|e| e.session == 0 && e.index % 2 == 1));
        });
        cx.update(|w, c| {
            board.update(c, |b, c| {
                b.search.update(c, |s, c| s.set_value("absent", w, c));
                c.notify();
            })
        });
        draw(&mut cx);
        assert!(app.read(|c| board.read(c).history.events.is_empty()));
    }
}
