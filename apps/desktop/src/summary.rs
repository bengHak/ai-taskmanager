//! A single queue per monitor window. Rendering and selection never schedule work.
use super::*;
use aitm::usage::subscriptions::{
    Cancel,
    summary::{Answer, Issue, Profile, Scope},
};

const SHOW: &str = "show-work-summaries";
const AUTO: &str = "auto-work-summaries";
const CHECK: Duration = Duration::from_secs(20);
const INTERVAL: Duration = Duration::from_secs(90);

#[derive(Default)]
pub(super) struct State {
    pub show: bool,
    pub auto: bool,
    slots: BTreeMap<Key, Slot>,
    logins: BTreeMap<Profile, String>,
    running: Option<Job>,
    next: Option<Instant>,
}
struct Slot {
    scope: Scope,
    due: Instant,
    last: Option<Instant>,
    fingerprint: Option<String>,
    turn: Option<String>,
    answer: Option<(String, i64)>,
    issue: Option<Issue>,
    manual: bool,
    busy: bool,
    stale: bool,
    disconnected: bool,
}
struct Job {
    key: Key,
    cancel: Cancel,
    rx: mpsc::Receiver<Update>,
}
impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
enum Update {
    Same,
    Deferred(String),
    Started(String, String),
    Done(Result<Answer, Issue>),
}
impl State {
    pub fn load() -> Self {
        let mut state = Self::default();
        if let Ok(dir) = aitm::ipc::dir() {
            state.show = dir.join(SHOW).is_file();
            state.auto = state.show && dir.join(AUTO).is_file();
        }
        state
    }
    pub fn clear(&mut self) {
        self.running = None;
        self.slots.clear();
        self.logins.clear();
    }
    // Keep the fingerprint and cooldown across a transport interruption.
    // The next ordinary local comparison must revalidate the answer before display.
    pub(super) fn disconnect(&mut self) {
        self.running = None;
        for slot in self.slots.values_mut() {
            slot.suspend();
        }
    }
    pub(super) fn retain(&mut self, data: &feed::FeedSnapshot, loc: Locale) {
        self.slots.retain(|(source, id), slot| {
            !data.is_paused(source)
                && data.get_session(source, id).is_some_and(|s| {
                    if Scope::new(s, loc).as_ref() != Ok(&slot.scope) {
                        return false;
                    }
                    if live(s) {
                        slot.disconnected = false;
                    } else {
                        slot.suspend();
                    }
                    true
                })
        });
        if self
            .running
            .as_ref()
            .is_some_and(|j| self.slots.get(&j.key).is_none_or(|slot| slot.disconnected))
        {
            self.running = None;
        }
    }
    fn request(&mut self, key: Key, scope: Scope, manual: bool, at: Instant) {
        let slot = self.slots.entry(key).or_insert_with(|| Slot {
            scope,
            due: at + Duration::from_secs(3),
            last: None,
            fingerprint: None,
            turn: None,
            answer: None,
            issue: None,
            manual: false,
            busy: false,
            stale: false,
            disconnected: false,
        });
        if manual && !slot.busy {
            slot.manual = true;
            slot.due = at;
        }
    }
    fn advance(&mut self, at: Instant) -> bool {
        let mut changed = false;
        if let Some(job) = &self.running {
            let slot = self.slots.get_mut(&job.key).unwrap();
            let event = match job.rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(mpsc::TryRecvError::Disconnected) => Update::Done(Err(Issue::Offline)),
                Ok(v) => v,
            };
            match event {
                Update::Started(hash, turn) => {
                    if slot.turn.as_ref() != Some(&turn) {
                        slot.answer = None;
                    }
                    slot.turn = Some(turn);
                    slot.fingerprint = Some(hash);
                    slot.busy = true;
                    slot.last = Some(at);
                    slot.stale = slot.answer.is_some();
                    slot.issue = None;
                    self.next = Some(at + Duration::from_secs(5));
                    return true;
                }
                Update::Same => {
                    if slot.answer.is_some()
                        && matches!(slot.issue, None | Some(Issue::Empty | Issue::Changed))
                    {
                        changed = slot.stale || slot.issue.is_some();
                        slot.stale = false;
                        slot.issue = None;
                    }
                }
                Update::Deferred(turn) => {
                    if matches!(
                        slot.issue,
                        Some(Issue::Empty | Issue::Changed | Issue::Model | Issue::Profile)
                    ) {
                        slot.issue = None;
                    }
                    if slot.turn.as_ref() != Some(&turn) {
                        slot.answer = None;
                    }
                    slot.stale = slot.answer.is_some();
                    if slot.answer.is_none() {
                        slot.fingerprint = None;
                    }
                    changed = true;
                }
                Update::Done(result) => {
                    let sent = slot.busy;
                    slot.busy = false;
                    match result {
                        Ok(answer) => {
                            self.logins.insert(slot.scope.profile.clone(), answer.login);
                            slot.answer = Some((answer.text, now()));
                            slot.issue = None;
                            slot.stale = false;
                        }
                        Err(issue) => {
                            slot.stale = slot.answer.is_some();
                            slot.issue = Some(issue);
                            if issue == Issue::Changed || !sent {
                                slot.fingerprint = None;
                            }
                            if matches!(
                                issue,
                                Issue::Model
                                    | Issue::Profile
                                    | Issue::Login
                                    | Issue::Empty
                                    | Issue::Changed
                            ) {
                                slot.answer = None;
                            }
                        }
                    }
                    changed = true;
                }
            }
            slot.manual = false;
            slot.due = at + CHECK;
            self.running = None;
        }
        if self.next.is_some_and(|t| at < t) {
            return changed;
        }
        let next = self
            .slots
            .iter()
            .filter(|(_, s)| {
                !s.disconnected
                    && s.due <= at
                    && (self.auto
                        || s.manual
                        || s.answer.is_some()
                        || matches!(
                            s.issue,
                            Some(Issue::Empty | Issue::Changed | Issue::Model | Issue::Profile)
                        ))
            })
            .min_by_key(|(_, s)| (!s.manual, s.due));
        let Some((key, slot)) = next else {
            return changed;
        };
        let key = key.clone();
        let scope = slot.scope.clone();
        let login = self.logins.get(&scope.profile).cloned();
        let last = slot.fingerprint.clone();
        let manual = slot.manual;
        // A failed account/model check must not silently turn into a
        // provider retry on the same evidence. Local rechecks are safe.
        let allowed = manual
            || (self.auto
                && slot.last.is_none_or(|t| at.duration_since(t) >= INTERVAL)
                && !matches!(
                    slot.issue,
                    Some(
                        Issue::Login
                            | Issue::Quota
                            | Issue::Unsupported
                            | Issue::Offline
                            | Issue::Invalid
                    )
                ));
        let (tx, rx) = mpsc::channel();
        let cancel = Cancel::default();
        self.running = Some(Job {
            key,
            cancel: cancel.clone(),
            rx,
        });
        thread::spawn(move || {
            let update = match scope.inspect() {
                Ok(input) if !manual && last.as_ref() == Some(&input.fingerprint) => Update::Same,
                Ok(input) if !allowed => Update::Deferred(input.turn),
                Ok(input) => {
                    if tx
                        .send(Update::Started(
                            input.fingerprint.clone(),
                            input.turn.clone(),
                        ))
                        .is_err()
                    {
                        return;
                    }
                    Update::Done(input.generate(login, cancel))
                }
                Err(issue) => Update::Done(Err(issue)),
            };
            let _ = tx.send(update);
        });
        changed
    }
}
impl Slot {
    fn suspend(&mut self) {
        self.disconnected = true;
        self.manual = false;
        self.busy = false;
        self.stale = self.answer.is_some();
    }
}
fn live(s: &Session) -> bool {
    s.observers.get("local-discovery") == Some(&true)
        && s.observed.get("local-discovery").is_some_and(|&stamp| {
            let at = now();
            stamp > 0 && (0..=aitm::OBSERVER_LEASE_MS).contains(&(at - stamp))
        })
}
fn reason(issue: Issue) -> Msg {
    match issue {
        Issue::Unsupported => Msg::SummaryUnsupported,
        Issue::Profile => Msg::SummaryProfile,
        Issue::Login => Msg::SummaryLogin,
        Issue::Model => Msg::SummaryModel,
        Issue::Empty => Msg::SummaryEmpty,
        Issue::Quota => Msg::SummaryQuota,
        Issue::Offline => Msg::SummaryOffline,
        Issue::Invalid => Msg::SummaryInvalid,
        Issue::Changed | Issue::Cancelled => Msg::SummaryPending,
    }
}
struct View {
    text: Option<String>,
    time: Option<i64>,
    status: Option<Msg>,
    can_refresh: bool,
}
pub(super) struct SummaryLine {
    pub text: String,
    pub color: u32,
    pub inline: bool,
}
impl View {
    fn line(&self) -> SummaryLine {
        let (label, color, inline) = match self.status {
            None => ("AI", ACCENT, false),
            Some(Msg::SummaryUnsupported) => (tr(Msg::SummaryNoRoute), MUTED, true),
            Some(Msg::SummaryProfile) => (tr(Msg::SummaryNoProfile), MUTED, true),
            Some(Msg::SummaryModel) => (tr(Msg::SummaryNoModel), MUTED, true),
            Some(Msg::SummaryQuota) => (tr(Msg::SummaryAtLimit), AMBER_SOFT, false),
            Some(Msg::SummaryLogin) => (tr(Msg::SummarySignIn), AMBER_SOFT, false),
            Some(Msg::SummaryOffline) => (tr(Msg::SummaryDisconnected), AMBER_SOFT, false),
            Some(Msg::SummaryInvalid) => (tr(Msg::SummaryFailed), AMBER_SOFT, false),
            Some(Msg::SummaryBusy) => (tr(Msg::SummaryBusy), BLUE, false),
            Some(m) => (tr(m), MUTED, false),
        };
        let text = match &self.text {
            Some(t) if self.status.is_some() && self.status != Some(Msg::SummaryPrevious) => {
                format!("{label} · {} · {t}", tr(Msg::SummaryPrevious))
            }
            Some(t) => format!("{label} · {t}"),
            None => label.to_owned(),
        };
        SummaryLine {
            text,
            color,
            inline,
        }
    }
    fn action(&self) -> Msg {
        if self.text.is_some() {
            Msg::SummaryRefresh
        } else {
            Msg::SummaryGenerate
        }
    }
}

