"""Exercise the README's bundled CLI commands against a private collector."""

import argparse
from datetime import datetime, timezone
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

from command_sessions import exercise_command_sessions
from command_stats import (exercise_command_stats, exercise_model_breakdown, exercise_model_filter,
                           exercise_outcome_pages, exercise_slow_outcomes)
from running_models import exercise_running_models
from subscription_resets import exercise_subscription_resets


def check(package, root, version, command, system_install=False, compare_cli=None):
    windows = sys.platform == "win32"
    home = root / "User Home"
    home.mkdir(exist_ok=True)
    profile = root / "Collector Data"
    env = {**os.environ, "HOME": str(home), "AITM_HOME": str(profile), "AITM_AUTO_DISCOVERY": "0"}
    event = dict(schema_version=1, event_id="package-event", session_id="package-cline-café",
                 request_id="request", run_id="run", observer_id="fixture", epoch=1, seq=1,
                 observed_at=datetime.now(timezone.utc).isoformat(), evidence="package fixture",
                 kind="generation.started")
    (package / "events.jsonl").write_text(json.dumps(event, ensure_ascii=False) + "\n", encoding="utf-8")
    if windows:
        env.update(USERPROFILE=str(home), APPDATA=str(home / "Roaming"), LOCALAPPDATA=str(home / "Local"))
        shell = ["powershell.exe", "-NoProfile", "-NonInteractive", "-Command"]
        daemon = package / "aitm-daemon.exe"
        replay = r"""& {
    $previousInputEncoding = [Console]::InputEncoding
    $OutputEncoding = [System.Text.UTF8Encoding]::new($false)
    try {
        [Console]::InputEncoding = $OutputEncoding
        Get-Content -Encoding UTF8 .\events.jsonl | .\aitm.exe replay --client cline
    } finally {
        [Console]::InputEncoding = $previousInputEncoding
    }
}"""
    else:
        app = Path("/Applications/AITM.app") if system_install else home / "Applications/AITM.app"
        subprocess.run(["codesign", "--verify", "--deep", "--strict", "--verbose=2", app], check=True)
        env["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin"
        shell = ["/bin/zsh", "-f", "-c"]
        daemon = app / "Contents/MacOS/aitm-daemon"
        replay = f"{command} replay --client cline < events.jsonl"

    def run(line):
        script = line + "; exit $LASTEXITCODE" if windows else line
        return subprocess.run([*shell, script], cwd=package, env=env, check=True,
                              stdout=subprocess.PIPE, timeout=15).stdout

    cli = daemon.with_name("aitm.exe" if windows else "aitm")

    def snapshot():
        return subprocess.run([cli, "snapshot"], cwd=package, env=env, capture_output=True, timeout=15)

    reported_version = run(f"{command} --version").decode().strip()
    assert reported_version == f"aitm {version}", reported_version
    if not system_install and compare_cli is None:
        exercise_running_models(cli, daemon, env)
    clients = json.loads(run(f"{command} monitor-clients"))
    assert len(clients) == len(set(clients.values())) == 64 and clients["cline"] == "Cline", clients
    if windows:
        encoding = run('"PowerShell $($PSVersionTable.PSVersion), console input preamble bytes: '
                       '$([Console]::InputEncoding.GetPreamble().Length)"')
        print(encoding.decode().strip(), flush=True)
    with subprocess.Popen([daemon], cwd=package, env=env, stdin=subprocess.DEVNULL) as collector:
        try:
            deadline = time.monotonic() + 15
            while True:
                ready = snapshot()
                if ready.returncode == 0:
                    break
                if collector.poll() is not None or time.monotonic() >= deadline:
                    raise RuntimeError(ready.stderr.decode(errors="replace"))
                time.sleep(0.1)
            assert json.loads(ready.stdout)["sessions"] == []
            print(f"{reported_version}, 64 client IDs, cline = Cline from {command} monitor-clients.", flush=True)
            if compare_cli is not None:
                assert version == "0.1.98"
                exercise_command_sessions(cli, env, baseline=True)
                for opts in (("--by-session",), ("--by-session", "--latency"), ("--latency", "--at-least-ms", "0"),
                             ("--latency", "--at-least-ms", "0", "--outcomes")):
                    mixed = subprocess.run([compare_cli, "tool-calls", "--stats", "--by-command",
                                            *opts, "--json"], env=env, capture_output=True, timeout=15)
                    assert mixed.returncode and not mixed.stdout and b"matching AITM package" in mixed.stderr
                print("Current CLI rejected empty session and latency threshold reports from v0.1.98.", flush=True)
                return
            print(f"Running documented replay:\n{replay}", flush=True)
            run(replay)
            after = snapshot()
            after.check_returncode()
            session, = json.loads(after.stdout)["sessions"]
            assert session["source"] == "Cline" and session["id"] == event["session_id"], session
            phase = session["runs"]["run"]["phase"]
            assert phase == "Generating", session
            print(f"Isolated collector snapshot contained one session: {ascii(session['id'])}, Cline, {phase}.",
                  flush=True)
            if not system_install:
                for binary in (cli, daemon):
                    with binary.open("rb") as contents:
                        digest = hashlib.file_digest(contents, "sha256").hexdigest()
                    print(f"Packaged {binary.name} SHA-256 {digest}", flush=True)
                exercise_command_sessions(cli, env)
                exercise_model_breakdown(cli, env)
                exercise_slow_outcomes(cli, env)
                exercise_model_filter(cli, env)
                exercise_outcome_pages(cli, env)
                exercise_command_stats(cli, env)
                exercise_subscription_resets(cli, env)
        finally:
            collector.terminate()
            try:
                collector.wait(timeout=10)
            except subprocess.TimeoutExpired:
                collector.kill()


def main(archive, system_install, compare_cli):
    windows = sys.platform == "win32"
    with tempfile.TemporaryDirectory(prefix="AITM package ", dir=None if windows else "/tmp") as temp:
        root = Path(temp).resolve()
        if windows:
            package = root / "Windows ZIP"
            with zipfile.ZipFile(archive) as bundle:
                bundle.extractall(package)
        else:
            subprocess.run(["ditto", "-x", "-k", archive, root], check=True)
            package = root / "AITM"
        version = json.loads((package / "extension/manifest.json").read_text())["version"]
        if windows:
            check(package, root, version, r".\aitm.exe", compare_cli=compare_cli)
        else:
            app = package / "AITM.app"
            if system_install:
                # Reserve the exact documented destination on the hosted runner before copying.
                with tempfile.TemporaryDirectory(dir=root) as system_profile:
                    installed = Path("/Applications/AITM.app")
                    installed.mkdir()
                    try:
                        subprocess.run(["ditto", app, installed], check=True)
                        check(package, Path(system_profile), version,
                              '"/Applications/AITM.app/Contents/MacOS/aitm"', system_install=True)
                    finally:
                        shutil.rmtree(installed)
            installed = root / "User Home/Applications/AITM.app"
            installed.parent.mkdir(parents=True)
            app.rename(installed)
            check(package, root, version, '"$HOME/Applications/AITM.app/Contents/MacOS/aitm"', compare_cli=compare_cli)
        with archive.open("rb") as contents:
            sha256 = hashlib.file_digest(contents, "sha256").hexdigest()
        print(f"Package external client checks passed for {archive.name} (ZIP SHA-256 {sha256}).")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--system-install", action="store_true", help="Also test /Applications on a clean macOS runner")
    parser.add_argument("--compare-cli", type=Path, help="Test a newer CLI against the published v0.1.98 collector")
    args = parser.parse_args()
    main(args.archive.resolve(), args.system_install, args.compare_cli)
