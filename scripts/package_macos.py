"""Build a macOS app with optional Developer ID signing and notarization."""
import argparse
import plistlib
import re
import shutil
import subprocess
import tempfile
import tomllib
from pathlib import Path

from install_tokscale import install, install_events, macos_platform

ROOT = Path(__file__).resolve().parents[1]
IDENTIFIER = "org.aitm.desktop"
DEMO = """#!/bin/zsh
set -eu
version='@VERSION@'
bin=""
for app in "${0:A:h}/AITM.app" "/Applications/AITM.app" "$HOME/Applications/AITM.app"; do
  candidate="$app/Contents/MacOS"
  [[ -f "$candidate/aitm" && -x "$candidate/aitm" &&
     -f "$candidate/aitm-daemon" && -x "$candidate/aitm-daemon" &&
     -f "$candidate/aitm-desktop" && -x "$candidate/aitm-desktop" ]] || continue
  if [[ "$(/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' "$app/Contents/Info.plist" 2>/dev/null)" == "$version" ]]; then
    bin="$candidate"
    break
  fi
done
if [[ -z "$bin" ]]; then
  printf 'AITM Demo requires AITM.app %s. Keep it beside this command or install it in /Applications or ~/Applications.\\n' "$version" >&2
  exit 1
fi
export AITM_AUTO_DISCOVERY=0
export AITM_HOME="$(mktemp -d "${TMPDIR:-/tmp}/aitm-demo.XXXXXXXX")"
printf 'done\n' > "$AITM_HOME/onboarding"
printf 'auto\n' > "$AITM_HOME/top-bar"
daemon=""
feed=""
cleanup() {
  if [[ -n "$feed" ]]; then kill "$feed" 2>/dev/null || true; wait "$feed" 2>/dev/null || true; fi
  if [[ -n "$daemon" ]]; then kill "$daemon" 2>/dev/null || true; wait "$daemon" 2>/dev/null || true; fi
  rm -rf -- "$AITM_HOME"
}
trap cleanup EXIT
"$bin/aitm-daemon" &
daemon=$!
for attempt in {1..80}; do
  if "$bin/aitm" snapshot >/dev/null 2>&1; then break; fi
  sleep 0.1
done
"$bin/aitm" snapshot >/dev/null
"$bin/aitm" demo --live &
feed=$!
"$bin/aitm-desktop"
"""
FIRST_LAUNCH_RECOVERY = (
    "This build ships without Apple notarization. If macOS blocks the first launch because it cannot\n"
    "verify the developer or cannot check AITM for malicious software, dismiss the alert.\n"
    "In System Settings > Privacy & Security, scroll down to Security, click Open Anyway for AITM,\n"
    "then confirm Open. This adds an exception for AITM only.\n"
    "If macOS says AITM is damaged, contains malware, or will damage your computer, stop.\n"
    "Safely open apps on your Mac (Apple Support)\n"
    "https://support.apple.com/en-us/102445\n\n"
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/release")
    parser.add_argument("--abtop", type=Path, help="Bundle a native abtop JSON collector")
    parser.add_argument("--output-dir", type=Path, default=ROOT / "target")
    parser.add_argument("--sign-identity", default="-", help="Developer ID Application identity")
    parser.add_argument("--notary-profile", help="Keychain profile created by notarytool store-credentials")
    args = parser.parse_args()
    if args.notary_profile and args.sign_identity == "-":
        parser.error("--notary-profile requires a Developer ID Application identity")
    version = tomllib.loads((ROOT / "apps/desktop/Cargo.toml").read_text())["package"]["version"]
    out = args.output_dir.resolve()
    out.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out) as tmp:
        folder = Path(tmp) / "AITM"
        app = folder / "AITM.app"
        contents = app / "Contents"
        binaries = contents / "MacOS"
        binaries.mkdir(parents=True)
        resources = contents / "Resources"
        resources.mkdir()
        shutil.copy2(ROOT / "apps/desktop/assets/icon/AITM.icns", resources)
        for name in ("aitm", "aitm-daemon", "aitm-desktop"):
            shutil.copy2(args.bin_dir / name, binaries / name)
        archs = subprocess.check_output(["lipo", "-archs", binaries / "aitm-desktop"], text=True).split()
        architecture = "universal" if len(archs) > 1 else archs[0]
        if len(archs) > 1:
            with tempfile.TemporaryDirectory(dir=tmp) as helper_dir:
                for installer in (install, install_events):
                    slices = [installer(Path(helper_dir) / arch, macos_platform(arch)) for arch in archs]
                    subprocess.run(["lipo", "-create", *slices, "-output", binaries / slices[0].name], check=True)
        else:
            install(binaries, macos_platform(architecture))
            install_events(binaries, macos_platform(architecture))
        shutil.copy2(ROOT / "adapters/tokscale/LICENSE", folder / "tokscale-LICENSE")
        if args.abtop:
            shutil.copy2(args.abtop, binaries / "abtop")
            shutil.copy2(ROOT / "adapters/abtop-LICENSE", folder / "abtop-LICENSE")
        load_commands = subprocess.check_output(["otool", "-l", binaries / "aitm-desktop"], text=True)
        minimum_os = re.search(r"\bminos\s+([\d.]+)", load_commands).group(1)
        info = dict(CFBundleName="AITM", CFBundleDisplayName="AITM",
                    CFBundleIdentifier=IDENTIFIER, CFBundleIconFile="AITM.icns", CFBundleExecutable="aitm-desktop",
                    CFBundlePackageType="APPL", CFBundleVersion=version, CFBundleShortVersionString=version,
                    LSMinimumSystemVersion=minimum_os, NSHighResolutionCapable=True,
                    NSAppleEventsUsageDescription="AITM uses Terminal automation to open the exact tab containing your selected AI session.")
        (contents / "Info.plist").write_bytes(plistlib.dumps(info))
        # Sign helpers individually before sealing the outer bundle.
        sign = ["codesign", "--force", "--sign", args.sign_identity]
        app_options = []
        if args.sign_identity != "-":
            sign.extend(["--options", "runtime", "--timestamp"])
            entitlements = Path(tmp) / "app-entitlements.plist"
            entitlements.write_bytes(plistlib.dumps({"com.apple.security.automation.apple-events": True}))
            app_options = ["--entitlements", entitlements]
        for binary in sorted(binaries.iterdir()):
            if binary.name != "aitm-desktop":
                subprocess.run([*sign, binary], check=True)
        subprocess.run([*sign, *app_options, app], check=True)
        subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
        if args.notary_profile:
            submitted = Path(tmp) / "Notarization.zip"
            subprocess.run(["ditto", "-c", "-k", "--keepParent", app, submitted], check=True)
            subprocess.run(["xcrun", "notarytool", "submit", submitted, "--keychain-profile", args.notary_profile, "--wait"], check=True)
            subprocess.run(["xcrun", "stapler", "staple", app], check=True)
            subprocess.run(["xcrun", "stapler", "validate", app], check=True)
        extension = folder / "extension"
        extension.mkdir()
        shutil.copy2(ROOT / "extension/manifest.json", extension)
        shutil.copytree(ROOT / "extension/_locales", extension / "_locales")
        shutil.copytree(ROOT / "extension/icons", extension / "icons")
        shutil.copytree(ROOT / "extension/dist", extension / "dist")
        shutil.copy2(ROOT / "scripts/configure.py", folder)
        shutil.copytree(ROOT / "adapters/hermes/aitm-observer", folder / "adapters/hermes/aitm-observer", ignore=shutil.ignore_patterns("__pycache__"))
        shutil.copy2(ROOT / "LICENSE", folder)
        shutil.copy2(ROOT / "apps/desktop/assets/Lucide-LICENSE", folder)
        shutil.copy2(ROOT / "apps/desktop/assets/providers/ORCA-LICENSE.txt", folder)
        demo = folder / "AITM Demo.command"
        demo.write_text(DEMO.replace("@VERSION@", version), encoding="utf-8")
        demo.chmod(0o755)
        artifact = f"AITM-macos-{architecture}.zip"
        first_launch_recovery = "" if args.notary_profile else FIRST_LAUNCH_RECOVERY
        (folder / "README.txt").write_text(
            "If you downloaded this ZIP from the official AITM releases, find its published SHA-256\n"
            "value on the release page for the same version.\n"
            "https://github.com/bengHak/ai-taskmanager/releases\n"
            "In Terminal, run this command from the folder containing the ZIP.\n"
            f"  shasum -a 256 {artifact}\n"
            "Compare the first value printed with the published SHA-256. If they differ, stop.\n\n"
            "Drag AITM.app into your Applications folder (or ~/Applications) and open it from there\n"
            "to avoid App Translocation.\n\n"
            f"{first_launch_recovery}"
            "At launch, AITM auto-detects local Codex, Antigravity, and Hermes sessions. Collection continues after the window closes.\n\n"
            "Optional Claude Code permission review is off by default. In Settings > General, enable\n"
            "Answer tool requests and run the displayed command with signed native Claude Code.\n"
            "Only supported prompts in manual (default) mode can be answered once. Check execution in Claude Code.\n\n"
            "Chrome setup\n"
            "In the installed AITM app, go to Settings > Connections > How to Connect Chrome.\n"
            "Follow the guide to load extension/ from the matching extracted ZIP. Paste the extension\n"
            "ID into AITM and click Register now. This works without Python.\n"
            "If you need to register manually, use the steps below.\n\n"
            "Manual Chrome setup\n"
            "1. Keep the extracted folder with configure.py and extension/. Use both from\n"
            "   the same ZIP as the AITM.app you installed.\n"
            "2. In Chrome, open chrome://extensions, enable Developer mode, and click Load unpacked.\n"
            "   Select that extension/ folder and copy its 32-character ID from the extension card.\n"
            "3. In Terminal, change to the extracted folder that contains configure.py. Run only\n"
            "   the command for the location where you installed this release of AITM.app.\n"
            "   Replace EXTENSION_ID with the ID you copied.\n\n"
            "   AITM.app in /Applications\n"
            "     python3 configure.py chrome --register \\\n"
            '       --binary "/Applications/AITM.app/Contents/MacOS/aitm" --extension-id EXTENSION_ID\n\n'
            "   AITM.app in ~/Applications\n"
            "     python3 configure.py chrome --register \\\n"
            '       --binary "$HOME/Applications/AITM.app/Contents/MacOS/aitm" --extension-id EXTENSION_ID\n\n'
            "After registration, open or reload a ChatGPT, Claude, Gemini or Grok conversation in Chrome.\n"
            "Its title should appear in Monitor.\n"
            "Remove Chrome native host registration without Python\n"
            "In Terminal, run the command for the location where you installed AITM.app.\n"
            '  "/Applications/AITM.app/Contents/MacOS/aitm" chrome unregister\n'
            '  "$HOME/Applications/AITM.app/Contents/MacOS/aitm" chrome unregister\n'
            "In chrome://extensions, remove the AITM extension if you're finished with it.\n"
            "If you register again, reload the extension and open or reload a conversation.\n\n"
            "When a new release is available, in-app updates can replace AITM.app in place or install directly into Applications.\n"
            "Settings > General > AI work summary is off by default. Refresh sends short request and public reply excerpts and action type to the same model in eligible Codex or Claude Code profiles. Calls use plan quota and may cost extra.\n"
            "View local token usage and estimated costs per client in the Usage tab.\n"
            "Enable the notch panel and menu bar status under Settings -> General -> Top-bar Task Status.\n"
            "Press Control+Option+Command+A to check sessions waiting for a response or with unread results. Press Enter to open the original session and R to acknowledge the latest result.\n"
            "Open AITM Demo.command to preview the notch panel and UI with temporary sample data. It uses AITM.app from the same version beside the command or in /Applications or ~/Applications. Right-click the AITM menu bar icon and choose Quit AITM to clean up the demo.\n"
            "For detailed Hermes hooks, copy adapters/hermes/aitm-observer into your user plugins directory and run `hermes plugins enable aitm-observer`. Set AITM_BIN to the absolute path of AITM.app/Contents/MacOS/aitm.\n", encoding="utf-8")
        archive = Path(tmp) / artifact
        subprocess.run(["ditto", "-c", "-k", "--keepParent", folder, archive], check=True)
        dest = out / app.name
        if dest.exists():
            installed = plistlib.loads((dest / "Contents/Info.plist").read_bytes())
            if installed.get("CFBundleIdentifier") != IDENTIFIER:
                raise ValueError(f"Unexpected bundle at {dest}")
            dest.rename(Path(tmp) / "previous.app")
        app.rename(dest)
        archive.replace(out / artifact)
        print(out / artifact)


if __name__ == "__main__":
    main()
