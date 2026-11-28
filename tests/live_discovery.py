"""Opt-in smoke test for agents already running on this Mac. Prints counts only."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time


def observe(binaries, env, expected):
    start = time.monotonic()
    daemon = subprocess.Popen([binaries / "aitm-daemon"], env=env,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    counts = Counter()
    try:
        while time.monotonic() - start < 40:
            if daemon.poll() is not None:
                raise RuntimeError(f"Collector exited with status {daemon.returncode}")
            result = subprocess.run([binaries / "aitm", "snapshot"], env=env,
                                    capture_output=True, timeout=5)
            if result.returncode == 0:
                rows = [row for row in json.loads(result.stdout)["sessions"]
                        if row["observers"].get("local-discovery")]
                counts = Counter(row["source"] for row in rows)
                if expected <= counts.keys():
                    identities = {(row["source"], row["id"]) for row in rows}
                    assert len(identities) == len(rows), "Duplicate session identity"
                    assert all(not row["runs"] and not row["results"] for row in rows), (
                        "Discovery created a run or result without receiving an event")
                    return identities, counts, time.monotonic() - start
            time.sleep(.2)
        raise RuntimeError(f"Expected {sorted(expected)}, found {dict(counts)}")
    finally:
        daemon.terminate()
        daemon.wait(timeout=10)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sources", nargs="+", help="Names of agents currently running")
    parser.add_argument("--bin-dir", type=Path, default=Path("target/AITM.app/Contents/MacOS"))
    args = parser.parse_args()
    expected = set(args.sources)
    with tempfile.TemporaryDirectory(prefix="aitm-live-check-") as directory:
        env = dict(os.environ, AITM_HOME=directory, AITM_AUTO_DISCOVERY="1",
                   PATH="/usr/bin:/bin:/usr/sbin:/sbin")
        previous = None
        for phase in ("Cold start", "Reattach"):
            identities, counts, elapsed = observe(args.bin_dir.resolve(), env, expected)
            if previous is not None:
                stable_sources = {source for source, _ in previous & identities}
                assert expected <= stable_sources, "No persistent identity for an expected source"
            print(f"{phase} in {elapsed:.2f}s: {dict(counts)}", flush=True)
            previous = identities


if __name__ == "__main__":
    main()
