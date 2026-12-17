use super::*;
use chrono::DateTime;

fn export(rows: &[Arc<Row>], query: &Query, timezone: &str, collected: i64, csv: bool) -> String {
    let mut output = vec![];
    Export {
        rows,
        query,
        timezone,
        collected,
        today: date("2026-11-01"),
    }
    .write(&mut output, csv)
    .unwrap();
    String::from_utf8(output).unwrap()
}
fn date(s: &str) -> NaiveDate {
    s.parse().unwrap()
}
fn obs(
    client: &str,
    model: &str,
    id: &str,
    stamp: &str,
    input: i64,
    cached: i64,
    cost: Option<f64>,
) -> Record {
    Record {
        client: client.into(),
        model: model.into(),
        provider: if client == "codex" {
            "openai"
        } else {
            "anthropic"
        }
        .into(),
        at: Some(
            DateTime::parse_from_rfc3339(stamp)
                .unwrap()
                .timestamp_millis(),
        ),
        session: Some(id.into()),
        project: Some((format!("{client}-opaque-key"), "demo".into())),
        input,
        cache_read: cached,
        cache_write: 5,
        output: 3,
        messages: 1,
        cost,
        price: if cost.is_some() {
            "estimated"
        } else {
            "unpriced"
        }
        .into(),
        ..Default::default()
    }
}
fn fixture() -> Vec<Record> {
    vec![
        obs(
            "codex",
            "same",
            "s",
            "2026-11-01T03:59:00Z",
            20,
            5,
            Some(0.),
        ),
        obs(
            "codex",
            "second",
            "s",
            "2026-11-01T04:01:00Z",
            10,
            10,
            Some(0.4),
        ),
        obs("claude", "same", "s", "2026-11-01T05:30:00Z", 12, 20, None),
        obs(
            "claude",
            "same",
            "s",
            "2026-11-01T06:30:00Z",
            50,
            30,
            Some(0.2),
        ),
        Record {
            client: "warp".into(),
            model: "account".into(),
            aggregate: true,
            messages: 12,
            cost: Some(1.25),
            price: "reported".into(),
            ..Default::default()
        },
        Record {
            client: "pi".into(),
            model: "undated".into(),
            input: 100,
            messages: 1,
            price: "unpriced".into(),
            ..Default::default()
        },
    ]
}
#[test]
fn calendar_inclusive_local_periods_and_timezone_change() {
    let today = date("2026-11-01");
    assert_eq!(Period::Week.dates(today), Some((date("2026-10-26"), today)));
    assert_eq!(
        Period::ThirtyDays.dates(today),
        Some((date("2026-10-03"), today))
    );
    assert_eq!(Period::Month.dates(today), Some((today, today)));
    for (zone, count) in [
        (chrono_tz::America::New_York, 3),
        (chrono_tz::Asia::Seoul, 4),
    ] {
        let index = Index::new(fixture(), zone);
        let r = index.report(
            &Query {
                period: Period::Custom(today, today),
                ..Default::default()
            },
            today,
        );
        assert_eq!(r.summary.messages, Some(count));
        assert_eq!(r.summary.sessions, 2);
        assert_eq!(r.summary.requests, None);
    }
}
#[test]
fn preceding_period_uses_adjacent_inclusive_calendar_days() {
    let leap_day = date("2028-02-29");
    let march = date("2028-03-01");
    assert_eq!(
        Period::Custom(leap_day, march).preceding(march),
        Some(Period::Custom(date("2028-02-27"), date("2028-02-28")))
    );
    assert_eq!(
        Period::Today.preceding(march),
        Some(Period::Custom(leap_day, leap_day))
    );
    assert_eq!(Period::All.preceding(march), None);
    assert_eq!(Period::Custom(march, leap_day).preceding(march), None);
    assert_eq!(Period::Today.preceding(NaiveDate::MIN), None);
}
#[test]
fn repeated_hours_profile_and_midnight_distinct_sessions() {
    let today = date("2026-11-01");
    let index = Index::new(fixture(), chrono_tz::America::New_York);
    let mut q = Query {
        group: Group::Hour,
        period: Period::Week,
        sort: Sort::Name,
        ascending: true,
        ..Default::default()
    };
    let r = index.report(&q, today);
    assert_eq!(r.rows.len(), 4);
    assert_eq!(r.summary.sessions, 2);
    assert_eq!(r.rows[2].key, Key::Hour(today, 1, -14400));
    assert_eq!(r.rows[3].key, Key::Hour(today, 1, -18000));
    q.group = Group::Profile;
    let r = index.report(&q, today);
    assert_eq!(r.rows.len(), 24);
    assert_eq!(r.rows[1].values.messages, Some(2));
    q.group = Group::ClientModel;
    q.scope.push(Key::Hour(today, 1, -18000));
    let r = index.report(&q, today);
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.rows[0].values.input, Some(50));
    assert_eq!(r.rows[0].values.cost_usd, Some(0.2));
}
#[test]
fn faceted_groups_and_privacy_safe_full_exports() {
    let today = date("2026-11-01");
    let index = Index::new(fixture(), chrono_tz::UTC);
    let mut q = Query {
        period: Period::All,
        group: Group::Session,
        ..Default::default()
    };
    q.clients.extend(["codex".into(), "claude".into()]);
    q.models.insert(("openai".into(), "same".into()));
    q.providers.insert("openai".into());
    q.search = "s".into();
    let r = index.report(&q, today);
    assert_eq!(r.rows.len(), 1);
    assert_eq!(r.summary.cost_usd, Some(0.));
    assert_eq!(r.summary.reasoning, None);
    assert_eq!(
        r.rows[0].key,
        Key::Session("codex".into(), Some("s".into()))
    );
    q.providers.insert("anthropic".into());
    q.models.insert(("anthropic".into(), "same".into()));
    let r = index.report(&q, today);
    assert_eq!(r.rows.len(), 2);
    assert_eq!(r.summary.coverage(), "partial");
    assert_eq!(r.summary.unpriced, 1);
    assert!((r.summary.cache_hit_rate.unwrap() - 55. / 152.).abs() < 1e-12);
    q.group = Group::Project;
    q.search.clear();
    let projects = index.report(&q, today);
    assert_eq!(projects.rows.len(), 2);
    assert_ne!(projects.rows[0].key, projects.rows[1].key);
    q.scope.push(projects.rows[0].key.clone());
    q.group = Group::Session;
    let r = index.report(&q, today);
    assert_eq!(r.rows.len(), 1);
    let json = export(&r.rows, &q, "UTC", 1, false);
    let data: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(data["metadata"]["version"], 1);
    assert!(data["rows"][0]["reasoning"].is_null());
    let csv = export(&r.rows, &q, "UTC", 1, true);
    assert_eq!(csv.lines().count(), 2);
    assert!(csv.starts_with("name,group_key_json,tokens,"));
    q.search = "/private/hidden-prompt".into();
    let r = index.report(&q, today);
    assert!(r.rows.is_empty());
    assert!(r.summary.tokens.is_some());
    assert!(!export(&r.rows, &q, "UTC", 1, false).contains("hidden-prompt"));
}
#[test]
fn account_only_rows_unknown_sessions_cost_sort_and_activity() {
    let today = date("2026-11-01");
    let index = Index::new(fixture(), chrono_tz::America::New_York);
    let mut q = Query {
        period: Period::All,
        group: Group::Session,
        sort: Sort::Cost,
        ..Default::default()
    };
    let r = index.report(&q, today);
    assert_eq!(r.rows.len(), 4);
    assert_eq!(r.summary.requests, Some(12));
    assert_eq!(r.summary.sessions, 2);
    assert!(r.summary.unidentified_session);
    let account = r
        .rows
        .iter()
        .find(|r| matches!(r.key, Key::Account(..)))
        .unwrap();
    assert_eq!(account.values.tokens, None);
    assert_eq!(account.values.sessions, 0);
    assert_eq!(r.active_days, 2);
    assert_eq!(r.longest_streak, 2);
    assert_eq!(r.current_streak, 2);
    assert_eq!(r.rows.last().unwrap().values.cost_usd, None);
    q.ascending = true;
    assert_eq!(
        index.report(&q, today).rows.last().unwrap().values.cost_usd,
        None
    );
    q.period = Period::Today;
    q.group = Group::Month;
    let r = index.report(&q, today);
    assert_eq!(r.summary.requests, None);
    assert_eq!(r.rows.len(), 1);
}
#[test]
fn cached_columns_preserve_order_and_scope() {
    let index = Index::new(fixture(), chrono_tz::UTC);
    let today = date("2026-11-01");
    let mut q = Query {
        period: Period::All,
        group: Group::Session,
        ..Default::default()
    };
    let initial = index.report(&q, today);
    for sort in [
        Sort::Name,
        Sort::Tokens,
        Sort::Cost,
        Sort::Sessions,
        Sort::Messages,
        Sort::CacheHit,
    ] {
        for ascending in [true, false] {
            q.sort = sort;
            q.ascending = ascending;
            let mut expected = initial.rows.to_vec();
            expected.sort_unstable_by(|a, b| compare_rows(a, b, sort, ascending));
            let actual = index.report(&q, today);
            assert!(
                actual
                    .rows
                    .iter()
                    .zip(&expected)
                    .all(|(a, b)| Arc::ptr_eq(a, b))
            );
            assert!(Arc::ptr_eq(&actual.rows, &index.report(&q, today).rows));
        }
    }
    q.clients.insert("codex".into());
    let filtered = index.report(&q, today);
    assert!(filtered.rows.len() < initial.rows.len());
    assert!(!Arc::ptr_eq(&initial.rows, &filtered.rows));
}

