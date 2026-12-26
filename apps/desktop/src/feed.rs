use super::*;
use std::collections::{HashMap, HashSet};

pub(super) type PromptMap = BTreeMap<String, BTreeMap<String, aitm::prompt::PromptPreview>>;
pub(super) type SessionIndex = HashMap<String, HashMap<String, usize>>;

/// Immutable desktop snapshot view sharing individual `Session` projections via `Rc`
/// and maintaining O(1) lookup indexes so empty or single-session delta polls avoid
/// deep-cloning unchanged sessions and render paths avoid O(N^2) scans.
#[derive(Clone, Default)]
pub(super) struct FeedSnapshot {
    pub sessions: Rc<Vec<Rc<Session>>>,
    pub session_index: Rc<SessionIndex>,
    pub paused: Vec<String>,
    pub paused_set: Rc<HashSet<String>>,
    pub services: Vec<aitm::Service>,
    pub processes: Vec<aitm::Dedicated>,
    pub resources: Vec<aitm::Resource>,
    pub cpu: f32,
    pub memory: u64,
    pub total: u64,
    pub sessions_rev: u64,
}

fn build_session_index(sessions: &[Rc<Session>]) -> SessionIndex {
    let mut index: SessionIndex = HashMap::new();
    for (i, s) in sessions.iter().enumerate() {
        index
            .entry(s.source.clone())
            .or_default()
            .insert(s.id.clone(), i);
    }
    index
}

fn build_paused_set(paused: &[String]) -> HashSet<String> {
    paused.iter().cloned().collect()
}

fn same_metrics(prev: &FeedSnapshot, next: &Snapshot) -> bool {
    if prev.cpu.to_bits() != next.cpu.to_bits()
        || prev.memory != next.memory
        || prev.total != next.total
        || prev.paused != next.paused
        || prev.services.len() != next.services.len()
        || prev.resources.len() != next.resources.len()
        || prev.processes.len() != next.processes.len()
    {
        return false;
    }
    let services_same = prev.services.iter().zip(&next.services).all(|(a, b)| {
        a.name == b.name
            && a.source == b.source
            && a.connected == b.connected
            && a.sessions == b.sessions
            && a.at == b.at
    });
    if !services_same {
        return false;
    }
    let resources_same = prev.resources.iter().zip(&next.resources).all(|(a, b)| {
        a.name == b.name
            && a.count == b.count
            && a.memory == b.memory
            && a.cpu.map(f32::to_bits) == b.cpu.map(f32::to_bits)
            && a.history.len() == b.history.len()
            && a.history.last().map(|(t, _, _)| *t) == b.history.last().map(|(t, _, _)| *t)
    });
    if !resources_same {
        return false;
    }
    prev.processes.iter().zip(&next.processes).all(|(a, b)| {
        a.source == b.source
            && a.session == b.session
            && a.usage.name == b.usage.name
            && a.usage.memory == b.usage.memory
            && a.usage.cpu.map(f32::to_bits) == b.usage.cpu.map(f32::to_bits)
            && a.usage.history.len() == b.usage.history.len()
            && a.usage.history.last().map(|(t, _, _)| *t)
                == b.usage.history.last().map(|(t, _, _)| *t)
    })
}

impl FeedSnapshot {
    #[cfg(test)]
    pub fn from_snapshot(snap: Snapshot) -> Self {
        let sessions: Vec<Rc<Session>> = snap.sessions.into_iter().map(Rc::new).collect();
        let session_index = Rc::new(build_session_index(&sessions));
        let paused_set = Rc::new(build_paused_set(&snap.paused));
        Self {
            sessions: Rc::new(sessions),
            session_index,
            paused: snap.paused,
            paused_set,
            services: snap.services,
            processes: snap.processes,
            resources: snap.resources,
            cpu: snap.cpu,
            memory: snap.memory,
            total: snap.total,
            sessions_rev: 1,
        }
    }

    pub fn is_paused(&self, source: &str) -> bool {
        !self.paused.is_empty() && self.paused_set.contains(source)
    }

    pub fn get_session(&self, source: &str, id: &str) -> Option<&Session> {
        let &idx = self.session_index.get(source)?.get(id)?;
        self.sessions.get(idx).map(Rc::as_ref)
    }

    pub fn get_session_rc(&self, source: &str, id: &str) -> Option<Rc<Session>> {
        let &idx = self.session_index.get(source)?.get(id)?;
        self.sessions.get(idx).cloned()
    }

