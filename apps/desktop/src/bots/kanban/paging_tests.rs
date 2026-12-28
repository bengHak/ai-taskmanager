use super::*;

fn snapshot(sizes: [usize; 5]) -> activity::Snapshot {
    let states = [
        State::NeedsYou,
        State::Running,
        State::Waiting,
        State::Done,
        State::Unknown,
    ];
    let tasks = sizes
        .into_iter()
        .enumerate()
        .flat_map(|(lane, n)| {
            (0..n).rev().map(move |i| Task {
                id: format!("{lane}-{i}"),
                title: "Matching title".into(),
                number: Some((10000 * lane + i) as u64),
                at: i as i64,
                state: states[lane],
                ..Default::default()
            })
        })
        .collect();
    activity::Snapshot {
        bots: vec![Bot {
            assignment: Assignment::Assigned,
            key: "Orca:scope:bot".into(),
            name: "Example".into(),
            id: "bot".into(),
            platform: Platform::Orca,
            paused: false,
            chats: 1,
            tasks,
        }],
        online: true,
        checked: 1,
    }
}

fn board(sizes: [usize; 5]) -> View {
    let mut v = View::default();
    v.sources[0] = Some(Index::new(Arc::new(snapshot(sizes))));
    v.rebuild("", None);
    v
}

#[core::prelude::v1::test]
fn page_boundaries_count_parents_after_sort_and_reject_repeated_actions() {
    for n in [0, 1, 9, 10, 11, 20, 21, 23, 101] {
        let mut v = board([n; 5]);
        for i in 0..5 {
            let mut shown = n.min(10);
            loop {
                let l = &v.lanes[i];
                assert_eq!(l.count(), n);
                assert_eq!(l.rows.len(), shown);
                assert_eq!(l.tops.len(), shown + 1);
                assert_eq!(l.has_more(), shown < n);
                for (j, e) in l.rows.iter().enumerate() {
                    let rank = if i == REVIEW { j } else { n - 1 - j };
                    assert_eq!(v.get(e.key).1.at, rank as i64);
                }
                let rev = l.revision;
                assert_eq!(v.show_more(i, rev), shown < n);
                assert!(!v.show_more(i, rev));
                if shown == n {
                    break;
                }
                shown = (shown + 10).min(n);
            }
        }
        assert_eq!(v.filter(None).unwrap().2, (5 * n).to_string());
    }
}

#[core::prelude::v1::test]
fn refresh_keeps_requested_prefix_and_reveals_moved_identity_only_on_return() {
    let mut v = board([11, 23, 0, 1000, 1]);
    assert_eq!(v.lanes[CLOSED].rows.len(), 10);
    let stale = v.lanes[REVIEW].revision;
    v.show_more(RUNNING, v.lanes[RUNNING].revision);
    v.select(v.lanes[RUNNING].rows[19]);
    let id = v.identity();
    let mut snap = (*v.index(0).snapshot).clone();
    snap.bots[0]
        .tasks
        .iter_mut()
        .find(|t| t.id == "1-3")
        .unwrap()
        .at = -1;
    snap.bots[0].tasks.reverse();
    let mut same = snap.clone();
    same.bots[0].platform = Platform::Hermes;
    same.bots[0].key = "Hermes:other:bot".into();
    v.sources = [
        Some(Index::new(Arc::new(snap))),
        Some(Index::new(Arc::new(same))),
    ];
    v.rebuild("", id.clone());
    assert!(!v.show_more(REVIEW, stale));
    assert_eq!(v.identity(), id);
    assert_eq!(v.lanes[RUNNING].rows.len(), 20);
    assert_eq!(v.lanes[CLOSED].rows.len(), 10);
    v.restore_hidden_cursor();
    let (lane, row) = v.position(v.cursor.as_ref().unwrap()).unwrap();
    assert_eq!(lane, RUNNING);
    assert_eq!(v.lanes[lane].rows[row].key.p, 0);
    assert_eq!(v.lanes[lane].rows.len(), 46);
    v.rebuild("#30001", None);
    assert_eq!(v.lanes[CLOSED].count(), 2);
    v.rebuild("", None);
    assert_eq!(v.lanes[RUNNING].rows.len(), 10);
    assert_eq!(v.lanes[CLOSED].count(), 2000);
    assert_eq!(v.lanes[CLOSED].rows.len(), 10);
}

