//! Screen-space captions for the positive ends of the projected X, Y and Z axes.
use super::{
    morph::{paint_circle_quad, rgba_with_alpha},
    projection3d::{Camera3D, Vec3},
};
use crate::style::*;
use gpui::*;

const LETTERS: [&str; 3] = ["X", "Y", "Z"];
const COLORS: [u32; 3] = [ACCENT, VIOLET_SOFT, AMBER_SOFT];

pub(super) struct Axes3D {
    pub min: Vec3,
    pub max: Vec3,
    pub labels: [(&'static str, String); 3],
}

impl Axes3D {
    pub fn description(&self) -> String {
        std::array::from_fn::<_, 3, _>(|i| {
            let (name, detail) = &self.labels[i];
            format!("{}: {name} {detail}", LETTERS[i])
        })
        .join(" · ")
    }

    fn ends(&self) -> [Vec3; 3] {
        [
            Vec3 {
                x: self.max.x,
                ..self.min
            },
            Vec3 {
                y: self.max.y,
                ..self.min
            },
            Vec3 {
                z: self.max.z,
                ..self.min
            },
        ]
    }

    // Paint the axes behind the data. Captions are canvas text, never extra mouse targets.
    pub fn paint_lines(
        &self,
        camera: &Camera3D,
        bounds: Bounds<Pixels>,
        opacity: f32,
        w: &mut Window,
    ) {
        let project = |p| {
            camera
                .project_px(
                    p,
                    bounds.origin,
                    bounds.size.width.into(),
                    bounds.size.height.into(),
                )
                .0
        };
        let origin = project(self.min);
        for (end, color) in self.ends().into_iter().zip(COLORS) {
            let mut path = PathBuilder::stroke(px(1.15));
            path.move_to(origin);
            path.line_to(project(end));
            if let Ok(path) = path.build() {
                w.paint_path(path, rgba_with_alpha(color, 0.68 * opacity));
            }
        }
    }

    pub fn paint_labels(
        &self,
        camera: &Camera3D,
        bounds: Bounds<Pixels>,
        marks: impl Iterator<Item = Bounds<f32>>,
        w: &mut Window,
        c: &mut App,
    ) {
        let width = f32::from(bounds.size.width);
        let height = f32::from(bounds.size.height);
        if width < 16. || height < 16. {
            return;
        }
        let project = |p| camera.project_local(p, width, height).0;
        // Place text beside the projected box. When zoomed past the edge, use
        // a free slot inside the plot and anchor to the visible part of the axis.
        let mut left = width;
        let mut right = 0_f32;
        for x in [self.min.x, self.max.x] {
            for y in [self.min.y, self.max.y] {
                for z in [self.min.z, self.max.z] {
                    let (u, _) = project(Vec3::new(x, y, z));
                    left = left.min(u);
                    right = right.max(u);
                }
            }
        }
        let plot = size(width, height);
        let start = project(self.min);
        let ends = self.ends().map(project);
        let anchors = ends.map(|end| visible_tip(start, end, plot));
        // Most views have clear side margins. Only compute mark extents when
        // zoom or a narrow viewport forces a caption inside the projected box.
        let marks = std::cell::LazyCell::new(|| marks.collect::<Vec<_>>());
        let blocked = |rect: Bounds<f32>| {
            anchors
                .iter()
                .flatten()
                .any(|p| rect.dilate(4.).contains(p))
                || (rect.right() >= left - 10.
                    && rect.left() <= right + 10.
                    && marks.iter().any(|area| rect.intersects(area)))
        };
        let mut placed = Vec::with_capacity(3);
        for (i, (x, y)) in ends.into_iter().enumerate() {
            let (name, detail) = &self.labels[i];
            let shape = |s: SharedString, font_size, color, weight| {
                let mut run = w.text_style().to_run(s.len());
                run.font.weight = weight;
                run.color = rgb(color).into();
                w.text_system().shape_line(s, px(font_size), &[run], None)
            };
            let title = shape(
                format!("{}  {name}", LETTERS[i]).into(),
                12.,
                COLORS[i],
                FontWeight::SEMIBOLD,
            );
            let note = shape(detail.clone().into(), 10.5, SUB, FontWeight::NORMAL);
            let label_width = f32::from(title.width().max(note.width())).ceil();
            let tip = anchors[i].unwrap_or(point(x, y));
            let label = label_bounds(plot, (left, right), tip, label_width, &placed, &blocked);
            let on_left = label.center().x < width * 0.5;
            placed.push(label);
            let origin = bounds.origin + point(px(label.left()), px(label.top()));
            let edge = if on_left {
                label.right() + 5.
            } else {
                label.left() - 5.
            };
            let edge = point(edge, label.center().y);
            let mut leader = PathBuilder::stroke(px(0.9)).dash_array(&[px(3.), px(3.)]);
            let (a, b) = if let Some(anchor) = anchors[i] {
                (edge, anchor)
            } else {
                // The whole axis is offscreen. Keep a small matching direction
                // indicator next to its caption instead of inventing a new endpoint.
                let delta = point(x - start.0, y - start.1);
                let mid = edge + point(if on_left { 13. } else { -13. }, 0.);
                let half = delta * (10. / delta.x.hypot(delta.y).max(1.));
                (mid - half, mid + half)
            };
            leader.move_to(bounds.origin + point(px(a.x), px(a.y)));
            leader.line_to(bounds.origin + point(px(b.x), px(b.y)));
            if let Ok(path) = leader.build() {
                w.paint_path(path, rgba_with_alpha(COLORS[i], 0.55));
            }
            paint_circle_quad(w, bounds.origin, b.x, b.y, 2.25, COLORS[i], 1.);
            w.paint_quad(fill(
                Bounds::new(origin, size(px(label_width), px(30.))).dilate(px(2.)),
                rgba_with_alpha(BG, 0.92),
            ));
            let align = if on_left {
                TextAlign::Right
            } else {
                TextAlign::Left
            };
            for (line, offset) in [(title, 0.), (note, 15.)] {
                let _ = line.paint(
                    origin + point(px(0.), px(offset)),
                    px(15.),
                    align,
                    Some(px(label_width)),
                    w,
                    c,
                );
            }
        }
    }
}

// Clip the projected segment from its positive end toward the origin.
fn visible_tip((ox, oy): (f32, f32), (x, y): (f32, f32), plot: Size<f32>) -> Option<Point<f32>> {
    let mut t = 0_f32;
    for (end, origin, span) in [(x, ox, plot.width), (y, oy, plot.height)] {
        let edge = end.clamp(5., span - 5.);
        if edge != end {
            if end == origin {
                return None;
            }
            t = t.max((edge - end) / (origin - end));
        }
    }
    let p = point(x + t * (ox - x), y + t * (oy - y));
    (t <= 1. && Bounds::new(point(0., 0.), plot).inset(4.).contains(&p)).then_some(p)
}

fn label_bounds(
    plot: Size<f32>,
    (left, right): (f32, f32),
    tip: Point<f32>,
    width: f32,
    placed: &[Bounds<f32>],
    blocked: &impl Fn(Bounds<f32>) -> bool,
) -> Bounds<f32> {
    let bottom = (plot.height - 38.).max(8.);
    let preferred = (tip.y - 15.).clamp(8., bottom);
    let mut fallback = None;
    let prefer_left = tip.x < plot.width * 0.5;
    for on_left in [prefer_left, !prefer_left] {
        let x = if on_left {
            left - width - 20.
        } else {
            right + 20.
        };
        let x = x.clamp(8., (plot.width - width - 8.).max(8.));
        // Search outwards from the projected endpoint, keeping labels disjoint
        // even when several axes project to exactly the same position.
        for step in 0..=(plot.height / 6.).ceil() as i32 {
            let offset = step as f32 * 6.;
            for top in [preferred + offset, preferred - offset] {
                if !(8. ..=bottom).contains(&top) {
                    continue;
                }
                let rect = Bounds::new(point(x, top), size(width, 30.));
                if placed.iter().any(|other| rect.dilate(5.).intersects(other)) {
                    continue;
                }
                fallback.get_or_insert(rect);
                if !blocked(rect.dilate(4.)) {
                    return rect;
                }
            }
        }
    }
    fallback.unwrap_or_else(|| Bounds::new(point(8., preferred), size(width, 30.)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn projected_tips_clip_at_the_plot_edge_without_moving_to_another_axis() {
        let plot = size(300., 230.);
        assert_eq!(
            visible_tip((50., 100.), (150., 100.), plot),
            Some(point(150., 100.))
        );
        assert_eq!(
            visible_tip((50., 100.), (400., 100.), plot),
            Some(point(295., 100.))
        );
        assert_eq!(visible_tip((50., -50.), (150., -10.), plot), None);
        assert_eq!(visible_tip((50., -50.), (50., -50.), plot), None);
    }

    #[core::prelude::v1::test]
    fn long_captions_fit_when_axes_overlap_or_zoom_past_a_narrow_view() {
        let plot = size(300., 230.);
        let mark = Bounds::new(point(0., 90.), size(300., 30.));
        for tip in [point(-200., -300.), point(150., 115.), point(600., 400.)] {
            let mut placed = Vec::new();
            for width in [155., 168., 181.] {
                let label = label_bounds(plot, (-100., 400.), tip, width, &placed, &|r| {
                    r.intersects(&mark)
                });
                assert!(label.left() >= 8. && label.right() <= plot.width - 8.);
                assert!(label.top() >= 8. && label.bottom() <= plot.height - 8.);
                assert!(!label.intersects(&mark));
                assert!(
                    placed
                        .iter()
                        .all(|other| !label.dilate(4.).intersects(other))
                );
                placed.push(label);
            }
        }
    }
}
