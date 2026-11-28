"""Verify the pinned Tokscale CLI contract against an isolated AITM collector."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
EXE = ".exe" if os.name == "nt" else ""


def write(profile, path, value):
    file = profile / path
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text(value, encoding="utf-8")


def seed(profile):
    config = "AppData/Roaming/tokscale" if os.name == "nt" else ".config/tokscale"
    timestamp = "2026-05-01T01:00:00Z"
    # Tokscale's interactive defaults must never narrow the AITM report.
    write(profile, f"{config}/settings.json", json.dumps({"defaultClients": ["codex"]}))
    write(profile, f"{config}/warp-cache/usage.json", json.dumps({
        "syncedAt": timestamp, "usage": {"requestsUsed": 3, "spendCents": 128},
    }))
    write(profile, ".gemini/tmp/project/chats/session-fixture.json", json.dumps({
        "sessionId": "gemini-usage-fixture", "projectHash": "project", "startTime": timestamp,
        "lastUpdated": timestamp, "messages": [{
            "id": "reply", "timestamp": timestamp, "type": "gemini", "model": "gemini-2.5-pro",
            "tokens": {"input": 15, "output": 3, "cached": 4, "thoughts": 2, "total": 20},
            "content": "TOKSCALE_PRIVATE_FIXTURE_TEXT",
        }],
    }))
    for i in range(53):
        session = f"pi-usage-{i:02}"
        write(profile, f".pi/agent/sessions/project/{session}.jsonl", "\n".join(map(json.dumps, [
            {"type": "session", "id": session},
            {"type": "message", "id": f"m-{i}", "timestamp": timestamp, "message": {
                "role": "assistant", "provider": "openai", "model": "gpt-5",
                "usage": {"input": 10 + i, "output": 5, "cacheRead": 2, "cacheWrite": 1},
            }},
        ])) + "\n")


def fixture_env(root):
    profile = root / "profile"
    seed(profile)
    return dict(os.environ, AITM_HOME=str(root / "db"), AITM_AUTO_DISCOVERY="0",
                AITM_TOKSCALE="1", AITM_TOKSCALE_HOME=str(profile))


def verify_registry(binary, profile):
    expected = json.loads((ROOT / "adapters/tokscale/clients.json").read_text(encoding="utf-8"))
    command = [binary, "--offline", "--home", profile]
    raw = json.loads(subprocess.check_output([*command, "clients", "--json"], timeout=30))
    labels = {row["client"]: row["label"] for row in raw["clients"]}
    assert labels.items() <= expected.items()
    help_text = subprocess.check_output([binary, "models", "--help"], text=True, timeout=10)
    choices = re.search(r"--client .*?\[possible values: ([^\]]+)\]", help_text).group(1)
    assert set(choices.split(", ")) == set(expected)
    return len(expected)


def exercise(binaries, root):
    env = fixture_env(root)
    binary = binaries / f"tokscale{EXE}"
    env.pop("AITM_TOKSCALE_BIN", None)
    client_count = verify_registry(binary, Path(env["AITM_TOKSCALE_HOME"]))
    daemon = subprocess.Popen([binaries / f"aitm-daemon{EXE}"], env=env)

    def cli(*args):
        raw = subprocess.check_output([binaries / f"aitm{EXE}", *args], env=env, timeout=5)
        assert b"TOKSCALE_PRIVATE_FIXTURE_TEXT" not in raw
        return json.loads(raw)

    def ready(*args):
        for _ in range(100):
            try:
                report = cli("usage", *args)
            except subprocess.CalledProcessError:
                if daemon.poll() is not None:
                    raise
            else:
                if report["status"] == "ready":
                    return report
                assert report["status"] == "scanning", report
            time.sleep(.1)
        raise RuntimeError("Tokscale report did not become ready")

    try:
        report = ready()
        assert report["supported"] == client_count
        assert {row["id"] for row in report["clients"]} == {"pi", "gemini", "warp"}, report
        assert report["summary"]["reasoning"] == 2
        assert report["summary"]["cacheWrite"] == 53
        gemini = cli("usage", "--client", "gemini")["entries"][0]
        assert gemini["sessionId"] == "gemini-usage-fixture" and gemini["cacheRead"] == 4
        warp = cli("usage", "--client", "warp")["entries"][0]
        assert warp["messageCount"] == 3 and warp["input"] == 0
        first = cli("usage", "--client", "pi")
        second = cli("usage", "--client", "pi", "--page", "2")
        assert len(first["entries"]) == 50 and len(second["entries"]) == 3
        assert first["summary"] == second["summary"]
        assert cli("usage", "--search", "Copilot")["clients"][0]["id"] == "copilot"
        match = cli("usage", "--client", "pi", "--search", "PI-USAGE-52")["entries"]
        assert len(match) == 1 and match[0]["input"] == 62
        assert cli("usage", "--refresh")["status"] == "scanning"
        assert ready()["summary"] == report["summary"]
        assert cli("snapshot")["sessions"] == []
        print(f"Passed all {client_count} Tokscale filters, Gemini and Pi logs, Warp cache, paging and refresh.")
    finally:
        daemon.terminate()
        daemon.wait(timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/debug")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="aitm-usage-") as directory:
        exercise(args.bin_dir.resolve(), Path(directory))