    pub fn dedicated(&self, s: &Session) -> Option<&Resource> {
        self.processes
            .iter()
            .find(|p| p.source == s.source && p.session == s.id)
            .map(|p| &p.usage)
    }

    /// Apply an incremental or full collector snapshot without cloning unchanged sessions.
    /// Returns `(next_snapshot, sessions_changed)`.
    pub fn merge_delta(&self, mut next: Snapshot) -> (Self, bool) {
        let paused_set = if next.paused == self.paused {
            self.paused_set.clone()
        } else {
            Rc::new(build_paused_set(&next.paused))
        };
        let (sessions, session_index, sessions_rev, sessions_changed) = match &next.sync {
            Some(sync) if !sync.full => {
                if next.sessions.is_empty() && sync.removed.is_empty() {
                    (
                        self.sessions.clone(),
                        self.session_index.clone(),
                        self.sessions_rev,
                        false,
                    )
                } else if sync.removed.is_empty()
                    && next.sessions.iter().all(|s| {
                        self.session_index
                            .get(&s.source)
                            .is_some_and(|by_id| by_id.contains_key(&s.id))
                    })
                {
                    let mut updated = (*self.sessions).clone();
                    for s in next.sessions.drain(..) {
                        let idx = self.session_index[&s.source][&s.id];
                        updated[idx] = Rc::new(s);
                    }
                    (
                        Rc::new(updated),
                        self.session_index.clone(),
                        self.sessions_rev.wrapping_add(1),
                        true,
                    )
                } else {
                    let mut map: BTreeMap<(String, String), Rc<Session>> = self
                        .sessions
                        .iter()
                        .map(|s| ((s.source.clone(), s.id.clone()), s.clone()))
                        .collect();
                    for s in next.sessions.drain(..) {
                        map.insert((s.source.clone(), s.id.clone()), Rc::new(s));
                    }
                    for key in &sync.removed {
                        map.remove(key);
                    }
                    let merged: Vec<Rc<Session>> = map.into_values().collect();
                    let index = Rc::new(build_session_index(&merged));
                    (
                        Rc::new(merged),
                        index,
                        self.sessions_rev.wrapping_add(1),
                        true,
                    )
                }
            }
            _ => {
                let merged: Vec<Rc<Session>> = next.sessions.into_iter().map(Rc::new).collect();
                let index = Rc::new(build_session_index(&merged));
                (
                    Rc::new(merged),
                    index,
                    self.sessions_rev.wrapping_add(1),
                    true,
                )
            }
        };
        (
            Self {
                sessions,
                session_index,
                paused: next.paused,
                paused_set,
                services: next.services,
                processes: next.processes,
                resources: next.resources,
                cpu: next.cpu,
                memory: next.memory,
                total: next.total,
                sessions_rev,
            },
            sessions_changed,
        )
    }

    pub fn edit_session(&self, source: &str, id: &str, edit: impl FnOnce(&mut Session)) -> Self {
        let Some(&idx) = self.session_index.get(source).and_then(|m| m.get(id)) else {
            return self.clone();
        };
        let mut sessions = (*self.sessions).clone();
        edit(Rc::make_mut(&mut sessions[idx]));
        let mut next = self.clone();
        next.sessions = Rc::new(sessions);
        next.sessions_rev = self.sessions_rev.wrapping_add(1);
        next
    }

    pub fn edit_sessions(&self, keys: &[Key], edit: impl Fn(&mut Session)) -> Self {
        let indices: Vec<usize> = keys
            .iter()
            .filter_map(|(source, id)| self.session_index.get(source)?.get(id).copied())
            .collect();
        if indices.is_empty() {
            return self.clone();
        }
        let mut sessions = (*self.sessions).clone();
        for idx in indices {
            edit(Rc::make_mut(&mut sessions[idx]));
        }
        let mut next = self.clone();
        next.sessions = Rc::new(sessions);
        next.sessions_rev = self.sessions_rev.wrapping_add(1);
        next
    }

