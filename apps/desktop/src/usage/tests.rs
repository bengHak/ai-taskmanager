// All pointer and keyboard events in these tests go to GPUI's in-memory platform.
use super::*;

fn fixture() -> (TestAppContext, VisualTestContext, Entity<Board>) {
    let mut app = TestAppContext::single();
    app.update(gpui::init);
    let window = app.open_window(size(px(1280.), px(800.)), |w, c| {
        let feed = c.new(|_| Feed::new());
        let updater = c.new(|_| update::Updater::new());
        let mut b = Board::new(w, c, &feed, &updater);
        b.page = Page::Usage;
        b.reduced = true;
        let first = NaiveDate::from_ymd_opt(2026, 11, 5).unwrap();
        let records = (0..168)
            .map(|hour| events::Record {
                at: Some(
                    (first.and_hms_opt(0, 0, 0).unwrap().and_utc() + chrono::Duration::hours(hour))
                        .timestamp_millis(),
                ),
                client: "codex".into(),
                provider: "openai".into(),
                model: "sample-model".into(),
                session: Some(format!("session-{hour}")),
                input: 2_000 + hour * 567,
                messages: 20,
                cost: Some(0.127 * hour as f64),
                price: "estimated".into(),
                ..Default::default()
            })
            .collect();
        b.usage.index = Some((1, Arc::new(Index::new(records, chrono_tz::UTC))));
        b.usage.status = Some(Status::Ready);
        b.usage.polled = Some(Instant::now());
        b.usage.location.query.period = Period::Custom(first, first + Days::new(6));
        b
    });
    let board = window.root(&mut app).unwrap();
    let mut cx = VisualTestContext::from_window(window.into(), &app);
    draw(&mut cx);
    (app, cx, board)
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.run_until_parked();
        cx.update(|w, c| w.draw(c).clear(c));
    }
}

fn click(cx: &mut VisualTestContext, id: &'static str) {
    let target = cx
        .debug_bounds(id)
        .unwrap_or_else(|| panic!("missing {id}"));
    cx.simulate_click(target.center(), Modifiers::default());
    draw(cx);
}

#[core::prelude::v1::test]
fn usage_plot_and_rows_resize_independently_and_keep_headers_fixed() {
    let (app, mut cx, board) = fixture();
    let plot = cx.debug_bounds("usage-trend-plot").unwrap();
    let rows = cx.debug_bounds("usage-rows").unwrap();
    assert!(plot.size.height > px(200.) && plot.right() < rows.left());
    assert!(rows.size.width >= px(550.));
    assert!(cx.debug_bounds("usage-row-0").unwrap().top() < plot.top() + px(60.));
    cx.simulate_resize(size(px(1650.), px(1020.)));
    draw(&mut cx);
    assert!(cx.debug_bounds("usage-trend-plot").unwrap().size.height > plot.size.height + px(160.));
    click(&mut cx, "usage-Time");
    click(&mut cx, "usage-time-view-Skyline");
    let sky = cx.debug_bounds("usage-skyline-3d").unwrap();
    let heading = cx.debug_bounds("sort-Cost").unwrap();
    let rows = cx.debug_bounds("usage-rows").unwrap();
    assert!(sky.size.height > px(400.) && sky.right() < rows.left());
    assert!(heading.bottom() <= rows.top());
    assert_eq!(
        app.read(|c| board.read(c).usage.results.as_ref().unwrap().table_len()),
        168
    );
    cx.simulate_event(ScrollEvent {
        position: rows.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-240.))),
        ..Default::default()
    });
    draw(&mut cx);
    assert_eq!(cx.debug_bounds("sort-Cost").unwrap(), heading);
    assert_eq!(cx.debug_bounds("usage-skyline-3d").unwrap(), sky);
    app.read(|c| {
        let v = &board.read(c).usage;
        assert!(v.scroll.offset().y < px(0.));
        assert_eq!(v.chart_scroll.offset(), Point::default());
        assert_eq!(v.skyline.camera.zoom, 1.);
    });
    click(&mut cx, "usage-next");
    assert_eq!(
        app.read(|c| board.read(c).usage.scroll.offset()),
        Point::default()
    );
    assert!(cx.debug_bounds("usage-row-40").is_some());
    click(&mut cx, "sort-Cost");
    assert!(cx.debug_bounds("usage-row-0").is_some());
    click(&mut cx, "usage-jump-table");
    cx.update(|w, c| {
        assert!(
            board
                .read(c)
                .usage
                .table_focus
                .as_ref()
                .unwrap()
                .is_focused(w)
        )
    });
    cx.simulate_resize(size(px(820.), px(540.)));
    draw(&mut cx);
    assert!(cx.debug_bounds("usage-skyline-3d").is_some());
    assert!(
        cx.debug_bounds("usage-rows").unwrap().left()
            > cx.debug_bounds("usage-skyline-3d").unwrap().right()
    );
    click(&mut cx, "usage-show-table");
    assert!(cx.debug_bounds("usage-skyline-3d").is_none());
    assert!(cx.debug_bounds("usage-rows").unwrap().size.width >= px(810.));
    click(&mut cx, "usage-time-view-Skyline");
    cx.simulate_resize(size(px(1280.), px(800.)));
    draw(&mut cx);
    assert!(
        cx.debug_bounds("usage-skyline-3d").unwrap().right()
            < cx.debug_bounds("usage-rows").unwrap().left()
    );
}