#[core::prelude::v1::test]
fn same_scope_refresh_and_layout_changes_keep_independent_pages() {
    let mut v = board([23, 40, 10, 1000, 1]);
    for lane in [REVIEW, RUNNING, RUNNING] {
        assert!(v.show_more(lane, v.lanes[lane].revision));
    }
    v.lanes[REVIEW].scroll.set_offset(point(px(0.), px(-318.)));
    let anchors = v.anchors();
    let mut snap = snapshot([24, 40, 10, 1000, 1]);
    snap.bots[0].tasks.last_mut().unwrap().state = State::Running;
    v.sources[0] = Some(Index::new(Arc::new(snap)));
    v.rebuild("", None);
    v.restore_anchors(anchors);
    for dense in [true, false] {
        v.reflow(dense);
        assert_eq!(v.lanes.each_ref().map(Lane::shown), [20, 30, 10, 10, 0]);
    }
    assert_eq!(v.lanes[REVIEW].scroll.offset().y, px(-318.));
    v.change_mode(Mode::Running, "");
    assert_eq!(v.lanes.each_ref().map(Lane::shown), [10, 10, 10, 10, 0]);
    assert!(v.lanes.iter().all(|l| l.scroll.offset().y == px(0.)));
}

#[core::prelude::v1::test]
fn expanded_workers_do_not_use_page_slots() {
    let mut v = View::default();
    let mut snap = snapshot([0, 23, 0, 0, 0]);
    for i in [9, 10] {
        snap.bots[0].tasks[i].runs = (0..12)
            .map(|j| activity::Run {
                id: format!("run-{i}-{j}"),
                state: State::Running,
                ..Default::default()
            })
            .collect();
        v.expanded
            .insert((snap.bots[0].key.clone(), snap.bots[0].tasks[i].id.clone()));
    }
    v.sources[0] = Some(Index::new(Arc::new(snap)));
    v.rebuild("", None);
    assert_eq!(v.lanes[RUNNING].rows.len(), 22);
    let prefix = v.lanes[RUNNING].tops.clone();
    assert!(v.show_more(RUNNING, v.lanes[RUNNING].revision));
    let l = &v.lanes[RUNNING];
    assert_eq!((l.shown(), l.rows.len(), l.count()), (20, 44, 23));
    assert!(l.tops.starts_with(&prefix));
    assert!(l.tops.windows(2).all(|w| w[0] < w[1]));
    v.rebuild("run-10-11", None);
    assert_eq!(v.lanes[RUNNING].count(), 1);
}

