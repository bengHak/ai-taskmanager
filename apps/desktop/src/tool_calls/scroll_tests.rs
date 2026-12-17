use super::*;

use crate::virtual_rows::GENERATED as ROWS;

const COUNT: usize = 10_037;

fn record(n: usize) -> ToolCallRecord {
    let mut rec = ToolCallRecord::new(
        "Codex",
        format!("sess-{}", n % 101),
        format!("cmd-{n}"),
        "exec_command",
        aitm::tool_calls::ToolCallOrigin::Demo,
    )
    .unwrap();
    rec.started_at = Some(1_750_000_000_000 - (n / 3) as i64 * 74_000);
    rec.status = ToolCallStatus::Completed;
    rec.duration_ms = Some((n % 1700) as i64);
    rec.target_summary = Some("cargo test --offline --locked".into());
    rec
}

fn fixture() -> Snapshot {
    let mut sessions: Vec<_> = (0..101)
        .map(|n| Session {
            source: "Codex".into(),
            id: format!("sess-{n}"),
            title: Some(format!("Synthetic project {n}")),
            ..Default::default()
        })
        .collect();
    for n in 0..COUNT {
        sessions[n % 101].marks.push(aitm::Mark {
            at: 1_750_000_000_000 - (n / 3) as i64 * 74_000,
            phase: if n % 7 == 0 {
                Phase::Failed
            } else {
                Phase::Completed
            },
            run: format!("run-{n}"),
            call: format!("cmd-{n}"),
            evidence: "exec_command".into(),
        });
    }
    Snapshot {
        sessions,
        ..Default::default()
    }
}

#[core::prelude::v1::test]
fn large_lists_only_build_the_viewport_after_deep_scrolling() {
    for page in [Page::History, Page::ToolCalls] {
        let name = if page == Page::History {
            "history"
        } else {
            "log"
        };
        let mut app = TestAppContext::single();
        app.update(gpui::init);
        let window = app.open_window(size(px(1200.), px(760.)), |w, c| {
            let feed = c.new(|_| Feed::new());
            let updater = c.new(|_| update::Updater::new());
            let mut b = Board::new(w, c, &feed, &updater);
            b.data = Rc::new(feed::FeedSnapshot::from_snapshot(fixture()));
            b.status = Some("Synthetic fixture".into());
            b.page = page;
            b.tool_calls.global.layout = LayoutMode::Log;
            if page == Page::ToolCalls {
                let list = &mut b.tool_calls.global.list;
                list.items = (0..COUNT).map(record).collect();
                list.total = COUNT;
            }
            b
        });
        let board = window.root(&mut app).unwrap();
        let mut cx = VisualTestContext::from_window(window.into(), &app);
        let scroll = app.read(|c| {
            let b = board.read(c);
            if page == Page::History {
                b.history.scroll.clone()
            } else {
                b.tool_calls.global.list.scroll.clone()
            }
        });
        let start = Instant::now();
        cx.update(|w, c| w.draw(c).clear(c));
        app.run_until_parked();
        for _ in 0..10 {
            app.executor().advance_clock(Duration::from_millis(1));
        }
        if page == Page::History {
            cx.update(|w, c| w.draw(c).clear(c));
            let initial = scroll.max_offset().y;
            assert!(initial > px(1000.) && initial < px(5000.), "{initial:?}");
            scroll.set_offset(point(px(0.), -initial + px(70.)));
            for _ in 0..2 {
                cx.update(|w, c| w.draw(c).clear(c));
            }
            assert!(scroll.max_offset().y > initial);
            cx.simulate_keystrokes("end");
        }
        cx.update(|w, c| w.draw(c).clear(c));
        eprintln!(
            "{} warm_ms={} max_y={:?}",
            name,
            start.elapsed().as_millis(),
            scroll.max_offset().y
        );
        let max = f32::from(scroll.max_offset().y);
        assert!(max > 250000.);
        for (position, base) in [("top", 0.), ("deep", max * 0.9)] {
            scroll.set_offset(point(px(0.), px(-base)));
            cx.update(|w, c| {
                board.update(c, |_, c| c.notify());
                w.draw(c).clear(c)
            });
            for dy in [-300., -120., -480., 280., 90.] {
                ROWS.set(0);
                let start = Instant::now();
                cx.update(|w, c| {
                    w.dispatch_event(
                        PlatformInput::Scroll(ScrollEvent {
                            position: scroll.bounds().center(),
                            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
                            touch_phase: TouchPhase::Moved,
                            ..Default::default()
                        }),
                        c,
                    );
                    w.draw(c).clear(c);
                });
                assert!(
                    (1..=32).contains(&ROWS.get()),
                    "generated {} rows",
                    ROWS.get()
                );
                eprintln!(
                    "{} {} rows={} us={} y={:?}",
                    name,
                    position,
                    ROWS.get(),
                    start.elapsed().as_micros(),
                    scroll.offset().y
                );
            }
        }

        #[cfg(debug_assertions)]
        if page == Page::ToolCalls {
            // Open a deep row, verify the multiline drawer participates in
            // layout, then close it without changing the scroll anchor.
            let first = (f32::from(-scroll.offset().y) / 32.).ceil();
            let point = point(
                scroll.bounds().left() + px(80.),
                scroll.bounds().top() + px(first * 32. + 15.) + scroll.offset().y,
            );
            let before = scroll.offset();
            cx.simulate_click(point, Modifiers::default());
            cx.update(|w, c| w.draw(c).clear(c));
            assert_eq!(
                app.read(|c| board
                    .read(c)
                    .tool_calls
                    .global
                    .list
                    .drawer
                    .as_ref()
                    .unwrap()
                    .0),
                first as usize
            );
            assert!(f32::from(scroll.max_offset().y) > max + 40.);
            cx.simulate_click(point, Modifiers::default());
            cx.update(|w, c| w.draw(c).clear(c));
            assert_eq!(scroll.offset(), before);
            assert_eq!(f32::from(scroll.max_offset().y), max);
        }
        let retained = scroll.offset();
        cx.update(|w, c| {
            board.update(c, |b, c| {
                b.select(("Codex".into(), "sess-1".into()));
                b.detail_expanded = true;
                c.notify();
            });
            w.draw(c).clear(c);
            board.update(c, |b, c| {
                b.close_detail(w, c);
                c.notify();
            });
            w.draw(c).clear(c);
        });
        assert_eq!(scroll.offset(), retained);
        cx.simulate_keystrokes("home");
        cx.update(|w, c| w.draw(c).clear(c));
        assert_eq!(scroll.offset(), Point::default());
        cx.simulate_keystrokes("pagedown");
        cx.update(|w, c| w.draw(c).clear(c));
        assert!(scroll.offset().y < px(-150.));
        cx.simulate_resize(size(px(820.), px(540.)));
        app.run_until_parked();
        ROWS.set(0);
        cx.update(|w, c| w.draw(c).clear(c));
        assert!((1..=24).contains(&ROWS.get()));
    }
}

