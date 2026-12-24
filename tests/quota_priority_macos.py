"""Offline subscription priority, native detail and return. Use a private passive app."""

import argparse
import hashlib
import json
import sys
import tempfile
import time
from pathlib import Path

from macos_background import ForegroundCheck
from permission_macos import SESSION, Journey
from usage_desktop_e2e import fake_clients


def run(j, baseline):
    root = j.root
    tools = root / "bin"
    fake_clients(tools, j.bins)
    now = int(time.time())
    codex = tools / "codex"
    codex.write_text(
        codex.read_text()
        .replace("now=int(time.time())", f"now={now}")
        .replace("26,'resetsAt':now+7200", "90,'resetsAt':now+300")
        .replace("61,'resetsAt':now+172800", "60,'resetsAt':now+86400")
    )
    rows = []
    for session, ago, weight in [
        (SESSION, 300, 2),
        (SESSION, 20000, 4),
        ("review", 600, 3),
        (None, 3600, 1),
    ]:
        rows.append(
            {
                "client": "codex",
                "provider": "openai",
                "model": "gpt-5",
                "session": session,
                "project": None,
                "at": (now - ago) * 1000,
                "input": 50 * weight,
                "output": 20 * weight,
                "cache_read": 30 * weight,
                "cache_write": 0,
                "reasoning": None,
                "messages": 1,
                "cost": None,
                "price": "unpriced",
                "aggregate": False,
                "unknown_requests": False,
            }
        )
    events = tools / "aitm-usage-events"
    events.write_text(
        f"#!{sys.executable}\nprint('AITM usage events 1 / Tokscale 4.23.1')\n"
        + "".join(f"print({json.dumps(row)!r})\n" for row in rows)
    )
    j.env.update(
        AITM_TOKSCALE="1",
        AITM_TOKSCALE_HOME=str(root),
        AITM_TOKSCALE_BIN=str(tools / "tokscale"),
        TOKSCALE_CONFIG_DIR=str(root / ".config/tokscale"),
        TZ="Asia/Seoul",
        PATH=str(tools) + ":/usr/bin:/bin",
        ALL_PROXY="http://127.0.0.1:1",
    )
    (root / ".config/tokscale").mkdir(parents=True)
    salt = b"j" * 32
    (j.home / "quota.salt").write_bytes(salt)
    account = hashlib.sha256(salt + b"\0codex\0fixture@example.test\0\0\0").hexdigest()
    j.launch()
    assert not j.ipc(
        op="inventory",
        report={
            "source": "Codex",
            "observer": "local-discovery",
            "service": "Codex",
            "evidence": "Fixture",
            "epoch": now * 1000,
            "complete": True,
            "rows": [
                {
                    "id": SESSION,
                    "state": "working",
                    "label": "Atlas review",
                    "details": {"project": str(root)},
                }
            ],
        },
    ).get("error")
    snapshots = [
        {
            "provider": "codex",
            "account_key": account,
            "scope": "codex",
            "duration_minutes": duration,
            "resets_at_sec": now + offset,
            "observed_at_sec": now - 1800,
            "used_percent": pct,
            "stale": False,
            "provenance": "provider_rpc",
        }
        for duration, offset, pct in [(300, 300, 89), (10080, 86400, 40)]
    ]
    assert not j.ipc(op="record_quota_snapshots", snapshots=snapshots).get("error")
    j.click(j.loc["nav.usage"])
    j.click("usage-Subscriptions")
    j.shot("10-unchecked")
    j.click("quota-check-Codex")
    j.find("quota-win-Codex-1")
    j.shot("11-measured")
    if baseline:
        j.click("quota-win-Codex-1")
    else:
        label = j.find(j.loc["quota.expected"], label=True)
        assert "60.0%" in label and j.loc["usage.sub.last_checked"] in label, label
        j.click("quota-priority")
    j.shot("12-weekly")
    if not baseline:
        assert "600" in j.find(j.loc["detail.session_detail"] + " · Codex", label=True)
        j.click("quota-session-Codex-0")
        j.find("dismiss")
        j.shot("13-local-session")
        j.click("dismiss")
        j.find("quota-session-Codex-0")
        assert "60.0%" in j.find(
            j.loc["detail.session_detail"] + " · Codex", label=True
        )
        j.shot("14-return")
        print(
            "PASS weekly 60% before reset beats 90% short window. Linked 600/1000 and restored weekly."
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("--baseline", action="store_true")
    parser.add_argument("--lang", default="en")
    parser.add_argument("--size", default="wide")
    parser.add_argument("--captures", type=Path)
    args = parser.parse_args()
    with (
        tempfile.TemporaryDirectory(dir="/private/tmp", prefix="q880-") as tmp,
        ForegroundCheck() as fg,
    ):
        j = Journey(
            Path(tmp), args.bins.resolve(), fg, args.lang, args.size, args.captures
        )
        try:
            run(j, args.baseline)
        finally:
            j.stop()


if __name__ == "__main__":
    main()
