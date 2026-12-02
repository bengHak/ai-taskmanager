use super::*;

use std::collections::{BTreeMap, BTreeSet};

struct Node {
    id: String,
    name: String,
    phase: Phase,
    start: i64,
    end: Option<i64>,
    parents: Vec<String>,
}
fn nodes(s: &Session, id: &str, run: &Run) -> Vec<Node> {
    if run.spans.is_empty() {
        let marks: Vec<_> = s.marks.iter().filter(|m| m.run == id).collect();
        return marks
            .iter()
            .enumerate()
            .map(|(i, m)| Node {
                id: i.to_string(),
                name: m.phase.label().into(),
                phase: m.phase,
                start: m.at,
                end: marks.get(i + 1).map(|next| next.at),
                parents: vec![],
            })
            .collect();
    }
    let mut nodes: Vec<_> = run
        .spans
        .iter()
        .map(|(id, n)| Node {
            id: id.clone(),
            name: n.name.clone(),
            phase: n.phase,
            start: n.start,
            end: n.end,
            parents: n.parents.clone(),
        })
        .collect();
    nodes.sort_by_key(|n| n.start);
    nodes
}
// Dependencies come from the adapter. Incomplete or cyclic graphs retain their raw events.
fn layers(nodes: &[Node]) -> Vec<usize> {
    if nodes.iter().all(|n| n.parents.is_empty()) {
        return (0..nodes.len()).collect();
    }
    let mut assigned = BTreeMap::new();
    for _ in 0..nodes.len() {
        let before = assigned.len();
        for n in nodes {
            if assigned.contains_key(&n.id) {
                continue;
            }
            if let Some(parents) = n
                .parents
                .iter()
                .map(|p| assigned.get(p).copied())
                .collect::<Option<Vec<usize>>>()
            {
                assigned.insert(n.id.clone(), parents.iter().max().map_or(0, |i| i + 1));
            }
        }
        if before == assigned.len() {
            break;
        }
    }
    let tail = assigned.values().max().map_or(0, |n| n + 1);
    nodes
        .iter()
        .map(|n| assigned.get(&n.id).copied().unwrap_or(tail))
        .collect()
}
fn family(nodes: &[Node], focus: &str) -> BTreeSet<String> {
    let mut ancestors = BTreeSet::from([focus.to_string()]);
    let mut descendants = ancestors.clone();
    loop {
        let before = ancestors.len() + descendants.len();
        for n in nodes {
            if ancestors.contains(&n.id) {
                ancestors.extend(n.parents.iter().cloned());
            }
            if n.parents.iter().any(|p| descendants.contains(p)) {
                descendants.insert(n.id.clone());
            }
        }
        if before == ancestors.len() + descendants.len() {
            break;
        }
    }
    ancestors.extend(descendants);
    ancestors
}
impl Board {
    pub(super) fn graph(&self, s: &Session, id: &str, r: &Run, c: &Context<Self>) -> Div {
        let nodes = nodes(s, id, r);
        let columns = layers(&nodes);
        let mut ranks = BTreeMap::new();
        let mut positions = BTreeMap::new();
        for (n, col) in nodes.iter().zip(columns.iter()) {
            let row = ranks.entry(*col).or_insert(0);
            positions.insert(
                n.id.clone(),
                (12. + *col as f32 * 170., 16. + *row as f32 * 75.),
            );
            *row += 1;
        }
        let focus = self
            .pinned
            .as_ref()
            .or(self.hovered.as_ref())
            .filter(|(run, _)| run == id)
            .map(|(_, n)| n);
        let active = focus.map(|n| family(&nodes, n));
        let width = columns
            .iter()
            .max()
            .map_or(160., |i| (*i + 1) as f32 * 170. + 10.);
        let height = *ranks.values().max().unwrap_or(&1) as f32 * 75. + 25.;
        let mut edges = Vec::new();
        for n in &nodes {
            let (x, y) = positions[&n.id];
            for parent in &n.parents {
                if let Some(&(a, b)) = positions.get(parent) {
                    edges.push((
                        a + 140.,
                        b + 25.,
                        x,
                        y + 25.,
                        active
                            .as_ref()
                            .is_none_or(|f| f.contains(&n.id) && f.contains(parent)),
                    ));
                }
            }
        }
        let mut drawing = div()
            .relative()
            .w(px(width))
            .h(px(height))
            .flex_none()
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        for &(a, b, x, y, lit) in &edges {
                            let p = |x, y| point(bounds.left() + px(x), bounds.top() + px(y));
                            let mut path = PathBuilder::stroke(px(1.5));
                            path.move_to(p(a, b));
                            path.cubic_bezier_to(p(x, y), p((x + a) / 2., b), p((x + a) / 2., y));
                            path.move_to(p(x - 5., y - 3.));
                            path.line_to(p(x, y));
                            path.line_to(p(x - 5., y + 3.));
                            if let Ok(path) = path.build() {
                                w.paint_path(path, rgb(if lit { ACCENT } else { LINE }));
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            );
        let live = self.status.is_none() && s.connected();
        let sampled = if live { now() } else { s.last.min(now()) };
        let longest = nodes
            .iter()
            .filter_map(|n| n.end.map(|end| (end - n.start, n)))
            .max_by_key(|(duration, _)| *duration);
        let scale = nodes
            .iter()
            .map(|n| n.end.unwrap_or(sampled) - n.start)
            .max()
            .unwrap_or(1)
            .max(1);
        for n in &nodes {
            let (x, y) = positions[&n.id];
            let k = (id.to_string(), n.id.clone());
            let hover = k.clone();
            let lit = active.as_ref().is_none_or(|f| f.contains(&n.id));
            let selected = focus == Some(&n.id);
            let color = if lit { tone(n.phase) } else { MUTED };
            drawing = drawing.child(
                control(
                    format!("node-{id}-{}", n.id),
                    n.name.clone(),
                    selected,
                    c,
                    move |b, _, _| {
                        b.pinned = if b.pinned.as_ref() == Some(&k) {
                            None
                        } else {
                            Some(k.clone())
                        };
                    },
                )
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(140.))
                .h(px(50.))
                .px(px(8.))
                .items_start()
                .justify_center()
                .flex_col()
                .gap(px(3.))
                .border_color(rgb(if selected { ACCENT } else { LINE }))
                .bg(if selected {
                    rgb(SELECTED)
                } else if lit {
                    wash(color)
                } else {
                    rgb(SURFACE)
                })
                .child(
                    row()
                        .w_full()
                        .gap(px(5.))
                        .child(glyph(
                            if matches!(n.phase, Phase::Failed | Phase::Interrupted) {
                                "circle-x"
                            } else if n.end.is_some() {
                                "circle-check"
                            } else {
                                "activity"
                            },
                            color,
                            12.,
                        ))
                        .child(
                            txt(n.name.clone(), 13., if lit { TEXT } else { SUB })
                                .flex_1()
                                .truncate(),
                        ),
                )
                .child(txt(elapsed(n.end.unwrap_or(sampled) - n.start), 11., color))
                .child(
                    div().w_full().h(px(2.)).bg(rgb(LINE)).child(
                        div()
                            .h_full()
                            .w(relative(
                                ((n.end.unwrap_or(sampled) - n.start) as f32 / scale as f32)
                                    .clamp(0., 1.),
                            ))
                            .bg(rgb(color)),
                    ),
                )
                .on_hover(c.listener(move |b, on: &bool, _, c| {
                    if *on {
                        b.hovered = Some(hover.clone());
                    } else if b.hovered.as_ref() == Some(&hover) {
                        b.hovered = None;
                    }
                    c.notify();
                }))
                .tooltip(tip(n.name.clone())),
            );
        }
        let mut panel = col()
            .child(
                row()
                    .flex_wrap()
                    .child(txt(format!("요청 {}", r.request), 12., SUB))
                    .when_some(longest, |bar, (ms, n)| {
                        bar.child(txt(
                            format!("가장 긴 완료 단계   {} · {}", n.name, elapsed(ms)),
                            12.,
                            VIOLET,
                        ))
                    })
                    .when(width > 720., |bar| {
                        bar.child(div().flex_1())
                            .child(glyph("chevron-right", MUTED, 13.))
                            .child(txt("가로로 이동", 11., MUTED))
                    }),
            )
            .child(
                div()
                    .id(format!("graph-{id}"))
                    .overflow_x_scroll()
                    .bg(rgb(BG))
                    .rounded(px(8.))
                    .w_full()
                    .child(drawing),
            );
        if let Some(n) = nodes.iter().find(|n| focus == Some(&n.id)) {
            panel = panel.child(
                row()
                    .flex_wrap()
                    .bg(rgb(RAISED))
                    .rounded(px(7.))
                    .p(px(9.))
                    .child(txt(n.name.clone(), 13., TEXT))
                    .child(txt(
                        format!(
                            "시작 {}  ·  종료 {}  ·  경과 {}",
                            clock(n.start),
                            n.end.map_or_else(
                                || if live {
                                    "진행 중".into()
                                } else {
                                    "관측 종료".into()
                                },
                                clock
                            ),
                            elapsed(n.end.unwrap_or(sampled) - n.start)
                        ),
                        12.,
                        SUB,
                    ))
                    .when(self.pinned.is_some(), |p| {
                        p.child(txt("고정됨 · Esc 해제", 12., VIOLET))
                    }),
            );
        }
        panel
    }
}

#[cfg(test)]
mod tests {
    use super::{Node, Phase, family, layers};
    #[test]
    fn focus_follows_dependencies_and_leaves_sibling_dimmed() {
        let node = |id: &str, parents: &[&str]| Node {
            id: id.into(),
            name: id.into(),
            phase: Phase::Tool,
            start: 0,
            end: None,
            parents: parents.iter().map(|p| p.to_string()).collect(),
        };
        let nodes = vec![
            node("scan", &[]),
            node("code", &["scan"]),
            node("docs", &["scan"]),
            node("merge", &["code", "docs"]),
        ];
        assert_eq!(layers(&nodes), vec![0, 1, 1, 2]);
        assert_eq!(
            family(&nodes, "code"),
            ["scan", "code", "merge"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
    }
}