fn settle(
    cache: &mut PagedListCache,
    scope: &ListScope,
    store: &aitm::store::Store,
    mut refresh: bool,
) -> usize {
    let mut reads = 0;
    while let Some(request) = cache.request(Log::Global, scope, refresh) {
        refresh = false;
        let page = request
            .fetch(scope, |q| {
                reads += 1;
                assert!(reads <= 5, "pagination did not settle");
                assert!((1..=MAX_LIST_LIMIT).contains(&q.limit));
                let now = 1_750_000_500_000;
                Ok(match &scope.command {
                    Some(cmd) => store.list_command_tool_calls(&q, cmd, now).unwrap(),
                    None => store.list_tool_calls(&q, now).unwrap(),
                })
            })
            .unwrap()
            .unwrap();
        cache.apply_window(Log::Global, scope.clone(), page);
        assert!(cache.items.len() <= CACHE_LIMIT);
    }
    reads
}

#[core::prelude::v1::test]
fn ten_thousand_store_rows_have_no_gaps_in_either_direction() {
    let mut store = aitm::store::Store::open(std::path::Path::new(":memory:")).unwrap();
    let records: Vec<_> = (0..COUNT)
        .map(|n| {
            let mut r = record(n);
            r.seq = 1;
            r.command_label = Some(if n % 2 == 0 { "cargo test" } else { "git diff" }.into());
            if n % 7 == 0 {
                r.duration_ms = None;
            }
            if n % 5 == 0 {
                r.status = ToolCallStatus::Failed;
            }
            r
        })
        .collect();
    assert_eq!(store.upsert_tool_calls(&records).unwrap(), COUNT);
    let stats = store
        .tool_call_stats(
            &StatsQuery {
                include_commands: true,
                ..Default::default()
            },
            1_750_000_500_000,
        )
        .unwrap();
    assert_eq!(stats.summary.total_calls, COUNT as u64);
    assert_eq!(stats.summary.failed_count, COUNT.div_ceil(5) as u64);
    let commands = stats.commands.unwrap();
    assert_eq!(
        commands
            .rows
            .iter()
            .find(|r| r.name == "cargo test")
            .unwrap()
            .current
            .calls,
        COUNT.div_ceil(2) as u64
    );

    for order in [
        SortOrder::NewestFirst,
        SortOrder::OldestFirst,
        SortOrder::SlowestFirst,
    ] {
        let scope = ListScope {
            order,
            ..Default::default()
        };
        let mut expected: Vec<_> = records.iter().collect();
        match order {
            SortOrder::OldestFirst => expected.reverse(),
            SortOrder::SlowestFirst => expected.sort_by(|a, b| compare_slowest(a, b)),
            SortOrder::NewestFirst => {}
        }
        let mut cache = PagedListCache::default();
        let started = Instant::now();
        let mut reads = settle(&mut cache, &scope, &store, true);
        assert_eq!(cache.total, COUNT);
        assert_eq!(cache.items.len(), DEFAULT_LIST_LIMIT);
        for first in (0..COUNT).step_by(19).chain((0..COUNT).step_by(19).rev()) {
            cache
                .scroll
                .set_offset(point(px(0.), px(-(first as f32) * 32.)));
            reads += settle(&mut cache, &scope, &store, false);
            for (i, r) in expected.iter().enumerate().skip(first).take(19) {
                assert_eq!(identity(cache.at(i).unwrap()), identity(r));
            }
            if first + 19 >= COUNT {
                assert!(!cache.has_more);
                assert_eq!(cache.end(), COUNT);
            }
        }
        eprintln!(
            "{order:?} {COUNT} rows forward+reverse {reads} bounded SQLite reads in {:?}",
            started.elapsed()
        );
        for i in [9_501, 200, 8321, COUNT - 1, 100, 6600] {
            cache
                .scroll
                .set_offset(point(px(0.), px(-(i as f32) * 32. - 7.)));
            assert!(settle(&mut cache, &scope, &store, false) <= 2);
            assert_eq!(identity(cache.at(i).unwrap()), identity(expected[i]));
        }
        let mut new = record(COUNT + order as usize);
        new.started_at = Some(if order == SortOrder::OldestFirst {
            1_700_000_000_000
        } else {
            1_750_000_001_000
        });
        new.duration_ms = Some(1234567);
        store.upsert_tool_calls(std::slice::from_ref(&new)).unwrap();
        assert!(settle(&mut cache, &scope, &store, true) <= 2);
        assert_eq!(cache.total, COUNT + 1);
        assert_eq!(cache.scroll.offset().y, px(-6601. * 32. - 7.));
        assert_eq!(identity(cache.at(6601).unwrap()), identity(expected[6600]));
        // Keep the next ordering independent of the insertion above.
        if order != SortOrder::SlowestFirst {
            store = aitm::store::Store::open(std::path::Path::new(":memory:")).unwrap();
            store.upsert_tool_calls(&records).unwrap();
        }
    }

    let scope = ListScope {
        status: Some(ToolCallStatus::Failed),
        command: Some(CommandFilter {
            name: "cargo test".into(),
            previous: false,
        }),
        search: "exec".into(),
        ..Default::default()
    };
    let mut cache = PagedListCache::default();
    settle(&mut cache, &scope, &store, true);
    assert_eq!(cache.total, COUNT.div_ceil(10));
    cache.scroll.set_offset(point(px(0.), px(-1000. * 32.)));
    settle(&mut cache, &scope, &store, false);
    assert_eq!(cache.at(1000).unwrap().call_uid, "cmd-10000");
    cache.clear();
    let empty = ListScope {
        search: "no-such-command".into(),
        ..scope
    };
    assert_eq!(settle(&mut cache, &empty, &store, true), 1);
    assert_eq!(cache.total, 0);
    assert!(cache.items.is_empty());
    assert_eq!(settle(&mut cache, &empty, &store, false), 0);
}

