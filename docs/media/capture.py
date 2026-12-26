"""Capture the actual macOS GPUI views with private example data. See aitm-intro-clip.html."""
from collections import defaultdict
from contextlib import closing
from datetime import datetime, timedelta
import hashlib
import json
import math
import mmap
from pathlib import Path
import shutil
import socket
import sqlite3
import sys
import subprocess
import tempfile
import threading
import time
import uuid

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tests"))
from macos_background import ForegroundCheck
from permission_macos import Journey
from usage_desktop_e2e import fake_clients

# The first row links Explorer, the local conversation and the quota breakdown.
SESSIONS = [
    ("Checkout", "Codex", "Prevent double orders", "gpt-5.3-codex", "fix/retries"),
    ("Checkout", "Claude Code", "Review retries", "claude-sonnet-4-6", "fix/retries"),
    ("Checkout", "Gemini CLI", "Trace webhooks", "gemini-3-pro", "webhooks"),
    ("Storefront", "Claude Code", "Polish cart totals", "claude-opus-4-6", "cart"),
    ("Storefront", "Codex", "Test guest checkout", "gpt-5.3-codex", "test/guest"),
    ("Storefront", "OpenCode", "Check mobile UI", "gpt-5.4", "mobile"),
    ("Warehouse", "Codex", "Index stock events", "gpt-5.4", "stock"),
    ("Warehouse", "Claude Code", "Audit inventory", "claude-sonnet-4-6", "audit"),
    ("Warehouse", "Gemini CLI", "Document stock API", "gemini-3-pro", "docs"),
    ("Receipts", "Claude Code", "Check print styles", "claude-sonnet-4-6", "print"),
    ("Receipts", "OpenCode", "Update templates", "gpt-5.4", "email"),
    ("Receipts", "Codex", "Add PDF previews", "gpt-5.4", "preview"),
]
IDS = [str(uuid.uuid5(uuid.NAMESPACE_URL, "example.test/" + row[2])) for row in SESSIONS]


def conversation(profile, now):
    path = profile / "sessions" / (IDS[0] + ".jsonl")
    path.parent.mkdir(parents=True)
    with closing(sqlite3.connect(profile / "state_5.sqlite")) as db, db:
        db.execute("CREATE TABLE threads(id TEXT PRIMARY KEY, rollout_path TEXT, model_provider TEXT, archived INTEGER)")
        db.execute("INSERT INTO threads VALUES (?,?,'openai',0)", (IDS[0], str(path)))

    with path.open("w") as log:
        def write(minutes, kind, **payload):
            stamp = (now - timedelta(minutes=minutes)).isoformat()
            print(json.dumps(dict(type=kind, timestamp=stamp, payload=payload)), file=log)

        write(12, "session_meta", id=IDS[0], model_provider="openai")
        for age, role, text in [
            (11, "user", "Can two quick clicks place the same order twice?"),
            (9, "assistant", "Yes. Both requests reach the server before the first one returns."),
            (6, "user", "Make retries safe, even on a slow connection."),
            (2, "assistant", "Retries now reuse the same order ID. I’m testing two requests arriving at once."),
        ]:
            user = role == "user"
            write(age, "response_item", type="message", role=role, phase=None if user else "final_answer",
                  content=[dict(type="input_text" if user else "output_text", text=text)])


