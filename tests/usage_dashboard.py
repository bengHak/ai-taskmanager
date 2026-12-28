"""Check the pinned CLI and the richer offline event contract on synthetic logs."""
import argparse
from contextlib import closing
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import shutil
import socket
import sqlite3
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
EXE = ".exe" if os.name == "nt" else ""
THREAD = "019af000-0000-7000-8000-000000000001"
PRIVATE = "NEVER_EXPORT_TEST_PROMPT"
TIMES = ["2026-11-01T03:59:00Z", "2026-11-01T04:01:00Z",
         "2026-11-01T05:30:00Z", "2026-11-01T06:30:00Z"]


def put(path, text):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


def logs(profile, times=TIMES, multiplier=None):
    """Session / date / model keys are visible on the same source observations."""
    weights = multiplier or [1] * len(times)
    config = profile / ("AppData/Roaming/tokscale" if os.name == "nt" else ".config/tokscale")
    put(config/"settings.json", json.dumps({"scanner": {"bucketTimezone": "America/New_York"}}))
    prices = {model: {"input_cost_per_token": .000002, "output_cost_per_token": .00001,
                      "cache_read_input_token_cost": .000001, "cache_creation_input_token_cost": .000003}
              for model in ["gpt-5", "claude-sonnet-4-6"]}
    for name in ["litellm", "models-dev", "openrouter"]:
        put(config/"cache"/f"pricing-{name}.json", json.dumps({"timestamp": int(time.time()), "data": prices}))
    codex = [dict(type="session_meta", payload=dict(id=THREAD, cwd="/private/synthetic-team-a/console",
                                                   model_provider="openai"))]
    claude = []
    for i, (stamp, weight) in enumerate(zip(times, weights)):
        codex.extend([dict(type="turn_context", timestamp=stamp, payload=dict(model="gpt-5")),
                      dict(type="event_msg", timestamp=stamp, payload=dict(type="token_count", info=dict(
                          last_token_usage=dict(input_tokens=(100+i)*weight, cached_input_tokens=20*weight,
                                                output_tokens=30*weight, reasoning_output_tokens=8*weight))))])
        claude.append(dict(type="assistant", sessionId="design-review", uuid=f"row-{i}", timestamp=stamp,
                           cwd="/private/synthetic-team-b/console", requestId=f"reply-{i}",
                           message=dict(role="assistant", id=f"msg-{i}",
                                        model="claude-sonnet-4-6" if i % 3 else "unknown-test-model",
                                        usage=dict(input_tokens=32*weight, output_tokens=19*weight,
                                                   cache_read_input_tokens=12*weight, cache_creation_input_tokens=2*weight),
                                        content=[dict(type="text", text=PRIVATE)])))
    def write_rows(path, rows):
        put(profile/path, "".join(json.dumps(v)+"\n" for v in rows))
    write_rows(f".codex/sessions/rollout-2026-11-01T03-59-00-{THREAD}.jsonl", codex)
    write_rows(".claude/projects/-private-synthetic-team-b-console/design-review.jsonl", claude)
    put(config/"warp-cache/usage.json", json.dumps({"syncedAt": times[-1], "usage": {"requestsUsed": 4, "spendCents": 125}}))
    return config


def safe(raw):
    for private in [PRIVATE, "/private/synthetic", "synthetic-team-b-console", "msg-0", "reply-0"]:
        assert private.encode() not in raw, "Private source data reached the usage contract"
    return raw


def antigravity_db(path, rows):
    """Only the generation usage and planner timestamp fields read by Tokscale."""
    def varint(n):
        return bytes([n]) if n < 128 else bytes([128 | (n & 127)]) + varint(n >> 7)

    def field(key, value):
        if isinstance(value, int):
            return varint(key << 3) + varint(value)
        if isinstance(value, str):
            value = value.encode()
        return varint(key << 3 | 2) + varint(len(value)) + value

    path.parent.mkdir(parents=True, exist_ok=True)
    with closing(sqlite3.connect(path)) as db, db:
        db.execute("CREATE TABLE gen_metadata(idx INTEGER, data BLOB)")
        db.execute("CREATE TABLE steps(step_type INTEGER, metadata BLOB)")
        for idx, (stamp, model, label, response, tokens) in enumerate(rows):
            # 5 output includes 2 reasoning tokens. Total = input + 5 + 7 cached.
            usage = field(2, tokens) + field(3, 5) + field(5, 7) + field(9, 2) + field(10, 3)
            if response:
                usage += field(11, response)
            chat = field(4, usage) + field(19, model) + field(21, label)
            db.execute("INSERT INTO gen_metadata VALUES (?, ?)", (idx, field(1, chat)))
            metadata = field(1, field(1, stamp)) + field(9, usage) + field(20, field(3, idx))
            db.execute("INSERT INTO steps VALUES (15, ?)", (metadata,))


def orca_session_root(profile):
    app_data = ("AppData/Roaming" if os.name == "nt" else
                "Library/Application Support" if sys.platform == "darwin" else ".config")
    return profile/app_data/"orca/agy-sessions"


def check_orca_usage(profile, config, cli, env):
    # These existing conversations predate the refresh. The first scan already
    # cached Codex and Claude. A second scan must not add another copy.
    homes = orca_session_root(profile)
    midnight = int(datetime.fromisoformat("2026-12-16T00:00:00+09:00").timestamp())
    neon = "gemini-4-neon"
    before = (midnight-1, neon, "Gemini 4 Neon (XHigh)", "reply-0", 100)
    after = (midnight, neon, "Gemini 4 Neon (High)", "reply-1", 200)
    other = (midnight-2, "unknown-test-model", "Other", "", 300)
    antigravity_db(homes/"first/conversations/a.db", [before, after, (*before[:3], "reply-2", 50)])
    antigravity_db(homes/"second/conversations/b.db", [after, other])
    antigravity_db(profile/".gemini/antigravity-cli/conversations/c.db", [after, (*after[:3], "reply-4", 100)])
    antigravity_db(homes/"first/cache/ignored.db", [(*before[:3], "ignored", 900)])
    configured = profile/"extra"
    antigravity_db(configured/"d.db", [(*other[:3], "reply-3", 20)])
    settings = config/"settings.json"
    data = json.loads(settings.read_bytes())
    # Only the first Orca home needs discovery. Preserve explicit paths, and
    # count a record with no response ID just once across overlapping paths.
    data["scanner"]["extraScanPaths"] = {"antigravity-cli": [str(homes/"second/conversations"), str(configured)]}
    put(settings, json.dumps(data))
    original = settings.read_bytes()

    def report(day):
        query = {"period": {"Custom": [day, day]}, "group": "Model", "clients": ["antigravity-cli"]}
        raw = subprocess.check_output([*cli, "--refresh", "--wait", "30", "--query", json.dumps(query)],
                                      env=dict(env, TZ="Asia/Seoul"), timeout=40)
        result = json.loads(safe(raw))
        assert result["status"] == "ready" and result["timezone"] == "Asia/Seoul"
        return result["report"]

    first = report("2026-12-15")
    models = {tuple(row["key"]["Model"]): row for row in first["rows"]}
    assert models[("google", neon)]["tokens"] == 112 + 62, models
    unknown = models[("antigravity", "unknown-test-model")]
    assert unknown["tokens"] == 312 + 32 and unknown["cost_usd"] is None
    assert first["summary"]["messages"] == 4 and first["summary"]["tokens"] == 518
    second = report("2026-12-16")
    assert second["summary"]["messages"] == 2 and second["summary"]["tokens"] == 212 + 112
    assert report("2026-12-15") == first
    assert settings.read_bytes() == original


