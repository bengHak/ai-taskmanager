use aitm::{ipc::*, *};
use anyhow::{Context, Result, ensure};
use std::io::{self, BufRead, Read, Write};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some(kind @ ("codex" | "ollama")) => {
            let id = args
                .next()
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            aitm::streams::ingest_stream(
                if kind == "codex" { "Codex" } else { "Ollama" },
                id,
                io::stdin().lock(),
            )?;
        }
        Some("openclaw") => aitm::inventory::openclaw()?,
        Some("orca") => {
            let worktree = match args.next().as_deref() {
                None => None,
                Some("--worktree") => Some(args.next().context("missing Orca worktree selector")?),
                Some(_) => anyhow::bail!("usage: aitm orca [--worktree SELECTOR]"),
            };
            ensure!(args.next().is_none(), "unexpected Orca argument");
            aitm::inventory::orca(worktree)?;
        }
        Some("focus") => {
            send(Request::Focus {
                source: args.next().context("missing source")?,
                session: args.next().context("missing session")?,
            })?;
        }
        Some("refresh-browser") => {
            send(Request::RefreshBrowser {
                source: args.next().context("missing source")?,
                session: args.next().context("missing session")?,
            })?;
        }
        Some("reopen-browser") => {
            send(Request::ReopenBrowser {
                source: args.next().context("missing source")?,
                session: args.next().context("missing session")?,
            })?;
        }
        Some("rescan") => {
            ensure!(args.next().is_none(), "unexpected rescan argument");
            send(Request::Rescan)?;
        }
        Some("schema") => println!(
            "{}",
            serde_json::to_string_pretty(&schemars::schema_for!(Event))?
        ),
        Some("snapshot") => println!(
            "{}",
            serde_json::to_string_pretty(&send(Request::Snapshot)?.snapshot)?
        ),
        Some("usage") => {
            let mut query = usage::Query::default();
            while let Some(arg) = args.next() {
                match arg.as_str() {
                    "--client" => query.client = Some(args.next().context("missing client ID")?),
                    "--search" => query.search = args.next().context("missing search text")?,
                    "--page" => {
                        let page: usize = args.next().context("missing page number")?.parse()?;
                        query.page = page.checked_sub(1).context("page numbers start at 1")?;
                    }
                    "--refresh" => query.refresh = true,
                    _ => anyhow::bail!("unknown usage option {arg}"),
                }
            }
            let page = send(Request::Usage { query })?
                .usage
                .context("missing usage report")?;
            println!("{}", serde_json::to_string_pretty(&page)?);
        }
        Some("replay") => {
            let source = match args.next().as_deref() {
                None => None,
                Some("--client") => {
                    let id = args.next().context("missing client ID")?;
                    Some(
                        monitor_clients::source(&id)
                            .with_context(|| format!("unknown monitor client: {id}"))?,
                    )
                }
                _ => anyhow::bail!("usage: aitm replay [--client ID] < events.jsonl"),
            };
            ensure!(args.next().is_none(), "unexpected replay argument");
            for line in io::stdin().lock().lines() {
                let line = line?;
                if !line.trim().is_empty() {
                    let event = match source {
                        Some(source) => {
                            let mut value: serde_json::Value = serde_json::from_str(&line)?;
                            value
                                .as_object_mut()
                                .context("expected a session event object")?
                                .insert("source_id".into(), source.into());
                            serde_json::from_value(value)?
                        }
                        None => serde_json::from_str(&line)?,
                    };
                    send(Request::Ingest { event })?;
                }
            }
        }
        Some("monitor-clients") => {
            ensure!(args.next().is_none(), "unexpected monitor-clients argument");
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &monitor_clients::sources().collect::<std::collections::BTreeMap<_, _>>()
                )?
            );
        }
        Some("hook") => {
            let mut hook: aitm::hooks::Hook =
                serde_json::from_reader(io::stdin().take(4 * 1024 * 1024))?;
            hook.prompt = if hook.hook_event_name == "UserPromptSubmit" {
                hook.prompt.map(|raw| {
                    let stripped = aitm::prompt::strip_injected_context(&raw);
                    let limit = stripped.floor_char_boundary(4096);
                    stripped[..limit].to_owned()
                })
            } else {
                None
            };
            hook.process = aitm::process::claude_ancestor();
            send(Request::Hook { hook })?;
        }
        Some("demo") => demo(args.next().as_deref() == Some("--live"))?,
        Some(mode @ ("observe" | "unobserve")) => {
            let source = args.next().context("missing source")?;
            send(Request::Observe {
                source,
                enabled: mode == "observe",
            })?;
        }
        Some(mode @ ("ack" | "undo")) => {
            let value = mode == "ack";
            let source = args.next().context("missing source")?;
            let session = args.next().context("missing session")?;
            let result = args.next().context("missing result")?;
            send(Request::Ack {
                source,
                session,
                result,
                value,
            })?;
        }
        Some(mode @ ("ack-issue" | "undo-issue")) => {
            let acknowledged = mode == "ack-issue";
            let source = args.next().context("missing source")?;
            let session = args.next().context("missing session")?;
            send(Request::AckIssue {
                source,
                session,
                acknowledged,
            })?;
        }
        Some("ack-all-issues") => {
            ensure!(args.next().is_none(), "unexpected ack-all-issues argument");
            send(Request::AckAllIssues { sessions: None })?;
        }
        Some("update") => run_update(args)?,
        Some("--version" | "-V") => println!("aitm {}", env!("CARGO_PKG_VERSION")),
        None => native()?,
        Some(origin) if origin.starts_with("chrome-extension://") => native()?,
        _ => anyhow::bail!(
            "usage: aitm snapshot | rescan | monitor-clients | usage [--client ID] [--search TEXT] [--page N] [--refresh] | replay [--client ID] < events.jsonl | hook | demo | observe/unobserve SOURCE | ack/undo SOURCE SESSION RESULT | ack-issue/undo-issue SOURCE SESSION | ack-all-issues | focus/refresh-browser/reopen-browser SOURCE SESSION | update [--check] [--json] [--yes]"
        ),
    }
    Ok(())
}
fn read_native(reader: &mut impl Read) -> Result<Option<Vec<u8>>> {
    let mut header = [0; 4];
    if reader.read(&mut header[..1])? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut header[1..])?;
    let n = u32::from_ne_bytes(header) as usize;
    ensure!(n <= 262144, "frame too large");
    let mut data = vec![0; n];
    reader.read_exact(&mut data)?;
    Ok(Some(data))
}
fn write_native(output: &mut impl Write, value: &impl serde::Serialize) -> Result<()> {
    let data = serde_json::to_vec(value)?;
    output.write_all(&(data.len() as u32).to_ne_bytes())?;
    output.write_all(&data)?;
    output.flush()?;
    Ok(())
}
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum NativeInput {
    Event(Box<Event>),
    Control(NativeControl),
}
#[derive(serde::Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum NativeControl {
    Listen { profile: String },
}
fn native() -> Result<()> {
    #[cfg(unix)]
    use interprocess::local_socket::prelude::*;
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    while let Some(data) = read_native(&mut input)? {
        let result = match serde_json::from_slice::<NativeInput>(&data) {
            Ok(NativeInput::Event(event)) => send(Request::Ingest { event }).map(|_| ()),
            Ok(NativeInput::Control(NativeControl::Listen { profile })) => {
                let mut stream = connect(Request::ListenBrowser { profile })?;
                #[cfg(unix)]
                stream.set_recv_timeout(Some(std::time::Duration::from_secs(20)))?;
                loop {
                    let command: navigation::BrowserCommand = read_json(&mut stream, 8192)?;
                    write_native(&mut output, &command)?;
                    let Some(data) = read_native(&mut input)? else {
                        return Ok(());
                    };
                    write_json(
                        &mut stream,
                        &serde_json::from_slice::<navigation::BrowserAck>(&data)?,
                    )?;
                }
            }
            Err(e) => Err(e.into()),
        };
        write_native(
            &mut output,
            &serde_json::json!({"ok":result.is_ok(),"error":result.err().map(|e|e.to_string())}),
        )?;
    }
    Ok(())
}
fn demo(live: bool) -> Result<()> {
    let mut streams = Vec::new();
    let now = chrono::Utc::now();
    let epoch = now.timestamp_millis();
    for (source, session, phase, ctx) in [
        ("Claude Code", "로그인 오류 수정", Phase::Waiting, 71),
        ("OpenClaw", "뉴스 요약 봇", Phase::Waiting, 0),
        ("Codex", "테스트 보강", Phase::Generating, 75),
        ("Codex", "마이그레이션 검토", Phase::Generating, 50),
        ("Hermes", "자료 수집", Phase::Tool, 84),
        ("ChatGPT", "시장 조사", Phase::Generating, 0),
        ("Gemini", "문서 초안", Phase::Ready, 0),
        ("Claude", "코드 리뷰", Phase::Ready, 0),
        ("Grok", "경쟁 제품 조사", Phase::Gap, 0),
    ] {
        let source = format!("{source} · 예시");
        let run = format!("demo-{epoch}");
        let observer = format!("demo-{session}");
        let mut steps = vec![
            (650, Change::Submitted),
            (480, Change::Tool),
            (235, Change::Generating),
        ];
        if ctx > 0 {
            steps.push((
                230,
                Change::Metrics {
                    tokens: 0,
                    estimated: false,
                    context: Some(ctx * 1280),
                    limit: Some(128000),
                    input_total: Some(640000),
                    output_total: Some(28000),
                    engine_tps: None,
                    response_tps: None,
                },
            ));
        }
        match phase {
            Phase::Waiting => steps.push((
                105,
                Change::Waiting {
                    reason: "approval".into(),
                },
            )),
            Phase::Tool => steps.push((160, Change::Tool)),
            Phase::Ready => {
                steps.push((
                    45,
                    Change::Ready {
                        result_id: "result".into(),
                        historical: false,
                    },
                ));
                steps.push((
                    45,
                    Change::Ended {
                        outcome: Outcome::Completed,
                    },
                ));
            }
            Phase::Gap => steps.push((180, Change::Lost)),
            Phase::Generating if source.starts_with("Codex") => {
                let tenths = if ctx == 75 { 426 } else { 183 };
                for tick in 0..60 {
                    steps.push((59 - tick, demo_metric(tick, tenths)));
                }
                streams.push((
                    session.to_owned(),
                    observer.clone(),
                    run.clone(),
                    tenths,
                    steps.len() as i64,
                ));
            }
            _ => {}
        }
        for (i, (ago, change)) in steps.into_iter().enumerate() {
            send(Request::Ingest {
                event: Box::new(Event {
                    schema_version: 1,
                    event_id: format!("{observer}-{epoch}-{i}"),
                    source_id: source.clone(),
                    session_id: session.into(),
                    observer_id: observer.clone(),
                    epoch,
                    seq: i as i64,
                    observed_at: now - chrono::Duration::seconds(ago),
                    request_id: run.clone(),
                    run_id: run.clone(),
                    call_id: String::new(),
                    evidence: "예시 데이터".into(),
                    change,
                }),
            })?;
        }
        if session == "테스트 보강" {
            for (call, label, parents, begin, finish, phase) in [
                (
                    "request",
                    "요청 수신",
                    vec![],
                    650,
                    Some(636),
                    Phase::Submitted,
                ),
                (
                    "scan",
                    "파일 탐색",
                    vec!["request"],
                    636,
                    Some(510),
                    Phase::Tool,
                ),
                (
                    "tests",
                    "기존 테스트 조회",
                    vec!["scan"],
                    510,
                    Some(470),
                    Phase::Tool,
                ),
                (
                    "docs",
                    "문서 조회",
                    vec!["scan"],
                    510,
                    Some(482),
                    Phase::Tool,
                ),
                (
                    "patch",
                    "수정 적용",
                    vec!["tests", "docs"],
                    469,
                    Some(335),
                    Phase::Tool,
                ),
                (
                    "test",
                    "테스트 실행",
                    vec!["patch"],
                    335,
                    Some(235),
                    Phase::Tool,
                ),
                (
                    "model",
                    "응답 생성",
                    vec!["test"],
                    235,
                    None,
                    Phase::Generating,
                ),
            ] {
                let event = Event {
                    schema_version: 1,
                    event_id: format!("{observer}-{epoch}-{call}"),
                    source_id: source.clone(),
                    session_id: session.into(),
                    observer_id: format!("graph-{observer}-{call}"),
                    epoch,
                    seq: 1,
                    observed_at: now,
                    request_id: run.clone(),
                    run_id: run.clone(),
                    call_id: call.into(),
                    evidence: "예시 데이터".into(),
                    change: Change::Span(Span {
                        name: label.into(),
                        parents: parents.into_iter().map(str::to_owned).collect(),
                        start: epoch - begin * 1000,
                        end: finish.map(|x| epoch - x * 1000),
                        phase,
                    }),
                };
                send(Request::Ingest {
                    event: Box::new(event),
                })?;
            }
        }
    }
    if live {
        let mut tick = 60;
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            for (session, observer, run, tenths, seq) in &mut streams {
                send(Request::Ingest {
                    event: Box::new(Event {
                        schema_version: 1,
                        event_id: format!("{observer}-{epoch}-{seq}"),
                        source_id: "Codex · 예시".into(),
                        session_id: session.clone(),
                        observer_id: observer.clone(),
                        epoch,
                        seq: *seq,
                        observed_at: chrono::Utc::now(),
                        request_id: run.clone(),
                        run_id: run.clone(),
                        call_id: "model".into(),
                        evidence: "예시 데이터".into(),
                        change: demo_metric(tick, *tenths),
                    }),
                })?;
                *seq += 1;
            }
            tick += 1;
        }
    }
    Ok(())
}