#[core::prelude::v1::test]
fn request_coalescing_scope_changes_errors_and_retry() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    let mut app = TestAppContext::single();
    app.update(gpui::init);
    let window = app.open_window(size(px(1000.), px(700.)), |w, c| {
        let feed = c.new(|_| Feed::new());
        let updater = c.new(|_| update::Updater::new());
        let mut b = Board::new(w, c, &feed, &updater);
        // Drive the same asynchronous request path explicitly without live IPC.
        b.page = Page::History;
        b.status = None;
        b.tool_calls.session.key = Some(("Codex".into(), "sess-1".into()));
        b.tool_calls.global.select_command("cargo test", false);
        b
    });
    let board = window.root(&mut app).unwrap();
    for log in [Log::Global, Log::Session] {
        let reads = Arc::new(AtomicUsize::new(0));
        board.update(&mut app, |b, c| {
            let count = reads.clone();
            b.sync_log_with(log, false, c, move |request| {
                count.fetch_add(1, Ordering::SeqCst);
                let query = match request {
                    Request::CommandToolCalls { command, query } => {
                        assert_eq!(command.name, "cargo test");
                        query
                    }
                    Request::ToolCalls { query } => {
                        assert_eq!(query.session_id.as_deref(), Some("sess-1"));
                        query
                    }
                    _ => panic!("wrong IPC operation"),
                };
                assert_eq!(query.status, None);
                Ok(ListPage {
                    items: vec![record(1)],
                    total: 1,
                    ..Default::default()
                })
            });
            assert!(log.state(b).task.is_some());
            b.sync_log_with(log, false, c, |_| panic!("duplicate request"));
            match log {
                Log::Global => b.tool_calls.global.status_filter = StatusFilter::Failed,
                Log::Session => b.tool_calls.session.status_filter = StatusFilter::Failed,
            }
        });
        app.run_until_parked();
        assert_eq!(reads.load(Ordering::SeqCst), 1);
        board.update(&mut app, |b, c| {
            let list = log.state(b);
            assert!(list.items.is_empty() && list.last.is_none() && list.task.is_none());
            b.sync_log_with(log, false, c, |_| {
                Err(FetchError::Transport("fixture".into()))
            });
        });
        app.run_until_parked();
        board.update(&mut app, |b, c| {
            assert!(log.state(b).error.is_some());
            b.sync_log_with(log, false, c, |_| panic!("retry storm"));
            assert!(log.state(b).task.is_none());
            b.sync_log_with(log, true, c, |request| {
                let (Request::ToolCalls { query } | Request::CommandToolCalls { query, .. }) =
                    request
                else {
                    panic!("wrong IPC operation")
                };
                assert_eq!(query.status, Some(ToolCallStatus::Failed));
                let mut rec = record(102);
                rec.status = ToolCallStatus::Failed;
                Ok(ListPage {
                    items: vec![rec],
                    total: 1,
                    ..Default::default()
                })
            });
        });
        app.run_until_parked();
        app.read(|c| {
            let list = log.state(board.read(c));
            assert!(list.error.is_none() && list.task.is_none());
            assert_eq!(list.items[0].call_uid, "cmd-102");
            assert_eq!(list.total, 1);
        });
    }
}