#[test]
#[ignore = "run with cargo test --release -p aitm usage_cached_100k -- --ignored --nocapture"]
fn usage_cached_100k() {
    let today = date("2026-11-01");
    let events = (0..100_000)
        .map(|i| {
            let mut r = obs(
                if i % 3 == 0 { "claude" } else { "codex" },
                &format!("model-{}", i % 7),
                &format!("session-{i:06}"),
                "2026-11-01T10:30:00Z",
                i % 19000,
                i % 800,
                Some((i % 1000) as f64 / 100.),
            );
            r.at = Some(r.at.unwrap() - i % 720 * 3_600_000);
            r
        })
        .collect();
    let started = std::time::Instant::now();
    let index = Index::new(events, chrono_tz::America::New_York);
    let build = started.elapsed();
    let mut samples = vec![];
    let mut first_queries = vec![];
    for i in 0..32 {
        let mut q = Query {
            period: Period::All,
            group: Group::Session,
            sort: if i % 3 == 0 { Sort::Cost } else { Sort::Tokens },
            ascending: i % 2 == 0,
            ..Default::default()
        };
        match i % 4 {
            0 => {}
            1 => {
                q.clients.insert("codex".into());
            }
            2 => {
                q.providers.insert("anthropic".into());
            }
            _ => {
                q.models.insert(("openai".into(), "model-4".into()));
            }
        }
        let start = std::time::Instant::now();
        let report = std::hint::black_box(index.report(&q, today));
        let elapsed = start.elapsed();
        assert!(!report.rows.is_empty());
        if i < 4 {
            first_queries.push(elapsed);
        } else {
            samples.push(elapsed);
        }
    }
    samples.sort();
    println!(
        "100,000 session × model observations; index {build:?}; first four filter scopes {first_queries:?}; {} cached filter+sort runs; median {:?}, p95 {:?}, max {:?}",
        samples.len(),
        samples[samples.len() / 2],
        samples[(samples.len() * 95).div_ceil(100) - 1],
        samples.last().unwrap()
    );
}