fn demo_metric(tick: i64, tenths: i64) -> Change {
    Change::Metrics {
        tokens: (((tick + 1) * tenths / 10) - (tick * tenths / 10)) as u32,
        estimated: true,
        context: None,
        limit: None,
        input_total: None,
        output_total: None,
        engine_tps: None,
        response_tps: None,
    }
}

#[derive(serde::Serialize)]
struct UpdateTargetJson {
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<aitm::update::UnsupportedReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason_message: Option<&'static str>,
}

impl UpdateTargetJson {
    fn from_target(target: &aitm::update::InstallTarget) -> Self {
        match target {
            aitm::update::InstallTarget::MacosAppBundle { app_path } => Self {
                kind: "macos_app_bundle",
                path: Some(app_path.display().to_string()),
                reason: None,
                reason_message: None,
            },
            aitm::update::InstallTarget::WindowsPortableDir { install_dir } => Self {
                kind: "windows_portable_dir",
                path: Some(install_dir.display().to_string()),
                reason: None,
                reason_message: None,
            },
            aitm::update::InstallTarget::Unsupported(reason) => Self {
                kind: "unsupported",
                path: None,
                reason: Some(*reason),
                reason_message: Some(reason.message()),
            },
        }
    }
}

#[derive(serde::Serialize)]
struct UpdateReportJson {
    status: &'static str,
    applied: bool,
    current_version: String,
    latest_version: String,
    tag_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    release_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    published_at: Option<String>,
    release_url: String,
    notes: String,
    notes_truncated: bool,
    can_self_update: bool,
    install_target: UpdateTargetJson,
    #[serde(skip_serializing_if = "Option::is_none")]
    asset: Option<aitm::update::ReleaseAsset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    sha256: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest_verified: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<String>,
}

