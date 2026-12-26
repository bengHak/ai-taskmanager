//! An attention item temporarily lives outside the user's current filters.
use super::*;

pub(crate) struct Anchor {
    key: Key,
    within: Pixels,
}

pub(crate) struct Visit {
    page: Page,
    by_bot: bool,
    overview: bool,
    filters: MonitorGroupFilters,
    source: Option<String>,
    model: Option<String>,
    query: String,
    projects: BTreeSet<String>,
    parents: BTreeSet<Key>,
    selected: Option<Key>,
    detail: bool,
    expanded: bool,
    span: i64,
    end: Option<i64>,
    offset: Point<Pixels>,
    anchor: Option<Anchor>,
    focus: Option<FocusHandle>,
}

impl Board {
    pub(crate) fn explorer_anchor(&self, c: &App) -> Option<Anchor> {
        if self.page != Page::Monitor || self.bots.active {
            return None;
        }
        let scroll = self.monitor_scroll(c);
        if scroll.offset().y >= px(0.) {
            return None;
        }
        let top = scroll.top_item();
        let (index, key) = self.timeline_keys(c).find(|(i, _)| *i >= top)?;
        let within =
            scroll.bounds().top() - scroll.bounds_for_item(index)?.top() - scroll.offset().y;
        Some(Anchor { key, within })
    }

