"""Replay a left-button drag inside the isolated v0.1.126 visual-tests window."""
import argparse
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from capture import Capture, ForegroundCheck

REVISION = "8e675365e279c51a29bbc5521fcaddae682cf1c2"
MEDIA = Path(__file__).resolve().parent


def build(work):
    # Never patch the user's checkout or replace its binaries.
    src = work / "src"
    src.mkdir()
    with subprocess.Popen(["git", "archive", REVISION], stdout=subprocess.PIPE) as archive:
        subprocess.run(["tar", "-x", "-C", src], stdin=archive.stdout, check=True)
        assert archive.wait() == 0
    feed = src / "apps/desktop/src/feed.rs"
    hook = "// Draw at the requested GPUI scale before Metal rasterization."
    code = feed.read_text()
    assert code.count(hook) == 1
    shutil.copyfile(MEDIA / "orbit.rs", feed.with_name("orbit.rs"))
    feed.write_text(code.replace(hook, 'include!("orbit.rs");'))
    target = src / "target"
    subprocess.run(["cargo", "build", "--locked", "-p", "aitm-desktop", "--features",
                    "visual-tests", "-p", "aitm", "--bins"], cwd=src, check=True,
                   env=dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_PROFILE_DEV_DEBUG="0"))
    return target / "debug"


def gesture():
    # GPUI logical pixels. Ease into a rightward sweep and lift near the end.
    points = []
    for frame in range(91):
        u = (1 - math.cos(math.pi * frame / 90)) / 2
        points.append([round(260 + 244*u, 3), round(473 - 28*u + 42*math.sin(math.pi*u), 3)])
    return points + [points[-1]]  # release at the final move


def record(ui, out):
    ui.prepare()
    # Each sample should show the exact pose for that input. Use the app's
    # existing preference to remove wall-clock-dependent camera damping.
    (ui.home / "reduce-motion").touch()
    ui.app = ui.start(ui.bins / "aitm-desktop")
    ui.find("view-projects", timeout=25)
    ui.click(ui.loc["nav.usage"])
    ui.find("usage-chart-false", timeout=25)
    ui.skyline()
    points = gesture()
    (ui.home / "orbit.json").write_text(json.dumps(points))
    (ui.home / "capture.request").touch()
    trace = ui.home / "angles.json"
    deadline = time.monotonic() + 180
    while not (ui.home / "orbit.done").exists():
        ui.fg.check()
        if ui.app.poll() is not None or time.monotonic() >= deadline:
            raise RuntimeError("No recorded gesture from the passive desktop")
        time.sleep(.2)
    rows = json.loads(trace.read_text())
    assert len(rows) == len(points)
    for (x, y, yaw, pitch), (px, py) in zip(rows, points):
        assert abs(x-px) < .001 and abs(y-py) < .001
        assert abs(yaw - (.9 - .0085*(x-260))) < .0001
        assert abs(pitch - (.65 + .0075*(y-473))) < .0001
    raw = ui.home / "frames.rgba"
    assert raw.stat().st_size == len(rows)*2880*1800*4
    shutil.copyfile(trace, out / "skyline-orbit.json")
    subprocess.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgba",
                    "-s", "2880x1800", "-r", "30", "-i", raw, "-c:v", "libx264rgb",
                    "-qp", "0", "-preset", "fast", out / "skyline-orbit.mkv"], check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    output = parser.parse_args().output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="aitm-orbit-", dir="/tmp") as tmp:
        root = Path(tmp)
        binary = build(root)
        with ForegroundCheck() as fg:
            ui = Capture(root, binary, fg, "en", "wide", output)
            try:
                record(ui, output)
            finally:
                if hasattr(ui, "stop_refresh"):
                    ui.stop_refresh.set()
                ui.stop()
