//! Shared divider for the explorer and usage panes. Each keeps its own preference.
//! Only commit explicit changes. Reflow and cancelled drags never write a preference.
use super::*;
use std::path::PathBuf;

const DEFAULT: f32 = 0.55;
const MIN_CHART: f32 = 484.;
const MIN_TABLE: f32 = 520.;
const STEP: f32 = 24.;
const HIT_WIDTH: f32 = 15.;
pub(crate) const MIN_WIDTH: f32 = 1020.;

struct Drag {
    origin: Pixels,
    initial: f32,
    preview: f32,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Usage,
    Inspector,
}
impl Kind {
    fn get(self, b: &mut Board) -> &mut Split {
        match self {
            Self::Usage => &mut b.usage.split,
            Self::Inspector => &mut b.inspector_split,
        }
    }
}
pub(crate) struct Split {
    kind: Kind,
    path: Option<PathBuf>,
    preferred: f32,
    drag: Option<Drag>,
    focus: Option<FocusHandle>,
    width: f32,
}

impl Default for Split {
    fn default() -> Self {
        // Virtual windows must never use the user's profile.
        let dir = if cfg!(test) {
            None
        } else {
            aitm::ipc::dir().ok()
        };
        Self::load(dir)
    }
}

impl Split {
    pub(crate) fn load(dir: Option<PathBuf>) -> Self {
        Self::new(dir, Kind::Usage)
    }
    pub(crate) fn inspector() -> Self {
        Self::new(
            if cfg!(test) {
                None
            } else {
                aitm::ipc::dir().ok()
            },
            Kind::Inspector,
        )
    }
    fn new(dir: Option<PathBuf>, kind: Kind) -> Self {
        let path = dir.map(|d| {
            d.join(if kind == Kind::Inspector {
                "inspector-divider"
            } else {
                "usage-chart-width"
            })
        });
        let preferred = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| s.trim().parse::<f32>().ok())
            .filter(|v| *v > 0. && *v < 1.)
            .unwrap_or(if kind == Kind::Inspector { 0. } else { DEFAULT });
        Self {
            kind,
            path,
            preferred,
            drag: None,
            focus: None,
            width: 0.,
        }
    }

    fn limits(&self) -> (f32, f32) {
        if self.kind == Kind::Inspector {
            (
                (self.width * 0.48).max(COMPACT_BREAKPOINT - SIDEBAR_MIN_WIDTH),
                self.width - SIDEBAR_MIN_WIDTH,
            )
        } else if self.width < MIN_CHART + MIN_TABLE {
            (self.width.min(358.), (self.width - 420.).max(358.))
        } else {
            (MIN_CHART, self.width - MIN_TABLE)
        }
    }
    fn desired(&self) -> f32 {
        if self.kind == Kind::Inspector && self.preferred == 0. {
            self.width - detail_sidebar_width(self.width)
        } else {
            self.preferred * self.width
        }
    }
    pub(crate) fn current(&self) -> Option<f32> {
        (self.width > 0.).then(|| {
            self.clamp(
                self.drag
                    .as_ref()
                    .map_or_else(|| self.desired(), |d| d.preview),
            )
        })
    }
    fn clamp(&self, chart: f32) -> f32 {
        let (min, max) = self.limits();
        chart.round().clamp(min.min(max), max)
    }

    pub(crate) fn chart_width(&mut self, width: f32) -> f32 {
        self.left_width(width - 1.)
    }

    pub(crate) fn left_width(&mut self, width: f32) -> f32 {
        self.width = width;
        self.current().unwrap_or_default()
    }

    fn save(&mut self, preferred: f32) {
        self.preferred = preferred;
        if let Some(path) = &self.path {
            // Same per-profile, single-value file convention as the display settings.
            // The in-memory preference remains usable even on a read-only filesystem.
            let _ = std::fs::write(path, preferred.to_string());
        }
    }

    fn reset(&mut self) {
        self.save(if self.kind == Kind::Inspector {
            0.
        } else {
            DEFAULT
        });
    }
    fn nudge(&mut self, delta: f32) {
        let current = self.clamp(self.desired());
        let next = self.clamp(current + delta);
        if next != current {
            self.save(next / self.width);
        }
    }

    pub(crate) fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub(crate) fn cancel(&mut self) -> bool {
        self.drag.take().is_some()
    }

    pub(crate) fn hide(&mut self) {
        self.cancel();
        self.width = 0.;
    }

    fn release(&mut self, x: Pixels) {
        if let Some(drag) = self.drag.take() {
            let next = self.clamp(drag.initial + f32::from(x - drag.origin));
            if next != drag.initial {
                self.save(next / self.width);
            }
        }
    }

    pub(crate) fn key(&mut self, key: &str, w: &Window) -> bool {
        if key == "escape" && self.cancel() {
            return true;
        }
        if self.width == 0. || !self.focus.as_ref().is_some_and(|f| f.is_focused(w)) {
            return false;
        }
        match key {
            "left" => self.nudge(-STEP),
            "right" => self.nudge(STEP),
            "home" => self.nudge(-self.width),
            "end" => self.nudge(self.width),
            "enter" | "space" => self.reset(),
            _ => return false,
        }
        true
    }

    pub(crate) fn finish_panes(
        &mut self,
        panes: Div,
        chart: f32,
        w: &Window,
        c: &Context<Board>,
    ) -> Div {
        panes
            .child(self.handle(chart, w, c))
            .when(self.dragging(), |pane| {
                pane.child(div().absolute().inset_0().occlude().cursor_col_resize())
            })
    }

    pub(crate) fn handle(&mut self, chart: f32, w: &Window, c: &Context<Board>) -> Control {
        let kind = self.kind;
        let (id, label) = if kind == Kind::Inspector {
            ("inspector-divider", Msg::DetailSplitWidth)
        } else {
            ("usage-divider", Msg::UsageSplitWidth)
        };
        let (min, max) = self.limits();
        let focus = self
            .focus
            .get_or_insert_with(|| c.focus_handle().tab_stop(true))
            .clone();
        let highlight = self.drag.is_some() || focus.is_focused(w);
        let hint = tr(Msg::UsageSplitHint);
        let board = c.weak_entity();
        // Register during paint, before the initial press. A fast movement can leave
        // the grip before another frame, including over a chart or a clickable row.
        let routing = canvas(
            |_, _, _| (),
            move |_, _, w, _| {
                w.on_mouse_event(move |e: &MouseMoveEvent, phase, _, c| {
                    if !phase.capture() {
                        return;
                    }
                    let _ = board.update(c, |b, c| {
                        let split = kind.get(b);
                        let Some(drag) = &mut split.drag else { return };
                        if e.dragging() {
                            drag.preview = drag.initial + f32::from(e.position.x - drag.origin);
                        } else {
                            split.cancel();
                        }
                        c.stop_propagation();
                        c.notify();
                    });
                });
            },
        )
        .absolute()
        .size_full();
        let finish =
            move |b: &mut Board, e: &MouseUpEvent, _: &mut Window, c: &mut Context<Board>| {
                if kind.get(b).drag.is_some() {
                    kind.get(b).release(e.position.x);
                    c.stop_propagation();
                    c.notify();
                }
            };
        let mut divider = div()
            .id(id)
            .accessibility_id(id)
            .debug_selector(move || id.into())
            .track_focus(&focus)
            .tab_stop(true)
            .role(Role::Splitter)
            .aria_orientation(Orientation::Vertical)
            .aria_label(tr(label))
            .aria_description(hint)
            .aria_keyshortcuts("ArrowLeft ArrowRight Home End Enter")
            .aria_numeric_value(chart.into())
            .aria_numeric_value_step(STEP.into())
            .aria_min_numeric_value(min.into())
            .aria_max_numeric_value(max.into())
            .absolute()
            .top_0()
            .bottom_0()
            .left(px(chart - (HIT_WIDTH - 1.) / 2.))
            .w(px(HIT_WIDTH))
            .cursor_col_resize()
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .hover(|s| s.bg(tint(ACCENT, 0.12)))
            .when(highlight, |d| d.bg(tint(ACCENT, 0.12)))
            .on_mouse_down(
                MouseButton::Left,
                c.listener(move |b, e: &MouseDownEvent, w, c| {
                    let split = kind.get(b);
                    focus.focus(w, c);
                    if e.click_count == 2 {
                        split.cancel();
                        split.reset();
                    } else {
                        split.drag = Some(Drag {
                            origin: e.position.x,
                            initial: chart,
                            preview: chart,
                        });
                    }
                    c.stop_propagation();
                    c.notify();
                }),
            )
            .on_mouse_up(MouseButton::Left, c.listener(finish))
            .on_mouse_up_out(MouseButton::Left, c.listener(finish))
            .child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .w(px(1.))
                    .bg(rgb(if highlight { ACCENT } else { LINE })),
            )
            .child(
                div()
                    .w(px(3.))
                    .h(px(38.))
                    .rounded_full()
                    .bg(rgb(if highlight { ACCENT } else { SUB })),
            )
            .child(routing)
            .when(self.drag.is_none(), |d| d.tooltip(tip(hint)));
        for (action, delta) in [
            (AccessibleAction::Increment, STEP),
            (AccessibleAction::Decrement, -STEP),
        ] {
            let board = c.weak_entity();
            divider = divider.on_a11y_action(action, move |_, _, c| {
                let _ = board.update(c, |b, c| {
                    kind.get(b).nudge(delta);
                    c.notify();
                });
            });
        }
        divider
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn invalid_or_unavailable_preferences_fall_back_and_reflow_never_persists() {
        let dir = std::env::temp_dir().join(format!("aitm-pane-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("usage-chart-width");
        let load = || Split::load(Some(dir.clone()));
        for value in ["", "NaN", "-1", "1.5", "invalid"] {
            std::fs::write(&path, value).unwrap();
            assert_eq!(load().preferred, DEFAULT);
        }
        let mut s = load();
        s.chart_width(1500.);
        s.nudge(-96.);
        let saved = s.preferred;
        assert!(saved < DEFAULT);
        s.chart_width(1080.);
        assert_eq!(load().preferred, saved);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
