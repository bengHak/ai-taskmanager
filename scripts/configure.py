"""Generate adapter settings and manage the current user's Chrome native host."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import tempfile
import shlex
import subprocess
import sys

HOST = "org.aitm.bridge"
REGISTRY_KEY = rf"Software\Google\Chrome\NativeMessagingHosts\{HOST}"


def manifest_path():
    if sys.platform == "darwin":
        folder = Path.home() / "Library/Application Support/Google/Chrome/NativeMessagingHosts"
    elif os.name == "nt":
        folder = Path(os.environ["LOCALAPPDATA"]) / "AITM/NativeMessagingHosts"
    else:
        folder = Path.home() / ".config/google-chrome/NativeMessagingHosts"
    return folder / f"{HOST}.json"


def mac_host_path():
    return Path.home() / "Library/Application Support/AITM/NativeMessagingHosts/aitm"


def install_mac_host(binary):
    # Chrome launches the bridge under its own macOS file-access permissions.
    # Install it alongside the app data, even for builds living in Documents.
    host = mac_host_path()
    host.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(dir=host.parent, delete=False) as tmp:
        stage = Path(tmp.name)
    try:
        shutil.copy2(binary, stage)
        stage.replace(host)
    finally:
        stage.unlink(missing_ok=True)
    return host


def unregister():
    manifest = manifest_path()
    if manifest.exists() and json.loads(manifest.read_text(encoding="utf-8")).get("name") != HOST:
        raise ValueError(f"unexpected native host in {manifest}")
    if os.name == "nt":
        import winreg
        try:
            with winreg.OpenKey(winreg.HKEY_CURRENT_USER, REGISTRY_KEY) as key:
                path, _ = winreg.QueryValueEx(key, "")
            if Path(path).resolve() != manifest.resolve():
                raise ValueError(f"registered host uses a different manifest: {path}")
            winreg.DeleteKey(winreg.HKEY_CURRENT_USER, REGISTRY_KEY)
        except FileNotFoundError:
            pass
    manifest.unlink(missing_ok=True)
    if sys.platform == "darwin":
        mac_host_path().unlink(missing_ok=True)
    print(f"Removed registration for {HOST}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["chrome", "claude"])
    parser.add_argument("--binary", type=Path)
    parser.add_argument("--extension-id", help="32-character ID from chrome://extensions")
    parser.add_argument("--output", type=Path, help="Write a file here instead of printing JSON")
    actions = parser.add_mutually_exclusive_group()
    actions.add_argument("--register", action="store_true", help="Register the current user's Chrome host")
    actions.add_argument("--unregister", action="store_true", help="Remove the current user's Chrome host")
    args = parser.parse_args()
    if (args.register or args.unregister) and (args.mode != "chrome" or args.output):
        parser.error("Chrome registration uses the current user's native host directory")
    if args.unregister:
        unregister()
        return
    if not args.binary:
        parser.error("supply --binary")
    binary = args.binary.resolve(strict=True)
    output = args.output
    if args.mode == "chrome":
        if not re.fullmatch("[a-p]{32}", args.extension_id or ""):
            parser.error("supply a valid --extension-id")
        if args.register and sys.platform == "darwin":
            binary = install_mac_host(binary)
        data = dict(name=HOST, description="AITM local event bridge", path=str(binary),
                    type="stdio", allowed_origins=[f"chrome-extension://{args.extension_id}/"])
        if args.register:
            output = manifest_path()
    else:
        command = subprocess.list2cmdline([str(binary), "hook"]) if os.name == "nt" else shlex.join([str(binary), "hook"])
        data = {"hooks": {event: [{"hooks": [{"type": "command", "command": command, "timeout": 5}]}]
                          for event in ("SessionStart", "UserPromptSubmit", "PreToolUse", "PermissionRequest",
                                        "Notification", "PostToolUse", "PostToolUseFailure", "Stop", "SessionEnd")}}
    content = json.dumps(data, indent=2, ensure_ascii=False) + "\n"
    if output:
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_text(content, encoding="utf-8")
        if args.register and os.name == "nt":
            import winreg
            with winreg.CreateKey(winreg.HKEY_CURRENT_USER, REGISTRY_KEY) as key:
                winreg.SetValueEx(key, "", 0, winreg.REG_SZ, str(output.resolve()))
        print(output)
    else:
        print(content, end="")


if __name__ == "__main__":
    main()