#[test]
fn exports_include_every_filtered_row_across_pages() {
    let records = (0..87)
        .map(|i| {
            obs(
                "codex",
                "same",
                &format!("session-{i:03}"),
                "2026-11-01T06:30:00Z",
                i,
                1,
                Some(0.),
            )
        })
        .collect();
    let q = Query {
        group: Group::Session,
        period: Period::All,
        search: "session-".into(),
        ..Default::default()
    };
    let report = Index::new(records, chrono_tz::UTC).report(&q, date("2026-11-01"));
    assert_eq!(export(&report.rows, &q, "UTC", 1, true).lines().count(), 88);
    let doc: serde_json::Value =
        serde_json::from_str(&export(&report.rows, &q, "UTC", 1, false)).unwrap();
    assert_eq!(doc["rows"].as_array().unwrap().len(), 87);
}

#[test]
fn repo_worktree_and_folder_groups_preserve_deleted_worktrees_and_never_export_paths() {
    use crate::workspace::{SessionWorkspace, WorkspaceCatalog, WorkspaceEntry, WorkspaceLookup};

    let main_cwd = "/Users/secret-owner/code/ai-taskmanager";
    let wt_cwd = "/Users/secret-owner/orca/workspaces/ai-taskmanager/feat-quota";
    let nongit_cwd = "/Users/secret-owner/scratch/notes";
    let main_hash = crate::workspace::cwd_hash(main_cwd);
    let wt_hash = crate::workspace::cwd_hash(wt_cwd);
    let nongit_hash = crate::workspace::cwd_hash(nongit_cwd);
    let repo_id = crate::workspace::sha256_hex("git:/Users/secret-owner/code/ai-taskmanager/.git");
    let wt_main_id = crate::workspace::sha256_hex(&format!("wt:{main_cwd}"));
    let wt_feat_id = crate::workspace::sha256_hex(&format!("wt:{wt_cwd}"));

    let catalog = WorkspaceCatalog {
        revision: 1,
        entries: vec![
            WorkspaceEntry {
                cwd_hash: main_hash.clone(),
                claude_slug_hash: None,
                cwd: main_cwd.into(),
                folder_label: "ai-taskmanager".into(),
                repo_id: Some(repo_id.clone()),
                repo_name: Some("ai-taskmanager".into()),
                repo_root: Some(main_cwd.into()),
                git_common_dir: Some(format!("{main_cwd}/.git")),
                remote_url_norm: Some("github.com/benghak/ai-taskmanager".into()),
                worktree_id: Some(wt_main_id.clone()),
                worktree_root: Some(main_cwd.into()),
                worktree_name: Some("ai-taskmanager".into()),
                is_main_worktree: Some(true),
                last_branch: Some("main".into()),
                resolution_source: "git_fs".into(),
                deleted: false,
            },
            WorkspaceEntry {
                cwd_hash: wt_hash.clone(),
                claude_slug_hash: None,
                cwd: wt_cwd.into(),
                folder_label: "feat-quota".into(),
                repo_id: Some(repo_id.clone()),
                repo_name: Some("ai-taskmanager".into()),
                repo_root: Some(main_cwd.into()),
                git_common_dir: Some(format!("{main_cwd}/.git")),
                remote_url_norm: Some("github.com/benghak/ai-taskmanager".into()),
                worktree_id: Some(wt_feat_id.clone()),
                worktree_root: Some(wt_cwd.into()),
                worktree_name: Some("feat-quota".into()),
                is_main_worktree: Some(false),
                last_branch: Some("feat/quota".into()),
                resolution_source: "git_fs".into(),
                deleted: true,
            },
            WorkspaceEntry {
                cwd_hash: nongit_hash.clone(),
                claude_slug_hash: None,
                cwd: nongit_cwd.into(),
                folder_label: "notes".into(),
                repo_id: None,
                repo_name: None,
                repo_root: None,
                git_common_dir: None,
                remote_url_norm: None,
                worktree_id: None,
                worktree_root: None,
                worktree_name: None,
                is_main_worktree: None,
                last_branch: None,
                resolution_source: "non_git".into(),
                deleted: false,
            },
        ],
        sessions: vec![SessionWorkspace {
            client: "claude".into(),
            session_id: "claude-wt".into(),
            cwd_hash: wt_hash.clone(),
            git_branch: Some("feat/quota".into()),
        }],
    };
    let lookup = Arc::new(WorkspaceLookup::from_catalog(&catalog));

    let mut r1 = obs(
        "codex",
        "gpt-5",
        "s1",
        "2026-11-01T05:00:00Z",
        100,
        0,
        Some(0.5),
    );
    r1.project = Some((main_hash.clone(), "ai-taskmanager".into()));

    let mut r2 = obs(
        "claude",
        "claude-sonnet-4-6",
        "claude-wt",
        "2026-11-01T05:10:00Z",
        200,
        0,
        Some(1.0),
    );
    r2.project = Some(("lossy-slug-hash".into(), "feat-quota".into()));

    let mut r3 = obs(
        "codex",
        "gpt-5",
        "s3",
        "2026-11-01T05:20:00Z",
        50,
        0,
        Some(0.25),
    );
    r3.project = Some((nongit_hash.clone(), "notes".into()));

    let today = date("2026-11-01");
    let index = Index::with_workspaces(vec![r1, r2, r3], chrono_tz::UTC, lookup);

    // Group::Repo combines main + deleted worktree under one repo, and isolates non-git.
    let q_repo = Query {
        period: Period::All,
        group: Group::Repo,
        ..Default::default()
    };
    let repos = index.report(&q_repo, today);
    assert_eq!(repos.rows.len(), 2);
    let repo_row = repos
        .rows
        .iter()
        .find(|r| matches!(&r.key, Key::Repo(Some((id, _))) if id == &repo_id))
        .expect("git repo row");
    assert_eq!(repo_row.values.cost_usd, Some(1.5));

    // Drill into that repo by Group::Worktree shows both active main and deleted worktree.
    let q_wt = Query {
        period: Period::All,
        group: Group::Worktree,
        scope: vec![repo_row.key.clone()],
        ..Default::default()
    };
    let wts = index.report(&q_wt, today);
    assert_eq!(wts.rows.len(), 2);
    assert!(
        wts.rows
            .iter()
            .any(|r| matches!(&r.key, Key::Worktree(id, _, true) if id == &wt_feat_id))
    );
    assert!(
        wts.rows
            .iter()
            .any(|r| matches!(&r.key, Key::Worktree(id, _, false) if id == &wt_main_id))
    );

    // Group::Folder shows all 3 folders with deleted flag preserved, and exports leak zero paths.
    let q_folder = Query {
        period: Period::All,
        group: Group::Folder,
        ..Default::default()
    };
    let folders = index.report(&q_folder, today);
    assert_eq!(folders.rows.len(), 3);
    for (rows, q) in [
        (&repos.rows, &q_repo),
        (&wts.rows, &q_wt),
        (&folders.rows, &q_folder),
    ] {
        for csv in [false, true] {
            let out = export(rows, q, "UTC", 1, csv);
            assert!(
                !out.contains("secret-owner") && !out.contains("/Users/"),
                "raw local path leaked into export: {out}"
            );
        }
    }
}

