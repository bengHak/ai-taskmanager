"""Check for updates with the executable from a release ZIP and local metadata."""

import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import threading
import zipfile


def main(archive):
    windows = sys.platform == "win32"
    with tempfile.TemporaryDirectory(prefix="AITM package check ") as temp:
        root = Path(temp).resolve()
        home = root / "User Home"
        home.mkdir()
        if windows:
            package = root / "Windows ZIP"
            with zipfile.ZipFile(archive) as bundle:
                bundle.extractall(package)
        else:
            subprocess.run(["ditto", "-x", "-k", archive, root], check=True)
            package = root / "AITM"

        version = json.loads((package / "extension/manifest.json").read_text())["version"]
        archive_sha256 = hashlib.sha256(archive.read_bytes()).hexdigest()
        fixture_sha256 = hashlib.sha256(b"read-only update metadata fixture").hexdigest()
        requests = []

        class ReleaseHandler(BaseHTTPRequestHandler):
            def do_GET(self):
                requests.append(self.path)
                if self.path != "/releases/latest":
                    self.send_error(404)
                    return
                body = json.dumps({
                    "tag_name": "v9.9.9",
                    "assets": [{
                        "name": archive.name,
                        "browser_download_url": f"{base_url}/{archive.name}",
                        "digest": f"sha256:{fixture_sha256}",
                    }],
                }).encode()
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(body)

        with HTTPServer(("127.0.0.1", 0), ReleaseHandler) as server:
            base_url = f"http://127.0.0.1:{server.server_port}"
            thread = threading.Thread(target=server.serve_forever)
            thread.start()
            profile = root / "fresh profile"
            env = {**os.environ, "HOME": str(home), "AITM_HOME": str(profile),
                   "AITM_UPDATE_API_URL": f"{base_url}/releases/latest",
                   "AITM_UPDATE_APPLICATIONS_DIR": ""}

            def check(args, kind, target, layout):
                output = subprocess.check_output(args, cwd=package, env=env, timeout=20)
                report = json.loads(output)
                assert report["current_version"] == version, report
                assert report["status"] == "update_available" and report["latest_version"] == "9.9.9", report
                assert report["applied"] is False and report["can_self_update"] is True, report
                assert report["asset"]["name"] == archive.name and report["asset"]["sha256"] == fixture_sha256, report
                assert report["install_target"]["kind"] == kind, report
                assert Path(report["install_target"]["path"]).resolve() == target, report
                assert not profile.exists(), profile
                print(f"{layout}: AITM {version}, update_available v9.9.9, applied=false, "
                      f"can_self_update=true, {kind}, fixture SHA-256 {fixture_sha256}.")

            try:
                if windows:
                    check(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command",
                           r".\aitm.exe update --check --json; exit $LASTEXITCODE"],
                          "windows_portable_dir", package, "Extracted Windows ZIP root")
                    assert requests == ["/releases/latest"], requests
                else:
                    env["PATH"] = "/usr/bin:/bin:/usr/sbin:/sbin"
                    app = package / "AITM.app"
                    for parent, shell_prefix in [(root / "System Layout", shlex.quote(str(root / "System Layout"))),
                                                 (home, '"$HOME"')]:
                        target = parent / "Applications/AITM.app"
                        target.parent.mkdir(parents=True)
                        app.rename(target)
                        app = target
                        check(["/bin/sh", "-c", f"{shell_prefix}/Applications/AITM.app/Contents/MacOS/aitm "
                                                "update --check --json"],
                              "macos_app_bundle", target, parent.name)
                    assert requests == ["/releases/latest"] * 2, requests
            finally:
                server.shutdown()
                thread.join()
        print(f"Metadata-only package checks passed for {archive.name} (ZIP SHA-256 {archive_sha256}).")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
