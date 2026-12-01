"""Build and open AITM. --demo runs a private, temporary collector and live sample feed."""
import argparse
import contextlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--demo", action="store_true")
    args = parser.parse_args()
    subprocess.run(["cargo", "build", "--workspace", "--locked"], cwd=ROOT, check=True)
    base = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
    def binary(name):
        return (ROOT / base / "debug" / (name + (".exe" if os.name == "nt" else ""))).resolve()

    def probe():
        return subprocess.run([binary("aitm"), "snapshot"], env=env, stdout=subprocess.DEVNULL,
                              stderr=subprocess.DEVNULL, timeout=5).returncode == 0

    with contextlib.ExitStack() as stack:
        env = os.environ.copy()
        if args.demo:
            env["AITM_AUTO_DISCOVERY"]="0"
            env["AITM_HOME"] = stack.enter_context(tempfile.TemporaryDirectory(prefix="aitm-"))
            (Path(env["AITM_HOME"]) / "onboarding").write_text("done\n", encoding="utf-8")
            if sys.platform == "darwin":
                (Path(env["AITM_HOME"]) / "top-bar").write_text("auto", encoding="utf-8")
        if not probe():
            daemon = subprocess.Popen([binary("aitm-daemon")], env=env, stdin=subprocess.DEVNULL,
                                      stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                      start_new_session=os.name != "nt", creationflags=(subprocess.CREATE_NO_WINDOW if os.name == "nt" else 0))
            if args.demo:
                stack.callback(stop, daemon)
            for _ in range(80):
                if probe():
                    break
                if daemon.poll() is not None:
                    raise RuntimeError("Collector exited. Run aitm-daemon to see the error.")
                time.sleep(.1)
            else:
                raise RuntimeError("Collector did not become ready.")
        if args.demo:
            stack.callback(stop, subprocess.Popen([binary("aitm"), "demo", "--live"], env=env))
        subprocess.run([binary("aitm-desktop")], env=env, check=True)


def stop(proc):
    if proc.poll() is None:
        proc.terminate()
        proc.wait(timeout=10)


if __name__ == "__main__":
    main()