#[test]
fn category_cells_reconcile_filtered_lists_without_inventing_timestamps() {
    let today = date("2026-11-01");
    for zone in [
        chrono_tz::America::New_York,
        chrono_tz::Asia::Seoul,
        chrono_tz::UTC,
    ] {
        let index = Index::new(fixture(), zone);
        for group in [
            Group::Model,
            Group::Agent,
            Group::ClientModel,
            Group::Provider,
        ] {
            for period in [Period::Today, Period::All, Period::Week] {
                for variant in 0..6 {
                    let mut q = Query {
                        group,
                        period,
                        ..Default::default()
                    };
                    match variant {
                        1 => {
                            q.clients.insert("claude".into());
                        }
                        2 => {
                            q.providers.insert("openai".into());
                        }
                        3 => {
                            q.models.insert(("anthropic".into(), "same".into()));
                        }
                        4 => q.scope.push(Key::Profile(1)),
                        5 => q.search = "SAME".into(),
                        _ => {}
                    }
                    let report = index.report(&q, today);
                    let data = index.category_grid(&q, today, &report);
                    assert_eq!(data.series.len(), report.rows.len());
                    for item in &data.series {
                        assert!(Arc::ptr_eq(&report.rows[item.row_index], &item.row));
                        let mut tokens = None;
                        let mut messages = None;
                        let mut cost = None;
                        for values in item.cells.iter().map(|c| &c.values).chain([&item.unplaced]) {
                            if let Some(v) = values.tokens {
                                *tokens.get_or_insert(0_i64) += v;
                            }
                            if let Some(v) = values.messages {
                                *messages.get_or_insert(0_i64) += v;
                            }
                            if let Some(v) = values.cost_usd {
                                *cost.get_or_insert(0.) += v;
                            }
                        }
                        assert_eq!(tokens, item.row.values.tokens);
                        assert_eq!(messages, item.row.values.messages);
                        assert_eq!(cost, item.row.values.cost_usd);
                        assert_eq!(item.unplaced.requests, item.row.values.requests);
                        assert!(
                            item.cells
                                .iter()
                                .all(|cell| data.intervals.get(usize::from(cell.column)).is_some())
                        );
                    }
                    q.sort = Sort::Name;
                    q.ascending = true;
                    let reordered = index.category_grid(&q, today, &index.report(&q, today));
                    assert!(
                        data.series
                            .iter()
                            .map(|s| &s.row.key)
                            .eq(reordered.series.iter().map(|s| &s.row.key))
                    );
                }
            }
        }
    }
}

