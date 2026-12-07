use super::*;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

pub(super) struct Node {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) phase: Phase,
    pub(super) start: i64,
    pub(super) end: Option<i64>,
    pub(super) parents: Vec<String>,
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
pub(super) fn layers(nodes: &[Node]) -> Vec<usize> {
    if nodes.iter().all(|n| n.parents.is_empty()) {
        return (0..nodes.len()).collect();
    }
    let n = nodes.len();
    let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(n);
    for (i, node) in nodes.iter().enumerate() {
        id_to_idx.entry(node.id.as_str()).or_insert(i);
    }
    let mut in_degree = vec![0usize; n];
    let mut missing_parent = vec![false; n];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, node) in nodes.iter().enumerate() {
        for p in &node.parents {
            if let Some(&pi) = id_to_idx.get(p.as_str()) {
                children[pi].push(i);
                in_degree[i] += 1;
            } else {
                missing_parent[i] = true;
            }
        }
    }
    let mut depth = vec![0usize; n];
    let mut assigned = vec![None::<usize>; n];
    let mut queue = VecDeque::new();
    for i in 0..n {
        if in_degree[i] == 0 && !missing_parent[i] {
            assigned[i] = Some(0);
            queue.push_back(i);
        }
    }
    let mut max_assigned: Option<usize> = None;
    while let Some(u) = queue.pop_front() {
        let d = depth[u];
        max_assigned = Some(max_assigned.map_or(d, |cur| cur.max(d)));
        let next_d = d + 1;
        for &v in &children[u] {
            if next_d > depth[v] {
                depth[v] = next_d;
            }
            in_degree[v] -= 1;
            if in_degree[v] == 0 && !missing_parent[v] {
                assigned[v] = Some(depth[v]);
                queue.push_back(v);
            }
        }
    }
    let tail = max_assigned.map_or(0, |d| d + 1);
    assigned
        .into_iter()
        .map(|slot| slot.unwrap_or(tail))
        .collect()
}
pub(super) fn family(nodes: &[Node], focus: &str) -> BTreeSet<String> {
    let n = nodes.len();
    let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(n);
    let mut children_by_parent: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, node) in nodes.iter().enumerate() {
        id_to_idx.entry(node.id.as_str()).or_insert(i);
        for p in &node.parents {
            children_by_parent.entry(p.as_str()).or_default().push(i);
        }
    }
    let mut result = BTreeSet::from([focus.to_string()]);

    let mut anc_visited = vec![false; n];
    let mut stack = Vec::new();
    if let Some(&start) = id_to_idx.get(focus) {
        anc_visited[start] = true;
        stack.push(start);
    }
    while let Some(u) = stack.pop() {
        for p in &nodes[u].parents {
            result.insert(p.clone());
            if let Some(&pi) = id_to_idx.get(p.as_str())
                && !anc_visited[pi]
            {
                anc_visited[pi] = true;
                stack.push(pi);
            }
        }
    }

    let mut desc_visited = vec![false; n];
    if let Some(kids) = children_by_parent.get(focus) {
        for &kid in kids {
            if !desc_visited[kid] {
                desc_visited[kid] = true;
                stack.push(kid);
            }
        }
    }
    while let Some(u) = stack.pop() {
        result.insert(nodes[u].id.clone());
        if let Some(kids) = children_by_parent.get(nodes[u].id.as_str()) {
            for &kid in kids {
                if !desc_visited[kid] {
                    desc_visited[kid] = true;
                    stack.push(kid);
                }
            }
        }
    }
    result
}
impl Board {
    pub(super) fn graph(&self, s: &Session, id: &str, r: &Run, c: &Context<Self>) -> Div {
        let nodes = nodes(s, id, r);
        let columns = layers(&nodes);
        let mut ranks = BTreeMap::new();
        let mut positions = Vec::with_capacity(nodes.len());
        let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(nodes.len());
        for (i, (n, col)) in nodes.iter().zip(columns.iter()).enumerate() {
            let row = ranks.entry(*col).or_insert(0);
            positions.push((12. + *col as f32 * 170., 16. + *row as f32 * 75.));
            id_to_idx.entry(n.id.as_str()).or_insert(i);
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
        for (i, n) in nodes.iter().enumerate() {
            let (x, y) = positions[i];
            for parent in &n.parents {
                if let Some(&pi) = id_to_idx.get(parent.as_str()) {
                    let (a, b) = positions[pi];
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
        for (i, n) in nodes.iter().enumerate() {
            let (x, y) = positions[i];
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
                    .child(txt(
                        format!("{} {}", t("요청", "Request"), r.request),
                        12.,
                        SUB,
                    ))
                    .when_some(longest, |bar, (ms, n)| {
                        bar.child(txt(
                            format!(
                                "{}   {} · {}",
                                t("가장 긴 완료 단계", "Longest completed step"),
                                n.name,
                                elapsed(ms)
                            ),
                            12.,
                            VIOLET,
                        ))
                    })
                    .when(width > 720., |bar| {
                        bar.child(div().flex_1())
                            .child(glyph("chevron-right", MUTED, 13.))
                            .child(txt(t("가로로 이동", "Scroll horizontally"), 11., MUTED))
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
                            "{} {}  ·  {} {}  ·  {} {}",
                            t("시작", "Start"),
                            clock(n.start),
                            t("종료", "End"),
                            n.end.map_or_else(
                                || if live {
                                    t("진행 중", "Running").into()
                                } else {
                                    t("관측 종료", "Observation ended").into()
                                },
                                clock
                            ),
                            t("경과", "Elapsed"),
                            elapsed(n.end.unwrap_or(sampled) - n.start)
                        ),
                        12.,
                        SUB,
                    ))
                    .when(self.pinned.is_some(), |p| {
                        p.child(txt(
                            t("고정됨 · Esc 해제", "Pinned · Esc to clear"),
                            12.,
                            VIOLET,
                        ))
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

    #[test]
    fn layers_and_family_handle_cycles_missing_parents_and_duplicates() {
        let node = |id: &str, parents: &[&str]| Node {
            id: id.into(),
            name: id.into(),
            phase: Phase::Tool,
            start: 0,
            end: None,
            parents: parents.iter().map(|p| p.to_string()).collect(),
        };
        let nodes = vec![
            node("root", &[]),
            node("dup", &["root", "root"]),
            node("cyc-a", &["cyc-b"]),
            node("cyc-b", &["cyc-a"]),
            node("orphan", &["ghost"]),
        ];
        // root -> 0, dup -> 1; cyc-a, cyc-b, orphan fall into tail -> 2.
        assert_eq!(layers(&nodes), vec![0, 1, 2, 2, 2]);
        assert_eq!(
            family(&nodes, "cyc-a"),
            ["cyc-a", "cyc-b"].into_iter().map(str::to_owned).collect()
        );
        assert_eq!(
            family(&nodes, "orphan"),
            ["ghost", "orphan"].into_iter().map(str::to_owned).collect()
        );
        assert_eq!(
            family(&nodes, "ghost"),
            ["ghost", "orphan"].into_iter().map(str::to_owned).collect()
        );
    }
}