impl Board {
    pub(super) fn start_summary_queue(c: &mut Context<Self>) {
        c.spawn(async move |this, c| {
            loop {
                c.background_executor()
                    .timer(Duration::from_millis(500))
                    .await;
                if this
                    .update(c, |b, c| {
                        if b.status.is_some() {
                            b.summaries.disconnect();
                            return;
                        }
                        if !b.summaries.show || !b.show_prompts {
                            b.summaries.clear();
                            return;
                        }
                        let at = Instant::now();
                        b.summaries.retain(&b.data, locale());
                        if b.summaries.auto {
                            for s in b
                                .data
                                .sessions
                                .iter()
                                .filter(|s| live(s) && !b.data.is_paused(&s.source))
                            {
                                let key = (s.source.clone(), s.id.clone());
                                if !b.summaries.slots.contains_key(&key)
                                    && let Ok(scope) = Scope::new(s, locale())
                                {
                                    b.summaries.request(key, scope, false, at);
                                }
                            }
                        }
                        if b.summaries.advance(at) {
                            c.notify();
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }
    fn summary_view(&self, s: &Session) -> Option<View> {
        if !self.summaries.show || !self.show_prompts || self.data.is_paused(&s.source) {
            return None;
        }
        let unavailable = |msg| {
            Some(View {
                text: None,
                time: None,
                status: Some(msg),
                can_refresh: false,
            })
        };
        if self.status.is_some() || !live(s) {
            return None;
        }
        let scope = match Scope::new(s, locale()) {
            Err(e) => return unavailable(reason(e)),
            Ok(scope) => scope,
        };
        let slot = self
            .summaries
            .slots
            .get(&(s.source.clone(), s.id.clone()))
            .filter(|e| e.scope == scope);
        let status = match slot {
            Some(e) if e.busy => Some(Msg::SummaryBusy),
            Some(e) if e.manual => Some(Msg::SummaryPending),
            Some(e) if e.issue == Some(Issue::Changed) && !self.summaries.auto => {
                Some(Msg::SummaryManual)
            }
            Some(e) if e.issue.is_some() => e.issue.map(reason),
            Some(e) if e.stale => Some(Msg::SummaryPrevious),
            Some(e) if e.answer.is_some() => None,
            _ if self.summaries.auto => Some(Msg::SummaryPending),
            _ => Some(Msg::SummaryManual),
        };
        let answer = slot.and_then(|s| s.answer.as_ref());
        Some(View {
            text: answer.map(|a| a.0.clone()),
            time: answer.map(|a| a.1),
            status,
            can_refresh: slot.is_none_or(|e| {
                !e.busy
                    && !e.manual
                    && !matches!(
                        e.issue,
                        Some(Issue::Unsupported | Issue::Profile | Issue::Model | Issue::Empty)
                    )
            }),
        })
    }
    // Read the same scoped, privacy-gated answer as Detail. Delivery,
    // eligibility and quota messages stay in Detail and never add a row.
    pub(super) fn timeline_summary(&self, s: &Session) -> Option<String> {
        if s.observers.contains_key("live-permission") {
            return None;
        }
        let view = self.summary_view(s)?;
        let text = view.text?.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            return None;
        }
        Some(
            if view.status.is_some() || matches!(s.phase(), Phase::Waiting | Phase::Blocked) {
                format!("{} · {text}", tr(Msg::SummaryPrevious))
            } else {
                text
            },
        )
    }
    pub(super) fn summary_line(&self, s: &Session) -> Option<SummaryLine> {
        self.summary_view(s).map(|v| v.line())
    }
    pub(super) fn summary_detail(&self, s: &Session, c: &Context<Self>) -> Option<Div> {
        let v = self.summary_view(s)?;
        let key = (s.source.clone(), s.id.clone());
        let tone = v.line().color;
        let previous = v.text.is_some()
            && (v.status.is_some() || matches!(s.phase(), Phase::Waiting | Phase::Blocked));
        let heading = if previous {
            tr(Msg::SummaryPrevious)
        } else {
            tr(Msg::SummaryTitle)
        };
        Some(
            col()
                .w_full()
                .flex_none()
                .min_w_0()
                .gap(px(4.))
                .px(px(12.))
                .py(px(9.))
                .rounded(px(8.))
                .bg(tint(tone, 0.065))
                .child(
                    row()
                        .gap(px(8.))
                        .flex_wrap()
                        .child(txt(heading, 12., tone).font_weight(FontWeight::SEMIBOLD))
                        .when_some(v.time, |r, t| r.child(txt(clock(t), 11., DIM)))
                        .when(v.can_refresh, |r| {
                            r.child(button(
                                "summary-refresh",
                                tr(v.action()),
                                false,
                                c,
                                move |b, _, c| {
                                    if b.show_prompts
                                        && b.summaries.show
                                        && b.status.is_none()
                                        && !b.data.is_paused(&key.0)
                                        && let Some(s) = b.data.get_session(&key.0, &key.1)
                                        && live(s)
                                        && let Ok(scope) = Scope::new(s, locale())
                                    {
                                        b.summaries.retain(&b.data, locale());
                                        b.summaries.request(
                                            key.clone(),
                                            scope,
                                            true,
                                            Instant::now(),
                                        );
                                        c.notify();
                                    }
                                },
                            ))
                        }),
                )
                .when_some(v.text, |d, t| {
                    d.child(txt(t, 13., TEXT).w_full().whitespace_normal())
                })
                .when_some(v.status.filter(|m| *m != Msg::SummaryPrevious), |d, m| {
                    let note = if m == Msg::SummaryUnsupported
                        && !matches!(s.source.as_str(), "Codex" | "Claude Code")
                    {
                        format!(
                            "{} · {}",
                            display_service_name(source_label(s)),
                            tr(Msg::SummaryNoRoute)
                        )
                    } else {
                        tr(m).to_owned()
                    };
                    d.child(txt(note, 12., SUB).w_full().whitespace_normal())
                }),
        )
    }
    pub(super) fn summary_settings(&self, c: &Context<Self>) -> Div {
        let pref = |id, title, desc, on, auto| {
            row()
                .w_full()
                .gap(px(16.))
                .child(settings::preference_title(tr(title), tr(desc)))
                .child(settings::setting_switch(
                    id,
                    tr(title),
                    on,
                    c,
                    move |b, _, c| {
                        let name = if auto { AUTO } else { SHOW };
                        if !auto && on {
                            if settings::save_toggle(AUTO, false).is_err() {
                                b.notice = tr(Msg::SummarySave).into();
                                return;
                            }
                            b.summaries.auto = false;
                        }
                        if settings::save_toggle(name, !on).is_err() {
                            b.notice = tr(Msg::SummarySave).into();
                            return;
                        }
                        if auto {
                            b.summaries.auto = !on;
                        } else {
                            b.summaries.show = !on;
                        }
                        if !b.summaries.show {
                            b.summaries.clear();
                        } else if !b.summaries.auto {
                            b.summaries.running = None;
                            b.summaries.slots.retain(|_, e| {
                                e.busy = false;
                                e.manual = false;
                                e.answer.is_some()
                            });
                        }
                        b.notice.clear();
                        c.notify();
                    },
                ))
        };
        col()
            .w_full()
            .py(px(9.))
            .gap(px(10.))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(pref(
                "summary-show",
                Msg::SummaryTitle,
                Msg::SummaryConsent,
                self.summaries.show,
                false,
            ))
            .when(self.summaries.show, |d| {
                d.child(pref(
                    "summary-auto",
                    Msg::SummaryAuto,
                    Msg::SummaryAutoDesc,
                    self.summaries.auto,
                    true,
                ))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Answer, BTreeMap, Cancel, Duration, Instant, Job, Locale, Scope, Session, Snapshot, State,
        Update, feed, mpsc,
    };
    fn session() -> Session {
        let home = std::env::temp_dir();
        Session {
            source: "Codex".into(),
            id: uuid::Uuid::new_v4().to_string(),
            observers: BTreeMap::from([("local-discovery".into(), true)]),
            observed: BTreeMap::from([("local-discovery".into(), super::now())]),
            local: Some(aitm::telemetry::LocalDetails {
                codex_home: Some(home.clone()),
                summary_profile: Some(home),
                model: Some("gpt-5.3-codex".into()),
                ..Default::default()
            }),
            ..Default::default()
        }
    }
    fn data(s: Session) -> feed::FeedSnapshot {
        feed::FeedSnapshot::from_snapshot(Snapshot {
            sessions: vec![s],
            ..Default::default()
        })
    }

    #[test]
    fn disconnect_cancels_work_and_keeps_the_fingerprint_until_a_local_recheck() {
        let s = session();
        let key = (s.source.clone(), s.id.clone());
        let at = Instant::now();
        let mut state = State {
            auto: true,
            ..Default::default()
        };
        state.request(key.clone(), Scope::new(&s, Locale::En).unwrap(), false, at);
        let slot = state.slots.get_mut(&key).unwrap();
        slot.answer = Some(("Prior description".into(), 1));
        slot.fingerprint = Some("unchanged".into());
        slot.busy = true;
        for _ in 0..3 {
            state.disconnect();
            assert!(state.slots[&key].stale);
            assert!(!state.advance(at + std::time::Duration::from_secs(120)));
            assert!(state.running.is_none());
        }
        state.retain(&data(s), Locale::En);
        assert_eq!(state.slots[&key].fingerprint.as_deref(), Some("unchanged"));
        assert!(state.slots[&key].stale);
        let (tx, rx) = mpsc::channel();
        state.running = Some(Job {
            key: key.clone(),
            cancel: Cancel::default(),
            rx,
        });
        tx.send(Update::Same).unwrap();
        assert!(state.advance(at));
        assert!(!state.slots[&key].stale);
        assert!(state.running.is_none());
    }

    #[test]
    fn late_results_cannot_cross_model_profile_locale_pause_or_deletion() {
        let at = Instant::now();
        for mutation in 0..6 {
            let mut s = session();
            let key = (s.source.clone(), s.id.clone());
            let mut state = State::default();
            let scope = Scope::new(&s, Locale::En).unwrap();
            for _ in 0..12 {
                state.request(key.clone(), scope.clone(), false, at);
            }
            assert_eq!(state.slots.len(), 1);
            let (tx, rx) = mpsc::channel();
            state.running = Some(Job {
                key: key.clone(),
                cancel: Cancel::default(),
                rx,
            });
            let mut locale = Locale::En;
            match mutation {
                0 => s.local.as_mut().unwrap().model = None,
                1 => s.local.as_mut().unwrap().model = Some("gpt-5.4".into()),
                2 => {
                    s.local.as_mut().unwrap().summary_profile =
                        Some(std::env::temp_dir().join("other"))
                }
                3 => locale = Locale::Ko,
                4 => s.id = uuid::Uuid::new_v4().to_string(),
                _ => {}
            }
            let mut snap = data(s);
            if mutation == 5 {
                snap = snap.set_paused("Codex", true)
            }
            state.retain(&snap, locale);
            assert!(state.slots.is_empty());
            assert!(
                tx.send(Update::Done(Ok(Answer {
                    text: "Late response".into(),
                    login: "old".into()
                })))
                .is_err()
            );
        }
    }
    #[test]
    fn a_new_turn_discards_the_previous_answer_even_during_cooldown() {
        let s = session();
        let key = (s.source.clone(), s.id.clone());
        let at = Instant::now();
        let mut state = State::default();
        state.request(key.clone(), Scope::new(&s, Locale::En).unwrap(), false, at);
        let slot = state.slots.get_mut(&key).unwrap();
        slot.answer = Some(("Old task".into(), 1));
        slot.turn = Some("first".into());
        let (tx, rx) = mpsc::channel();
        state.running = Some(Job {
            key: key.clone(),
            cancel: Cancel::default(),
            rx,
        });
        tx.send(Update::Deferred("second".into())).unwrap();
        assert!(state.advance(at));
        assert!(state.slots[&key].answer.is_none());
    }

    #[test]
    fn short_reasons_and_paid_actions_are_distinct_in_every_language() {
        use super::{Msg, View};
        for loc in Locale::ALL {
            aitm::locale::with_thread_locale(loc, || {
                let mut view = View {
                    text: None,
                    time: None,
                    status: Some(Msg::SummaryUnsupported),
                    can_refresh: false,
                };
                let unsupported = view.line();
                assert!(unsupported.inline);
                view.status = Some(Msg::SummaryQuota);
                let quota = view.line();
                assert!(!quota.inline);
                assert_ne!(unsupported.text, quota.text);
                assert_ne!(quota.color, unsupported.color);
                assert_eq!(view.action(), Msg::SummaryGenerate);
                view.text = Some("Current task".into());
                view.status = None;
                assert_ne!(view.line().color, quota.color);
                assert_eq!(view.action(), Msg::SummaryRefresh);
            });
        }
    }
    #[test]
    fn manual_mode_never_starts_a_request_on_render_or_poll() {
        let s = session();
        let mut state = State::default();
        let at = Instant::now();
        state.request(
            (s.source.clone(), s.id.clone()),
            Scope::new(&s, Locale::Ko).unwrap(),
            false,
            at,
        );
        for n in 0..1000 {
            assert!(!state.advance(at + Duration::from_secs(n)));
        }
        assert!(state.running.is_none());
        state.clear();
        assert!(state.slots.is_empty());
    }
}
