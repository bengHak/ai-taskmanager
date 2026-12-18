"""Run dashboard and subscription refresh checks against the exact binaries in a release ZIP."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile

from subscription_freshness import exercise_subscription_freshness
from usage_dashboard import EXE, ROOT, THREAD, antigravity_db, logs, orca_session_root, put


def exercise(package, bins, root):
    home = root / "profile"
    stamp = "2026-11-01T16:30:00Z"  # November 2 in the CLI's display zone.
    config = logs(home, times=[stamp])  # Includes a second client to exercise query filtering.
    codex = home / f".codex/sessions/rollout-2026-11-01T03-59-00-{THREAD}.jsonl"

    def seed(tokens):
        rows = [
            dict(type="session_meta", payload=dict(id=THREAD, cwd=str(home / "synthetic"),
                                                   model_provider="openai")),
            dict(type="turn_context", timestamp=stamp, payload=dict(model="gpt-5")),
            dict(type="event_msg", timestamp=stamp, payload=dict(type="token_count", info=dict(
                last_token_usage=dict(input_tokens=tokens - 30, output_tokens=30)))),
        ]
        put(codex, "".join(json.dumps(row) + "\n" for row in rows))

    gate = root / "gate"
    gate.mkdir()
    helpers = root / "helpers"
    helpers.mkdir()
    shutil.copy2(bins / ("tokscale" + EXE), helpers)
    subprocess.run(["rustc", "--edition=2024", ROOT / "fixtures/usage_events_gate.rs",
                    "-o", helpers / ("aitm-usage-events" + EXE)], check=True, timeout=60)
    env = {name: os.environ[name] for name in ("PATH", "SystemRoot", "WINDIR") if name in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), APPDATA=str(home / "AppData/Roaming"),
               LOCALAPPDATA=str(home / "AppData/Local"), TMPDIR=str(root), TEMP=str(root), TMP=str(root),
               TZ="Asia/Seoul", AITM_HOME=str(root / "data"), AITM_AUTO_DISCOVERY="0",
               AITM_TOKSCALE="1", AITM_TOKSCALE_HOME=str(home),
               AITM_TOKSCALE_BIN=str(helpers / ("tokscale" + EXE)), AITM_TEST_SCAN_GATE=str(gate),
               AITM_TEST_REAL_EVENTS=str(bins / ("aitm-usage-events" + EXE)),
               **dict.fromkeys(("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"), "http://127.0.0.1:1"))
    cli = bins / ("aitm" + EXE)
    version = json.loads((package / "extension/manifest.json").read_text())["version"]
    assert subprocess.check_output([cli, "--version"], env=env, timeout=10).decode().strip() == f"aitm {version}"
    print(f"Packaged CLI and extension match version {version}.", flush=True)
    query = ["--query", json.dumps({"period": {"Custom": ["2026-11-02", "2026-11-02"]},
                                    "group": "Hour", "clients": ["codex"]})]
    dashboard = [cli, "usage", "dashboard", *query]

    def run(*args):
        return subprocess.run([*dashboard, *args], env=env, capture_output=True, timeout=15)

    def report(result):
        assert result.returncode == 0, result.stderr
        assert result.stdout.count(b"\n") == 1, result.stdout
        return json.loads(result.stdout)

    def fail(result, message):
        assert result.returncode != 0 and result.stdout == b"", result
        assert message in result.stderr, result.stderr

    def ready(value, tokens, previous=0):
        assert value["version"] == 1 and value["status"] == "ready", value
        assert value["local_fallback"] is False and value["collected_at_ms"] > previous, value
        assert value["timezone"] == "Asia/Seoul" and value["report"]["summary"]["tokens"] == tokens, value
        row, = value["report"]["rows"]
        assert row["key"] == {"Hour": ["2026-11-02", 1, 32400]}, row
        return value["collected_at_ms"]

    def until(predicate):
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if result := predicate():
                return result
            time.sleep(.025)
        raise AssertionError("Timed out waiting for package fixture")

    def ordinary_ready():
        value = report(run())
        return value if value["status"] == "ready" else None

    def scans(expected):
        actual = sorted(int(path.stem) for path in gate.glob("*.started"))
        assert actual == list(range(1, expected + 1)), actual

    def release(n):
        (gate / f"{n}.release").touch()

    with subprocess.Popen([bins / ("aitm-daemon" + EXE)], env=env, stdin=subprocess.DEVNULL) as daemon:
        try:
            until(lambda: subprocess.run([cli, "snapshot"], env=env, capture_output=True,
                                         timeout=5).returncode == 0)
            for args, message in [(("--wait", "1"), b"requires --refresh"),
                                  (("--refresh", "--wait"), b"1 to 240"),
                                  (("--refresh", "--wait", "0"), b"1 to 240"),
                                  (("--refresh", "--wait", "241"), b"1 to 240"),
                                  (("--refresh", "--wait", "1.5"), b"1 to 240"),
                                  (("--refresh", "--wait", "1", "--wait", "2"), b"specified once"),
                                  (("--refresh", "--wait", "1", "--query", '{"bad":true}'), b"unknown field")]:
                fail(run(*args), message)
            scans(0)

            seed(183)
            release(1)
            cold = ready(report(run("--refresh", "--wait", "10")), 183)
            scans(1)

            seed(392)
            with subprocess.Popen([*dashboard, "--refresh", "--wait", "10"], env=env,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE) as waiting:
                try:
                    until(lambda: (gate / "2.started").is_file())
                    try:
                        waiting.communicate(timeout=.4)
                    except subprocess.TimeoutExpired:
                        pass
                    else:
                        raise AssertionError("The waiting command exited while its scan was held")
                    cached = report(run())
                    assert cached["status"] == "scanning" and cached["collected_at_ms"] == cold, cached
                    assert cached["report"]["summary"]["tokens"] == 183, cached
                    release(2)
                    stdout, stderr = waiting.communicate(timeout=10)
                    after = ready(report(subprocess.CompletedProcess(waiting.args, waiting.returncode, stdout, stderr)),
                                  392, cold)
                finally:
                    if waiting.poll() is None:
                        waiting.kill()
            assert report(run())["status"] == "ready"
            scans(2)
            print(f"Held packaged CLI pending for 0.4s, then Ready 392 with Asia/Seoul filters "
                  f"and a newer revision ({cold} to {after}). Exactly one helper scan ran.", flush=True)

            seed(496)
            release(3)
            healthy = ready(report(run("--refresh", "--wait", "10")), 496, after)
            scans(3)

            seed(588)
            cached = report(run("--refresh"))
            assert cached["status"] == "scanning" and cached["collected_at_ms"] == healthy, cached
            assert cached["report"]["summary"]["tokens"] == 496 and report(run()) == cached, cached
            release(4)
            after = ready(until(ordinary_ready), 588, healthy)
            scans(4)

            seed(601)
            start = time.monotonic()
            fail(run("--refresh", "--wait", "1"), b"usage refresh timed out")
            elapsed = time.monotonic() - start
            assert .9 <= elapsed < 5, elapsed
            scans(5)
            release(5)
            previous = until(ordinary_ready)
            ready(previous, 601, after)

            (gate / "6.fail").touch()
            release(6)
            fail(run("--refresh", "--wait", "10"), b"usage refresh failed")
            failed = report(run())
            assert failed == dict(previous, status="failed"), failed
            scans(6)
            print(f"Passed cold and healthy waits, non-wait cached reads, argument validation, "
                  f"{elapsed:.2f}s timeout, and failed refresh with retained last-good data.", flush=True)
        finally:
            for started in gate.glob("*.started"):
                (gate / f"{started.stem}.fail").touch()
                release(started.stem)
            daemon.terminate()
            try:
                daemon.wait(timeout=5)
            except subprocess.TimeoutExpired:
                daemon.kill()

    exercise_subscription_freshness(bins, root, env, until)

    # Restart from the extracted ZIP with the warm profile. Use the real
    # sibling helper, without the gate or an explicit binary override.
    for name in ("AITM_TOKSCALE_BIN", "AITM_TEST_SCAN_GATE", "AITM_TEST_REAL_EVENTS"):
        env.pop(name)
    settings = config / "settings.json"
    original = settings.read_bytes()
    other = root / "other profile"
    env.update(HOME=str(other), USERPROFILE=str(other), APPDATA=str(other / "AppData/Roaming"),
               LOCALAPPDATA=str(other / "AppData/Local"), ORCA_DATA_DIR=str(orca_session_root(other).parent))
    for profile, tokens in [(home, 100), (other, 900)]:
        antigravity_db(orca_session_root(profile) / "old/conversations/neon.db", [
            (1797346799, "gemini-4-neon", "Gemini 4 Neon (XHigh)", f"response-{tokens}", tokens),
        ])  # Dec 15 at 23:59:59 in Seoul.
    dashboard = [cli, "usage", "dashboard", "--query", json.dumps({
        "period": {"Custom": ["2026-12-15", "2026-12-15"]}, "group": "Model",
    })]
    with subprocess.Popen([bins / ("aitm-daemon" + EXE)], env=env, stdin=subprocess.DEVNULL) as daemon:
        try:
            until(lambda: subprocess.run([cli, "snapshot"], env=env, capture_output=True,
                                         timeout=5).returncode == 0)
            for _ in range(2):
                assert report(run("--refresh"))["status"] == "scanning"
                value = until(ordinary_ready)
                assert not value["local_fallback"] and value["timezone"] == "Asia/Seoul"
                row, = value["report"]["rows"]
                assert row["key"] == {"Model": ["google", "gemini-4-neon"]}, row
                assert (row["tokens"], row["sessions"], row["messages"]) == (112, 1, 1), row
            assert settings.read_bytes() == original
            print("Bundled helper found historical Orca Neon usage twice in the selected profile only.")
        finally:
            daemon.terminate()


def main(archive):
    with tempfile.TemporaryDirectory(prefix="aitm-wait-", dir=None if EXE else "/tmp") as temp:
        root = Path(temp).resolve()
        if EXE:
            package = root / "package"
            with zipfile.ZipFile(archive) as bundle:
                bundle.extractall(package)
            bins = package
        else:
            subprocess.run(["ditto", "-x", "-k", archive, root], check=True)
            package = root / "AITM"
            app = package / "AITM.app"
            subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
            bins = app / "Contents/MacOS"
        exercise(package, bins, root)
        with archive.open("rb") as data:
            digest = hashlib.file_digest(data, "sha256").hexdigest()
        print(f"Passed usage refresh wait and subscription freshness acceptance for {archive.name} (ZIP SHA-256 {digest}).")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