def exercise(bins, root):
    profile = root/"profile"
    config = logs(profile)
    helpers = root/"helpers"
    helpers.mkdir()
    for name in ["tokscale", "aitm-usage-events"]:
        shutil.copy2(bins/(name+EXE), helpers/(name+EXE))
    env = dict(os.environ, TZ="America/New_York", AITM_HOME=str(root/"data"), ORCA_DATA_DIR=str(root/"unrelated"),
               AITM_AUTO_DISCOVERY="0", AITM_TOKSCALE="1", AITM_TOKSCALE_HOME=str(profile),
               AITM_TOKSCALE_BIN=str(helpers/("tokscale"+EXE)), TOKSCALE_CONFIG_DIR=str(config))
    # A failing local proxy also makes an accidental catalog refresh visible on Windows.
    env.update({k: "http://127.0.0.1:1" for k in ["HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"]})
    deny = []
    if shutil.which("sandbox-exec"):
        sandbox = ["sandbox-exec", "-p", "(version 1)(allow default)(deny network*)"]
        if subprocess.run([*sandbox, "/usr/bin/true"], capture_output=True).returncode == 0:
            deny = sandbox
    def run(cmd):
        return subprocess.check_output(cmd, env=env, timeout=100)
    def helper(command, *args):
        return json.loads(run([*deny, helpers/("tokscale"+EXE), "--home", profile, "--offline",
                               command, "--client", "codex,claude", *args]))
    graph = helper("graph")
    session = helper("models", "--json", "--group-by", "client,session,model")
    monthly = helper("monthly", "--json")
    hourly = helper("hourly", "--json")
    assert graph["meta"]["version"] == "4.23.1"
    assert [d["date"] for d in graph["contributions"]] == ["2026-10-31", "2026-11-01"]
    assert [r["month"] for r in monthly["entries"]] == ["2026-10", "2026-11"]
    assert len([r for r in hourly["entries"] if r["hour"].endswith("01:00")]) == 1
    assert all("reasoning" not in r and "sessionId" not in r for r in hourly["entries"])
    assert all("workspaceKey" not in r and "costProvenance" not in r for r in session["entries"])
    lines = safe(run([*deny, helpers/("aitm-usage-events"+EXE)])).splitlines()
    assert lines[0] == b"AITM usage events 1 / Tokscale 4.23.1"
    events = [json.loads(s) for s in lines[1:]]
    exact = [r for r in events if not r["aggregate"]]
    assert len(exact) == 8 and len(events) == 9
    assert {v["project"][1] for v in exact} == {"console"} and len({v["project"][0] for v in exact}) == 2
    assert {r["session"] for r in exact} == {THREAD, "design-review"}
    for source in ["codex", "claude"]:
        subset = [v for v in exact if v["client"] == source]
        total = sum(sum(v[k] or 0 for k in ["input", "output", "cache_read", "cache_write", "reasoning"]) for v in subset)
        ref = [v for d in graph["contributions"] for v in d["clients"] if v["client"] == source]
        assert total == sum(sum(v["tokens"].values()) for v in ref)
        assert abs(sum(v["cost"] or 0 for v in subset) - sum(v["cost"] for v in ref)) < 1e-9
        assert any(v["cost"] is not None and v["cost"] > 0 for v in subset), source
    assert all(v["reasoning"] is None for v in exact if v["client"] == "claude")
    assert all(v["cost"] is None for v in exact if v["model"] == "unknown-test-model")
    warp = next(r for r in events if r["aggregate"])
    assert warp["at"] is None and warp["session"] is None and warp["messages"] == 4 and warp["cost"] == 1.25

    # Warp distinguishes a real zero from omitted spend, even with requests.
    warp_cache = config/"warp-cache/usage.json"
    original = warp_cache.read_bytes()
    for spend in [0, None]:
        balance = {"requestsUsed": 7}
        if spend is not None:
            balance["spendCents"] = spend
        put(warp_cache, json.dumps({"syncedAt": TIMES[-1], "usage": balance}))
        raw = safe(run([*deny, helpers/("aitm-usage-events"+EXE)]))
        row = next(v for v in map(json.loads,raw.splitlines()[1:]) if v["aggregate"])
        assert row["cost"] == (0.0 if spend == 0 else None)
    warp_cache.write_bytes(original)
    missing = profile/".codex/sessions/no-event-date.jsonl"
    put(missing, json.dumps({"type":"turn_context","payload":{"model":"gpt-5"}})+"\n"+
        json.dumps({"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":17,"output_tokens":5}}}})+"\n")
    os.utime(missing, (1680000000, 1680000000))
    # Genuine Codex JSONL timestamp matching the file's mtime to the exact ms must NOT be nulled.
    dated_mtime = profile/".codex/sessions/dated-exact-mtime.jsonl"
    put(dated_mtime, json.dumps({"type":"turn_context","timestamp":"2026-11-01T00:00:00.000Z","payload":{"model":"gpt-5"}})+"\n"+
        json.dumps({"type":"event_msg","timestamp":"2026-11-01T00:00:00.000Z","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":19,"output_tokens":7}}}})+"\n")
    exact_sec = int(datetime(2026, 11, 1, 0, 0, 0, tzinfo=timezone.utc).timestamp())
    os.utime(dated_mtime, (exact_sec, exact_sec))
    projected = run([*deny, helpers/("aitm-usage-events"+EXE)]).splitlines()[1:]
    parsed_projected = [json.loads(line) for line in projected]
    undated = [v for v in parsed_projected if v["session"] == "no-event-date"]
    assert len(undated) == 1 and undated[0]["at"] is None
    dated_rows = [v for v in parsed_projected if v["session"] == "dated-exact-mtime"]
    assert len(dated_rows) == 1 and dated_rows[0]["at"] == exact_sec * 1000, dated_rows
    # Check the offline projection separately from the daemon protocol.
    # The request starts before the token_count. Only a unique, direct
    # last_token_usage measurement can establish an explicit cache zero.
    evidence = profile/".codex/sessions/zero-evidence.jsonl"
    rows = []
    for i, cache in enumerate([0, None, -1, 0, 0, 0]):
        start = f"2026-11-01T00:0{i}:00Z"
        end = f"2026-11-01T00:0{i}:03Z"
        counts = dict(input_tokens=200+i, output_tokens=10, reasoning_output_tokens=3)
        if cache is not None:
            counts["cached_input_tokens"] = cache
        info = {"total_token_usage" if i == 3 else "last_token_usage": counts}
        rows.extend([dict(type="turn_context", timestamp=start, payload=dict(model="gpt-5")),
                     dict(type="event_msg", timestamp=end, payload=dict(type="token_count", info=info))])
        if i == 4:
            rows.append(dict(type="event_msg", timestamp=end, payload=dict(type="token_count", info=dict(
                last_token_usage=dict(input_tokens=500, output_tokens=10)))))
    put(evidence, "".join(json.dumps(row)+"\n" for row in rows))
    projected = safe(run([*deny, helpers/("aitm-usage-events"+EXE)])).splitlines()[1:]
    measured = [v["input"] for v in map(json.loads, projected) if v.get("measured_zero_cache_read")]
    assert sorted(measured) == [200, 205], measured
    evidence.unlink()
    missing.unlink()
    dated_mtime.unlink()
    warp_cache.unlink()
    daemon = subprocess.Popen([bins/("aitm-daemon"+EXE)], env=env, stderr=subprocess.DEVNULL)
    try:
        cli = [bins/("aitm"+EXE), "usage", "dashboard"]
        def wait(status, *args):
            deadline = time.monotonic()+100
            while time.monotonic()<deadline:
                proc = subprocess.run([*cli, *args], env=env, capture_output=True, timeout=10)
                if proc.returncode == 0:
                    result = json.loads(safe(proc.stdout))
                    if result["status"] == status:
                        return result
                time.sleep(.15)
            raise AssertionError(f"Usage did not reach {status}")
        q = ["--query", json.dumps({"group":"Hour","period":"All","clients":["codex","claude"]})]
        good = wait("ready", *q)
        hours = [r["key"]["Hour"] for r in good["report"]["rows"]]
        assert sorted(h[2] for h in hours if h[1]==1)==[-18000,-14400]
        assert good["report"]["summary"]["sessions"] == 2

        agent_query = {"group": "Agent", "period": "All"}
        codex = wait("ready", "--query", json.dumps(dict(agent_query, clients=["codex"])))["report"]
        assert (codex["summary"]["sessions"], codex["summary"]["tokens"]) == (1, 526)
        assert [row["key"] for row in codex["rows"]] == [{"Agent": "codex"}]
        all_agents = wait("ready", "--query", json.dumps(agent_query))["report"]
        assert (all_agents["summary"]["sessions"], all_agents["summary"]["tokens"]) == (2, 786)
        assert sorted(row["key"]["Agent"] for row in all_agents["rows"]) == ["claude", "codex"]
        typo = subprocess.run([*cli, "--query", json.dumps(dict(agent_query, client=["codex"]))],
                              env=env, capture_output=True, timeout=10)
        assert typo.returncode == 1 and typo.stdout == b"", typo
        assert b"unknown field `client`" in typo.stderr, typo.stderr

        def custom_dates(start, end):
            return ["--query", json.dumps({"period": {"Custom": [start, end]},
                                           "clients": ["codex", "claude"]})]

        ordered = wait("ready", *custom_dates("2026-10-31", "2026-11-01"))["report"]
        assert len(ordered["rows"]) == 2 and ordered["summary"]["tokens"] == 786
        same_day = wait("ready", *custom_dates("2026-11-01", "2026-11-01"))["report"]
        assert len(same_day["rows"]) == 1 and same_day["summary"]["tokens"] == 591
        empty = wait("ready", *custom_dates("2026-11-02", "2026-11-03"))["report"]
        assert empty["rows"] == []
        reversed_dates = custom_dates("2026-11-01", "2026-10-31")
        for args in (reversed_dates, ["--all", *reversed_dates, "--refresh"]):
            invalid = subprocess.run([*cli, *args], env=env, capture_output=True, timeout=10)
            assert invalid.returncode != 0 and invalid.stdout == b"", "Reversed dates produced a report"
            assert b"Custom date range end (2026-10-31) must be on or after start (2026-11-01)" in invalid.stderr
        assert wait("ready", *reversed_dates, "--all")["report"] == ordered

        check_orca_usage(profile, config, cli, env)
        good = wait("ready", *q)
        (helpers/("aitm-usage-events"+EXE)).rename(helpers/"held-helper")
        run([*cli, "--refresh", *q])
        failed = wait("failed", *q)
        assert failed["collected_at_ms"] == good["collected_at_ms"] and failed["report"] == good["report"]
        if os.name == "posix":
            # A daemon predating UsageEvents rejects the operation. A one-shot
            # CLI process must finish its own helper scan before it exits.
            (helpers/"held-helper").rename(helpers/("aitm-usage-events"+EXE))
            with tempfile.TemporaryDirectory(dir="/tmp") as old, socket.socket(socket.AF_UNIX) as server:
                shutil.copy2(root/"data/ipc.key", Path(old)/"ipc.key")
                server.bind(str(Path(old)/"aitm.sock"))
                server.listen()
                server.settimeout(15)
                old_env = dict(env, AITM_HOME=old)
                for extra in [[], ["--refresh", "--wait", "10"]]:
                    with subprocess.Popen([*cli, *q, *extra], env=old_env,
                                          stdout=subprocess.PIPE) as child:
                        with server.accept()[0] as connection:
                            request = json.loads(connection.makefile("rb").readline())
                            assert request["request"]["op"] == "usage_events"
                            assert request["request"]["refresh"] == bool(extra)
                            connection.sendall(b'{"error":"unknown variant `usage_events`"}\n')
                        data = json.loads(safe(child.communicate(timeout=15)[0]))
                        assert child.returncode == 0 and data["local_fallback"] and data["status"] == "ready"
                        assert data["report"] == good["report"]

                with subprocess.Popen([*cli, *q, "--refresh", "--wait", "1"], env=old_env,
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
                    with server.accept()[0] as connection:
                        request = json.loads(connection.makefile("rb").readline())
                        assert request["request"]["refresh"] is True
                        connection.sendall(b'{"usage_events":')  # Never finish the frame.
                        stdout, stderr = child.communicate(timeout=3)
                        assert child.returncode != 0 and not stdout and b"usage refresh timed out" in stderr

                # A timed-out compatibility scan must reap its own helper.
                pid_path = Path(old)/"helper.pid"
                helper = helpers/"aitm-usage-events"
                helper.unlink()
                put(helper, '#!/bin/sh\nprintf "%s" "$$" > "$AITM_TEST_HELPER_PID"\nexec /bin/sleep 30\n')
                helper.chmod(0o700)
                with subprocess.Popen([*cli, *q, "--refresh", "--wait", "2"],
                                      env=dict(old_env, AITM_TEST_HELPER_PID=str(pid_path)),
                                      stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
                    try:
                        with server.accept()[0] as connection:
                            request = json.loads(connection.makefile("rb").readline())
                            assert request["request"]["refresh"] is True
                            connection.sendall(b'{"error":"unknown variant `usage_events`"}\n')
                        stdout, stderr = child.communicate(timeout=4)
                        assert child.returncode != 0 and not stdout and b"usage refresh timed out" in stderr
                        pid = int(pid_path.read_text())
                        try:
                            os.kill(pid, 0)
                        except ProcessLookupError:
                            pass
                        else:
                            os.kill(pid, 9)
                            raise AssertionError("The timed-out fallback left its helper running")
                    finally:
                        if child.poll() is None:
                            child.kill()
        print("Passed pinned graph/models/monthly/hourly, native Codex + Claude reconciliation, Orca Antigravity refresh, UTC offsets, Warp, privacy, dashboard query validation, and retained last-good IPC.")
    finally:
        daemon.terminate()
        daemon.wait(timeout=10)


def _pb_varint(v):
    out = bytearray()
    while True:
        b = v & 0x7F
        v >>= 7
        if v:
            b |= 0x80
        out.append(b)
        if not v:
            break
    return bytes(out)


def _pb_ld(field_num, data):
    return _pb_varint((field_num << 3) | 2) + _pb_varint(len(data)) + data


def _pb_vf(field_num, val):
    return _pb_varint(field_num << 3) + _pb_varint(val)


def _write_agy_db(path, workspace_uri, created_sec, turns):
    import sqlite3

    path.parent.mkdir(parents=True, exist_ok=True)
    folder = _pb_ld(1, workspace_uri.encode("utf-8"))
    ts = _pb_vf(1, created_sec)
    traj = _pb_ld(1, folder) + _pb_ld(2, ts)

    conn = sqlite3.connect(str(path))
    try:
        conn.execute("CREATE TABLE trajectory_metadata_blob (data BLOB)")
        conn.execute("CREATE TABLE gen_metadata (idx INTEGER, data BLOB)")
        conn.execute("CREATE TABLE steps (step_type INTEGER, metadata BLOB)")
        conn.execute("INSERT INTO trajectory_metadata_blob VALUES (?)", (traj,))
        for idx, (model, resp_id, inp, out_tok) in enumerate(turns):
            usage = (
                _pb_vf(2, inp)
                + _pb_vf(3, out_tok)
                + _pb_vf(10, out_tok)
                + _pb_ld(11, resp_id.encode("utf-8"))
            )
            gen_time = _pb_ld(4, ts)
            chat = _pb_ld(4, usage) + _pb_ld(9, gen_time) + _pb_ld(19, model.encode("utf-8"))
            gen_blob = _pb_ld(1, chat)
            conn.execute("INSERT INTO gen_metadata VALUES (?, ?)", (idx, gen_blob))
        conn.commit()
    finally:
        conn.close()


def exercise_subscriptions_quota_breakdown(bins, root):
    """Verify aitm usage subscriptions --json: strict separation (40% quota / 75% local share != 30%),
    worktree deletion survival, Antigravity (agy) Orca agy-sessions coverage, and zero path leaks."""
    from datetime import timedelta

    sub_root = root / "sub-quota"
    profile = sub_root / "profile"
    data = sub_root / "data"
    fake_bin = sub_root / "fake-bin"
    fake_bin.mkdir(parents=True)
    shutil.copy2(bins / ("aitm-usage-events" + EXE), fake_bin / ("aitm-usage-events" + EXE))

    # Copy real aitm-usage-events next to fake tokscale so aitm-daemon finds it alongside aitm.
    # Actually aitm-daemon looks next to current_exe() for aitm-usage-events, and AITM_TOKSCALE_BIN for tokscale.
    config = profile / ("AppData/Roaming/tokscale" if os.name == "nt" else ".config/tokscale")
    prices = {
        m: {
            "input_cost_per_token": 0.00001,
            "output_cost_per_token": 0.00001,
            "cache_read_input_token_cost": 0.000001,
            "cache_creation_input_token_cost": 0.000003,
        }
        for m in ["gpt-5", "claude-sonnet-4-6", "gemini-3-pro", "gemini-4-neon"]
    }
    for name in ["litellm", "models-dev", "openrouter"]:
        put(config / "cache" / f"pricing-{name}.json", json.dumps({"timestamp": int(time.time()), "data": prices}))
    put(config / "settings.json", json.dumps({"scanner": {"bucketTimezone": "UTC"}}))

    # Build real git repo + linked worktree + non-git folder.
    repos_dir = sub_root / "secret-owner-repos"
    main_repo = repos_dir / "demo-repo"
    wt_dir = repos_dir / "wt-to-delete"
    nongit_dir = repos_dir / "scratch-notes"
    main_repo.mkdir(parents=True)
    nongit_dir.mkdir(parents=True)
    git = lambda cwd, *a: subprocess.run(["git", *a], cwd=cwd, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    git(main_repo, "init")
    git(main_repo, "config", "user.email", "dev@example.test")
    git(main_repo, "config", "user.name", "Dev")
    put(main_repo / "README.md", "demo\n")
    git(main_repo, "add", "README.md")
    git(main_repo, "commit", "-m", "init")
    git(main_repo, "remote", "add", "origin", "https://github.com/org/demo-repo.git")
    git(main_repo, "worktree", "add", "-b", "feat/deleted-wt", str(wt_dir))

    now_dt = datetime.now(timezone.utc)
    now_sec = int(now_dt.timestamp())

    # Codex sessions: main=$5.00 (500k tok), deleted_wt=$2.50 (250k tok), non-git=$2.50 (250k tok)
    # -> demo-repo = 75.0% of local $10.00 (50% main + 25% deleted-wt), Non-git = 25.0%.
    def write_codex(tid, cwd, tokens_in, minutes_ago):
        stamp = (now_dt - timedelta(minutes=minutes_ago)).isoformat().replace("+00:00", "Z")
        rows = [
            dict(type="session_meta", payload=dict(id=tid, cwd=str(cwd), model_provider="openai")),
            dict(type="turn_context", timestamp=stamp, payload=dict(model="gpt-5")),
            dict(type="event_msg", timestamp=stamp, payload=dict(
                type="token_count",
                info=dict(last_token_usage=dict(input_tokens=tokens_in, output_tokens=0)),
            )),
        ]
        put(profile / f".codex/sessions/rollout-2026-12-15T00-00-00-{tid}.jsonl",
            "".join(json.dumps(r) + "\n" for r in rows))

    write_codex("019af000-0000-7000-8000-000000000011", main_repo, 500_000, 30)
    write_codex("019af000-0000-7000-8000-000000000012", wt_dir, 250_000, 29)
    write_codex("019af000-0000-7000-8000-000000000013", nongit_dir, 250_000, 28)

    # Orca-managed agy-sessions conversation DB under profile-isolated AppData (v0.1.75)
    # with Gemini 3 Pro, Gemini 4 Neon (XHigh), and Claude turns.
    agy_db = orca_session_root(profile) / "sess-orca-1" / "conversations" / "conv-agy-1.db"
    _write_agy_db(
        agy_db,
        main_repo.resolve().as_uri(),
        now_sec - 1200,
        [
            ("gemini-3-pro", "agy-resp-1", 100_000, 20_000),
            ("gemini-4-neon", "agy-resp-neon", 40_000, 10_000),
            ("claude-sonnet-4-6", "agy-resp-2", 60_000, 10_000),
        ],
    )

    # Fake codex + tokscale CLIs for deterministic subscription checks.
    def make_exec(name, body):
        p = fake_bin / (name + (".py" if os.name == "nt" else ""))
        put(p, f"#!{sys.executable}\n" + body)
        p.chmod(0o755)
        if os.name == "nt":
            bat = fake_bin / f"{name}.cmd"
            put(bat, f'@"{sys.executable}" -u "{p}" %*\n')
            return bat
        return p

    make_exec("claude", """import sys, json
assert sys.argv[1:] == ['auth', 'status']
print(json.dumps({'loggedIn': False, 'authMethod': 'none'}))
""")
    make_exec("codex", f"""import sys, json
assert sys.argv[1:] in (['-s', 'read-only', '-a', 'never', 'app-server'], ['app-server']), sys.argv[1:]
now = {now_sec}
for line in sys.stdin:
    r = json.loads(line)
    m = r['method']
    if m == 'initialized':
        # Simulate codex-cli 0.177.4 startup hydration notifications before account/read.
        print(json.dumps({{'method': 'remoteControl/status/changed', 'params': {{'enabled': False}}}}), flush=True)
        print(json.dumps({{'method': 'skills/changed', 'params': {{}}}}), flush=True)
        print(json.dumps({{'method': 'account/updated', 'params': {{'authMode': 'chatgpt', 'planType': 'plus', 'reason': 'workspaceRoutingReady'}}}}), flush=True)
        continue
    if m == 'initialize': out = {{}}
    elif m == 'account/read':
        out = {{'account': {{'type': 'chatgpt', 'email': 'owner@example.test', 'planType': 'plus'}}}}
    elif m == 'account/rateLimits/read':
        out = {{
            'rateLimits': {{
                'limitId': 'codex',
                'primary': {{'windowDurationMins': 300, 'usedPercent': 40, 'resetsAt': now + 7200}},
                'secondary': {{'windowDurationMins': 10080, 'usedPercent': 0, 'resetsAt': now + 172800}},
                'credits': {{'hasCredits': True, 'unlimited': False, 'balance': '58980.14'}},
            }},
            'rateLimitResetCredits': {{'availableCount': 0, 'credits': []}},
        }}
    else:
        raise RuntimeError(m)
    print(json.dumps({{'id': r['id'], 'result': out}}), flush=True)
""")
    make_exec("agy", f"""import os, sys, json
if os.environ.get('AITM_TEST_AGY_DOWN') == '1':
    sys.exit(1)
assert sys.argv[1:] == ['usage', '--json'], sys.argv[1:]
assert os.environ.get('AGY_CLI_DISABLE_AUTO_UPDATE') == 'true'
print(json.dumps({{
    'status': 'SUCCESS',
    'email': 'agy-owner@example.test',
    'plan': 'Google AI Ultra',
    'command': {{
        'name': 'usage',
        'data': {{
            'groups': [
                {{
                    'name': 'Gemini Models',
                    'buckets': [
                        {{'id': 'gemini-5h', 'window': '5h', 'remaining_fraction': 0.85, 'reset_time': '{(now_dt + timedelta(hours=3)).isoformat().replace("+00:00", "Z")}'}},
                    ],
                }},
                {{
                    'name': 'Claude and GPT models',
                    'buckets': [
                        {{'id': '3p-weekly', 'window': 'weekly', 'remaining_fraction': 0.45, 'reset_time': '{(now_dt - timedelta(minutes=5)).isoformat().replace("+00:00", "Z")}'}},
                    ],
                }},
            ],
        }},
    }},
}}))
""")
    tokscale_fake = make_exec("tokscale", f"""import os, sys, json, pathlib
if sys.argv[1:] == ['--version']:
    print('tokscale 4.23.1')
    sys.exit(0)
assert sys.argv[1:] == ['usage', '--json']
cfg = json.loads((pathlib.Path(os.environ['TOKSCALE_CONFIG_DIR']) / 'settings.json').read_text())
disabled = set(cfg['usage']['disabledProviders'])
assert len(disabled) == 14
if 'antigravity' not in disabled:
    if os.environ.get('AITM_TEST_AGY_DOWN') == '1' or os.environ.get('AITM_TEST_AGY_FALLBACK') == '1':
        print('[]')
        sys.exit(0)
    print(json.dumps([
        {{
            'provider': 'Antigravity',
            'account': {{'id': 'gemini-models', 'label': 'Gemini Models', 'is_active': True}},
            'plan': None,
            'email': None,
            'freshness': {{'fetched_at': {now_sec}, 'stale': False}},
            'metrics': [
                {{'label': '5h', 'used_percent': 15.0, 'remaining_percent': 85.0, 'resets_at': '{(now_dt + timedelta(hours=3)).isoformat().replace("+00:00", "Z")}'}},
            ],
        }},
        {{
            'provider': 'Antigravity',
            'account': {{'id': 'claude-gpt-models', 'label': 'Claude / GPT Models', 'is_active': True}},
            'plan': None,
            'email': None,
            'freshness': {{'fetched_at': {now_sec}, 'stale': False}},
            'metrics': [
                {{'label': 'weekly', 'used_percent': 55.0, 'remaining_percent': 45.0, 'resets_at': '{(now_dt - timedelta(minutes=5)).isoformat().replace("+00:00", "Z")}'}},
            ],
        }},
    ]))
elif 'grok' not in disabled:
    print(json.dumps([
        {{
            'provider': 'Grok',
            'plan': 'SuperGrok',
            'email': 'grok-owner@example.test',
            'freshness': {{'fetched_at': {now_sec}, 'stale': False}},
            'metrics': [
                {{'label': 'Weekly', 'used_percent': 13.0, 'remaining_percent': 87.0, 'resets_at': '{(now_dt + timedelta(days=2)).isoformat().replace("+00:00", "Z")}'}},
            ],
        }}
    ]))
elif 'copilot' not in disabled:
    print(json.dumps([
        {{
            'provider': 'Copilot',
            'plan': 'Individual',
            'email': None,
            'freshness': {{'fetched_at': {now_sec}, 'stale': False}},
            'metrics': [
                {{'label': 'Chat', 'used_percent': 0.0, 'remaining_percent': 100.0, 'resets_at': '2027-01-01'}},
                {{'label': 'Completions', 'used_percent': 0.0, 'remaining_percent': 100.0, 'resets_at': '2027-01-01'}},
                {{'label': 'Premium', 'used_percent': 100.0, 'remaining_percent': 0.0, 'resets_at': '2027-01-01'}},
            ],
        }}
    ]))
else:
    print(json.dumps([
        {{'provider': 'Claude', 'plan': 'Max', 'freshness': {{'fetched_at': {now_sec}, 'stale': False}},
          'metrics': [{{'label': 'Session', 'used_percent': 12.0}}]}}
    ]))
""")

    env = dict(
        os.environ,
        TZ="UTC",
        AITM_HOME=str(data),
        AITM_AUTO_DISCOVERY="0",
        AITM_TOKSCALE="1",
        AITM_TOKSCALE_HOME=str(profile),
        AITM_TOKSCALE_BIN=str(tokscale_fake),
        TOKSCALE_CONFIG_DIR=str(config),
        ORCA_DATA_DIR=str(sub_root / "unrelated-orca"),
        CODEX_HOME=str(profile / ".codex"),
        PATH=str(fake_bin) + os.pathsep + os.environ["PATH"],
    )

    daemon = subprocess.Popen([bins / ("aitm-daemon" + EXE)], env=env, stderr=subprocess.DEVNULL)
    try:
        # Step 1: initial scan while worktree exists on disk so workspace_identities captures it.
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            p = subprocess.run(
                [bins / ("aitm" + EXE), "usage", "dashboard", "--query", json.dumps({"group": "Repo", "period": "All"})],
                env=env, capture_output=True, timeout=15,
            )
            if p.returncode == 0 and json.loads(p.stdout)["status"] == "ready":
                break
            time.sleep(0.2)
        else:
            raise AssertionError("Subscription quota daemon did not reach ready")

        # Step 2: remove the linked worktree from disk and re-scan.
        git(main_repo, "worktree", "remove", "--force", str(wt_dir))
        assert not wt_dir.exists()
        subprocess.check_output(
            [bins / ("aitm" + EXE), "usage", "dashboard", "--refresh", "--wait", "20", "--query", json.dumps({"group": "Repo", "period": "All"})],
            env=env, timeout=30,
        )

        # Step 3: Codex 5h + weekly check -> 40% quota + 75% local share MUST NEVER derive 30%!
        codex_raw = subprocess.check_output(
            [bins / ("aitm" + EXE), "usage", "subscriptions", "--provider", "codex", "--json"],
            env=env, timeout=30,
        )
        for forbidden in [b"secret-owner-repos", b"estimated_quota_percent", b"est_quota", b"owner@example.test", str(main_repo).encode()]:
            assert forbidden not in codex_raw, f"Forbidden token {forbidden!r} leaked in subscriptions JSON"
        codex_doc = json.loads(codex_raw)
        assert codex_doc["version"] == 1
        sec = codex_doc["providers"][0]
        assert sec["provider"] == "codex"
        assert sec["reported"]["windows"][0]["used_percent"] == 40.0
        assert sec["reported"]["windows"][0]["remaining_percent"] == 60.0
        assert sec["reported"]["windows"][0]["status"] == "measured"
        assert sec["reported"]["windows"][1]["used_percent"] == 0.0
        assert sec["reported"]["windows"][1]["remaining_percent"] == 100.0
        assert sec["reported"]["windows"][1]["status"] == "measured"
        assert sec["reported"]["banked_resets"] == 0
        assert sec["reported"]["extra_credits"]["has_credits"] is True
        assert sec["reported"]["extra_credits"]["unlimited"] is False
        assert abs(sec["reported"]["extra_credits"]["balance"] - 58980.14) < 1e-6

        act_5h = sec["local_window_activity"][0]
        assert act_5h["direct_quota_attribution"] is False
        assert act_5h["status"] == "observed"
        assert "30.0" not in json.dumps(act_5h), "Derived 30.0% quota conversion must never appear"
        demo_repo = next(r for r in act_5h["repos"] if r["repo_name"] == "demo-repo")
        assert abs(demo_repo["local_share_percent"] - 75.0) < 0.1, demo_repo
        assert demo_repo["deleted_worktrees"] == 1, demo_repo
        deleted_wt = next(w for w in demo_repo["worktrees"] if w["deleted"])
        assert deleted_wt["worktree_name"] == "wt-to-delete"
        assert abs(deleted_wt["local_share_percent"] - 25.0) < 0.1, deleted_wt

        text = subprocess.check_output(
            [bins / ("aitm" + EXE), "usage", "subscriptions", "--provider", "codex",
             "--window", "5h", "--by", "worktree", "--basis", "tokens"],
            env=env, timeout=30,
        ).decode()
        assert "[codex · 5h] reported: 40.0% used (60.0% remaining)" in text and "weekly" not in text
        assert "scheduled reset:" in text and "local activity share during window (basis: tokens" in text
        assert "demo-repo/wt-to-delete [deleted]" in text and "25.0% local" in text
        assert "secret-owner-repos" not in text and "owner@example.test" not in text

        # Step 4: Antigravity (`antigravity` and `agy` alias) with Orca agy-sessions DB!
        for alias in ["antigravity", "agy"]:
            agy_raw = subprocess.check_output(
                [bins / ("aitm" + EXE), "usage", "subscriptions", "--provider", alias, "--json"],
                env=env, timeout=30,
            )
            assert b"secret-owner-repos" not in agy_raw
            assert b"estimated_quota_percent" not in agy_raw
            agy_doc = json.loads(agy_raw)
            agy_sec = agy_doc["providers"][0]
            assert agy_sec["provider"] == "antigravity"
            assert agy_sec["reported"]["account_short"] is None
            assert agy_sec["reported"]["plan"] is None
            assert len(agy_sec["reported"]["windows"]) == 2
            assert agy_sec["reported"]["windows"][0]["scope"] == "Gemini Models"
            assert agy_sec["reported"]["windows"][0]["used_percent"] == 15.0
            assert agy_sec["reported"]["windows"][0]["remaining_percent"] == 85.0
            assert agy_sec["reported"]["windows"][0]["status"] == "measured"
            assert agy_sec["reported"]["windows"][1]["scope"] == "Claude / GPT Models"
            assert agy_sec["reported"]["windows"][1]["status"] == "elapsed"
            assert agy_sec["local_window_activity"][0]["local_totals"]["tokens"] == 170_000
            assert agy_sec["local_window_activity"][1]["local_totals"]["tokens"] == 70_000
            assert agy_sec["local_window_activity"][0]["repos"][0]["repo_name"] == "demo-repo"

        # Step 5: Antigravity CLI (`agy usage --json`) fallback succeeds when tokscale returns empty!
        agy_fb_raw = subprocess.check_output(
            [bins / ("aitm" + EXE), "usage", "subscriptions", "--provider", "antigravity", "--json"],
            env=dict(env, AITM_TEST_AGY_FALLBACK="1"), timeout=30,
        )
        assert b"agy-owner@example.test" not in agy_fb_raw
        agy_fb_doc = json.loads(agy_fb_raw)
        agy_fb_sec = agy_fb_doc["providers"][0]
        assert agy_fb_sec["failure"] is None
        assert agy_fb_sec["reported"]["plan"] == "Google AI Ultra"
        assert agy_fb_sec["reported"]["account_short"] is not None
        assert len(agy_fb_sec["reported"]["windows"]) == 2
        assert abs(agy_fb_sec["reported"]["windows"][0]["used_percent"] - 15.0) < 1e-6

        # Step 6: Antigravity server unavailable reports explicit server_unavailable, never 0%.
        down_doc = json.loads(subprocess.check_output(
            [bins / ("aitm" + EXE), "usage", "subscriptions", "--provider", "antigravity", "--json"],
            env=dict(env, AITM_TEST_AGY_DOWN="1"), timeout=30,
        ))
        assert down_doc["providers"][0]["failure"] == "server_unavailable"
        assert down_doc["providers"][0]["reported"] is None

        # Step 7: Grok & GitHub Copilot providers + `--provider all` covering all 5 providers.
        grok_raw = subprocess.check_output(
            [bins / ("aitm" + EXE), "usage", "subscriptions", "--provider", "grok", "--json"],
            env=env, timeout=30,
        )
        assert b"grok-owner@example.test" not in grok_raw
        assert b"estimated_quota_percent" not in grok_raw
        grok_sec = json.loads(grok_raw)["providers"][0]
        assert grok_sec["provider"] == "grok"
        assert grok_sec["reported"]["plan"] == "SuperGrok"
        assert grok_sec["reported"]["account_short"] is not None
        assert grok_sec["reported"]["windows"][0]["used_percent"] == 13.0
        assert grok_sec["reported"]["windows"][0]["duration_minutes"] == 10080
        assert grok_sec["local_window_activity"][0]["direct_quota_attribution"] is False

        copilot_raw = subprocess.check_output(
            [bins / ("aitm" + EXE), "usage", "subscriptions", "--provider", "copilot", "--json"],
            env=env, timeout=30,
        )
        assert b"estimated_quota_percent" not in copilot_raw
        copilot_sec = json.loads(copilot_raw)["providers"][0]
        assert copilot_sec["provider"] == "copilot"
        assert copilot_sec["reported"]["plan"] == "Individual"
        assert len(copilot_sec["reported"]["windows"]) == 3
        assert copilot_sec["reported"]["windows"][0]["duration_minutes"] == 44640
        assert copilot_sec["reported"]["windows"][2]["scope"] == "Premium"
        assert copilot_sec["reported"]["windows"][2]["used_percent"] == 100.0
        assert copilot_sec["local_window_activity"][0]["status"] == "scope_unmappable"
        assert copilot_sec["local_window_activity"][0]["direct_quota_attribution"] is False

        all_doc = json.loads(subprocess.check_output(
            [bins / ("aitm" + EXE), "usage", "subscriptions", "--provider", "all", "--json"],
            env=env, timeout=30,
        ))
        assert [p["provider"] for p in all_doc["providers"]] == [
            "codex", "claude", "antigravity", "grok", "copilot"
        ]
        assert [p["failure"] for p in all_doc["providers"]] == [
            None, "no_account", None, None, None
        ]

        # Step 8: Minimal GUI PATH discovers synthetic codex in ~/.local/bin without PATH help.
        local_bin = profile / ".local" / "bin"
        local_bin.mkdir(parents=True, exist_ok=True)
        gui_codex_py = local_bin / "codex_gui_stub.py"
        put(gui_codex_py, f"""import sys, json
assert sys.argv[1:] in (['-s', 'read-only', '-a', 'never', 'app-server'], ['app-server']), sys.argv[1:]
now = {now_sec}
for line in sys.stdin:
    r = json.loads(line)
    m = r['method']
    if m == 'initialized':
        print(json.dumps({{'method': 'account/updated', 'params': {{'authMode': 'chatgpt', 'planType': 'pro', 'reason': 'workspaceRoutingReady'}}}}), flush=True)
        continue
    if m == 'initialize': out = {{}}
    elif m == 'account/read':
        out = {{'account': {{'type': 'chatgpt', 'email': 'owner@example.test', 'planType': 'pro'}}}}
    elif m == 'account/rateLimits/read':
        out = {{
            'rateLimits': {{
                'limitId': 'codex',
                'primary': {{'windowDurationMins': 10080, 'usedPercent': 66, 'resetsAt': now + 172800}},
                'secondary': None,
                'credits': {{'hasCredits': True, 'unlimited': False, 'balance': '123.45'}},
            }},
            'rateLimitResetCredits': {{'availableCount': 1, 'credits': [{{'status': 'available', 'resetType': 'codexRateLimits', 'expiresAt': now + 86400}}]}},
        }}
    else:
        raise RuntimeError(m)
    print(json.dumps({{'id': r['id'], 'result': out}}), flush=True)
    if r.get('id') == 4:
        break
""")
        if os.name == "nt":
            put(local_bin / "codex.cmd", f'@"{sys.executable}" -u "{gui_codex_py}" %*\n')
            minimal_path = str(Path(os.environ["SystemRoot"]) / "System32")
        else:
            wrapper = local_bin / "codex"
            put(wrapper, f'#!/bin/sh\nexec "{sys.executable}" -u "{gui_codex_py}" "$@"\n')
            wrapper.chmod(0o755)
            minimal_path = "/usr/bin:/bin:/usr/sbin:/sbin"
        gui_env = dict(
            env,
            HOME=str(profile),
            USERPROFILE=str(profile),
            APPDATA=str(profile / "AppData/Roaming"),
            LOCALAPPDATA=str(profile / "AppData/Local"),
            PATH=minimal_path,
            AITM_TOKSCALE="0",
        )
        gui_raw = subprocess.check_output(
            [bins / ("aitm" + EXE), "usage", "subscriptions", "--provider", "codex", "--json"],
            env=gui_env, timeout=30,
        )
        for forbidden in [b"secret-owner-repos", b"estimated_quota_percent", b"est_quota", b"owner@example.test", str(main_repo).encode()]:
            assert forbidden not in gui_raw, f"Forbidden token {forbidden!r} leaked under GUI PATH"
        gui_sec = json.loads(gui_raw)["providers"][0]
        assert gui_sec["provider"] == "codex" and gui_sec["failure"] is None, gui_sec
        assert gui_sec["reported"]["plan"] == "pro"
        assert len(gui_sec["reported"]["windows"]) == 1
        assert gui_sec["reported"]["windows"][0]["duration_minutes"] == 10080
        assert gui_sec["reported"]["windows"][0]["used_percent"] == 66.0
        assert gui_sec["reported"]["banked_resets"] == 1
        assert gui_sec["reported"]["extra_credits"]["has_credits"] is True
        print("Passed subscriptions quota separation, Codex extra credits, GUI minimal PATH discovery, Antigravity CLI fallback, Grok/Copilot parity, deleted-worktree survival, and privacy checks.")
    finally:
        daemon.terminate()
        daemon.wait(timeout=10)


def exercise_usage_recovery(bins, root):
    """A single profile survives restarts, interrupted writes, rotation and explicit deletion."""
    profile = root / "recovery-profile"
    config = logs(profile)
    (config / "warp-cache/usage.json").unlink()
    data = root / "recovery-data"
    env = {k: os.environ[k] for k in ("PATH", "SystemRoot", "WINDIR") if k in os.environ}
    env.update(HOME=str(profile), USERPROFILE=str(profile), APPDATA=str(profile / "AppData/Roaming"),
               LOCALAPPDATA=str(profile / "AppData/Local"), AITM_HOME=str(data),
               AITM_AUTO_DISCOVERY="0", AITM_TOKSCALE="1", AITM_TOKSCALE_HOME=str(profile),
               TOKSCALE_CONFIG_DIR=str(config), TZ="Asia/Seoul")
    cli = bins / ("aitm" + EXE)
    codex, = (profile / ".codex/sessions").glob("*.jsonl")
    claude, = (profile / ".claude/projects").rglob("*.jsonl")
    original = codex.read_bytes()
    rows = original.splitlines(keepends=True)
    extra = json.loads(rows[-1])
    extra["timestamp"] = "2026-11-02T07:30:00Z"
    extra["payload"]["info"]["last_token_usage"]["input_tokens"] = 170
    def turn(event):
        context = dict(type="turn_context", timestamp=event["timestamp"], payload=dict(model="gpt-5"))
        return (json.dumps(context) + "\n" + json.dumps(event) + "\n").encode()

    appended = turn(extra)

    def run(*args, ok=True):
        result = subprocess.run([cli, *args], env=env, capture_output=True, timeout=25)
        assert (result.returncode == 0) == ok, result.stderr
        return safe(result.stdout)

    def check(codex_tokens, refresh=True, status="ready"):
        query = json.dumps({"period": "All", "group": "Session"})
        args = ["--refresh", "--wait", "20"] if refresh else []
        value = json.loads(run("usage", "dashboard", "--query", query, *args))
        assert value["status"] == status and not value["local_fallback"], value
        report = value["report"]
        assert report["summary"]["tokens"] == codex_tokens + 260, report
        assert {tuple(row["key"]["Session"]): row["tokens"] for row in report["rows"]} == {
            ("codex", THREAD): codex_tokens, ("claude", "design-review"): 260}, report
        return value["collected_at_ms"]

    def start():
        daemon = subprocess.Popen([bins / ("aitm-daemon" + EXE)], env=env, stderr=subprocess.DEVNULL)
        for _ in range(200):
            if subprocess.run([cli, "snapshot"], env=env, capture_output=True, timeout=5).returncode == 0:
                return daemon
            time.sleep(.025)
        daemon.terminate()
        daemon.wait()
        raise AssertionError("collector did not start")

    with start() as daemon:
        try:
            check(526)
            codex.write_bytes(original + appended[:-30])
            check(526)
            with codex.open("ab") as f:
                f.write(appended[-30:])
            check(726)
            codex.write_bytes(b"".join(rows[:3]))
            check(726)
            replacement = codex.with_suffix(".replacement")
            replacement.write_bytes(b"".join(rows[:2]) + appended)
            replacement.replace(codex)
            check(726)
            claude.rename(claude.with_suffix(".hidden"))
            codex.write_bytes(original + appended)
            revision = check(726)
            codex.rename(codex.with_suffix(".hidden"))
        finally:
            daemon.terminate()

    with start() as daemon:
        try:
            # The desktop may restore a matching, fresh generation without
            # asking the new collector to serialize or scan any observations.
            if os.name != "nt":
                with socket.socket(socket.AF_UNIX) as client:
                    client.settimeout(5)
                    client.connect(str(data / "aitm.sock"))
                    request = dict(op="usage_events", offset=0, known_revision=None,
                                   refresh=False, content_only=True, prefer_saved=True)
                    client.sendall(json.dumps(dict(key=(data / "ipc.key").read_text(),
                                                   request=request)).encode() + b"\n")
                    page = json.loads(client.makefile("rb").readline())["usage_events"]
                    assert page["revision"] == revision and page["status"] == "ready"
                    assert page["rows"] == [] and not page["cleared"]
            # A recent successful scan stays fresh across collector restarts.
            assert check(726, False) == revision
            assert not run("usage", "dashboard", "--refresh", "--wait", "20", ok=False)
            assert check(726, False, "failed") == revision
            codex.with_suffix(".hidden").rename(codex)
            claude.with_suffix(".hidden").rename(claude)
            check(726)
            run("unobserve","Codex")
            extra["timestamp"] = "2026-11-03T07:30:00Z"
            codex.write_bytes(original + appended + turn(extra))
            check(726)
            run("observe","Codex")
            check(926)
            for name in ["events.sqlite3","events.sqlite3-wal"]:
                if (data / name).exists():
                    content = (data / name).read_bytes()
                    assert all(secret not in content for secret in (PRIVATE.encode(), b"reply-0", b"msg-0"))
            assert not run("usage","dashboard","--clear-history",ok=False)
            check(926, False)
            run("usage","dashboard","--clear-history","--yes")
        finally:
            daemon.terminate()

    with start() as daemon:
        try:
            empty = json.loads(run("usage","dashboard","--all"))
            assert empty["status"] == "ready" and empty["report"]["rows"] == [], empty
            check(926)
        finally:
            daemon.terminate()
    print("Passed Usage restart, partial append, truncation, replacement, missing logs, recovery, pause and explicit deletion.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT/"target/debug")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="aitm-dashboard-") as directory:
        exercise(args.bin_dir.resolve(), Path(directory))
        exercise_subscriptions_quota_breakdown(args.bin_dir.resolve(), Path(directory))
        exercise_usage_recovery(args.bin_dir.resolve(), Path(directory))