#[test]
fn time_series_keep_dst_offsets_midnight_zero_missing_and_search_distinct() {
    let today = date("2026-11-01");
    let index = Index::new(fixture(), chrono_tz::America::New_York);
    let mut q = Query {
        group: Group::Model,
        period: Period::Today,
        ..Default::default()
    };
    let series = index.category_grid(&q, today, &index.report(&q, today));
    assert_eq!(series.intervals.len(), 24);
    let repeated = &series
        .series
        .iter()
        .find(|s| s.row.key == Key::Model("anthropic".into(), "same".into()))
        .unwrap()
        .cells;
    assert_eq!(repeated.len(), 1);
    assert_eq!(repeated[0].column, 1);
    assert_eq!(repeated[0].values.messages, Some(2));
    assert_eq!(repeated[0].values.cost_usd, Some(0.2));
    assert_eq!(repeated[0].values.unpriced, 1);
    q.group = Group::Hour;
    q.search = "01:00 −04:00".into();
    let hourly = index.skyline(&q, today, SkylineHorizon::Days14);
    assert_eq!(hourly.cells.len(), 1);
    assert_eq!(hourly.cells[0].values.messages, Some(1));
    assert!(!hourly.cells[0].has_dst_repeat);
    q.search.clear();
    let both = index.skyline(&q, today, SkylineHorizon::Days14);
    assert!(
        both.cells
            .iter()
            .any(|c| c.has_dst_repeat && c.hour == 1 && c.values.messages == Some(2))
    );
    q.group = Group::Agent;
    q.period = Period::Week;
    let mut events = vec![
        obs("codex", "m", "s", "2026-10-31T14:59:59Z", 10, 0, None),
        obs("codex", "m", "s", "2026-10-31T15:00:00Z", 0, 0, Some(0.)),
    ];
    events[1].cache_write = 0;
    events[1].output = 0;
    let seoul = Index::new(events, chrono_tz::Asia::Seoul);
    let series = seoul.category_grid(&q, today, &seoul.report(&q, today));
    assert_eq!(series.series[0].cells.len(), 2);
    assert_eq!(series.series[0].cells[0].column, 5);
    assert_eq!(series.series[0].cells[0].values.cost_usd, None);
    assert_eq!(series.series[0].cells[1].column, 6);
    assert_eq!(series.series[0].cells[1].values.tokens, Some(0));
    assert_eq!(series.series[0].cells[1].values.cost_usd, Some(0.));
    q.search = "not present".into();
    assert!(
        seoul
            .category_grid(&q, today, &seoul.report(&q, today))
            .series
            .is_empty()
    );
}

