//! Virtualize a run inside an ordinary GPUI scroll container. Keeping the native
//! viewport lets variable-height siblings (drawers, coverage notes) participate
//! in normal layout, hit testing, clipping and nested wheel dispatch.
use super::*;
use std::ops::Range;

#[cfg(test)]
thread_local! { pub(crate) static GENERATED: std::cell::Cell<usize> = const {std::cell::Cell::new(0)}; }

const OVERSCAN: usize = 2;

fn first_after(range: Range<usize>, y: f32, top: &impl Fn(usize) -> f32) -> usize {
    let (mut lo, mut hi) = (range.start, range.end);
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if top(mid + 1) <= y {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

/// `top` gives the cumulative height before each row, including the end
/// sentinel. Compute the slice *after* GPUI clamps the scroll position, so a
/// large trackpad delta or a resize never draws a stale or empty window.
pub(super) fn rows(
    c: &Context<Board>,
    range: Range<usize>,
    top: impl Fn(usize) -> f32 + 'static,
    build: impl FnOnce(&mut Board, Range<usize>, &mut Context<Board>) -> Div + 'static,
) -> impl IntoElement {
    let view = c.entity();
    let start = top(range.start);
    let height = top(range.end) - start;
    canvas(
        move |bounds, w, c| {
            let clip = w.content_mask().bounds.intersect(&bounds);
            if clip.is_empty() {
                return None;
            }
            let from = start + f32::from(clip.top() - bounds.top());
            let to = start + f32::from(clip.bottom() - bounds.top());
            let first = first_after(range.clone(), from, &top)
                .saturating_sub(OVERSCAN)
                .max(range.start);
            let end = (first_after(first..range.end, to, &top) + 1 + OVERSCAN).min(range.end);
            #[cfg(test)]
            GENERATED.set(GENERATED.get() + end - first);
            let mut visible = view
                .update(c, |b, c| build(b, first..end, c))
                .into_any_element();
            let origin = bounds.origin + point(px(0.), px(top(first) - start));
            visible.prepaint_as_root(
                origin,
                size(bounds.size.width.into(), AvailableSpace::MinContent),
                w,
                c,
            );
            Some(visible)
        },
        |_, visible, w, c| {
            if let Some(mut visible) = visible {
                visible.paint(w, c);
            }
        },
    )
    .flex_none()
    .w_full()
    .h(px(height))
}

pub(super) fn scroll_key(handle: &ScrollHandle, key: &str) -> bool {
    let page = (handle.bounds().size.height - px(32.)).max(px(32.));
    let y = handle.offset().y;
    let bottom = -handle.max_offset().y;
    let next = match key {
        "home" => px(0.),
        "end" => bottom,
        "pagedown" => y - page,
        "pageup" => y + page,
        "down" | "j" => y - px(32.),
        "up" | "k" => y + px(32.),
        _ => return false,
    };
    handle.set_offset(point(px(0.), next.clamp(bottom, px(0.))));
    true
}
