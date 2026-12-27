//! Keep the virtualized lanes stationary while the inspector slides over them.
use super::*;

#[derive(Default)]
struct Slide {
    fraction: f32,
    from: f32,
    open: bool,
    start: Option<Instant>,
}

impl Slide {
    fn frame(&mut self, open: bool, now: Instant, reduced: bool) -> f32 {
        let target = if open { 1. } else { 0. };
        if self.open != open {
            self.open = open;
            self.from = self.fraction;
            self.start = Some(now);
        }
        if reduced || self.fraction == target {
            self.fraction = target;
            self.start = None;
        } else if let Some(start) = self.start {
            let duration = if open { 0.22 } else { 0.18 };
            let t = (now.duration_since(start).as_secs_f32() / duration).min(1.);
            if t >= 1. {
                self.fraction = target;
                self.start = None;
            } else {
                // Start a reversal at the position actually painted last frame.
                let eased = if open {
                    1. - (1. - t).powi(3)
                } else {
                    t * t * (3. - 2. * t)
                };
                self.fraction = self.from + (target - self.from) * eased;
            }
        }
        self.fraction
    }
}

fn system_reduced_motion() -> bool {
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn aitm_system_reduce_motion() -> bool;
        }
        // Read the live NSWorkspace preference on the AppKit render thread.
        unsafe { aitm_system_reduce_motion() }
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SystemParametersInfoW(action: u32, param: u32, value: *mut i32, flags: u32) -> i32;
        }
        let mut enabled = 1;
        // SPI_GETCLIENTAREAANIMATION writes a BOOL.
        unsafe { SystemParametersInfoW(0x1042, 0, &mut enabled, 0) != 0 && enabled == 0 }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    false
}

pub(super) struct Layers {
    grid: Entity<Grid>,
    drawer: Entity<Drawer>,
    focus: FocusHandle,
}

struct Grid(WeakEntity<Board>);
struct Drawer {
    board: WeakEntity<Board>,
    slide: Slide,
}

impl Render for Grid {
    fn render(&mut self, w: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        self.0
            .update(c, |b, c| {
                b.kanban_content(w.viewport_size().width.into(), c)
            })
            .unwrap_or_else(|_| div())
    }
}

impl Render for Drawer {
    fn render(&mut self, w: &mut Window, c: &mut Context<Self>) -> impl IntoElement {
        self.board
            .update(c, |b, c| {
                let v = &b.bots;
                let width = f32::from(w.viewport_size().width);
                let overview = v.overview && width >= COMPACT_BREAKPOINT;
                if v.selection.is_none() && !overview {
                    self.slide = Slide::default();
                    return None;
                }
                let direct = b.reduced || c.reduce_motion() || system_reduced_motion();
                let shown =
                    self.slide
                        .frame(b.bot_detail_open() || overview, Instant::now(), direct);
                if self.slide.start.is_some() {
                    w.request_animation_frame();
                } else if shown == 0. {
                    b.bots.finish_close();
                    return None;
                }

                let panel_width = detail_sidebar_width(width.max(COMPACT_BREAKPOINT))
                    .round()
                    .min(width);
                let focus = &v.layers.as_ref().unwrap().focus;
                let label = v.selection.map_or_else(
                    || tr(Msg::BotsActivity).to_owned(),
                    |key| name(v.get(key).1),
                );
                let panel = b
                    .monitor_side_panel(c)
                    .id("bot-drawer")
                    .debug_selector(|| "bot-drawer".into())
                    .accessibility_id("bot-drawer")
                    .role(Role::Group)
                    .aria_label(label)
                    .track_focus(focus)
                    .tab_group()
                    .absolute()
                    .top(px(density::TOOLBAR_H + 5.))
                    .bottom_0()
                    .right(px(-panel_width * (1. - shown)))
                    .w(px(panel_width))
                    .overflow_hidden()
                    .occlude()
                    .shadow(vec![BoxShadow {
                        inset: false,
                        color: tint(0, 0.32 * shown).into(),
                        offset: point(px(-5.), px(2.)),
                        blur_radius: px(18.),
                        spread_radius: px(0.),
                    }])
                    .when(v.closing, |panel| {
                        panel.child(div().absolute().inset_0().occlude())
                    })
                    .when(b.bot_detail_open(), |panel| {
                        panel.on_mouse_up_out(
                            MouseButton::Left,
                            c.listener(|b, _, w, c| {
                                // The card's click runs after capture. Let it replace the
                                // selection directly, even if the pointer was held down.
                                let revision = b.bots.action_revision;
                                c.defer_in(w, move |b, w, c| {
                                    if b.bot_detail_open() && b.bots.action_revision == revision {
                                        if b.bot_drawer_focused(w, c) {
                                            b.root.focus(w, c);
                                        }
                                        b.close_bot_detail();
                                        c.notify();
                                    }
                                });
                            }),
                        )
                    });
                Some(panel)
            })
            .ok()
            .flatten()
            .map_or_else(
                || div().absolute().into_any_element(),
                |d| d.into_any_element(),
            )
    }
}