    pub fn set_paused(&self, source: &str, paused: bool) -> Self {
        let mut next = self.clone();
        next.paused.retain(|s| s != source);
        if paused {
            next.paused.push(source.to_owned());
        }
        next.paused_set = Rc::new(build_paused_set(&next.paused));
        next
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Link {
    Connecting,
    Online,
    Retrying,
    Stopped,
}
impl Link {
    pub(super) fn banner(self, last: Option<i64>, loc: Locale) -> Option<String> {
        let state = match self {
            Self::Online => return None,
            Self::Connecting => return Some(tr_for(loc, Msg::CollectorConnecting).to_owned()),
            Self::Retrying => Msg::CollectorReconnecting,
            Self::Stopped => Msg::CollectorOffline,
        };
        let mut message = format!(
            "{} · {}",
            tr_for(loc, state),
            tr_for(loc, Msg::CollectorCountsUnavailable)
        );
        if let Some(at) = last {
            message.push_str(&format!(
                " · {} {}",
                tr_for(loc, Msg::CollectorLastReceived),
                clock(at)
            ));
        }
        Some(message)
    }
}

pub(super) struct Feed {
    pub link: Link,
    pub data: Rc<FeedSnapshot>,
    pub prompts: Rc<PromptMap>,
    pub tool_calls_revision: Option<u64>,
    pub status: Option<String>,
    pub received: Option<i64>,
}

pub(super) struct ReceiveOutcome {
    pub attention: bool,
    pub changed: bool,
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub sessions_or_prompts_changed: bool,
}

impl Feed {
    pub fn new() -> Self {
        Self {
            data: Rc::default(),
            prompts: Rc::default(),
            tool_calls_revision: None,
            link: Link::Connecting,
            status: Some(tr(Msg::CollectorConnecting).into()),
            received: None,
        }
    }

    fn stop_polling(&mut self) -> ReceiveOutcome {
        self.link = Link::Stopped;
        self.status = Some(tr(Msg::CollectorOffline).into());
        ReceiveOutcome {
            attention: false,
            changed: true,
            sessions_or_prompts_changed: true,
        }
    }

    pub(super) fn receive(
        &mut self,
        update: Result<collector::CollectorUpdate, String>,
    ) -> ReceiveOutcome {
        let Ok(update) = update else {
            let err = update.err();
            let changed = self.status != err || self.link != Link::Retrying;
            self.link = Link::Retrying;
            self.status = err;
            return ReceiveOutcome {
                attention: false,
                changed,
                sessions_or_prompts_changed: changed,
            };
        };
        let data = update.snapshot;
        let attention = self.status.is_none()
            && data.sessions.iter().any(|next| {
                if data.paused.contains(&next.source) {
                    return false;
                }
                let prior = self.data.get_session(&next.source, &next.id);
                next.results
                    .iter()
                    .any(|(id, ack)| !*ack && prior.is_none_or(|s| !s.results.contains_key(id)))
            });
        let status_changed = self.status.is_some();
        let pause_changed = self.data.paused != data.paused;
        let metrics_changed = !same_metrics(&self.data, &data);
        let (merged, sessions_changed) = self.data.merge_delta(data);
        let mut prompts_changed = false;
        if let Some(mut prompts) = update.prompts {
            if !merged.paused.is_empty() {
                prompts.retain(|source, _| !merged.is_paused(source));
            }
            if *self.prompts != prompts {
                self.prompts = Rc::new(prompts);
                prompts_changed = true;
            }
        }
        let tool_calls_changed = update.tool_calls_revision != self.tool_calls_revision;
        self.tool_calls_revision = update.tool_calls_revision;
        let changed = status_changed
            || sessions_changed
            || prompts_changed
            || metrics_changed
            || tool_calls_changed;
        if changed {
            self.data = Rc::new(merged);
        }
        self.received = Some(now());
        self.link = Link::Online;
        self.status = None;
        ReceiveOutcome {
            attention,
            changed,
            sessions_or_prompts_changed: status_changed
                || sessions_changed
                || prompts_changed
                || pause_changed,
        }
    }
}

pub(super) fn subscribe(
    c: &mut App,
    feed: Entity<Feed>,
    rx: mpsc::Receiver<Result<collector::CollectorUpdate, String>>,
) {
    #[cfg(all(target_os = "macos", feature = "visual-tests"))]
    let capture_dir = std::env::var_os("AITM_QA_CAPTURE")
        .filter(|_| {
            std::env::var_os("AITM_AUTO_DISCOVERY").as_deref() == Some(std::ffi::OsStr::new("0"))
        })
        .and_then(|_| std::env::var_os("AITM_HOME"))
        .map(std::path::PathBuf::from);

    c.spawn(async move |c| {
        loop {
            c.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            #[cfg(all(target_os = "macos", feature = "visual-tests"))]
            if background_qa()
                && let Some(dir) = &capture_dir
            {
                top_bar::qa_session_action(dir);
            }
            #[cfg(target_os = "macos")]
            if top_bar::has_pending_actions() || attention::has_pending_press() {
                c.update(|c| {
                    top_bar::dispatch(c);
                    attention::dispatch(c);
                });
            }
            let update = match rx.try_recv() {
                Ok(update) => Some(update),
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => None,
            };
            #[cfg(all(target_os = "macos", feature = "visual-tests"))]
            let update = update.map(|mut result| {
                if background_qa()
                    && let Some(dir) = &capture_dir
                    && std::env::var_os("AITM_QA_CLOCK_MS").is_some()
                    && let Ok(data) = std::fs::read(dir.join("qa-snapshot.json"))
                    && let Ok((snapshot, prompts)) =
                        serde_json::from_slice::<(Snapshot, PromptMap)>(&data)
                    && let Ok(value) = &mut result
                {
                    if dir.join("qa-offline").is_file() {
                        return Err(tr(Msg::CollectorOffline).into());
                    }
                    value.snapshot = snapshot;
                    value.prompts = Some(prompts);
                }
                result
            });
            let stopped = update.is_none();
            let outcome = feed.update(c, |feed, c| {
                let outcome = match update {
                    Some(update) => feed.receive(update),
                    None => feed.stop_polling(),
                };
                if outcome.changed {
                    c.notify();
                }
                outcome
            });
            c.update(|c| {
                #[cfg(target_os = "macos")]
                if outcome.sessions_or_prompts_changed || top_bar::needs_periodic_refresh() {
                    top_bar::refresh(feed.read(c));
                }
                #[cfg(target_os = "macos")]
                if background_qa() {
                    attention::refresh_passive(c);
                }
                if let Some((window, _)) = &c.global::<Desktop>().board {
                    let _ = window.update(c, |_, w, c| {
                        if outcome.attention && !background_qa() {
                            w.request_attention();
                        }
                        #[cfg(all(target_os = "macos", feature = "visual-tests"))]
                        if let Some(dir) = &capture_dir
                            && std::fs::remove_file(dir.join("capture.request")).is_ok()
                        {
                            // Draw at the requested GPUI scale before Metal rasterization.
                            // Do not change the display mode or resize an existing frame.
                            let native = w.scale_factor();
                            let one_x = background_qa() && dir.join("capture-1x").is_file();
                            if one_x {
                                w.set_scale_factor(1.);
                            }
                            w.refresh();
                            w.draw(c).clear(c);
                            let image = w.render_to_image();
                            if one_x {
                                w.set_scale_factor(native);
                            }
                            if let Ok(img) = image {
                                let tmp = dir.join("capture.tmp.png");
                                if img.save(&tmp).is_ok() {
                                    let _ = std::fs::rename(tmp, dir.join("capture.png"));
                                }
                            }
                            return;
                        }
                        // AppKit can pause its display link without a key window.
                        if background_qa() || (!w.is_visible() && w.is_a11y_active()) {
                            w.refresh();
                            w.draw(c).clear(c);
                        }
                    });
                }
            });
            if stopped {
                break;
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::{Feed, FeedSnapshot, PromptMap, collector};
    use aitm::{Cursor, Session, SessionSync, Snapshot};
    use std::rc::Rc;

    fn sess(source: &str, id: &str, progress: i64) -> Session {
        Session {
            source: source.into(),
            id: id.into(),
            progress,
            ..Default::default()
        }
    }

    #[test]
    fn a_stopped_subscription_never_claims_to_be_retrying() {
        let mut feed = Feed::new();
        assert_eq!(feed.link, super::Link::Connecting);
        feed.receive(Err("temporary".into()));
        assert_eq!(feed.link, super::Link::Retrying);
        let retrying = feed.link;
        let outcome = feed.stop_polling();
        assert!(outcome.changed && outcome.sessions_or_prompts_changed && !outcome.attention);
        for loc in crate::Locale::ALL {
            let retry = crate::tr_for(loc, crate::Msg::CollectorReconnecting);
            let offline = crate::tr_for(loc, crate::Msg::CollectorOffline);
            let (subject, action) = retry.split_once(" · ").unwrap();
            let (stopped_subject, stopped_action) = offline.split_once(" · ").unwrap();
            assert_eq!(subject, stopped_subject);
            assert!(!subject.is_empty() && action != stopped_action);
            for (link, state) in [(retrying, retry), (feed.link, offline)] {
                let message = link.banner(Some(1), loc).unwrap();
                assert!(message.starts_with(state));
                assert!(
                    message.contains(crate::tr_for(loc, crate::Msg::CollectorCountsUnavailable))
                );
                assert!(message.ends_with(&format!(
                    "{} {}",
                    crate::tr_for(loc, crate::Msg::CollectorLastReceived),
                    super::clock(1)
                )));
            }
            let stopped = feed.link.banner(None, loc).unwrap();
            assert!(!stopped.contains(retry));
            assert!(!stopped.contains(crate::tr_for(loc, crate::Msg::CollectorLastReceived)));
            assert!(stopped.contains(crate::tr_for(loc, crate::Msg::CollectorCountsUnavailable)));
            assert!(super::Link::Online.banner(Some(1), loc).is_none());
        }
    }

    #[test]
    fn a_transport_outage_keeps_the_snapshot_and_recovery_does_not_replay_notifications() {
        let mut feed = Feed::new();
        let mut active = sess("Codex", "running", 1);
        active.agent_state = Some(aitm::AgentState::Working);
        active.observers.insert("stream".into(), true);
        active.observed.insert("stream".into(), 1);
        let mut done = sess("Gemini", "done", 2);
        done.results.insert("receipt".into(), false);
        let update = || {
            Ok(collector::CollectorUpdate {
                snapshot: Snapshot {
                    sessions: vec![active.clone(), done.clone()],
                    ..Default::default()
                },
                prompts: None,
                tool_calls_revision: None,
            })
        };
        let running = |feed: &Feed| {
            feed.data
                .sessions
                .iter()
                .filter(|s| {
                    crate::monitor::is_running_session(s, &feed.data, feed.status.is_some())
                })
                .count()
        };
        assert!(!feed.receive(update()).attention);
        assert_eq!(running(&feed), 1);
        let received = feed.received;
        let before = feed.data.clone();
        for i in 0..3 {
            let result = feed.receive(Err("unreachable".into()));
            assert!(!result.attention);
            assert_eq!(result.changed, i == 0);
            assert_eq!(running(&feed), 0);
            assert!(Rc::ptr_eq(&before, &feed.data));
            assert!(feed.data.sessions[1].unread());
            assert_eq!(feed.received, received);
        }
        for _ in 0..2 {
            assert!(!feed.receive(update()).attention);
            assert_eq!(running(&feed), 1);
            assert_eq!(feed.data.sessions.len(), 2);
        }
    }

    #[test]
    fn merge_delta_reuses_unchanged_rc_sessions_and_handles_updates_and_removals() {
        let initial = FeedSnapshot::from_snapshot(Snapshot {
            sessions: vec![sess("Codex", "a", 10), sess("Codex", "b", 20)],
            paused: vec!["Hermes".into()],
            ..Default::default()
        });
        let a_ptr = initial.sessions[0].clone();
        let b_ptr = initial.sessions[1].clone();

        // 1. Empty delta keeps the exact same sessions Vec Rc and session Rcs.
        let (after_empty, changed) = initial.merge_delta(Snapshot {
            paused: vec!["Hermes".into()],
            sync: Some(SessionSync {
                cursor: Cursor {
                    instance: "i1".into(),
                    revision: 1,
                },
                full: false,
                removed: vec![],
            }),
            ..Default::default()
        });
        assert!(!changed);
        assert!(Rc::ptr_eq(&initial.sessions, &after_empty.sessions));
        assert!(Rc::ptr_eq(
            &initial.session_index,
            &after_empty.session_index
        ));
        assert!(Rc::ptr_eq(&initial.paused_set, &after_empty.paused_set));

        // 2. Single-session delta replaces only the updated session Rc, preserving all other Rcs.
        let (after_one, changed) = after_empty.merge_delta(Snapshot {
            sessions: vec![sess("Codex", "a", 99)],
            paused: vec!["Hermes".into()],
            sync: Some(SessionSync {
                cursor: Cursor {
                    instance: "i1".into(),
                    revision: 2,
                },
                full: false,
                removed: vec![],
            }),
            ..Default::default()
        });
        assert!(changed);
        assert_eq!(after_one.get_session("Codex", "a").unwrap().progress, 99);
        assert!(!Rc::ptr_eq(&a_ptr, &after_one.sessions[0]));
        assert!(Rc::ptr_eq(&b_ptr, &after_one.sessions[1]));
        assert!(Rc::ptr_eq(
            &after_empty.session_index,
            &after_one.session_index
        ));

        // 3. Removal updates sessions and session_index cleanly.
        let (after_remove, changed) = after_one.merge_delta(Snapshot {
            sync: Some(SessionSync {
                cursor: Cursor {
                    instance: "i1".into(),
                    revision: 3,
                },
                full: false,
                removed: vec![("Codex".into(), "a".into())],
            }),
            ..Default::default()
        });
        assert!(changed);
        assert!(after_remove.get_session("Codex", "a").is_none());
        assert_eq!(after_remove.get_session("Codex", "b").unwrap().progress, 20);
        assert!(Rc::ptr_eq(&b_ptr, &after_remove.sessions[0]));
    }

    #[test]
    fn receive_suppresses_notify_on_identical_idle_poll() {
        let mut feed = Feed::new();
        let first = feed.receive(Ok(collector::CollectorUpdate {
            snapshot: Snapshot {
                sessions: vec![sess("Codex", "s1", 100)],
                cpu: 12.5,
                memory: 1024,
                total: 4096,
                sync: Some(SessionSync {
                    cursor: Cursor {
                        instance: "i1".into(),
                        revision: 1,
                    },
                    full: true,
                    removed: vec![],
                }),
                ..Default::default()
            },
            prompts: Some(PromptMap::new()),
            tool_calls_revision: Some(1),
        }));
        assert!(first.changed);
        assert!(first.sessions_or_prompts_changed);

        // Identical odd-second poll with empty delta, same metrics, and skipped prompts -> changed=false.
        let idle = feed.receive(Ok(collector::CollectorUpdate {
            snapshot: Snapshot {
                cpu: 12.5,
                memory: 1024,
                total: 4096,
                sync: Some(SessionSync {
                    cursor: Cursor {
                        instance: "i1".into(),
                        revision: 1,
                    },
                    full: false,
                    removed: vec![],
                }),
                ..Default::default()
            },
            prompts: None,
            tool_calls_revision: Some(1),
        }));
        assert!(!idle.changed);
        assert!(!idle.sessions_or_prompts_changed);

        // Metrics-only change marks changed=true (for footer/performance charts) but sessions_or_prompts_changed=false.
        let metric_only = feed.receive(Ok(collector::CollectorUpdate {
            snapshot: Snapshot {
                cpu: 25.0,
                memory: 1024,
                total: 4096,
                sync: Some(SessionSync {
                    cursor: Cursor {
                        instance: "i1".into(),
                        revision: 1,
                    },
                    full: false,
                    removed: vec![],
                }),
                ..Default::default()
            },
            prompts: None,
            tool_calls_revision: Some(1),
        }));
        assert!(metric_only.changed);
        assert!(!metric_only.sessions_or_prompts_changed);

        // Tool-call revision bump wakes Board without touching sessions_or_prompts_changed.
        let tool_call_only = feed.receive(Ok(collector::CollectorUpdate {
            snapshot: Snapshot {
                cpu: 25.0,
                memory: 1024,
                total: 4096,
                sync: Some(SessionSync {
                    cursor: Cursor {
                        instance: "i1".into(),
                        revision: 1,
                    },
                    full: false,
                    removed: vec![],
                }),
                ..Default::default()
            },
            prompts: None,
            tool_calls_revision: Some(2),
        }));
        assert!(tool_call_only.changed);
        assert!(!tool_call_only.sessions_or_prompts_changed);
        assert_eq!(feed.tool_calls_revision, Some(2));
    }

    #[test]
    fn edit_sessions_updates_only_requested_entries_and_bumps_revision() {
        let initial = FeedSnapshot::from_snapshot(Snapshot {
            sessions: vec![
                sess("Codex", "a", 10),
                sess("Antigravity", "b", 20),
                sess("Codex", "c", 30),
            ],
            ..Default::default()
        });
        let c_ptr = initial.sessions[2].clone();
        let edited = initial.edit_sessions(
            &[
                ("Codex".into(), "a".into()),
                ("Antigravity".into(), "b".into()),
                ("Missing".into(), "x".into()),
            ],
            |s| s.progress += 100,
        );
        assert_eq!(edited.sessions_rev, initial.sessions_rev + 1);
        assert_eq!(edited.get_session("Codex", "a").unwrap().progress, 110);
        assert_eq!(
            edited.get_session("Antigravity", "b").unwrap().progress,
            120
        );
        assert_eq!(edited.get_session("Codex", "c").unwrap().progress, 30);
        assert!(Rc::ptr_eq(&c_ptr, &edited.sessions[2]));
    }
}