    pub(crate) fn restore_anchor(&self, anchor: Anchor, w: &mut Window, c: &Context<Self>) {
        let board = c.weak_entity();
        w.on_next_frame(move |_, c| {
            let _ = board.update(c, |b, c| {
                if b.page != Page::Monitor || b.bots.active {
                    return;
                }
                let scroll = b.monitor_scroll(c);
                if let Some(index) = b.visible_row_index(&anchor.key, c)
                    && let Some(bounds) = scroll.bounds_for_item(index)
                {
                    let offset = (scroll.bounds().top() - bounds.top() - anchor.within)
                        .clamp(-scroll.max_offset().y, px(0.));
                    if scroll.offset().y != offset {
                        scroll.set_offset(point(px(0.), offset));
                        c.notify();
                    }
                }
            });
        });
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn visit_attention(&mut self, key: Key, w: &mut Window, c: &mut Context<Self>) {
        if self.data.get_session(&key.0, &key.1).is_none() {
            self.notice = tr(Msg::MainNoticeSessionNoLongerObserved).into();
            return;
        }
        if self.visit.is_none() {
            self.visit = Some(Visit {
                page: self.page,
                by_bot: self.bots.active,
                overview: self.bots.overview,
                filters: self.group_filters.clone(),
                source: self.source.clone(),
                model: self.model.clone(),
                query: self.search.read(c).value().to_string(),
                projects: self.collapsed_projects.clone(),
                parents: self.collapsed_parents.clone(),
                selected: self.selected.clone(),
                detail: self.detail,
                expanded: self.detail_expanded,
                span: self.span,
                end: self.end,
                offset: self.monitor_scroll(c).offset(),
                anchor: self.explorer_anchor(c),
                focus: w.focused(c),
            });
        }
        self.page = Page::Monitor;
        self.bots.active = false;
        self.bots.overview = false;
        self.display = false;
        self.detail_expanded = false;
        self.end = None;
        self.group_filters.clear();
        self.open_monitor_session(key, w, c);
    }

    pub(crate) fn restore_visit(&mut self, w: &mut Window, c: &mut Context<Self>) -> bool {
        let Some(v) = self.visit.take() else {
            return false;
        };
        self.page = v.page;
        self.group_filters = v.filters;
        self.source = v.source;
        self.model = v.model;
        self.collapsed_projects = v.projects;
        self.collapsed_parents = v.parents;
        self.span = v.span;
        self.end = v.end;
        self.camera = Default::default();
        self.restore_search(v.query, w, c);
        self.detail = false;
        match v.selected {
            Some(key) if self.data.get_session(&key.0, &key.1).is_some() => {
                self.select(key);
                self.detail = v.detail;
                self.detail_expanded = v.expanded;
            }
            missing => {
                self.remember_detail();
                self.tool_calls.on_session_selected(None);
                self.selected = None;
                if missing.is_some() {
                    self.notice = tr(Msg::MainNoticeSessionNoLongerObserved).into();
                }
            }
        }
        self.bots.active = v.by_bot;
        self.bots.overview = v.overview;
        self.monitor_scroll(c).set_offset(v.offset);
        if let Some(anchor) = v.anchor {
            self.restore_anchor(anchor, w, c);
        }
        if let Some(focus) = v.focus {
            focus.focus(w, c);
        } else {
            self.sync_selected_row(w, c);
        }
        true
    }
    pub(crate) fn restore_search(&mut self, value: String, w: &mut Window, c: &mut Context<Self>) {
        if self.search.read(c).value().as_str() != value {
            self.restored_query = Some(value.clone());
            self.search.update(c, |s, c| s.set_value(value, w, c));
        }
    }
    pub(crate) fn restore_jump(&mut self, w: &mut Window, c: &mut Context<Self>) -> bool {
        let Some(saved) = self.group_filters.return_to.take() else {
            return false;
        };
        self.group_filters.timeline = saved.filters;
        self.collapsed_projects = saved.projects;
        self.collapsed_parents = saved.parents;
        self.span = saved.span;
        self.end = saved.end;
        if let Some(key) = saved
            .selection
            .filter(|k| self.data.get_session(&k.0, &k.1).is_some())
        {
            self.select(key);
            self.detail = saved.detail;
        } else {
            self.detail = false;
            self.selected = None;
        }
        self.monitor_scroll(c).set_offset(saved.offset);
        self.sync_selected_row(w, c);
        true
    }
}

#[cfg(all(test, debug_assertions, target_os = "macos"))]
mod tests {
    use super::*;
    #[core::prelude::v1::test]
    fn hidden_wait_restores_focus_fold_selection_and_inspector_width() {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(1440.), px(900.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            let sessions = (0..120)
                .map(|i| {
                    let phase = match i {
                        0 | 1 => Phase::Waiting,
                        2 | 3 => Phase::Completed,
                        4 => Phase::Gap,
                        _ => Phase::Active,
                    };
                    Session {
                        source: "Codex".into(),
                        id: format!("row-{i:03}"),
                        title: Some(format!("Session {i:03}")),
                        local: Some(aitm::telemetry::LocalDetails {
                            project: Some(format!("/sample/project-{:02}", i / 10)),
                            model: Some(if i < 10 { "alpha" } else { "beta" }.into()),
                            ..Default::default()
                        }),
                        runs: [(
                            "run".into(),
                            aitm::Run {
                                phase,
                                at: now() - 3000,
                                waiting_reason: match i {
                                    0 => Some("approval".into()),
                                    1 => Some("user_input".into()),
                                    _ => None,
                                },
                                ..Default::default()
                            },
                        )]
                        .into(),
                        results: if matches!(i, 2 | 3) {
                            [("result".into(), false)].into()
                        } else {
                            Default::default()
                        },
                        observed: [("hook".into(), now() - 1000)].into(),
                        observers: [("hook".into(), i != 4)].into(),
                        ..Default::default()
                    }
                })
                .collect();
            b.data = Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                sessions,
                ..Default::default()
            }));
            b.page = Page::Monitor;
            b.status = None;
            b.reduced = true;
            b.end = Some(now() - 1200000);
            b.span = 300000;
            let groups = b.groups_of(c);
            assert_eq!((groups[0].len(), groups[2].len()), (2, 2));
            b.collapsed_projects.insert("/sample/project-00".into());
            b.model = Some("beta".into());
            b.restore_search("Session 0".into(), w, c);
            b.select(("Codex".into(), "row-054".into()));
            b.chat.activity = true;
            b.tool_calls.session.section_expanded = true;
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let draw = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            cx.update(|w, c| w.draw(c).clear(c));
        };
        draw(&mut cx);
        let divider =
            |cx: &mut VisualTestContext| cx.debug_bounds("inspector-divider").unwrap().center();
        let initial = divider(&mut cx);
        cx.simulate_mouse_down(initial, MouseButton::Left, Modifiers::default());
        let end = initial - point(px(96.), px(0.));
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        draw(&mut cx);
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        draw(&mut cx);
        assert_eq!(divider(&mut cx).x, end.x);
        cx.simulate_keystrokes("left");
        draw(&mut cx);
        assert_eq!(divider(&mut cx).x, end.x - px(24.));
        cx.simulate_resize(size(px(820.), px(540.)));
        draw(&mut cx);
        assert!(cx.debug_bounds("board-rows").is_none());
        cx.simulate_resize(size(px(1440.), px(900.)));
        draw(&mut cx);
        assert_eq!(divider(&mut cx).x, end.x - px(24.));
        let old = ("Codex".to_string(), "row-054".to_string());
        let pinned = cx.update(|w, c| {
            board.update(c, |b, c| {
                b.row_focus[&old].focus(w, c);
                b.monitor_scroll(c).set_offset(point(px(0.), px(-808.)));
                b.end
            })
        });
        draw(&mut cx);
        cx.update(|w, c| {
            board.update(c, |b, c| {
                b.visit_attention(("Codex".into(), "row-001".into()), w, c);
                assert!(b.model.is_none() && b.chosen().unwrap().id == "row-001");
                assert!(!b.chat.activity && !b.tool_calls.session.section_expanded);
                c.notify();
            })
        });
        draw(&mut cx);
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        draw(&mut cx);
        cx.update(|w, c| {
            let b = board.read(c);
            assert_eq!(b.end, pinned);
            assert_eq!(b.span, 300000);
            assert!(b.collapsed_projects.contains("/sample/project-00"));
            assert_eq!(b.selected.as_ref(), Some(&old));
            assert_eq!(b.model.as_deref(), Some("beta"));
            assert_eq!(b.query(c), "session 0");
            assert!(b.chat.activity && b.tool_calls.session.section_expanded && b.detail);
            assert!(b.row_focus[&old].is_focused(w));
            assert_eq!(b.monitor_scroll(c).offset().y, px(-808.));
        });
    }
}
