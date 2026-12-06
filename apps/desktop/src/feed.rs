use super::*;

pub(super) struct Feed {
    pub data: Rc<Snapshot>,
    pub prompts: Rc<BTreeMap<Key, aitm::prompt::PromptPreview>>,
    pub status: Option<String>,
    pub received: Option<i64>,
}

impl Feed {
    pub fn new() -> Self {
        Self {
            data: Rc::default(),
            prompts: Rc::default(),
            status: Some("수집기 연결 중".into()),
            received: None,
        }
    }

    fn receive(&mut self, update: Result<collector::CollectorUpdate, String>) -> bool {
        let Ok(update) = update else {
            self.status = update.err();
            return false;
        };
        let data = update.snapshot;
        let attention = self.status.is_none()
            && data.sessions.iter().any(|next| {
                let prior = self
                    .data
                    .sessions
                    .iter()
                    .find(|s| s.source == next.source && s.id == next.id);
                next.results
                    .iter()
                    .any(|(id, ack)| !*ack && prior.is_none_or(|s| !s.results.contains_key(id)))
            });
        Rc::make_mut(&mut self.data).merge(data);
        if let Some(mut prompts) = update.prompts {
            let paused = &self.data.paused;
            prompts.retain(|(source, _), _| !paused.contains(source));
            self.prompts = Rc::new(prompts);
        }
        self.received = Some(now());
        self.status = None;
        attention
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
            #[cfg(target_os = "macos")]
            c.update(|c| {
                top_bar::dispatch(c);
                attention::dispatch(c);
            });
            let update = match rx.try_recv() {
                Ok(update) => update,
                Err(mpsc::TryRecvError::Empty) => continue,
                Err(mpsc::TryRecvError::Disconnected) => break,
            };
            let attention = feed.update(c, |feed, c| {
                let attention = feed.receive(update);
                c.notify();
                attention
            });
            c.update(|c| {
                #[cfg(target_os = "macos")]
                top_bar::refresh(feed.read(c));
                if let Some((window, _)) = &c.global::<Desktop>().board {
                    let _ = window.update(c, |_, w, c| {
                        if attention {
                            w.request_attention();
                        }
                        #[cfg(all(target_os = "macos", feature = "visual-tests"))]
                        if let Some(dir) = &capture_dir
                            && std::fs::remove_file(dir.join("capture.request")).is_ok()
                        {
                            w.refresh();
                            w.draw(c).clear(c);
                            if let Ok(img) = w.render_to_image() {
                                let tmp = dir.join("capture.tmp.png");
                                if img.save(&tmp).is_ok() {
                                    let _ = std::fs::rename(tmp, dir.join("capture.png"));
                                }
                            }
                            return;
                        }
                        // AppKit pauses its display link for covered windows.
                        if !w.is_visible() && w.is_a11y_active() {
                            w.refresh();
                            w.draw(c).clear(c);
                        }
                    });
                }
            });
        }
    })
    .detach();
}
