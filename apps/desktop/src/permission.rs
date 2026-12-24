//! Only a live, desktop-owned connection can supply these controls.
use super::*;
use aitm::permission::{self, Choice, Event, Inbox, Pending};
use uuid::Uuid;

#[derive(Default)]
pub(super) struct State {
    inbox: Option<Inbox>,
    pending: BTreeMap<Uuid, Pending>,
    transient: BTreeMap<String, Rc<Session>>,
    sending: BTreeMap<Uuid, (String, Instant)>,
    notice: Option<(String, Msg, Instant)>,
    failed: bool,
    last_choice: Option<Instant>,
}
impl State {
    pub fn load() -> Self {
        let mut state = Self::default();
        if permission::enabled() {
            state.inbox = Inbox::open().ok();
            state.failed = state.inbox.is_none();
        }
        state
    }
}
impl Board {
    pub(super) fn start_permission_queue(c: &mut Context<Self>) {
        c.spawn(async move |this, c| {
            loop {
                c.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                if this
                    .update(c, |b, c| {
                        if b.permissions.inbox.is_some() && b.poll_permissions(c) {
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
    // Project live-only rows into this board, never the shared feed, storage,
    // summaries or the collector. A real collector row always takes precedence.
    pub(super) fn project_permissions(&mut self) {
        if self.permissions.transient.is_empty() || self.data.is_paused("Claude Code") {
            return;
        }
        let data = Rc::make_mut(&mut self.data);
        for session in self.permissions.transient.values() {
            if data.get_session(&session.source, &session.id).is_some() {
                continue;
            }
            let index = data.sessions.len();
            Rc::make_mut(&mut data.sessions).push(session.clone());
            Rc::make_mut(&mut data.session_index)
                .entry(session.source.clone())
                .or_default()
                .insert(session.id.clone(), index);
            data.sessions_rev = data.sessions_rev.wrapping_add(1);
            self.reconciled_sessions_rev = data.sessions_rev.wrapping_sub(1);
        }
    }
    fn can_answer(&self, p: &Pending) -> bool {
        self.show_prompts
            && self.show_tool_targets
            && self.status.is_none()
            && !self.data.is_paused("Claude Code")
            && p.remaining() > 0
            && self
                .data
                .get_session("Claude Code", &p.target.session)
                .is_some_and(|s| p.target.matches(s))
    }
    pub(super) fn has_permission(&self, s: &Session) -> bool {
        self.permissions
            .pending
            .values()
            .any(|p| p.target.matches(s) && self.can_answer(p))
    }
    fn poll_permissions(&mut self, c: &App) -> bool {
        let events: Vec<_> = self
            .permissions
            .inbox
            .iter()
            .flat_map(Inbox::drain)
            .collect();
        let mut dirty = !events.is_empty()
            || !self.permissions.pending.is_empty()
            || !self.permissions.sending.is_empty();
        let now = Instant::now();
        for event in events {
            if let Event::Pending(p) = &event
                && self.status.is_none()
                && self.show_prompts
                && self.show_tool_targets
                && !self.data.is_paused("Claude Code")
                && c.global::<Desktop>()
                    .feed
                    .read(c)
                    .data
                    .get_session("Claude Code", &p.target.session)
                    .is_none()
                && let Some(s) = p.target.transient_session()
            {
                self.data = c.global::<Desktop>().feed.read(c).data.clone();
                self.permissions.transient.insert(s.id.clone(), Rc::new(s));
                self.project_permissions();
            }
            match event {
                Event::Pending(p) if self.can_answer(&p) && p.present() => {
                    self.permissions.notice = None;
                    self.permissions.pending.insert(p.target.id, p);
                }
                Event::Pending(_) => {}
                Event::Closed(id, delivered) => {
                    if let Some((session, _)) = self.permissions.sending.remove(&id) {
                        self.permissions.notice = Some((
                            session,
                            if delivered {
                                Msg::PermissionWritten
                            } else {
                                Msg::PermissionExpired
                            },
                            now,
                        ));
                    } else if let Some(p) = self.permissions.pending.remove(&id) {
                        self.permissions.notice =
                            Some((p.target.session, Msg::PermissionExpired, now));
                    }
                }
            }
        }
        for p in self.permissions.pending.values() {
            p.heartbeat();
        }
        let invalid: Vec<_> = self
            .permissions
            .pending
            .iter()
            .filter(|(_, p)| !self.can_answer(p))
            .map(|(id, _)| *id)
            .collect();
        for id in invalid {
            if let Some(p) = self.permissions.pending.remove(&id) {
                self.permissions.notice = Some((p.target.session, Msg::PermissionExpired, now));
            }
        }
        self.permissions
            .sending
            .retain(|_, (_, at)| at.elapsed() < Duration::from_secs(4));
        if self
            .permissions
            .notice
            .as_ref()
            .is_some_and(|(_, _, at)| at.elapsed() > Duration::from_secs(12))
        {
            self.permissions.notice = None;
            dirty = true;
        }
        let count = self.permissions.transient.len();
        self.permissions.transient.retain(|id, _| {
            self.permissions
                .pending
                .values()
                .any(|p| &p.target.session == id)
                || self
                    .permissions
                    .sending
                    .values()
                    .any(|(session, _)| session == id)
                || self
                    .permissions
                    .notice
                    .as_ref()
                    .is_some_and(|(session, _, _)| session == id)
        });
        // Keep delivery feedback in the open detail without continuing to
        // advertise a waiting client after the hook closed.
        let mut settled = false;
        for (id, session) in &mut self.permissions.transient {
            if session.agent_state.is_some()
                && !self
                    .permissions
                    .pending
                    .values()
                    .any(|p| &p.target.session == id)
            {
                let row = Rc::make_mut(session);
                row.agent_state = None;
                row.runs.clear();
                settled = true;
            }
        }
        if settled || self.permissions.transient.len() != count {
            self.data = c.global::<Desktop>().feed.read(c).data.clone();
            self.project_permissions();
            self.reconciled_sessions_rev = self.data.sessions_rev.wrapping_sub(1);
            return true;
        }
        dirty
    }
    pub(super) fn return_permissions(&mut self, key: &Key) {
        if key.0 == "Claude Code" {
            self.permissions
                .pending
                .retain(|_, p| p.target.session != key.1);
        }
    }
    fn answer(&mut self, id: Uuid, choice: Choice) {
        // A second physical click may land on the next card after reflow.
        if self
            .permissions
            .last_choice
            .is_some_and(|t| t.elapsed() < Duration::from_millis(600))
        {
            return;
        }
        let Some(p) = self.permissions.pending.remove(&id) else {
            return;
        };
        if !self.detail
            || self.inspected_step.is_some()
            || !self.can_answer(&p)
            || !self.chosen().is_some_and(|s| p.target.matches(s))
        {
            return;
        }
        self.permissions.last_choice = Some(Instant::now());
        let session = p.target.session.clone();
        if choice == Choice::Original {
            self.permissions.notice = Some((session, Msg::PermissionReturned, Instant::now()));
        } else {
            self.permissions
                .sending
                .insert(id, (session, Instant::now()));
        }
        p.respond(choice);
    }
    pub(super) fn permission_detail(&self, s: &Session, c: &Context<Self>) -> Option<Div> {
        if s.source != "Claude Code"
            || self.data.is_paused(&s.source)
            || !self.show_prompts
            || !self.show_tool_targets
        {
            return None;
        }
        let mut out = col().gap(px(6.)).w_full().flex_none();
        let mut visible = false;
        for p in self
            .permissions
            .pending
            .values()
            .filter(|p| p.target.matches(s) && self.can_answer(p))
        {
            let t = &p.target;
            let id = t.id;
            let mut buttons = row().flex_wrap().gap(px(6.));
            for (choice, label, action) in [
                (Choice::Original, Msg::PermissionOriginal, "original"),
                (Choice::Deny, Msg::PermissionDeny, "deny"),
                (Choice::Allow, Msg::PermissionAllow, "allow"),
            ] {
                let ax = format!(
                    "{} · Claude Code · {} · {} · {} · {}",
                    tr(label),
                    t.session,
                    t.project,
                    t.tool,
                    t.action
                );
                buttons = buttons.child(
                    button(
                        format!("permission-{action}-{id}"),
                        tr(label),
                        false,
                        c,
                        move |b, _, _| b.answer(id, choice),
                    )
                    .aria_label(ax),
                );
            }
            let mut card = col()
                .w_full()
                .flex_none()
                .rounded(px(9.))
                .bg(rgb(SURFACE_DIM))
                .border_1()
                .border_color(tint(AMBER, 0.55))
                .p(px(10.))
                .gap(px(6.))
                .child(
                    row()
                        .flex_wrap()
                        .gap(px(6.))
                        .child(tag(tr(Msg::PermissionLive), AMBER))
                        .child(txt(format!("Claude Code · {} s", p.remaining()), 12., TEXT)),
                );
            // Fixed, ASCII-only line breaks prevent any hidden target suffix.
            card = card.child(mono(t.session.clone(), 10., SUB).w_full());
            for (label, text) in [
                (tr(Msg::LocalProject), &t.project),
                (t.tool.as_str(), &t.action),
            ] {
                let mut rest = text.as_str();
                let mut lines = Vec::new();
                while rest.len() > 32 {
                    let cut = rest[..32]
                        .rfind('/')
                        .filter(|n| *n > 0)
                        .map_or(32, |n| n + 1);
                    lines.push(&rest[..cut]);
                    rest = &rest[cut..];
                }
                lines.push(rest);
                card = card.child(
                    col()
                        .w_full()
                        .child(txt(label.to_owned(), 10., SUB))
                        .child(mono(lines.join("\n"), 11.5, TEXT).w_full()),
                );
            }
            out = out.child(card.child(buttons));
            visible = true;
        }
        if let Some((session, msg, _)) = &self.permissions.notice
            && &s.id == session
        {
            visible = true;
            out = out.child(txt(tr(*msg), 12., SUB).w_full().whitespace_normal());
        }
        visible.then_some(out)
    }
    pub(super) fn permission_settings(&self, c: &Context<Self>) -> Div {
        let on = self.permissions.inbox.is_some();
        let mut out = col()
            .w_full()
            .py(px(10.))
            .gap(px(6.))
            .border_b_1()
            .border_color(rgb(BORDER_SUBTLE))
            .child(
                row()
                    .gap(px(12.))
                    .child(settings::preference_title(
                        tr(Msg::PermissionSetting),
                        tr(Msg::PermissionHelp),
                    ))
                    .child(settings::setting_switch(
                        "permission-enable",
                        tr(Msg::PermissionSetting),
                        on,
                        c,
                        move |b, _, c| {
                            if on {
                                b.permissions = State::default();
                                b.data = c.global::<Desktop>().feed.read(c).data.clone();
                            }
                            let result = permission::configure(!on);
                            if result.is_ok() {
                                b.permissions = State::load();
                            } else {
                                b.permissions.failed = true;
                            }
                        },
                    )),
            );
        if on && let Ok(command) = permission::launch_command() {
            let ax = format!("{} · {command}", tr(Msg::CommonCopy));
            out = out.child(
                row()
                    .gap(px(8.))
                    .child(
                        mono(command.clone(), 11., TEXT)
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal(),
                    )
                    .child(
                        button(
                            "permission-copy",
                            tr(Msg::CommonCopy),
                            false,
                            c,
                            move |_, _, c| {
                                c.write_to_clipboard(ClipboardItem::new_string(command.clone()))
                            },
                        )
                        .aria_label(ax),
                    ),
            );
        }
        if self.permissions.failed {
            out = out.child(txt(tr(Msg::PermissionFailed), 12., AMBER).whitespace_normal());
        }
        out
    }
}