fn print_release_notes(notes: &str, truncated: bool) {
    if !notes.is_empty() {
        println!("릴리즈 노트 요약:");
        for line in notes.lines() {
            println!("  {line}");
        }
        if truncated {
            println!("  (전체 변경 내역은 릴리즈 페이지에서 확인하세요.)");
        }
    }
}

fn run_update(args: impl Iterator<Item = String>) -> Result<()> {
    let mut check_only = false;
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--check" => check_only = true,
            "--json" => json = true,
            "--yes" | "-y" => {}
            "--help" | "-h" => {
                println!("usage: aitm update [--check] [--json] [--yes]");
                println!("  --check   GitHub 최신 릴리즈만 확인하고 다운로드·설치를 건너뜁니다.");
                println!("  --json    결과를 JSON 형식으로 출력합니다.");
                println!("  --yes     비대화형 업데이트 확인 플래그(기본 동작과 동일).");
                return Ok(());
            }
            _ => anyhow::bail!("usage: aitm update [--check] [--json] [--yes]"),
        }
    }

    let (api_url, policy) = aitm::update::configured_api_endpoint()?;
    let install_target = aitm::update::detect_install_target();
    let outcome = aitm::update::check_latest_release_with(
        &api_url,
        &policy,
        env!("CARGO_PKG_VERSION"),
        aitm::update::Platform::current(),
        install_target.clone(),
    )?;

    match outcome {
        aitm::update::CheckOutcome::UpToDate {
            current_version,
            latest_version,
            latest_tag,
            html_url,
            notes,
            notes_truncated,
        } => {
            if json {
                let report = UpdateReportJson {
                    status: "up_to_date",
                    applied: false,
                    current_version,
                    latest_version,
                    tag_name: latest_tag,
                    release_name: None,
                    published_at: None,
                    release_url: html_url,
                    notes,
                    notes_truncated,
                    can_self_update: false,
                    install_target: UpdateTargetJson::from_target(&install_target),
                    asset: None,
                    sha256: None,
                    digest_verified: None,
                    message: Some("이미 최신 버전입니다.".into()),
                };
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("현재 버전: v{current_version}");
                println!("최신 버전: v{latest_version} ({latest_tag})");
                println!("상태: 최신 버전입니다 (up-to-date)");
                println!("릴리즈: {html_url}");
                print_release_notes(&notes, notes_truncated);
            }
            Ok(())
        }
        aitm::update::CheckOutcome::UpdateAvailable(update) => {
            if check_only {
                if json {
                    let report = UpdateReportJson {
                        status: "update_available",
                        applied: false,
                        current_version: update.current_version.clone(),
                        latest_version: update.latest_version.clone(),
                        tag_name: update.tag_name.clone(),
                        release_name: update.release_name.clone(),
                        published_at: update.published_at.clone(),
                        release_url: update.html_url.clone(),
                        notes: update.notes.clone(),
                        notes_truncated: update.notes_truncated,
                        can_self_update: update.can_self_update(),
                        install_target: UpdateTargetJson::from_target(&update.install_target),
                        asset: update.asset.clone(),
                        sha256: None,
                        digest_verified: None,
                        message: None,
                    };
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!("현재 버전: v{}", update.current_version);
                    println!(
                        "최신 버전: v{} ({})",
                        update.latest_version, update.tag_name
                    );
                    println!("상태: 새 버전 사용 가능 (update-available)");
                    println!("릴리즈: {}", update.html_url);
                    if let Some(asset) = &update.asset {
                        let size_text = asset
                            .size
                            .map(|s| format!(" ({})", aitm::update::format_bytes(s)))
                            .unwrap_or_default();
                        let digest_text = if asset.sha256.is_some() {
                            ", SHA-256 검증 가능"
                        } else {
                            ""
                        };
                        println!("패키지: {}{size_text}{digest_text}", asset.name);
                    }
                    if let Some(path) = update.install_target.install_path() {
                        println!("설치 경로: {}", path.display());
                    } else if let Some(reason) = update.install_target.unsupported_reason() {
                        println!("안내: {}", reason.message());
                    }
                    print_release_notes(&update.notes, update.notes_truncated);
                }
                return Ok(());
            }

            if !update.can_self_update() {
                let explanation = if let Some(reason) = update.install_target.unsupported_reason() {
                    reason.message().to_owned()
                } else {
                    let expected = aitm::update::Platform::current()
                        .expected_asset_name()
                        .unwrap_or("플랫폼 패키지");
                    format!(
                        "이 릴리즈에 현재 플랫폼용 자동 업데이트 파일({expected})이 없습니다. 릴리즈 페이지에서 직접 받아 주세요."
                    )
                };
                if json {
                    let report = UpdateReportJson {
                        status: "manual_update_required",
                        applied: false,
                        current_version: update.current_version.clone(),
                        latest_version: update.latest_version.clone(),
                        tag_name: update.tag_name.clone(),
                        release_name: update.release_name.clone(),
                        published_at: update.published_at.clone(),
                        release_url: update.html_url.clone(),
                        notes: update.notes.clone(),
                        notes_truncated: update.notes_truncated,
                        can_self_update: false,
                        install_target: UpdateTargetJson::from_target(&update.install_target),
                        asset: update.asset.clone(),
                        sha256: None,
                        digest_verified: None,
                        message: Some(explanation),
                    };
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    println!("현재 버전: v{}", update.current_version);
                    println!(
                        "최신 버전: v{} ({})",
                        update.latest_version, update.tag_name
                    );
                    println!("상태: 수동 업데이트 필요 (manual-update-required)");
                    println!("사유: {explanation}");
                    println!("릴리즈: {}", update.html_url);
                    print_release_notes(&update.notes, update.notes_truncated);
                }
                return Ok(());
            }

            let mut announced_download = false;
            let staged = aitm::update::download_and_stage_update(
                &update,
                &policy,
                &std::env::temp_dir(),
                |progress| {
                    if json {
                        return;
                    }
                    match progress {
                        aitm::update::StageProgress::Downloading { .. } => {
                            if !announced_download {
                                announced_download = true;
                                if let Some(asset) = &update.asset {
                                    eprintln!("업데이트 패키지 다운로드 중: {}", asset.name);
                                }
                            }
                        }
                        aitm::update::StageProgress::Verifying => {
                            eprintln!("SHA-256 무결성 검증 중…");
                        }
                        aitm::update::StageProgress::Extracting => {
                            eprintln!("업데이트 패키지 압축 해제 중…");
                        }
                        aitm::update::StageProgress::Validating => {
                            eprintln!("번들 및 실행 파일 구조 검증 중…");
                        }
                    }
                },
            )?;

            if let Err(err) = aitm::update::spawn_detached_installer(&staged, false) {
                let _ = std::fs::remove_dir_all(&staged.staging_root);
                return Err(err);
            }

            if json {
                let report = UpdateReportJson {
                    status: "applying",
                    applied: true,
                    current_version: update.current_version.clone(),
                    latest_version: update.latest_version.clone(),
                    tag_name: update.tag_name.clone(),
                    release_name: update.release_name.clone(),
                    published_at: update.published_at.clone(),
                    release_url: update.html_url.clone(),
                    notes: update.notes.clone(),
                    notes_truncated: update.notes_truncated,
                    can_self_update: true,
                    install_target: UpdateTargetJson::from_target(&update.install_target),
                    asset: update.asset.clone(),
                    sha256: Some(staged.sha256),
                    digest_verified: Some(staged.digest_verified),
                    message: Some(
                        "백그라운드 교체를 시작했습니다. 잠시 후 새 버전이 적용됩니다.".into(),
                    ),
                };
                println!("{}", serde_json::to_string_pretty(&report)?);
            } else {
                println!("현재 버전: v{}", update.current_version);
                println!(
                    "최신 버전: v{} ({})",
                    update.latest_version, update.tag_name
                );
                println!("상태: 업데이트 적용 중 (applying)");
                if let Some(path) = staged.target.install_path() {
                    println!("설치 경로: {}", path.display());
                }
                println!(
                    "SHA-256: {} ({})",
                    staged.sha256,
                    if staged.digest_verified {
                        "무결성 검증 완료"
                    } else {
                        "압축 구조 검증 완료"
                    }
                );
                println!("릴리즈: {}", update.html_url);
                println!("백그라운드 교체를 시작했습니다. 잠시 후 새 버전이 적용됩니다.");
            }
            Ok(())
        }
    }
}