#[core::prelude::v1::test]
fn usage_back_restores_filtered_pages_chart_and_detail_without_tab_loops() {
    use crate::charts::skyline3d::SkylineMetric;
    let (app, mut cx, board) = fixture();
    assert!(cx.debug_bounds("usage-back").is_none());
    click(&mut cx, "usage-Overview");
    click(&mut cx, "usage-chart-true");
    click(&mut cx, "usage-Time");
    assert!(
        cx.debug_bounds("usage-back").unwrap().bottom()
            < cx.debug_bounds("usage-Overview").unwrap().top()
    );
    click(&mut cx, "usage-Agents");
    click(&mut cx, "usage-Overview");
    assert!(cx.debug_bounds("usage-back").is_none());
    assert!(app.read(|c| board.read(c).usage.location.cost_chart));
    click(&mut cx, "usage-Time");
    click(&mut cx, "usage-time-view-Skyline");
    click(&mut cx, "skyline-horizon-60d");
    click(&mut cx, "skyline-metric-Cost");
    click(&mut cx, "skyline-camera-options");
    click(&mut cx, "skyline-cam-Front");
    click(&mut cx, "sort-Cost");
    cx.update(|w, c| {
        board.update(c, |b, c| {
            b.usage.location.query.clients.insert("codex".into());
            b.usage_search.update(c, |s, c| s.set_value("2026", w, c));
            c.notify();
        })
    });
    draw(&mut cx);
    click(&mut cx, "usage-next");
    let rows = cx.debug_bounds("usage-rows").unwrap();
    cx.simulate_event(ScrollEvent {
        position: rows.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-200.))),
        ..Default::default()
    });
    draw(&mut cx);
    let (query, offset, yaw) = app.read(|c| {
        let v = &board.read(c).usage;
        (
            v.results.as_ref().unwrap().key.query.clone(),
            v.scroll.offset(),
            v.skyline.camera.yaw,
        )
    });
    assert_eq!(query.search, "2026");
    assert!(offset.y < px(0.));
    click(&mut cx, "usage-row-48");
    click(&mut cx, "usage-row-0");
    click(&mut cx, "usage-row-0");
    assert!(app.read(|c| board.read(c).usage.detail.is_some()));
    click(&mut cx, "usage-close-detail");
    assert!(app.read(|c| board.read(c).usage.detail.is_none()));
    click(&mut cx, "usage-back");
    assert_eq!(
        app.read(|c| board.read(c).usage.location.screen),
        Screen::Models
    );
    click(&mut cx, "usage-back");
    app.read(|c| {
        let v = &board.read(c).usage;
        assert_eq!(v.location.query, query);
        assert_eq!(v.location.time_view, TimeView::Skyline);
        assert_eq!(v.location.selected, Some(48));
        assert_eq!(v.location.page, 1);
        assert_eq!(v.scroll.offset(), offset);
        assert_eq!(v.skyline.camera.yaw, yaw);
        assert_eq!(v.skyline.horizon, SkylineHorizon::Days60);
        assert_eq!(v.skyline.metric, SkylineMetric::Cost);
    });
    click(&mut cx, "usage-back");
    assert!(cx.debug_bounds("usage-back").is_none());
    cx.simulate_keystrokes("escape");
    draw(&mut cx);
    assert_eq!(
        app.read(|c| board.read(c).usage.location.screen),
        Screen::Overview
    );
}

#[core::prelude::v1::test]
fn usage_table_controls_fit_the_smallest_split_in_every_locale() {
    for locale in aitm::locale::Locale::ALL {
        aitm::locale::with_thread_locale(locale, || {
            let (_app, mut cx, _board) = fixture();
            cx.simulate_resize(size(px(1080.), px(760.)));
            draw(&mut cx);
            click(&mut cx, "usage-Time");
            click(&mut cx, "usage-time-view-Skyline");
            click(&mut cx, "usage-breakdown");
            let rows = cx.debug_bounds("usage-rows").unwrap();
            let stage = cx.debug_bounds("usage-skyline-3d").unwrap();
            assert!(stage.right() < rows.left() && rows.right() <= px(1080.));
            assert!(stage.size.height >= px(220.) && rows.size.height >= px(190.));
            let mut right = rows.left();
            for id in [
                "sort-Tokens",
                "sort-Messages",
                "sort-Cost",
                "sort-Sessions",
                "sort-CacheHit",
            ] {
                let b = cx.debug_bounds(id).unwrap();
                assert!(
                    b.left() >= right && b.right() < rows.right() && b.bottom() <= rows.top(),
                    "{locale:?}: {id} at {b:?} outside table or overlaps adjacent column"
                );
                right = b.right();
            }
            for id in [
                "usage-prev",
                "usage-next",
                "usage-breakdown",
                "copy-usage-0",
            ] {
                let b = cx.debug_bounds(id).unwrap();
                assert!(
                    b.left() > rows.left()
                        && b.right() <= rows.right()
                        && b.bottom() < rows.bottom(),
                    "{locale:?}: {id} outside table"
                );
            }
        });
    }
}