#[test]
fn long_sparse_series_cover_every_day_and_every_category_with_stable_scale() {
    let today = date("2026-11-01");
    let events = (0..137)
        .map(|n| {
            let mut r = obs(
                "codex",
                &format!("shared-prefix-long-model-{n:03}"),
                "s",
                "2026-11-01T01:00:00Z",
                n,
                0,
                Some(n as f64 / 10.),
            );
            r.at = Some(r.at.unwrap() - n * 86_400_000 * 3);
            r
        })
        .collect();
    let idx = Index::new(events, chrono_tz::UTC);
    let q = Query {
        period: Period::All,
        group: Group::Model,
        ..Default::default()
    };
    let grid = idx.category_grid(&q, today, &idx.report(&q, today));
    assert_eq!(grid.series.len(), 137);
    assert_eq!(
        grid.series.iter().map(|r| r.cells.len()).sum::<usize>(),
        137
    );
    assert_eq!(grid.maxima, [144., 13.6, 1.]);
    assert!(grid.intervals.len() <= 31);
    assert_eq!(
        grid.intervals.first().unwrap().start,
        today - Days::new(408)
    );
    assert_eq!(grid.intervals.last().unwrap().end, today);
    for pair in grid.intervals.windows(2) {
        assert_eq!(pair[0].end.succ_opt(), Some(pair[1].start));
    }
    for series in grid.series {
        let cell = &series.cells[0];
        let interval = grid.intervals[usize::from(cell.column)];
        let mut selected = q.clone();
        selected.period = Period::Custom(interval.start, interval.end);
        selected.scope.push(series.row.key.clone());
        assert_eq!(
            idx.report(&selected, today).summary.tokens,
            cell.values.tokens
        );
    }
}

