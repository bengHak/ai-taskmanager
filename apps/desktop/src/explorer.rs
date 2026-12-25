use super::*;

pub(super) struct ExplorerRow<'a> {
    pub session: &'a Session,
    pub depth: usize,
    pub last_sibling: bool,
    pub child_count: usize,
    pub total_children: usize,
    pub open: bool,
    pub context_only: bool,
    pub hidden_attention: usize,
}

impl ExplorerRow<'_> {
    pub(super) fn key(&self) -> Key {
        (self.session.source.clone(), self.session.id.clone())
    }
}

fn outline_core<'a, T: std::borrow::Borrow<Session>>(
    sessions: &'a [T],
    lookup: impl Fn(&str, &str) -> Option<usize>,
    matching: impl IntoIterator<Item = &'a Session>,
    collapsed: &BTreeSet<Key>,
    reveal: bool,
    attention: impl Fn(&Session) -> bool,
) -> Vec<ExplorerRow<'a>> {
    let mut parents: Vec<_> = sessions
        .iter()
        .map(|s| {
            let s = s.borrow();
            s.parent_id()
                .and_then(|id| lookup(&s.source, id))
                .filter(|&i| monitor::project_key(sessions[i].borrow()) == monitor::project_key(s))
        })
        .collect();
    let mut roots = vec![None; sessions.len()];
    let mut visiting = vec![false; sessions.len()];
    for first in 0..sessions.len() {
        let mut path = Vec::new();
        let mut i = first;
        let root = loop {
            if let Some(root) = roots[i] {
                break root;
            }
            visiting[i] = true;
            path.push(i);
            match parents[i] {
                Some(parent) if !visiting[parent] => i = parent,
                _ => {
                    // An incomplete or cyclic observation has a visible root.
                    parents[i] = None;
                    break i;
                }
            }
        };
        for i in path {
            roots[i] = Some(root);
            visiting[i] = false;
        }
    }

    let mut included = vec![false; sessions.len()];
    let mut matches = vec![false; sessions.len()];
    let mut included_roots = vec![false; sessions.len()];
    let mut order = Vec::new();
    let mut root_order = Vec::new();
    for s in matching {
        let Some(i) = lookup(&s.source, &s.id) else {
            continue;
        };
        matches[i] = true;
        order.push(i);
        if let Some(root) = roots[i]
            && !std::mem::replace(&mut included_roots[root], true)
        {
            root_order.push(root);
        }
        let mut ancestor = Some(i);
        while let Some(j) = ancestor {
            if std::mem::replace(&mut included[j], true) {
                break;
            }
            ancestor = parents[j];
        }
    }
    order.extend((0..sessions.len()).filter(|&i| included[i] && !matches[i]));
    let mut children = vec![Vec::new(); sessions.len()];
    let mut total_children = vec![0; sessions.len()];
    for &parent in parents.iter().flatten() {
        total_children[parent] += 1;
    }
    for i in order {
        if let Some(parent) = parents[i] {
            children[parent].push(i);
        }
    }

    // Traverse every included node once so collapsed parents can report pending descendants.
    let mut all = Vec::with_capacity(sessions.len());
    let mut stack: Vec<_> = root_order
        .into_iter()
        .rev()
        .map(|i| (i, 0, false))
        .collect();
    while let Some((i, depth, last)) = stack.pop() {
        all.push((i, depth, last));
        stack.extend(
            children[i]
                .iter()
                .enumerate()
                .rev()
                .map(|(position, &child)| (child, depth + 1, position + 1 == children[i].len())),
        );
    }
    let mut pending = vec![0; sessions.len()];
    for &(i, _, _) in all.iter().rev() {
        if let Some(parent) = parents[i] {
            pending[parent] +=
                pending[i] + usize::from(matches[i] && attention(sessions[i].borrow()));
        }
    }
    let mut hidden_below = None;
    all.into_iter()
        .filter_map(|(i, depth, last_sibling)| {
            if hidden_below.is_some_and(|parent_depth| depth > parent_depth) {
                return None;
            }
            let s = sessions[i].borrow();
            let open = reveal
                || collapsed.is_empty()
                || children[i].is_empty()
                || !collapsed.contains(&(s.source.clone(), s.id.clone()));
            hidden_below = (!open).then_some(depth);
            Some(ExplorerRow {
                session: s,
                depth,
                last_sibling,
                child_count: children[i].len(),
                total_children: total_children[i],
                open,
                context_only: !matches[i],
                hidden_attention: if open { 0 } else { pending[i] },
            })
        })
        .collect()
}

pub(super) fn outline_indexed<'a>(
    data: &'a feed::FeedSnapshot,
    matching: impl IntoIterator<Item = &'a Session>,
    collapsed: &BTreeSet<Key>,
    reveal: bool,
    attention: impl Fn(&Session) -> bool,
) -> Vec<ExplorerRow<'a>> {
    outline_core(
        data.sessions.as_slice(),
        |source, id| {
            data.session_index
                .get(source)
                .and_then(|m| m.get(id))
                .copied()
        },
        matching,
        collapsed,
        reveal,
        attention,
    )
}

#[cfg(test)]
pub(super) fn outline<'a>(
    sessions: &'a [Session],
    matching: impl IntoIterator<Item = &'a Session>,
    collapsed: &BTreeSet<Key>,
    reveal: bool,
    attention: impl Fn(&Session) -> bool,
) -> Vec<ExplorerRow<'a>> {
    let index: std::collections::HashMap<(&str, &str), usize> = sessions
        .iter()
        .enumerate()
        .map(|(i, s)| ((s.source.as_str(), s.id.as_str()), i))
        .collect();
    outline_core(
        sessions,
        |source, id| index.get(&(source, id)).copied(),
        matching,
        collapsed,
        reveal,
        attention,
    )
}

#[cfg(test)]
mod tests {
    use super::outline;
    use aitm::Session;
    use std::collections::BTreeSet;

    fn session(source: &str, id: &str, parent: Option<&str>) -> Session {
        Session {
            source: source.into(),
            id: id.into(),
            local: parent.map(|id| aitm::telemetry::LocalDetails {
                parent_session_id: Some(id.into()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn filtered_child_keeps_its_parent_and_reveals_collapsed_matches() {
        let sessions = [
            session("Codex", "root", None),
            session("Codex", "child", Some("root")),
            session("Other", "child", Some("root")),
            session("Codex", "other-child", Some("root")),
        ];
        let collapsed = BTreeSet::from([("Codex".into(), "root".into())]);
        let rows = outline(
            &sessions,
            [&sessions[1], &sessions[2]],
            &collapsed,
            true,
            |_| true,
        );
        assert_eq!(rows.iter().map(|r| r.depth).collect::<Vec<_>>(), [0, 1, 0]);
        assert!(rows[0].context_only);
        assert_eq!((rows[0].child_count, rows[0].total_children), (1, 2));
        assert!(!rows[2].context_only);
        let rows = outline(&sessions, &sessions, &collapsed, false, |_| true);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].hidden_attention, 2);
    }

    #[test]
    fn cyclic_parent_metadata_keeps_each_session_visible_once() {
        let sessions = [
            session("Codex", "first", Some("second")),
            session("Codex", "second", Some("first")),
            session("Codex", "third", Some("missing")),
        ];
        let rows = outline(&sessions, &sessions, &BTreeSet::new(), false, |_| false);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows.iter().map(|r| r.depth).collect::<Vec<_>>(), [0, 1, 0]);
    }
}