def usage(root, bins, now):
    tools = root / "bin"
    fake_clients(tools, bins)
    # Stable reset windows for the native Codex app-server fixture and its history.
    codex = tools / "codex"
    codex.write_text(codex.read_text().replace("now=int(time.time())", f"now={int(now.timestamp())}")
                     .replace("26,'resetsAt'", "64,'resetsAt'").replace("58980.14", "24.00"))
    records = []
    for day, load in enumerate([6, 11, 23, 9, 15, 5, 8]):
        for hour in range(24):
            stamp = (now - timedelta(days=day)).replace(hour=hour, minute=12, second=0)
            if stamp > now:
                continue
            for i, (project, source, _, model, _) in enumerate(SESSIONS):
                if (hour + day + i) % 3:
                    continue
                weight = load * (3 + (hour * 13 + day * 7 + i * 5) % 12)
                # Overnight jobs, afternoon builds and a checkout migration.
                if hour < 6:
                    weight = max(1, weight // 3)
                if (hour + 3*day) % 8 == 0 or (day, hour) in {(2, 14), (4, 17)}:
                    weight *= 2
                if day == 2 and hour == 14:
                    weight *= 2
                client, provider = {"Codex": ("codex", "openai"), "Claude Code": ("claude", "anthropic"),
                                    "Gemini CLI": ("gemini", "google"), "OpenCode": ("opencode", "openai")}[source]
                records.append(dict(client=client, model=model, provider=provider,
                                    session=IDS[i] if day == 0 else f"{project.lower()}-{day}-{i}",
                                    project=[project.lower(), project], at=int(stamp.timestamp()*1000),
                                    input=76*weight, output=14*weight, cache_read=42*weight,
                                    cache_write=0, reasoning=None, messages=3, cost=round(weight*.00042, 5),
                                    price="estimated", aggregate=False, unknown_requests=False))
    (tools / "aitm-usage-events").write_text(
        f"#!{sys.executable}\nprint('AITM usage events 1 / Tokscale 4.23.1')\n"
        + "".join(f"print({json.dumps(row)!r})\n" for row in records))
    (root / ".config/tokscale").mkdir(parents=True)
    return tools


def sample_metrics(snapshot, stamp):
    # Do not expose host process names or metrics. Feed the native Performance
    # view five minutes of example measurements and Explorer a short activity history.
    resources = []
    for i, (name, count, memory, cpu) in enumerate([
        ("Codex", 4, 1284, 18), ("Claude Code", 4, 845, 12),
        ("Gemini CLI", 2, 574, 8), ("OpenCode", 2, 361, 5),
    ]):
        history = []
        for n in range(301):
            scale = 1 + .32 * math.sin(n*.055+i) + .19 * math.cos(n*.16+i*2)
            history.append([stamp - (300-n)*1000, round(cpu*scale, 1), (memory+n+i)*1048576])
        resources.append(dict(name=name, count=count, history=history,
                              cpu=history[-1][1], memory=history[-1][2]))
    snapshot.update(resources=resources, processes=[], total=16*2**30, memory=7*2**30, cpu=27.2)
    for s in snapshot["sessions"]:
        i = IDS.index(s["id"])
        start = stamp - (800 + (i*43)%240) * 1000
        s["since"] = start
        s["marks"] = []
        offsets = [0, 125+i*15, 195+i*11, 420-i*9, 508-i*10, 578+i*17, 655+i*13]
        phases = ["Active", "Ready", "Active", "Waiting", "Active", "Tool", "Active"]
        if i%3 == 1:
            phases[3] = "Tool"
        if i%3 == 2:
            offsets, phases = offsets[:3], phases[:3]
        for offset, phase in zip(offsets, phases):
            s["marks"].append(dict(at=start + offset*1000, phase=phase, call="", run="review",
                                   evidence="Session activity"))
        if s["agent_state"] == "blocked":
            s["marks"].append(dict(at=stamp-30000, phase="Blocked", call="", run="review",
                                   evidence="Waiting for approval"))
        s["speeds"] = [[stamp - n*1000, 26 + 12*math.sin(n*.38+i) + i] for n in range(60, -1, -1)]


class Capture(Journey):
    def start(self, *args):
        # Block outbound IP while allowing the app's local collector socket.
        return super().start("/usr/bin/sandbox-exec", "-p",
                             "(version 1)(allow default)(deny network-outbound (remote ip))", *args)

    def serve(self, listener, collector):
        def relay(client):
            with client, socket.socket(socket.AF_UNIX) as server:
                server.connect(str(collector))
                server.sendall(client.makefile("rb").readline())
                response = json.loads(server.makefile("rb").readline())
                if response.get("snapshot"):
                    sample_metrics(response["snapshot"], int(time.time()*1000))
                client.sendall(json.dumps(response).encode() + b"\n")

        while True:
            client, _ = listener.accept()
            threading.Thread(target=relay, args=(client,), daemon=True).start()

    def prepare(self):
        now = datetime.now().astimezone()
        tools = usage(self.root, self.bins, now)
        conversation(self.root / "codex", now)
        self.env = {k: v for k, v in self.env.items() if k in {
            "HOME", "AITM_HOME", "AITM_QA_BACKGROUND", "AITM_LOCALE", "AITM_QA_WINDOW",
            "AITM_DISABLE_UPDATE_CHECK", "AITM_AUTO_DISCOVERY", "ORCA_DATA_DIR", "GEMINI_CLI_HOME",
            "CODEX_HOME", "CLAUDE_CONFIG_DIR", "AITM_QA_CAPTURE"}}
        self.env.update(PATH=f"{tools}:/usr/bin:/bin", AITM_TOKSCALE="1",
                        AITM_TOKSCALE_HOME=str(self.root), AITM_TOKSCALE_BIN=str(tools/"tokscale"),
                        TOKSCALE_CONFIG_DIR=str(self.root / ".config/tokscale"), AITM_SKIP_ONBOARDING="1")
        salt = b"j"*32
        (self.home / "quota.salt").write_bytes(salt)
        self.daemon = self.start(self.bins / "aitm-daemon")
        endpoint = self.home / "aitm.sock"
        for _ in range(200):
            if endpoint.is_socket() and (self.home / "ipc.key").exists():
                break
            time.sleep(.05)
        collector = endpoint.rename(self.home / "collector.sock")
        proxy = socket.socket(socket.AF_UNIX)
        proxy.bind(str(endpoint))
        proxy.listen()
        threading.Thread(target=self.serve, args=(proxy, collector), daemon=True).start()
        now_s = int(now.timestamp())
        self.reports = defaultdict(list)
        for i, (project, source, title, model, branch) in enumerate(SESSIONS):
            details = dict(model=model, project="/Projects/"+project, branch=branch, turns=8+i,
                           input=26400+i*1120, output=5480+i*430, context=31880+i*1550, limit=200000,
                           last_operation=["Read", "Review", "Search"][i%3], output_rate=33+i, interval_ms=1000)
            if not i:
                details.update(codex_home=self.env["CODEX_HOME"], conversation_profile=self.env["CODEX_HOME"])
            self.reports[source].append(dict(id=IDS[i], state="blocked" if i in (4, 9) else "working", label=title, details=details))

        def refresh():
            for source, rows in self.reports.items():
                result = self.ipc(op="inventory", report=dict(source=source, observer="local-discovery",
                                  service=source, evidence="Local session", epoch=now_s*1000,
                                  complete=True, rows=rows))
                assert not result.get("error"), result

        self.stop_refresh = threading.Event()
        refresh()

        def heartbeat():
            while not self.stop_refresh.wait(7):
                refresh()
        threading.Thread(target=heartbeat, daemon=True).start()
        account = hashlib.sha256(salt + b"\0codex\0fixture@example.test\0\0\0").hexdigest()
        snapshots = [dict(provider="codex", account_key=account, scope="codex", duration_minutes=300,
                          resets_at_sec=now_s+7200, observed_at_sec=now_s-age*60, used_percent=value,
                          stale=False, provenance="provider_rpc")
                     for age, value in [(165, 6), (135, 14), (115, 21), (90, 31), (65, 34), (45, 48), (20, 56)]]
        assert not self.ipc(op="record_quota_snapshots", snapshots=snapshots).get("error")

    def skyline(self):
        self.click("usage-mode-3D")
        # The async report may still be calculating after the click. The first
        # chart frame has labels but no opaque paths during the 720 ms morph.
        self.find("usage-skyline-3d", timeout=25)
        time.sleep(1.6)  # includes the additional 550 ms settle ripple
        previous = None
        for _ in range(5):
            self.shot("skyline")
            pixels = subprocess.check_output([
                "ffmpeg", "-v", "error", "-i", self.captures / "skyline.png",
                "-vf", "crop=1420:704:56:642,format=rgb24", "-f", "rawvideo", "-"
            ])
            # Within this fixed 2x layout and fixture, the empty axes cover
            # under 1% of the plot. Require stable, filled column faces.
            faces = sum(pixels.count(bytes(rgb)) for rgb in [
                (183, 187, 190), (131, 134, 137), (169, 93, 68), (98, 136, 199)
            ])
            print("Skyline face pixels:", faces, flush=True)
            if faces > 20000 and pixels == previous:
                return
            previous = pixels
        raise RuntimeError("The 2x Skyline never settled with visible bars")

    def transition(self):
        # Sample the app's own 720 ms morph with its visual QA clock. Each
        # desktop uses the same isolated collector. Load the real 2D trend
        # before toggling so the morph starts from its outgoing samples.
        self.prepare()
        for i in range(18):
            self.env["AITM_CHART_MORPH_T"] = str(i / 18)
            self.app = self.start(self.bins / "aitm-desktop")
            self.find("view-projects", timeout=25)
            self.click(self.loc["nav.usage"])
            self.find("usage-chart-false", timeout=25)
            self.click("usage-mode-3D")
            self.find("usage-skyline-3d", timeout=25)
            self.shot(f"morph-{i:02}")
            self.app.terminate()
            self.app.wait(timeout=15)
            print("Native transition frame", i, flush=True)

    def run(self):
        self.prepare()
        self.app = self.start(self.bins / "aitm-desktop")
        self.find("view-projects", timeout=20)
        time.sleep(1.5)
        self.click("filter-all")
        self.shot("monitor")
        self.click("session-Codex-"+IDS[0])
        self.find("chat-enable")
        self.shot("consent")
        self.click("chat-enable")
        self.find("chat-start")
        self.shot("inspector")
        self.click("dismiss")
        self.click(self.loc["nav.performance"])
        self.click("expand-Claude Code")
        self.click("expand-Codex")
        self.click("expand-Gemini CLI")
        self.click("expand-OpenCode")
        self.click("usage-Codex")
        self.shot("performance")
        self.click(self.loc["nav.usage"])
        self.find("usage-chart-false", timeout=25)
        time.sleep(1.5)
        self.shot("overview")
        self.skyline()
        self.click("usage-Subscriptions")
        self.shot("limits")
        self.click("quota-check-Codex")
        self.find("quota-win-Codex-1")
        time.sleep(1)
        self.shot("subscriptions")


if __name__ == "__main__":
    import argparse
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--transition", action="store_true")
    args = parser.parse_args()
    bins, output = args.bins.resolve(), args.output.resolve()
    with (bins / "aitm-desktop").open("rb") as exe, mmap.mmap(exe.fileno(), 0, access=mmap.ACCESS_READ) as data:
        if any(data.find(key) < 0 for key in (b"AITM_QA_BACKGROUND", b"AITM_QA_CAPTURE")):
            raise RuntimeError("Build the macOS desktop with --features visual-tests first")
    with tempfile.TemporaryDirectory(prefix="aitm-media-", dir="/tmp") as root, ForegroundCheck() as fg:
        ui = Capture(Path(root), bins, fg, "en", "wide", output)
        try:
            if args.transition:
                ui.transition()
            else:
                ui.run()
        finally:
            if hasattr(ui, "stop_refresh"):
                ui.stop_refresh.set()
            ui.stop()
