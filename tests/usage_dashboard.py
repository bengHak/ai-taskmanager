"""Check the pinned CLI and the richer offline event contract on synthetic logs."""
import argparse
from contextlib import closing
from datetime import datetime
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
    projected = run([*deny, helpers/("aitm-usage-events"+EXE)]).splitlines()[1:]
    undated = [v for v in map(json.loads, projected) if v["session"] == "no-event-date"]
    assert len(undated) == 1 and undated[0]["at"] is None
    missing.unlink()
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


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT/"target/debug")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="aitm-dashboard-") as directory:
        exercise(args.bin_dir.resolve(), Path(directory))