#[core::prelude::v1::test]
fn divider_routes_drags_outside_the_grip_and_preserves_preference() {
    let (app, mut cx, board) = fixture();
    let handle = |cx: &mut VisualTestContext| cx.debug_bounds("usage-divider").unwrap().center();
    let drag = |cx: &mut VisualTestContext, end: Point<Pixels>| {
        let from = handle(cx);
        cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        draw(cx);
    };
    let release = |cx: &mut VisualTestContext, end: Point<Pixels>| {
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        draw(cx);
    };
    let initial = handle(&mut cx);
    let right = point(px(1200.), px(350.));
    drag(&mut cx, right);
    assert!(handle(&mut cx).x > initial.x);
    assert_eq!(cx.debug_bounds("usage-rows").unwrap().size.width, px(520.));
    release(&mut cx, right);
    let preferred = handle(&mut cx).x;
    cx.simulate_mouse_move(initial, None, Modifiers::default());
    draw(&mut cx);
    assert_eq!(handle(&mut cx).x, preferred);
    cx.simulate_resize(size(px(1080.), px(710.)));
    draw(&mut cx);
    assert_eq!(cx.debug_bounds("usage-rows").unwrap().size.width, px(520.));
    cx.simulate_resize(size(px(820.), px(540.)));
    draw(&mut cx);
    assert!(cx.debug_bounds("usage-divider").is_some());
    assert!(cx.debug_bounds("usage-rows").unwrap().size.width >= px(420.));
    cx.simulate_resize(size(px(1280.), px(800.)));
    draw(&mut cx);
    assert_eq!(handle(&mut cx).x, preferred);
    click(&mut cx, "usage-Time");
    click(&mut cx, "usage-time-view-Skyline");
    assert_eq!(handle(&mut cx).x, preferred);
    let yaw = app.read(|c| board.read(c).usage.skyline.camera.yaw);
    let left = point(px(110.), px(460.));
    drag(&mut cx, left);
    assert_eq!(
        cx.debug_bounds("usage-plot-pane").unwrap().size.width,
        px(484.)
    );
    cx.simulate_keystrokes("escape");
    draw(&mut cx);
    release(&mut cx, left);
    assert_eq!(handle(&mut cx).x, preferred);
    drag(&mut cx, left);
    release(&mut cx, left);
    app.read(|c| {
        let v = &board.read(c).usage;
        assert_eq!(v.location.screen, Screen::Time);
        assert!(v.location.selected.is_none() && v.location.query.scope.is_empty());
        assert!(v.skyline.dragging.is_none());
        assert_eq!(v.skyline.camera.yaw, yaw);
    });
    let low = handle(&mut cx);
    cx.simulate_keystrokes("right");
    draw(&mut cx);
    assert_eq!(handle(&mut cx).x, low.x + px(24.));
    cx.simulate_keystrokes("left");
    draw(&mut cx);
    assert_eq!(handle(&mut cx).x, low.x);
    cx.simulate_event(MouseDownEvent {
        position: low,
        click_count: 2,
        button: MouseButton::Left,
        ..Default::default()
    });
    release(&mut cx, low);
    assert_eq!(handle(&mut cx).x, initial.x);
    click(&mut cx, "usage-back");
    assert_eq!(handle(&mut cx).x, initial.x);
}

#[core::prelude::v1::test]
fn virtual_tab_navigation_preserves_usage_split_skyline_and_back() {
    use crate::charts::skyline3d::SkylineMetric;
    let (app, mut cx, board) = fixture();
    click(&mut cx, "usage-Time");
    click(&mut cx, "usage-time-view-Skyline");
    click(&mut cx, "skyline-horizon-60d");
    click(&mut cx, "skyline-metric-Cost");
    click(&mut cx, "skyline-camera-options");
    click(&mut cx, "skyline-cam-Front");
    click(&mut cx, "usage-next");
    let divider = cx.debug_bounds("usage-divider").unwrap().center();
    click(&mut cx, "usage-divider");
    cx.simulate_keystrokes("right");
    draw(&mut cx);
    let split = cx.debug_bounds("usage-divider").unwrap().center();
    assert_eq!(split.x, divider.x + px(24.));
    let rows = cx.debug_bounds("usage-rows").unwrap();
    cx.simulate_event(ScrollEvent {
        position: rows.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-200.))),
        ..Default::default()
    });
    draw(&mut cx);
    let (offset, yaw) = app.read(|c| {
        let v = &board.read(c).usage;
        (v.scroll.offset(), v.skyline.camera.yaw)
    });
    assert!(offset.y < px(0.));
    cx.update(|_, c| {
        board.update(c, |b, _| {
            b.status = Some("Synthetic fixture".into());
            b.data = Rc::new(feed::FeedSnapshot::from_snapshot(Snapshot {
                sessions: vec![Session {
                    source: "Codex".into(),
                    id: "usage-scroll".into(),
                    marks: (0..300)
                        .map(|i| aitm::Mark {
                            at: 1_750_000_000_000 - i * 1_000,
                            phase: Phase::Completed,
                            run: "fixture".into(),
                            call: format!("command-{i}"),
                            evidence: "exec_command".into(),
                        })
                        .collect(),
                    ..Default::default()
                }],
                ..Default::default()
            }));
        })
    });
    click(&mut cx, "nav-tab-history");
    cx.simulate_keystrokes("pagedown");
    draw(&mut cx);
    let history = app.read(|c| board.read(c).history.scroll.offset());
    assert!(history.y < px(0.));
    click(&mut cx, "nav-tab-tool-calls");
    cx.simulate_keystrokes("cmd-k");
    draw(&mut cx);
    cx.update(|w, c| {
        assert!(
            board
                .read(c)
                .tool_calls_search
                .focus_handle(c)
                .is_focused(w)
        )
    });
    cx.simulate_keystrokes("escape");
    click(&mut cx, "nav-tab-history");
    assert_eq!(app.read(|c| board.read(c).history.scroll.offset()), history);
    click(&mut cx, "nav-tab-usage");
    assert_eq!(cx.debug_bounds("usage-divider").unwrap().center(), split);
    app.read(|c| {
        let v = &board.read(c).usage;
        assert_eq!(v.location.time_view, TimeView::Skyline);
        assert_eq!(v.location.page, 1);
        assert_eq!(v.scroll.offset(), offset);
        assert_eq!(v.skyline.camera.yaw, yaw);
        assert_eq!(v.skyline.horizon, SkylineHorizon::Days60);
        assert_eq!(v.skyline.metric, SkylineMetric::Cost);
    });
    click(&mut cx, "usage-back");
    assert_eq!(
        app.read(|c| board.read(c).usage.location.screen),
        Screen::Overview
    );
}