#[core::prelude::v1::test]
fn aggregate_tables_virtualize_all_rows_and_command_drilldown_uses_sorted_index() {
    use aitm::tool_calls::commands::{CommandMetrics, CommandRow, CommandStats};
    let mut app = TestAppContext::single();
    app.update(gpui::init);
    let window = app.open_window(size(px(1320.), px(760.)), |w, c| {
        let feed = c.new(|_| Feed::new());
        let updater = c.new(|_| update::Updater::new());
        let mut b = Board::new(w, c, &feed, &updater);
        b.page = Page::ToolCalls;
        b.status = Some("Synthetic".into());
        let state = &mut b.tool_calls.global;
        state.layout = LayoutMode::Stats;
        state.stats = Some(StatsResponse {
            by_tool: (0..COUNT)
                .map(|i| ToolBreakdownRow {
                    name: format!("tool-{i}"),
                    ..Default::default()
                })
                .collect(),
            by_source: (0..COUNT)
                .map(|i| SourceToolRow {
                    source: format!("source-{i}"),
                    ..Default::default()
                })
                .collect(),
            by_model: (0..COUNT)
                .map(|i| ModelToolRow {
                    model: format!("model-{i}"),
                    ..Default::default()
                })
                .collect(),
            commands: Some(CommandStats {
                previous: Some(Default::default()),
                rows: (0..COUNT)
                    .map(|i| CommandRow {
                        name: format!("command-{i:05}"),
                        current: CommandMetrics {
                            calls: i as u64 + 1,
                            failed: u64::from(i % 2 == 0),
                            ..Default::default()
                        },
                        previous: Default::default(),
                    })
                    .collect(),
                ..Default::default()
            }),
            ..Default::default()
        });
        state.index_commands();
        b
    });
    let board = window.root(&mut app).unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), &app);
    for tab in StatsTab::ALL {
        let handle = board.update(&mut app, |b, c| {
            let state = &mut b.tool_calls.global;
            state.stats_tab = tab;
            state.loaded_command_query = Some(state.stats_query(""));
            c.notify();
            state.stats_scroll[tab as usize].clone()
        });
        cx.update(|w, c| w.draw(c).clear(c));
        assert!(handle.max_offset().y > px(290000.));
        for key in ["end", "pageup", "home"] {
            cx.simulate_keystrokes(key);
            ROWS.set(0);
            cx.update(|w, c| w.draw(c).clear(c));
            assert!((1..=28).contains(&ROWS.get()));
            assert_eq!(handle.offset().y == px(0.), key == "home");
        }
    }
    let (scroll, name) = board.update(&mut app, |b, c| {
        let state = &mut b.tool_calls.global;
        state.stats_tab = StatsTab::Command;
        state.loaded_command_query = Some(state.stats_query(""));
        state.command_sort = commands::Sort::Failed;
        state.command_failures_only = true;
        state.index_commands();
        assert_eq!(state.command_rows.len(), COUNT.div_ceil(2));
        assert!(state.command_rows.iter().all(|&i| i % 2 == 0));
        let name = state
            .stats
            .as_ref()
            .unwrap()
            .commands
            .as_ref()
            .unwrap()
            .rows[state.command_rows[0]]
            .name
            .clone();
        c.notify();
        (state.stats_scroll[StatsTab::Command as usize].clone(), name)
    });
    cx.update(|w, c| w.draw(c).clear(c));
    let origin = scroll.bounds().origin;
    cx.simulate_click(origin + point(px(60.), px(20.)), Modifiers::default());
    app.read(|c| {
        let state = &board.read(c).tool_calls.global;
        assert_eq!(state.layout, LayoutMode::Log);
        assert_eq!(state.selected_command.as_ref().unwrap().name, name);
    });

    // The clicked command disappears on drilldown. Exercise real GPUI key
    // dispatch after that frame, with just the first collector page resident.
    let log = board.update(&mut app, |b, c| {
        let list = &mut b.tool_calls.global.list;
        list.items = (0..100).map(record).collect();
        list.total = 211;
        list.has_more = true;
        c.notify();
        list.scroll.clone()
    });
    cx.run_until_parked();
    cx.update(|w, c| w.draw(c).clear(c));
    assert!(log.max_offset().y > px(3168.));
    cx.simulate_keystrokes("escape");
    for _ in 0..99 {
        cx.simulate_keystrokes("down");
    }
    cx.update(|w, c| w.draw(c).clear(c));
    assert_eq!(log.offset().y, px(-99. * 32.));
    #[cfg(debug_assertions)]
    assert!(cx.debug_bounds("tc-log-row-99").is_some());
    app.read(|c| {
        let state = &board.read(c).tool_calls.global;
        assert_eq!(state.list.first_visible(Log::Global), 99);
        let request = state
            .list
            .request(Log::Global, &state.list_scope(""), false)
            .unwrap();
        assert_eq!(request.offset, 100);
    });
    cx.simulate_keystrokes("ctrl-k");
    cx.simulate_keystrokes("home");
    assert_eq!(log.offset().y, px(-99. * 32.));
    cx.simulate_keystrokes("escape");
    cx.simulate_keystrokes("home");
    assert_eq!(log.offset(), Point::default());
    cx.simulate_keystrokes("alt-left");
    app.read(|c| {
        let state = &board.read(c).tool_calls.global;
        assert_eq!(state.layout, LayoutMode::Stats);
        assert_eq!(state.stats_tab, StatsTab::Command);
        assert!(state.selected_command.is_none());
        assert!(state.command_failures_only);
        assert_eq!(state.command_rows.len(), COUNT.div_ceil(2));
    });
}
