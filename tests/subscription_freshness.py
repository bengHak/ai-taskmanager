"""Check local snapshot provenance with the packaged CLI, daemon and gated events helper."""
from datetime import datetime, timedelta, timezone
import json
import os
from pathlib import Path
import re
import subprocess
import time

from subscription_changes import exercise_subscription_changes
from subscription_resets import exercise_banked_day, install_provider
from usage_dashboard import EXE, THREAD, put


def exercise_subscription_freshness(bins, root, base, until):
    home, gate = root / "subscription", root / "scan"
    gate.mkdir()
    install_provider(gate)
    system = str(Path(base["SystemRoot"]) / "System32") if EXE else "/usr/bin:/bin"
    env = dict(base, PATH=str(gate) + os.pathsep + system, HOME=str(home), USERPROFILE=str(home),
               APPDATA=str(home / "AppData/Roaming"), LOCALAPPDATA=str(home / "AppData/Local"),
               XDG_CONFIG_HOME=str(home / ".config"), XDG_DATA_HOME=str(home / ".local/share"),
               XDG_CACHE_HOME=str(home / ".cache"), XDG_STATE_HOME=str(home / ".local/state"),
               CODEX_HOME=str(home / ".codex"), AITM_HOME=str(root / "sub-data"),
               AITM_TOKSCALE_HOME=str(home), AITM_TEST_SCAN_GATE=str(gate))
    now = int(time.time())
    stamp = datetime.fromtimestamp(now - 900, timezone.utc).isoformat().replace("+00:00", "Z")
    limits = dict(limitId="codex", primary=dict(windowDurationMins=300, usedPercent=40),
                  secondary=dict(windowDurationMins=10080, usedPercent=0, resetsAt=now + 86400))
    cli = bins / ("aitm" + EXE)
    cmd = [cli, "usage", "subscriptions", "--provider", "codex"]
    rollout = home / f".codex/sessions/rollout-2026-12-15T00-00-00-{THREAD}.jsonl"

    def seed(inputs):
        rows = [
            dict(type="session_meta", payload=dict(id=THREAD, cwd=str(home / "sample-project"),
                                                   model_provider="openai")),
            dict(type="turn_context", timestamp=stamp, payload=dict(model="gpt-5")),
            dict(type="event_msg", timestamp=stamp, payload=dict(type="token_count", info=dict(
                last_token_usage=dict(input_tokens=inputs, output_tokens=120)))),
        ]
        put(rollout, "".join(json.dumps(row) + "\n" for row in rows))

    def read(*args, group="folder", window="5h"):
        raw = subprocess.check_output([*cmd, "--by", group, "--basis", "tokens", "--window", window, *args],
                                      env=env, timeout=20)
        assert all(value not in raw for value in [b"fixture-", THREAD.encode(), str(root).encode()])
        return raw.decode()

    def check(state, expected, group="folder", window="5h", refresh=None):
        env["TEST_SUBSCRIPTION"] = json.dumps(dict(rateLimits=limits))
        args = []
        if refresh:
            (gate / f"{refresh}.release").touch()
            args = ["--refresh", "--wait", "15"]
        doc = json.loads(read("--json", *args, group=group, window=window))
        text = read(group=group, window=window)
        section, = doc["providers"]
        win, = section["reported"]["windows"]
        act, = section["local_window_activity"]
        assert doc["version"] == 1 and doc["group"] == group and not doc["local_fallback"]
        assert section["provider"] == "codex" and section["reported"]["plan"] == "pro"
        assert "provider last checked:" in text and "(this report only)" in text
        weekly = window == "weekly"
        used = 0 if weekly else 40
        reset = limits["secondary" if weekly else "primary"].get("resetsAt")
        status = "elapsed" if reset and reset <= now else "measured"
        assert (win["used_percent"], win["remaining_percent"], win["status"]) == (used, 100 - used, status)
        assert f"{used}.0% used ({100-used}.0% remaining) ({status})" in text
        assert win["resets_at"] == reset and act["window_key"] == win["window_key"]
        assert act["bounds"]["used_rolling_fallback"] == (reset is None) == ("rolling 5h" in text)
        assert act["bounds"]["elapsed"] == (status == "elapsed")
        assert not act["direct_quota_attribution"] and act["basis"]["effective"] == "tokens"
        revision = doc["collected_at_ms"]
        snapshot = "unavailable" if revision is None else "ready" if state == "ready" else "previous"
        assert doc["status"] == state
        assert act["collection"] == dict(status=state, snapshot=snapshot, collected_at_ms=revision)
        actual = None if act["local_totals"] is None else act["local_totals"]["tokens"]
        assert actual == expected
        if revision is not None:
            collected = datetime.fromtimestamp(revision // 1000, timezone(timedelta(hours=9)))
            assert f"{collected:%Y-%m-%d %H:%M:%S} +09:00" in text
        assert ("cached previous snapshot" in text) == (snapshot == "previous")
        assert {"ready": "local collection: ready", "scanning": "Wait for collection",
                "failed": "Retry with --refresh --wait"}[state] in text
        if expected:
            folder, = act["folders"]
            assert act["status"] == "observed" and folder["local_share_percent"] == 100
            assert re.search(rf"100\.0% local\s+{expected} tok", text)
        else:
            assert act["status"] == ("no_local_activity" if expected == 0 else "collection_unavailable")
            assert not act["repos"] and not act["folders"] and "% local" not in text
            assert ("none observed" in text) == (expected == 0)
        print(f"Subscriptions {group}/{window} {state}/{snapshot} at {revision}: expected {expected}, "
              f"actual {actual} tokens, {win['used_percent']}/{win['remaining_percent']}% provider "
              f"{status}, rolling={act['bounds']['used_rolling_fallback']}, "
              f"local shares={[f['local_share_percent'] for f in act['folders']]}.", flush=True)
        return revision

    def fail_refresh(n, expected, revision):
        (gate / f"{n}.fail").touch()
        with subprocess.Popen([*cmd, "--refresh", "--wait", "15"], env=env,
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE) as waiting:
            try:
                until(lambda: (gate / f"{n}.started").exists())
                assert check("scanning", expected) == revision
            finally:
                (gate / f"{n}.release").touch()
            out, err = waiting.communicate(timeout=20)
            assert waiting.returncode == 1 and not out and b"usage refresh failed" in err
        assert check("failed", expected) == revision

    def check_expiries():
        # Keep the provider count, weekly reset and native rollout fixed.
        reset = now + 3600
        quota = dict(limits, primary=dict(limits["primary"], resetsAt=reset), credits=dict(balance="12.34"))
        label = "banked resets expiring before reset: "
        for offset, short in [(-1, "1 (#1)"), (1, "0")]:
            bank = dict(availableCount=2, credits=[
                dict(status="available", resetType="normal", expiresAt=reset + offset),
                dict(status="available", resetType="special", expiresAt=reset + 7200),
            ])
            env["TEST_SUBSCRIPTION"] = json.dumps(dict(rateLimits=quota, rateLimitResetCredits=bank))
            weekly = "2 (#1, #2)"
            for window, expected in [("5h", short), ("weekly", weekly)]:
                text = read(window=window)
                assert "banked resets: 2 (provider count)" in text and "extra credits: 12.34" in text
                assert "#1 · type: normal" in text and "#2 · type: special" in text
                assert text.count("(upcoming)") == 2 and text.count("scheduled reset:") == 1
                assert "720 tok" in text and "plan: pro" in text
                assert [line.strip() for line in text.splitlines() if label in line] == [label + expected]
                print(f"Codex pro {window}, normal expiry {offset:+d}s from 5h reset, "
                      f"provider count 2, {label}{expected}, 720 local tokens.", flush=True)
            both = subprocess.check_output(cmd, env=env, timeout=20).decode()
            assert [line.strip() for line in both.splitlines() if label in line] == [label + short, label + weekly]

    seed(400)
    with subprocess.Popen([bins / ("aitm-daemon" + EXE)], env=env, stdin=subprocess.DEVNULL) as daemon:
        try:
            until(lambda: subprocess.run([cli, "snapshot"], env=env, capture_output=True,
                                         timeout=5).returncode == 0)
            fail_refresh(1, None, None)
            good = check("ready", 520, refresh=2)
            assert check("ready", 520, group="repo", window="weekly") == good
            seed(600)
            fail_refresh(3, 520, good)
            assert check("ready", 720, group="worktree", refresh=4) > good
            check_expiries()
            exercise_banked_day(cli, env)
            exercise_subscription_changes(cli, env)
            limits["primary"]["resetsAt"] = now - 60
            revision = check("ready", 720)
            rollout.unlink()
            (gate / "5.release").touch()
            empty = subprocess.run([*cmd, "--refresh", "--wait", "15"], env=env, capture_output=True, timeout=20)
            assert empty.returncode == 1 and not empty.stdout and b"usage refresh failed" in empty.stderr
            assert check("failed", 720) == revision
            subprocess.run([cli, "usage", "dashboard", "--clear-history", "--yes"], env=env, check=True)
            check("ready", 0, refresh=6)
        finally:
            daemon.terminate()
