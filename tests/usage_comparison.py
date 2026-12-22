"""Exercise the Usage Models comparison in the hosted Windows package."""

import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import zipfile

from usage_dashboard import ROOT, THREAD, put
from subscription_resets import codex_installations


def seed(profile):
    def write_rows(path, rows):
        put(profile / path, "".join(json.dumps(row) + "\n" for row in rows))

    codex = [dict(type="session_meta", payload=dict(id=THREAD, model_provider="openai"))]
    for day, hour, model, tokens in [
        (7, "15:00", "gpt-5", 100),       # Start of Dec 8 in Seoul.
        (9, "14:59", "gpt-5-mini", 200),  # End of Dec 9 in Seoul.
        (9, "15:00", "gpt-5", 180),      # Start of Dec 10 in Seoul.
        (10, "03:00", "gpt-5-mini", 70),
        (11, "14:59", "gpt-5-nano", 80),  # End of the active range.
        (12, "03:00", "gpt-5-legacy", 40),
        (12, "04:00", "qa-shared-model", 20),
        (13, "03:00", "qa-shared-model", 45),
    ]:
        stamp = f"2026-12-{day:02}T{hour}:00Z"
        codex.extend([
            dict(type="turn_context", timestamp=stamp, payload=dict(model=model)),
            dict(type="event_msg", timestamp=stamp, payload=dict(type="token_count", info=dict(
                last_token_usage=dict(input_tokens=tokens-10, output_tokens=10)))),
        ])
    write_rows(f".codex/sessions/rollout-2026-12-07T15-00-00-{THREAD}.jsonl", codex)
    write_rows(".claude/projects/fixture/usage-comparison.jsonl", [
        dict(type="assistant", sessionId="usage-comparison", uuid=f"compare-{day}",
             timestamp=f"2026-12-{day}T03:00:00Z", cwd=str(profile / "fixture"),
             requestId=f"compare-{day}", message=dict(
                 role="assistant", id=f"compare-{day}", model="qa-shared-model",
                 usage=dict(input_tokens=tokens-5, output_tokens=5), content=[]))
        for day, tokens in [(12, 12), (13, 30)]
    ])
    config = profile / ("AppData/Roaming/tokscale" if os.name == "nt" else ".config/tokscale")
    put(config / "settings.json", json.dumps({"scanner": {"bucketTimezone": "Asia/Seoul"}}))
    for name in ["litellm", "models-dev", "openrouter"]:
        put(config / "cache" / f"pricing-{name}.json",
            json.dumps({"timestamp": int(time.time()), "data": {}}))
    return config


def windows_package(archive):
    with tempfile.TemporaryDirectory(prefix="AITM Usage Package ") as temp:
        root = Path(temp).resolve()
        package = root / "Windows ZIP"
        profile = root / "User Home"
        config = seed(profile)
        data = root / "Collector Data"
        env = dict(os.environ, HOME=str(profile), USERPROFILE=str(profile), AITM_HOME=str(data),
                   APPDATA=str(profile / "AppData/Roaming"), LOCALAPPDATA=str(profile / "AppData/Local"),
                   AITM_AUTO_DISCOVERY="0", AITM_SKIP_ONBOARDING="1", AITM_TOKSCALE="1",
                   AITM_LOCALE="en", AITM_DISABLE_UPDATE_CHECK="1", TZ="Asia/Seoul",
                   AITM_TOKSCALE_HOME=str(profile), TOKSCALE_CONFIG_DIR=str(config),
                   AITM_TOKSCALE_BIN=str(package / "tokscale.exe"))
        env.update({key: "http://127.0.0.1:1" for key in ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY"]})
        with zipfile.ZipFile(archive) as bundle:
            bundle.extractall(package)

        def cli(*args):
            return subprocess.check_output([package / "aitm.exe", *args], env=env,
                                           encoding="utf-8", timeout=15)

        with subprocess.Popen([package / "aitm-daemon.exe"], env=env) as collector:
            try:
                deadline = time.monotonic() + 15
                while True:
                    try:
                        assert json.loads(cli("snapshot"))["sessions"] == []
                        break
                    except subprocess.CalledProcessError:
                        if collector.poll() is not None or time.monotonic() >= deadline:
                            raise
                        time.sleep(.1)
                helpers = root / "Codex clients"
                helpers.mkdir()
                codex_installations(helpers, env)
                env["TEST_SUBSCRIPTION_FILE"] = str(root / "limits.json")
                with subprocess.Popen([package / "aitm-desktop.exe"], env=env) as desktop:
                    try:
                        subprocess.run(
                            ["powershell.exe", "-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass",
                             "-File", ROOT / "extension/test/windows-package.ps1",
                             "-Action", "UsageComparison", "-Package", package],
                            env=env, timeout=190, check=True,
                        )
                    finally:
                        desktop.terminate()
                        desktop.wait(timeout=10)
            finally:
                collector.terminate()
                collector.wait(timeout=10)
        with archive.open("rb") as contents:
            digest = hashlib.file_digest(contents, "sha256").hexdigest()
        print(f"Hosted Windows Usage comparison passed on {cli('--version').strip()}, ZIP SHA-256 {digest}.")


if __name__ == "__main__":
    windows_package(Path(sys.argv[1]).resolve())