#[test]
#[ignore = "release scaling check for the desktop category grid"]
fn usage_series_100k() {
    let today = date("2026-11-01");
    let events = (0..100_000)
        .map(|i| {
            let mut r = obs(
                if i % 3 == 0 { "claude" } else { "codex" },
                &format!("model-{}", i % 257),
                &format!("session-{i:06}"),
                "2026-11-01T10:30:00Z",
                i % 19000,
                i % 800,
                Some((i % 1000) as f64 / 100.),
            );
            r.at = Some(r.at.unwrap() - i % 8760 * 3_600_000);
            r
        })
        .collect();
    let index = Index::new(events, chrono_tz::Asia::Seoul);
    for group in [Group::Model, Group::Agent] {
        let query = Query {
            period: Period::Year,
            group,
            ..Default::default()
        };
        let report = index.report(&query, today);
        let mut samples = Vec::new();
        for _ in 0..10 {
            let start = std::time::Instant::now();
            let grid = index.category_grid(&query, today, &report);
            samples.push(start.elapsed());
            assert_eq!(grid.series.len(), report.rows.len());
            assert_eq!(
                grid.series
                    .iter()
                    .flat_map(|s| &s.cells)
                    .filter_map(|cell| cell.values.tokens)
                    .sum::<i64>(),
                report.summary.tokens.unwrap()
            );
        }
        samples.sort();
        println!(
            "{group:?}, {} categories, 100k events, 10 background projections, median {:?}, max {:?}",
            report.rows.len(),
            samples[5],
            samples[9]
        );
    }
}