#[core::prelude::v1::test]
fn report_skyline_links_real_intervals_and_restores_camera_on_back_and_refresh() {
    use crate::charts::skyline3d::{SkylineMetric, pick_skyline_hit};
    let (app, mut cx, board) = fixture();
    click(&mut cx, "usage-chart-true");
    click(&mut cx, "usage-mode-3D");
    app.read(|c| {
        let v = &board.read(c).usage;
        assert_eq!(v.skyline.metric, SkylineMetric::Cost);
        assert_eq!(
            v.results
                .as_ref()
                .unwrap()
                .skyline
                .as_ref()
                .unwrap()
                .cells
                .len(),
            168
        );
    });
    click(&mut cx, "usage-mode-2D");
    assert!(cx.debug_bounds("usage-trend-plot").is_some());
    click(&mut cx, "usage-Models");
    click(&mut cx, "usage-mode-3D");
    click(&mut cx, "skyline-metric-Messages");
    let stage = cx.debug_bounds("usage-skyline-3d").unwrap();
    let center = stage.center();
    cx.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
    for i in 1..=12 {
        cx.simulate_mouse_move(
            center + point(px(i as f32), px(0.)),
            MouseButton::Left,
            Modifiers::default(),
        );
    }
    cx.simulate_mouse_up(
        center + point(px(12.), px(0.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_event(ScrollEvent {
        position: center,
        delta: ScrollDelta::Pixels(point(px(0.), px(65.))),
        ..Default::default()
    });
    draw(&mut cx);
    let pose = app.read(|c| {
        let v = &board.read(c).usage;
        assert_eq!(v.location.screen, Screen::Models);
        assert!(v.skyline.camera.zoom > 1.);
        assert_eq!(v.chart_scroll.offset(), Point::default());
        (v.skyline.camera.yaw, v.skyline.camera.zoom)
    });
    cx.update(|_, c| {
        board.update(c, |b, c| {
            b.usage.index.as_mut().unwrap().0 += 1;
            b.usage.results = None;
            c.notify();
        })
    });
    draw(&mut cx);
    let (point, day) = app.read(|c| {
        let v = &board.read(c).usage;
        assert_eq!((v.skyline.camera.yaw, v.skyline.camera.zoom), pose);
        let hits = v.skyline.hits.borrow();
        let hit = hits.last().unwrap();
        let face = hit.faces[2];
        let local = face
            .iter()
            .fold((0., 0.), |(x, y), p| (x + p.0 / 4., y + p.1 / 4.));
        let idx = pick_skyline_hit(&hits, local).unwrap();
        let grid = v.results.as_ref().unwrap().categories.as_ref().unwrap();
        let cell = &grid.series[0].cells[idx];
        assert_eq!(cell.values.messages, Some(480));
        (
            v.skyline.canvas_bounds.get().origin + point(px(local.0), px(local.1)),
            grid.intervals[usize::from(cell.column)].start,
        )
    });
    cx.simulate_mouse_move(point, None, Modifiers::default());
    draw(&mut cx);
    assert!(app.read(|c| board.read(c).usage.skyline.hovered.is_some()));
    cx.simulate_click(point, Modifiers::default());
    draw(&mut cx);
    app.read(|c| {
        let v = &board.read(c).usage;
        assert_eq!(v.location.screen, Screen::Projects);
        assert_eq!(v.location.query.period, Period::Custom(day, day));
        assert_eq!(
            v.location.query.scope,
            [Bucket::Model("openai".into(), "sample-model".into())]
        );
        assert_eq!(v.results.as_ref().unwrap().main.summary.messages, Some(480));
    });
    click(&mut cx, "usage-back");
    app.read(|c| {
        let v = &board.read(c).usage;
        assert_eq!(v.location.screen, Screen::Models);
        assert!(v.location.report_3d);
        assert_eq!(v.location.selected, Some(0));
        assert_eq!(v.skyline.metric, SkylineMetric::Messages);
        assert_eq!((v.skyline.camera.yaw, v.skyline.camera.zoom), pose);
    });
    click(&mut cx, "skyline-cam-reset");
    assert_eq!(app.read(|c| board.read(c).usage.skyline.camera.zoom), 1.);
    click(&mut cx, "usage-Agents");
    assert!(cx.debug_bounds("usage-rows").is_some());
    assert!(cx.debug_bounds("usage-skyline-3d").is_none());
    click(&mut cx, "usage-mode-3D");
    click(&mut cx, "series-key-0");
    assert_eq!(app.read(|c| board.read(c).usage.location.selected), Some(0));
}

#[core::prelude::v1::test]
fn category_paging_survives_sort_and_reveals_a_different_table_page() {
    let (app, mut cx, board) = fixture();
    cx.update(|_, c| {
        board.update(c, |b, c| {
            let records = b
                .usage
                .index
                .as_ref()
                .unwrap()
                .1
                .records()
                .iter()
                .take(97)
                .cloned()
                .enumerate()
                .map(|(i, mut r)| {
                    r.model = format!("shared-prefix-for-identically-named-models-{i:03}");
                    r
                })
                .collect();
            b.usage.index = Some((2, Arc::new(Index::new(records, chrono_tz::UTC))));
            c.notify();
        })
    });
    draw(&mut cx);
    click(&mut cx, "usage-Models");
    click(&mut cx, "usage-mode-3D");
    click(&mut cx, "series-next");
    let key = app.read(|c| {
        let v = &board.read(c).usage;
        assert_eq!(v.location.series_page, 1);
        let grid = v.results.as_ref().unwrap().categories.as_ref().unwrap();
        assert_eq!(grid.series.len(), 97);
        assert_eq!(v.skyline.hits.borrow().len(), 6);
        grid.series[6].row.key.clone()
    });
    click(&mut cx, "series-key-0");
    app.read(|c| {
        let v = &board.read(c).usage;
        let row = v.location.selected.unwrap();
        assert_eq!(row, 90);
        assert_eq!(v.location.page, 2);
        assert_eq!(v.results.as_ref().unwrap().main.rows[row].key, key);
    });
    click(&mut cx, "sort-Name");
    click(&mut cx, "series-key-0");
    app.read(|c| {
        let v = &board.read(c).usage;
        assert_eq!(v.location.series_page, 1);
        assert_eq!(
            v.results.as_ref().unwrap().main.rows[v.location.selected.unwrap()].key,
            key
        );
    });
    cx.simulate_resize(size(px(820.), px(540.)));
    draw(&mut cx);
    click(&mut cx, "usage-mode-3D");
    click(&mut cx, "series-previous");
    let legend = cx.debug_bounds("series-key-0").unwrap();
    assert!(legend.left() >= cx.debug_bounds("usage-skyline-3d").unwrap().right());
    click(&mut cx, "series-key-0");
    assert!(cx.debug_bounds("usage-rows").is_some());
    click(&mut cx, "usage-mode-3D");
    assert!(cx.debug_bounds("usage-skyline-3d").is_some());
    click(&mut cx, "usage-mode-2D");
    assert!(cx.debug_bounds("usage-trend-plot").is_some());
}

#[core::prelude::v1::test]
fn category_controls_are_localized_and_bounded_in_both_layouts() {
    for locale in aitm::locale::Locale::ALL {
        aitm::locale::with_thread_locale(locale, || {
            let (_app, mut cx, _board) = fixture();
            for screen in ["usage-Models", "usage-Agents"] {
                click(&mut cx, screen);
                click(&mut cx, "usage-mode-3D");
                if cx.debug_bounds("skyline-cam-Side").is_none() {
                    click(&mut cx, "skyline-camera-options");
                }
                for width in [1080., 820.] {
                    cx.simulate_resize(size(
                        px(width),
                        px(if width == 820. { 540. } else { 760. }),
                    ));
                    draw(&mut cx);
                    let stage = cx.debug_bounds("usage-skyline-3d").unwrap();
                    let limit = cx
                        .debug_bounds("usage-divider")
                        .map_or(px(width), |b| b.center().x);
                    for id in [
                        "series-key-0",
                        "skyline-metric-Cost",
                        "skyline-metric-Messages",
                        "skyline-cam-Side",
                        "skyline-cam-reset",
                    ] {
                        let b = cx.debug_bounds(id).unwrap();
                        assert!(
                            b.left() >= px(0.) && b.right() <= limit,
                            "{locale:?} {width} {id} at {b:?}"
                        );
                        assert!(!b.intersects(&stage), "{locale:?} {id} overlaps {stage:?}");
                    }
                    assert!(stage.size.height >= px(200.) && stage.right() <= limit);
                }
            }
        });
    }
}

#[core::prelude::v1::test]
fn same_chart_refreshes_keep_the_plot_and_picking_live() {
    let (app, mut cx, board) = fixture();
    let mut restarted = Vec::new();
    for (screen, three, time_view) in [
        (Screen::Overview, false, TimeView::Trend),
        (Screen::Overview, true, TimeView::Trend),
        (Screen::Models, false, TimeView::Trend),
        (Screen::Models, true, TimeView::Trend),
        (Screen::Agents, true, TimeView::Trend),
        (Screen::Time, false, TimeView::Trend),
        (Screen::Time, false, TimeView::Heatmap),
        (Screen::Time, false, TimeView::Skyline),
        (Screen::Activity, true, TimeView::Trend),
    ] {
        cx.update(|_, c| {
            board.update(c, |b, c| {
                b.reduced = true;
                b.usage.location.screen = screen;
                b.usage.location.report_3d = three && screen != Screen::Activity;
                b.usage.location.activity_3d = screen == Screen::Activity;
                b.usage.location.time_view = time_view;
                b.set_usage_group(screen.group());
                c.notify();
            })
        });
        draw(&mut cx);
        let sky = three || time_view == TimeView::Skyline;
        for changed in [false, true] {
            cx.update(|_, c| {
                board.update(c, |b, c| {
                    b.reduced = false;
                    let (rev, index) = b.usage.index.as_mut().unwrap();
                    *rev += 1;
                    if changed {
                        let day = chrono::Utc::now().date_naive();
                        b.usage.location.query.period = Period::Custom(day - Days::new(6), day);
                        *index = Arc::new(Index::new(
                            vec![events::Record {
                                at: Some(
                                    day.and_hms_opt(1, 0, 0)
                                        .unwrap()
                                        .and_utc()
                                        .timestamp_millis(),
                                ),
                                client: "codex".into(),
                                provider: "openai".into(),
                                model: "sample-model".into(),
                                input: *rev * 100_000,
                                messages: 1,
                                ..Default::default()
                            }],
                            chrono_tz::UTC,
                        ));
                    }
                    b.usage.results = None;
                    c.notify();
                })
            });
            draw(&mut cx);
            app.read(|c| {
                let v = &board.read(c).usage;
                let r = v.results.as_ref().unwrap();
                if changed {
                    assert_eq!(r.main.summary.tokens, Some(r.key.revision * 100_000));
                }
                let moving = if sky {
                    v.skyline.morph.is_active()
                } else if time_view == TimeView::Heatmap {
                    v.heatmap.morph.is_active()
                } else {
                    assert!(r.chart.is_some());
                    v.trend_morph.is_active()
                };
                if moving {
                    restarted.push((screen, three, time_view, changed));
                } else if sky {
                    assert!(!v.skyline.hits.borrow().is_empty());
                }
            });
        }
    }
    assert!(
        restarted.is_empty(),
        "passive redraws started particles: {restarted:?}"
    );
}

#[core::prelude::v1::test]
fn same_chart_overview_can_change_its_automatic_bucket_size() {
    let (app, mut cx, board) = fixture();
    let first = NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    for (days, expected) in [(10, Group::Day), (95, Group::Week), (10, Group::Day)] {
        let records = [first, first + Days::new(days)].map(|date| events::Record {
            at: Some(
                date.and_hms_opt(12, 0, 0)
                    .unwrap()
                    .and_utc()
                    .timestamp_millis(),
            ),
            input: 1400,
            client: "codex".into(),
            ..Default::default()
        });
        cx.update(|_, c| {
            board.update(c, |b, c| {
                b.reduced = false;
                b.usage.location.query.period = Period::All;
                b.usage.index = Some((
                    days as i64,
                    Arc::new(Index::new(records.into(), chrono_tz::UTC)),
                ));
                b.usage.results = None;
                c.notify();
            })
        });
        draw(&mut cx);
        app.read(|c| {
            let v = &board.read(c).usage;
            assert_eq!(
                v.results.as_ref().unwrap().chart.as_ref().unwrap().group,
                expected
            );
            assert!(!v.trend_morph.is_active());
        });
    }
}

#[core::prelude::v1::test]
fn same_chart_resize_and_divider_drag_do_not_morph_compressed_hours() {
    let (app, mut cx, board) = fixture();
    click(&mut cx, "usage-Time");
    cx.update(|_, c| board.update(c, |b, _| b.reduced = false));
    let count = || app.read(|c| board.read(c).usage.trend_morph.target_samples().len());
    let narrow = count();
    cx.simulate_resize(size(px(1850.), px(890.)));
    draw(&mut cx);
    let wide = count();
    assert_ne!(narrow, wide);
    assert!(!app.read(|c| board.read(c).usage.trend_morph.is_active()));
    let from = cx.debug_bounds("usage-divider").unwrap().center();
    let to = point(px(490.), from.y);
    cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::default());
    draw(&mut cx);
    assert_ne!(wide, count());
    assert!(!app.read(|c| board.read(c).usage.trend_morph.is_active()));
    cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::default());
    let plot = cx.debug_bounds("usage-trend-plot").unwrap();
    cx.simulate_mouse_move(plot.center(), None, Modifiers::default());
    cx.simulate_event(ScrollEvent {
        position: plot.center(),
        delta: ScrollDelta::Lines(point(0., -1.)),
        ..Default::default()
    });
    draw(&mut cx);
    click(&mut cx, "usage-group-Hour");
    assert!(!app.read(|c| board.read(c).usage.trend_morph.is_active()));
    click(&mut cx, "usage-group-Day");
    assert!(app.read(|c| board.read(c).usage.trend_morph.is_active()));
}

#[core::prelude::v1::test]
fn daily_trend_survives_models_search_menus_and_reflow_without_restarting_particles() {
    let (app, mut cx, board) = fixture();
    app.read(|c| {
        let r = board.read(c).usage.results.as_ref().unwrap();
        let mut models = r.key.clone();
        models.screen = Screen::Models;
        models.query.group = Group::Model;
        models.query.search = "empty".into();
        assert!(r.key.shares_trend(&models, &r.main));
        models.query.clients.insert("codex".into());
        assert!(!r.key.shares_trend(&models, &r.main));
        models.query.clients.clear();
        let mut overview = r.key.clone();
        overview.query.period = Period::Year;
        models.query.period = Period::Year;
        assert!(!overview.shares_trend(&models, &r.main), "weekly vs daily");
    });
    cx.update(|_, c| board.update(c, |b, _| b.reduced = false));
    click(&mut cx, "usage-Models");
    assert!(
        !app.read(|c| board.read(c).usage.trend_morph.is_active()),
        "same daily trend restarted on Models"
    );
    for (width, height) in [(1440., 900.), (1060., 760.), (820., 540.)] {
        cx.simulate_resize(size(px(width), px(height)));
        draw(&mut cx);
        click(&mut cx, "usage-mode-2D");
        for menu in ["usage-filter-Models", "usage-export"] {
            click(&mut cx, menu);
            let bars = trend::PAINTED_BARS.with_borrow(Clone::clone);
            assert_eq!(bars.len(), 7, "{width} {menu} lost painted bars");
            for (i, id) in [
                "usage-chart-bar-0",
                "usage-chart-bar-1",
                "usage-chart-bar-2",
                "usage-chart-bar-3",
                "usage-chart-bar-4",
                "usage-chart-bar-5",
                "usage-chart-bar-6",
            ]
            .into_iter()
            .enumerate()
            {
                let hit = cx.debug_bounds(id).unwrap();
                let bar = bars[i];
                assert!(bar.size.width > px(0.) && bar.size.height > px(0.));
                assert!(hit.contains(&bar.center()), "{id} {bar:?} vs {hit:?}");
            }
            click(&mut cx, "usage-menu-done");
        }
        if width > 1200. {
            for text in ["zz", "no-synthetic-match", ""] {
                cx.update(|w, c| {
                    board.update(c, |b, c| {
                        b.usage_search.update(c, |s, c| s.set_value(text, w, c));
                        b.usage_search_changed(text.into());
                        let current = b.update_usage_report(c);
                        assert!(
                            current.is_some_and(|r| r.chart.is_some()),
                            "lost graph while table search was pending"
                        );
                    })
                });
                draw(&mut cx);
                assert!(cx.debug_bounds("usage-chart-bar-6").is_some());
                assert_eq!(cx.debug_bounds("usage-row-0").is_none(), !text.is_empty());
            }
        }
        assert!(!app.read(|c| board.read(c).usage.trend_morph.is_active()));
    }
}

#[core::prelude::v1::test]
fn compact_usage_reaches_end_above_footer_with_export_and_recovery_open() {
    let (app, mut cx, board) = fixture();
    cx.simulate_resize(size(px(820.), px(540.)));
    cx.update(|_, c| {
        board.update(c, |b, c| {
            b.usage.status = Some(Status::Failed);
            b.status = None;
            assert!(b.can_recollect());
            b.usage.refresh = true;
            assert!(!b.can_recollect());
            b.usage.refresh = false;
            c.notify();
        })
    });
    draw(&mut cx);
    click(&mut cx, "usage-export");
    let pane = cx.debug_bounds("usage-plot-pane").unwrap();
    assert!(pane.bottom() <= px(540. - density::FOOTER_H + 0.5));
    let scroll = app.read(|c| board.read(c).usage.chart_scroll.clone());
    assert!(scroll.max_offset().y > px(0.));
    cx.simulate_event(ScrollEvent {
        position: pane.center(),
        delta: ScrollDelta::Pixels(point(px(0.), px(-1500.))),
        ..Default::default()
    });
    draw(&mut cx);
    assert!((scroll.offset().y + scroll.max_offset().y).abs() < px(1.));
    let plot = cx.debug_bounds("usage-trend-plot").unwrap();
    assert!(plot.bottom() + px(27.) < pane.bottom());
    click(&mut cx, "usage-menu-done");
    cx.simulate_keystrokes("cmd-k");
    draw(&mut cx);
    cx.update(|w, c| assert!(board.read(c).usage_search.focus_handle(c).is_focused(w)));
}

#[core::prelude::v1::test]
fn reversed_daily_rows_and_chart_return_to_the_originating_bucket() {
    let (app, mut cx, board) = fixture();
    // The fixture grows monotonically. Force descending order explicitly.
    click(&mut cx, "sort-Tokens");
    click(&mut cx, "sort-Tokens");
    let day = NaiveDate::from_ymd_opt(2026, 11, 6).unwrap();
    let key = Bucket::Day(day);
    let initial = app.read(|c| {
        let v = &board.read(c).usage;
        let i = v
            .results
            .as_ref()
            .unwrap()
            .table_rows()
            .position(|(r, _)| r.key == key)
            .unwrap();
        assert_ne!(i, 1, "fixture must differ from chronological order");
        (i, v.location.query.clone())
    });
    let bar = cx.debug_bounds("usage-chart-bar-1").unwrap();
    cx.simulate_mouse_move(bar.center(), None, Modifiers::default());
    draw(&mut cx);
    cx.update(|w, c| {
        let v = &board.read(c).usage;
        assert_eq!(
            v.location.linked(v.chart_hover.as_ref(), w),
            Some((key.clone(), None))
        );
    });
    click(&mut cx, "usage-chart-bar-1");
    app.read(|c| {
        assert_eq!(
            board.read(c).usage.location.query.period,
            Period::Custom(day, day)
        )
    });
    click(&mut cx, "usage-row-0");
    click(&mut cx, "usage-hour-sessions");
    assert_eq!(
        app.read(|c| board.read(c).usage.location.query.group),
        Group::Session
    );
    for _ in 0..3 {
        cx.simulate_keystrokes("escape");
        draw(&mut cx);
    }
    cx.update(|w, c| {
        let loc = &board.read(c).usage.location;
        assert_eq!(loc.query, initial.1);
        assert_eq!(loc.selected, Some(initial.0));
        assert!(loc.focus.borrow()[&(true, key.clone())].is_focused(w));
    });
    click(&mut cx, "sort-Tokens");
    let i = app.read(|c| {
        let v = &board.read(c).usage;
        let i = v.location.selected.unwrap();
        assert_ne!(i, initial.0);
        assert_eq!(v.results.as_ref().unwrap().main.rows[i].key, key);
        i
    });
    let row = cx
        .debug_bounds(
            [
                "usage-row-0",
                "usage-row-1",
                "usage-row-2",
                "usage-row-3",
                "usage-row-4",
                "usage-row-5",
                "usage-row-6",
            ][i],
        )
        .unwrap();
    cx.simulate_click(row.center(), Modifiers::default());
    draw(&mut cx);
    cx.simulate_keystrokes("escape");
    draw(&mut cx);
    cx.update(|w, c| {
        let loc = &board.read(c).usage.location;
        assert_eq!(loc.target, Some((key.clone(), None)));
        assert!(loc.focus.borrow()[&(false, key)].is_focused(w));
    });
}

#[core::prelude::v1::test]
fn compact_return_reveals_the_seventh_row_and_preserves_keyboard_order() {
    for chart in [false, true] {
        let (app, mut cx, board) = fixture();
        cx.simulate_resize(size(px(820.), px(540.)));
        draw(&mut cx);
        click(&mut cx, "sort-Tokens");
        click(&mut cx, "sort-Tokens");
        let first = Bucket::Day(NaiveDate::from_ymd_opt(2026, 11, 5).unwrap());
        let original = app.read(|c| {
            let v = &board.read(c).usage;
            assert_eq!(v.results.as_ref().unwrap().main.rows[6].key, first);
            assert_eq!(v.scroll.offset().y, px(0.));
            (v.location.query.clone(), v.chart_scroll.offset())
        });
        let rows = cx.debug_bounds("usage-rows").unwrap();
        assert!(cx.debug_bounds("usage-row-6").unwrap().bottom() > rows.bottom());
        if chart {
            click(&mut cx, "usage-chart-bar-0");
        } else {
            cx.update(|w, c| board.read(c).root.clone().focus(w, c));
            for _ in 0..7 {
                cx.simulate_keystrokes("down");
                draw(&mut cx);
            }
            cx.update(|w, c| {
                assert!(
                    board.read(c).usage.location.focus.borrow()[&(false, first.clone())]
                        .is_focused(w)
                )
            });
            cx.simulate_keystrokes("enter");
            draw(&mut cx);
        }
        assert_eq!(
            app.read(|c| board.read(c).usage.location.query.group),
            Group::Hour
        );
        click(&mut cx, "usage-row-0");
        click(&mut cx, "usage-hour-sessions");
        assert_eq!(
            app.read(|c| board.read(c).usage.location.query.group),
            Group::Session
        );
        for _ in 0..3 {
            cx.simulate_keystrokes("escape");
            draw(&mut cx);
        }
        let restored = cx.debug_bounds("usage-row-6").unwrap();
        assert!(
            restored.top() >= rows.top() && restored.bottom() <= rows.bottom() + px(1.),
            "{chart:?}: {restored:?}, {rows:?}"
        );
        let focus = cx.update(|w, c| {
            let v = &board.read(c).usage;
            assert_eq!(v.location.query, original.0);
            assert_eq!(v.chart_scroll.offset(), original.1);
            assert_eq!(v.location.selected, Some(6));
            let h = v.location.focus.borrow()[&(chart, first.clone())].clone();
            assert!(h.is_focused(w));
            h
        });
        cx.simulate_keystrokes("tab");
        draw(&mut cx);
        cx.update(|w, c| {
            let next = w.focused(c).unwrap();
            assert!(next.is_rendered(w) && next != focus && next != board.read(c).root);
            if chart {
                let key = Bucket::Day(NaiveDate::from_ymd_opt(2026, 11, 6).unwrap());
                assert!(board.read(c).usage.location.focus.borrow()[&(true, key)].is_focused(w));
            }
        });
        cx.simulate_keystrokes("shift-tab");
        draw(&mut cx);
        cx.update(|w, _| assert!(focus.is_focused(w)));
    }
}

#[core::prelude::v1::test]
fn failed_refresh_preserves_the_selected_report_and_reconnect_polls_again() {
    let (app, mut cx, board) = fixture();
    let saved = app.read(|c| board.read(c).usage.results.clone().unwrap());
    cx.update(|_, c| {
        board.update(c, |b, c| {
            b.status = None;
            b.usage.status = Some(Status::Failed);
            b.usage.failure = Some(events::Failure::Storage);
            assert_eq!(b.usage_status().unwrap().0, tr(Msg::UsageScanStorage));
            assert!(b.can_recollect());
            c.notify();
        })
    });
    draw(&mut cx);
    cx.update(|_, c| {
        board.update(c, |b, c| {
            assert!(Arc::ptr_eq(&saved, b.usage.results.as_ref().unwrap()));
            assert_eq!(b.usage.index.as_ref().unwrap().0, 1);
            assert!(b.usage_query_key(c).as_ref() == Some(&saved.key));
            b.usage.on_collector_reconnected();
            assert!(b.usage.polled.is_none() && b.usage.failure.is_none());
            assert_eq!(b.usage_status().unwrap().0, tr(Msg::UsageScanUpdating));
            assert!(Arc::ptr_eq(&saved, b.usage.results.as_ref().unwrap()));
        })
    });
}

#[core::prelude::v1::test]
fn saved_week_only_renders_for_the_original_overview_query() {
    let (app, mut cx, board) = fixture();
    cx.update(|_, c| {
        board.update(c, |b, c| {
            let (_, index) = b.usage.index.take().unwrap();
            let day = usage_now().with_timezone(&index.timezone).date_naive();
            let report = b.usage.results.take().unwrap().main.clone();
            b.usage.saved_week = Some((42, index.timezone, day, report));
            b.usage.location = Location::default();
            b.usage.polled = Some(Instant::now());
            assert_eq!(b.usage_query_key(c).unwrap().revision, 42);
            b.usage.location.query.period = Period::Today;
            assert!(b.usage_query_key(c).is_none());
            b.usage.location.query.period = Period::Week;
            b.usage.location.query.clients.insert("codex".into());
            assert!(b.usage_query_key(c).is_none());
            b.usage.location.query.clients.clear();
            b.usage.location.report_3d = true;
            assert!(b.usage_query_key(c).is_none());
            b.usage.location.report_3d = false;
            c.notify();
        })
    });
    draw(&mut cx);
    app.read(|c| {
        let usage = &board.read(c).usage;
        assert!(usage.index.is_none());
        assert!(usage.results.as_ref().unwrap().main.summary.tokens.unwrap() > 0);
    });
}