#[core::prelude::v1::test]
fn wheel_stops_at_more_and_mouse_and_keyboard_append_in_place() {
    for (width, height) in [(1440., 900.), (820., 540.)] {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(width), px(height)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.page = Page::Monitor;
            b.status = None;
            b.reduced = true;
            b.bots = board([23, 21, 10, 1000, 1]);
            b.bots.active = true;
            b.bots.started = true;
            b.root.focus(w, c);
            b
        });
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let draw = |cx: &mut VisualTestContext| cx.update(|w, c| w.draw(c).clear(c));
        draw(&mut cx);
        assert!(cx.debug_bounds("bots-load-more-2").is_none());
        let bounds = cx.debug_bounds("bot-list-0").unwrap();
        cx.simulate_event(ScrollEvent {
            position: bounds.center(),
            delta: ScrollDelta::Pixels(point(px(0.), px(-5000.))),
            ..Default::default()
        });
        draw(&mut cx);
        let footer = cx.debug_bounds("bots-load-more-0").unwrap();
        assert!(bounds.contains(&footer.center()));
        let before = window
            .update(&mut app, |b, _, _| {
                assert_eq!(b.bots.lanes[0].rows.len(), 10);
                assert!(b.bots.lanes[0].scroll.offset().y < px(0.));
                b.bots.lanes.each_ref().map(|l| l.scroll.offset())
            })
            .unwrap();
        if width == 1440. {
            let other = cx.debug_bounds("bot-event-1-0").unwrap();
            cx.simulate_click(other.center(), Modifiers::default());
            draw(&mut cx);
            assert!(cx.debug_bounds("bot-drawer").is_some());
        }
        cx.simulate_click(footer.center(), Modifiers::default());
        draw(&mut cx);
        if width == 1440. {
            window
                .update(&mut app, |b, _, _| {
                    assert!(b.bot_detail_open());
                    assert_eq!(b.bots.selection, Some(b.bots.lanes[RUNNING].rows[0].key));
                })
                .unwrap();
            cx.simulate_keystrokes("escape");
            draw(&mut cx);
        }
        window
            .update(&mut app, |b, w, c| {
                let v = &mut b.bots;
                assert_eq!(
                    v.lanes.each_ref().map(|l| l.rows.len()),
                    [20, 10, 10, 10, 1]
                );
                assert_eq!(v.lanes.each_ref().map(|l| l.scroll.offset()), before);
                v.cursor = Some(v.event_id(v.lanes[0].rows[19]));
                b.root.focus(w, c);
            })
            .unwrap();
        cx.simulate_keystrokes("down");
        draw(&mut cx);
        window
            .update(&mut app, |b, w, _| {
                assert!(b.bots.layers.as_ref().unwrap().more[0].is_focused(w));
                assert_eq!(b.bots.lanes[0].rows.len(), 20);
            })
            .unwrap();
        assert!(bounds.contains(&cx.debug_bounds("bots-load-more-0").unwrap().center()));
        let key = if width == 1440. { "enter" } else { "space" };
        cx.simulate_keystrokes(key);
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse_with_os(key, app.read(|c| c.platform_info().os)).unwrap(),
        });
        draw(&mut cx);
        assert!(cx.debug_bounds("bots-load-more-0").is_none());
        window
            .update(&mut app, |b, w, _| {
                assert_eq!(b.bots.lanes[0].rows.len(), 23);
                assert_eq!(
                    b.bots.position(b.bots.cursor.as_ref().unwrap()),
                    Some((0, 20))
                );
                assert!(b.root.is_focused(w));
            })
            .unwrap();
        cx.simulate_keystrokes("enter");
        draw(&mut cx);
        assert!(cx.debug_bounds("bot-drawer").is_some());
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
        window
            .update(&mut app, |b, w, _| {
                assert!(b.root.is_focused(w));
                assert_eq!(b.bots.lanes[0].rows.len(), 23);
                assert_eq!(
                    b.bots.position(b.bots.cursor.as_ref().unwrap()),
                    Some((0, 20))
                );
            })
            .unwrap();
        if width == 820. {
            for (lane, selector) in [(1, "bots-lane-1"), (0, "bots-lane-0")] {
                let tab = cx.debug_bounds(selector).unwrap();
                cx.simulate_click(tab.center(), Modifiers::default());
                draw(&mut cx);
                window
                    .update(&mut app, |b, _, _| {
                        assert_eq!(b.bots.current_lane(), lane);
                        assert_eq!(b.bots.lanes[0].rows.len(), 23);
                        assert_eq!(b.bots.lanes[1].rows.len(), 10);
                    })
                    .unwrap();
            }
        }
        for (query, total, shown) in [("#30001", 1, 1), ("", 1000, 10)] {
            window
                .update(&mut app, |b, w, c| {
                    b.search.update(c, |s, c| s.replace_all(query, w, c));
                })
                .unwrap();
            draw(&mut cx);
            window
                .update(&mut app, |b, _, _| {
                    let v = &b.bots;
                    assert_eq!(v.lanes[CLOSED].count(), total);
                    assert_eq!(v.lanes[CLOSED].rows.len(), shown);
                    assert_eq!(
                        v.lanes[REVIEW].rows.len(),
                        if query.is_empty() { 10 } else { 0 }
                    );
                    assert!(v.lanes.iter().all(|l| l.scroll.offset().y == px(0.)));
                })
                .unwrap();
        }
    }
}