impl View {
    fn finish_close(&mut self) {
        self.closing = false;
        self.selection = None;
        self.selected_worker = None;
    }
}

impl Board {
    pub(crate) fn project_overview(&self, compact: bool) -> bool {
        self.page == Page::Monitor && !self.bots.active && self.bots.overview && !compact
    }

    pub(crate) fn sync_bot_drawer(&mut self, w: &mut Window, c: &mut Context<Self>) {
        let v = &mut self.bots;
        if !v.active || self.page != Page::Monitor {
            if v.closing {
                v.finish_close();
            }
            // A temporary attention visit parks this exact focus handle.
            if self.visit.is_none() {
                v.layers = None;
            }
        } else if v.selection.is_none()
            && !v.overview
            && v.layers
                .as_ref()
                .is_some_and(|layers| layers.focus.contains_focused(w, c))
        {
            self.root.focus(w, c);
        }
    }

    pub(crate) fn bot_drawer_focused(&self, w: &Window, c: &App) -> bool {
        self.bot_detail_open()
            && self
                .bots
                .layers
                .as_ref()
                .is_some_and(|layers| layers.focus.contains_focused(w, c))
    }

    pub(super) fn open_bot_event(&mut self, event: Event, w: &mut Window, c: &mut Context<Self>) {
        self.bots.select(event);
        self.display = false;
        self.range_menu = false;
        if let Some(layers) = &self.bots.layers {
            layers.focus.focus(w, c);
        }
    }

    pub(crate) fn kanban(&mut self, board: Div, w: &Window, c: &mut Context<Self>) -> Div {
        let layers = self.bots.layers.get_or_insert_with(|| {
            let board = c.entity();
            Layers {
                grid: c.new(|c| {
                    c.observe(&board, |_, _, c| c.notify()).detach();
                    Grid(board.downgrade())
                }),
                drawer: c.new(|_| Drawer {
                    board: board.downgrade(),
                    slide: Slide::default(),
                }),
                focus: c.focus_handle(),
            }
        });
        // GPUI replays paint and hitboxes, but not AccessKit nodes. Rebuild
        // visible rows for assistive technology and whenever Board notifies.
        let grid = layers.grid.clone();
        let content = if w.is_a11y_active() {
            grid.into_any_element()
        } else {
            grid.cached(StyleRefinement::default().size_full())
                .into_any_element()
        };
        board
            .child(col().flex_1().child(content))
            .child(layers.drawer.clone())
    }
}

#[cfg(test)]
#[core::prelude::v1::test]
fn motion_reverses_from_last_paint_and_settles_without_restarting() {
    let mut slide = Slide::default();
    let origin = Instant::now();
    let at = |ms| origin + Duration::from_millis(ms);
    assert_eq!(slide.frame(true, at(0), false), 0.);
    let opening = slide.frame(true, at(55), false);
    assert!(opening > 0. && opening < 1.);
    assert_eq!(slide.frame(false, at(65), false), opening);
    let closing = slide.frame(false, at(155), false);
    assert!(closing > 0. && closing < opening);
    assert_eq!(slide.frame(true, at(165), false), closing);
    assert!(slide.frame(true, at(200), false) > closing);
    assert!(slide.frame(true, at(300), false) < 1.);
    assert_eq!(slide.frame(true, at(385), false), 1.);
    assert!(slide.start.is_none());
    assert_eq!(slide.frame(true, at(900), false), 1.);
    assert!(slide.start.is_none());
    assert_eq!(slide.frame(false, at(1000), false), 1.);
    assert!(slide.frame(false, at(1170), false) < 0.01);
    assert_eq!(slide.frame(false, at(1180), false), 0.);
    assert!(slide.start.is_none());
    assert_eq!(slide.frame(true, at(1200), true), 1.);
    assert_eq!(slide.frame(false, at(1201), true), 0.);
    assert!(slide.start.is_none());
}
