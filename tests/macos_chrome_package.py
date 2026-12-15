"""Verify native host removal with the CLI from the macOS release ZIP."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile


def main(archive):
    with tempfile.TemporaryDirectory(prefix="aitm-mac-chrome-", dir="/tmp") as temp:
        root = Path(temp)
        home = root / "isolated home"
        home.mkdir()
        subprocess.run(["ditto", "-x", "-k", archive, root], check=True)
        package = root / "AITM"
        app = package / "AITM.app"
        binary = app / "Contents/MacOS/aitm"
        configure = package / "configure.py"
        assert binary.is_file() and configure.is_file()
        subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
        guide = (package / "README.txt").read_text()
        assert '"/Applications/AITM.app/Contents/MacOS/aitm" chrome unregister' in guide
        assert '"$HOME/Applications/AITM.app/Contents/MacOS/aitm" chrome unregister' in guide
        assert "remove the AITM extension" in guide and "reload the extension" in guide

        setup_env = {**os.environ, "HOME": str(home)}
        cli_env = {**setup_env, "PATH": ""}
        manifest_data = json.loads((package / "extension/manifest.json").read_text())
        version = manifest_data["version"]
        assert manifest_data.get("default_locale") == "en", manifest_data
        for loc in ("en", "ko", "ja", "zh_CN", "zh_TW", "es", "de", "fr"):
            loc_file = package / "extension/_locales" / loc / "messages.json"
            assert loc_file.is_file(), f"Missing packaged locale file: {loc_file}"
            loc_data = json.loads(loc_file.read_text(encoding="utf-8"))
            assert loc_data.get("extName", {}).get("message"), loc_data
            assert loc_data.get("extDescription", {}).get("message"), loc_data
        assert subprocess.check_output([binary, "--version"], env=cli_env, text=True).strip() == f"aitm {version}"
        support = home / "Library/Application Support"
        manifest = support / "Google/Chrome/NativeMessagingHosts/org.aitm.bridge.json"
        bridge = support / "AITM/NativeMessagingHosts/aitm"

        def register(extension_id):
            result = subprocess.check_output([
                sys.executable, configure, "chrome", "--register", "--binary", binary,
                "--extension-id", extension_id,
            ], env=setup_env, text=True)
            assert Path(result.strip()) == manifest
            data = json.loads(manifest.read_bytes())
            assert data["name"] == "org.aitm.bridge" and Path(data["path"]) == bridge
            assert data["allowed_origins"] == [f"chrome-extension://{extension_id}/"]
            assert bridge.is_file() and os.access(bridge, os.X_OK)

        def unregister(error=None):
            result = subprocess.run([binary, "chrome", "unregister"], env=cli_env,
                                    capture_output=True, text=True, timeout=10)
            if error:
                assert result.returncode != 0 and error in result.stderr, result
            else:
                result.check_returncode()
                assert "Cleared Chrome native host registration" in result.stdout

        register("a" * 32)
        sentinel = bridge.with_name("keep.txt")
        sentinel.write_text("unrelated")
        original = manifest.read_bytes()
        manifest.write_text("{")
        unregister("Invalid native host manifest")
        assert manifest.read_text() == "{" and bridge.is_file()
        for field, value, error in [
            ("name", "org.example.foreign", "Unexpected native host"),
            ("path", str(sentinel), "uses a different bridge"),
        ]:
            unrelated = json.loads(original)
            unrelated[field] = value
            foreign = json.dumps(unrelated)
            manifest.write_text(foreign)
            unregister(error)
            assert manifest.read_text() == foreign and bridge.is_file()

        manifest.write_bytes(original)
        bridge.parent.chmod(0o555)
        try:
            unregister("Could not remove")
            assert manifest.read_bytes() == original and bridge.is_file()
        finally:
            bridge.parent.chmod(0o755)

        unregister()
        assert not manifest.exists() and not bridge.exists()
        unregister()
        register("b" * 32)
        unregister()
        unregister()
        assert not manifest.exists() and not bridge.exists()
        assert sentinel.read_text() == "unrelated" and binary.is_file()
        print(f"Signed macOS ZIP CLI {version}: removed both files without Python on PATH, tolerated "
              "repeat removal, re-registered with a different ID, and preserved foreign manifests "
              "and the unrelated sentinel. Permission failure preserved both managed files for retry.")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