#[core::prelude::v1::test]
fn end_and_navigation_stop_at_more_until_the_button_is_activated() {
    for (width, height) in [(1440., 900.), (820., 540.)] {
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(width), px(height)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.page = Page::Monitor;
            b.status = None;
            b.reduced = true;
            b.bots = board([23, 23, 10, 908, 11]);
            b.bots.active = true;
            b.bots.started = true;
            b.bots.focused_lane = Some(CLOSED);
            b.root.focus(w, c);
            b
        });
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let draw = |cx: &mut VisualTestContext| cx.update(|w, c| w.draw(c).clear(c));
        draw(&mut cx);
        let check = |app: &mut TestAppContext, closed, unknown, footer| {
            window
                .update(app, |b, w, _| {
                    let v = &b.bots;
                    assert_eq!(
                        v.lanes.each_ref().map(|l| l.rows.len()),
                        [10, 10, 10, closed, unknown]
                    );
                    assert_eq!(v.focused_more(w), footer);
                    assert_eq!(v.lanes[CLOSED].tops.len(), closed + 1);
                    assert!(!b.bot_detail_open());
                })
                .unwrap();
        };
        cx.simulate_keystrokes("end");
        draw(&mut cx);
        check(&mut app, 10, 10, Some(CLOSED));
        // A disappearing footer must not leave an Enter key-up armed.
        cx.simulate_keystrokes("enter");
        for total in [10, 908] {
            window
                .update(&mut app, |b, _, c| {
                    let v = &mut b.bots;
                    v.sources[0] = Some(Index::new(Arc::new(snapshot([23, 23, 10, total, 11]))));
                    v.rebuild("", None);
                    c.notify();
                })
                .unwrap();
            draw(&mut cx);
        }
        cx.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
        });
        check(&mut app, 10, 10, None);

        // Re-sorting can hide the cursor without an inspector to return to.
        cx.simulate_keystrokes("home");
        window
            .update(&mut app, |b, w, c| {
                assert!(b.root.is_focused(w));
                let v = &mut b.bots;
                let mut snap = (*v.index(0).snapshot).clone();
                let key = v.lanes[CLOSED].rows[0].key;
                snap.bots[key.b].tasks[key.t].at = -1;
                v.sources[0] = Some(Index::new(Arc::new(snap)));
                v.rebuild("", None);
                assert!(v.position(v.cursor.as_ref().unwrap()).is_none());
                c.notify();
            })
            .unwrap();
        draw(&mut cx);
        cx.simulate_keystrokes("down end");
        draw(&mut cx);
        check(&mut app, 10, 10, Some(CLOSED));
        let offset = window
            .update(&mut app, |b, _, _| b.bots.scroll().offset())
            .unwrap();
        for keys in [
            "end down pagedown",
            "up down",
            "home pagedown pagedown pagedown pagedown",
        ] {
            cx.simulate_keystrokes(keys);
            draw(&mut cx);
            check(&mut app, 10, 10, Some(CLOSED));
        }
        cx.simulate_keystrokes("left end");
        draw(&mut cx);
        check(&mut app, 10, 10, None);
        window
            .update(&mut app, |b, _, _| {
                let v = &b.bots;
                assert_eq!(v.position(v.cursor.as_ref().unwrap()), Some((WAITING, 9)));
                assert_eq!(v.lanes[CLOSED].scroll.offset(), offset);
            })
            .unwrap();
        cx.simulate_keystrokes("right right end");
        draw(&mut cx);
        check(&mut app, 10, 10, Some(UNVERIFIED));
        let activate = |cx: &mut VisualTestContext, key: &'static str| {
            cx.simulate_keystrokes(key);
            cx.simulate_event(KeyUpEvent {
                keystroke: Keystroke::parse(key).unwrap(),
            });
            draw(cx);
        };
        activate(&mut cx, "space");
        check(&mut app, 10, 11, None);
        cx.simulate_keystrokes("end");
        draw(&mut cx);
        window
            .update(&mut app, |b, _, _| {
                let v = &b.bots;
                assert_eq!(
                    v.position(v.cursor.as_ref().unwrap()),
                    Some((UNVERIFIED, 10))
                );
            })
            .unwrap();
        cx.simulate_keystrokes("left end");
        draw(&mut cx);
        for shown in (10..908).step_by(10) {
            check(&mut app, shown, 11, Some(CLOSED));
            activate(&mut cx, if shown % 20 == 0 { "space" } else { "enter" });
            check(&mut app, (shown + 10).min(908), 11, None);
            cx.simulate_keystrokes("end");
            draw(&mut cx);
        }
        check(&mut app, 908, 11, None);
        window
            .update(&mut app, |b, _, _| {
                let v = &b.bots;
                assert_eq!(v.position(v.cursor.as_ref().unwrap()), Some((CLOSED, 907)));
            })
            .unwrap();
    }
}
