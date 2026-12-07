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
    pub(super) fn graph(
        &self,
        s: &Session,
        id: &str,
        r: &Run,
        embedded: bool,
        c: &Context<Self>,
    ) -> Div {
        let nodes = nodes(s, id, r);
        let columns = layers(&nodes);
        let max_col = columns.iter().max().copied().unwrap_or(0);
        let compact_dag = embedded && max_col >= 5;
        let node_w: f32 = if compact_dag { 132. } else { 144. };
        let node_h: f32 = 62.;
        let col_pitch: f32 = if compact_dag { 158. } else { 180. };
        let row_pitch: f32 = 78.;
        let pad_x: f32 = if compact_dag { 12. } else { 16. };
        let pad_y: f32 = 16.;

        let mut col_counts: BTreeMap<usize, usize> = BTreeMap::new();
        for &col in &columns {
            *col_counts.entry(col).or_insert(0) += 1;
        }
        let max_rows = col_counts.values().max().copied().unwrap_or(1);
        let row_gap = row_pitch - node_h;
        let height =
            max_rows as f32 * node_h + max_rows.saturating_sub(1) as f32 * row_gap + pad_y * 2.;
        let width = columns.iter().max().map_or(node_w + pad_x * 2., |i| {
            pad_x * 2. + *i as f32 * col_pitch + node_w
        });

        let mut ranks: BTreeMap<usize, usize> = BTreeMap::new();
        let mut positions = Vec::with_capacity(nodes.len());
        let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(nodes.len());
        for (i, (n, &col)) in nodes.iter().zip(columns.iter()).enumerate() {
            let count = col_counts[&col];
            let col_h = count as f32 * node_h + count.saturating_sub(1) as f32 * row_gap;
            let y_offset = ((height - col_h) / 2.).max(pad_y);
            let row = ranks.entry(col).or_insert(0);
            positions.push((
                pad_x + col as f32 * col_pitch,
                y_offset + *row as f32 * row_pitch,
            ));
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
        let mut edges = Vec::new();
        for (i, n) in nodes.iter().enumerate() {
            let (x, y) = positions[i];
            for parent in &n.parents {
                if let Some(&pi) = id_to_idx.get(parent.as_str()) {
                    let (a, b) = positions[pi];
                    let color = if let Some(ref f) = active {
                        if f.contains(&n.id) && f.contains(parent) {
                            ACCENT
                        } else {
                            BORDER_SUBTLE
                        }
                    } else if matches!(n.phase, Phase::Waiting | Phase::Blocked) {
                        AMBER
                    } else if matches!(n.phase, Phase::Failed | Phase::Gap | Phase::Interrupted) {
                        RED
                    } else {
                        EDGE_IDLE
                    };
                    let width_px = if color == AMBER || color == ACCENT || color == RED {
                        2.2
                    } else {
                        1.9
                    };
                    edges.push((
                        a + node_w,
                        b + node_h / 2.,
                        x,
                        y + node_h / 2.,
                        color,
                        width_px,
                    ));
                }
            }
        }
        // When a run only has observed phase marks (no causal span parent IDs),
        // draw subtle chronological connectors between consecutive observed phases.
        if edges.is_empty() && nodes.len() > 1 {
            for i in 1..nodes.len() {
                let (a, b) = positions[i - 1];
                let (x, y) = positions[i];
                let color = if matches!(nodes[i].phase, Phase::Waiting | Phase::Blocked) {
                    AMBER
                } else if matches!(
                    nodes[i].phase,
                    Phase::Failed | Phase::Gap | Phase::Interrupted
                ) {
                    RED
                } else {
                    BORDER_NODE
                };
                edges.push((a + node_w, b + node_h / 2., x, y + node_h / 2., color, 1.6));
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
                        for &(a, b, x, y, color, stroke_w) in &edges {
                            let p = |x, y| point(bounds.left() + px(x), bounds.top() + px(y));
                            let mut path = PathBuilder::stroke(px(stroke_w));
                            path.move_to(p(a, b));
                            path.cubic_bezier_to(p(x, y), p((x + a) / 2., b), p((x + a) / 2., y));
                            if let Ok(path) = path.build() {
                                w.paint_path(path, rgb(color));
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
        for (i, n) in nodes.iter().enumerate() {
            let (x, y) = positions[i];
            let k = (id.to_string(), n.id.clone());
            let hover = k.clone();
            let lit = active.as_ref().is_none_or(|f| f.contains(&n.id));
            let selected = focus == Some(&n.id);
            let is_waiting = matches!(n.phase, Phase::Waiting | Phase::Blocked);
            let is_failed = matches!(n.phase, Phase::Failed | Phase::Gap | Phase::Interrupted);
            let accent_color = if lit { tone(n.phase) } else { DIM };
            let (node_bg, node_border, title_color, sub_color) = if selected {
                (rgb(SELECTED), rgb(ACCENT), TEXT, ACCENT)
            } else if !lit {
                (rgb(SURFACE_DIM), rgb(BORDER_SUBTLE), MUTED, DIM)
            } else if is_waiting {
                (tint(AMBER, 0.13), rgb(AMBER), AMBER_SOFT, AMBER)
            } else if is_failed {
                (tint(RED, 0.13), rgb(RED), RED_SOFT, RED)
            } else {
                (rgb(BG), rgb(BORDER_NODE), TEXT, PROMPT)
            };
            drawing = drawing.child(
                raw_control(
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
                .relative()
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(node_w))
                .h(px(node_h))
                .px(px(if compact_dag { 10. } else { 12. }))
                .py(px(9.))
                .pb(px(11.))
                .rounded(px(10.))
                .overflow_hidden()
                .items_start()
                .justify_center()
                .flex_col()
                .gap(px(3.))
                .border_1()
                .border_color(node_border)
                .bg(node_bg)
                .when(!lit, |el| el.opacity(0.5))
                .hover(move |el| {
                    if selected {
                        el.bg(rgb(SELECTED)).border_color(rgb(ACCENT))
                    } else {
                        el.border_color(rgb(accent_color))
                    }
                })
                .child(
                    txt(
                        n.name.clone(),
                        if compact_dag { 12.5 } else { 13. },
                        title_color,
                    )
                    .font_weight(FontWeight::SEMIBOLD)
                    .w_full()
                    .min_w_0()
                    .truncate(),
                )
                .child(
                    mono(
                        {
                            let dur = n.end.unwrap_or(sampled) - n.start;
                            if dur > 0 {
                                elapsed(dur)
                            } else {
                                clock(n.start)
                            }
                        },
                        11.5,
                        sub_color,
                    )
                    .w_full()
                    .truncate(),
                )
                .child(
                    div()
                        .absolute()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .h(px(3.))
                        .bg(rgb(accent_color)),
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
        let mut container = col().gap(px(10.));
        if !embedded {
            container = container
                .p(px(16.))
                .rounded(px(14.))
                .bg(rgb(SURFACE))
                .border_1()
                .border_color(rgb(BORDER_CARD))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(10.))
                        .child(glyph("git-branch", ACCENT, 15.))
                        .child(
                            mono(format!("{} {}", t("요청", "Request"), r.request), 12., SUB)
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                        .when_some(longest, |bar, (ms, n)| {
                            bar.child(
                                row()
                                    .px(px(8.))
                                    .py(px(2.))
                                    .rounded(px(6.))
                                    .bg(tint(VIOLET, 0.14))
                                    .child(mono(
                                        format!(
                                            "{} · {} ({})",
                                            t("가장 긴 완료 단계", "Longest step"),
                                            n.name,
                                            elapsed(ms)
                                        ),
                                        11.5,
                                        VIOLET_SOFT,
                                    )),
                            )
                        })
                        .when(width > 720., |bar| {
                            bar.child(div().flex_1())
                                .child(glyph("chevron-right", MUTED, 13.))
                                .child(txt(t("가로로 이동", "Scroll horizontally"), 11., MUTED))
                        }),
                );
        }
        container = container.child(
            div()
                .id(format!("graph-{id}"))
                .overflow_x_scroll()
                .bg(rgb(if embedded { SURFACE } else { BG }))
                .when(!embedded, |d| {
                    d.rounded(px(10.))
                        .border_1()
                        .border_color(rgb(BORDER_SUBTLE))
                })
                .w_full()
                .child(drawing),
        );
        if let Some(n) = nodes.iter().find(|n| focus == Some(&n.id)) {
            container = container.child(
                row()
                    .flex_wrap()
                    .gap(px(10.))
                    .bg(rgb(BG))
                    .border_1()
                    .border_color(rgb(LINE))
                    .rounded(px(9.))
                    .px(px(12.))
                    .py(px(8.))
                    .child(txt(n.name.clone(), 12.5, TEXT).font_weight(FontWeight::SEMIBOLD))
                    .child(mono(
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
                        11.5,
                        SUB,
                    ))
                    .when(self.pinned.is_some(), |p| {
                        p.child(div().flex_1()).child(
                            txt(
                                t("고정됨 · Esc 해제", "Pinned · Esc to clear"),
                                11.5,
                                ACCENT,
                            )
                            .font_weight(FontWeight::SEMIBOLD),
                        )
                    }),
            );
        }
        container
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
