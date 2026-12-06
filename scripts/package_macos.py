"""Build a macOS app with optional Developer ID signing and notarization."""
import argparse
import plistlib
import re
import shutil
import subprocess
import tempfile
import tomllib
from pathlib import Path

from install_tokscale import install, macos_platform

ROOT = Path(__file__).resolve().parents[1]
IDENTIFIER = "org.aitm.desktop"
DEMO = """#!/bin/zsh
set -eu
bin="${0:A:h}/AITM.app/Contents/MacOS"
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
                slices = [install(Path(helper_dir) / arch, macos_platform(arch)) for arch in archs]
                subprocess.run(["lipo", "-create", *slices, "-output", binaries / "tokscale"], check=True)
        else:
            install(binaries, macos_platform(architecture))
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
        shutil.copytree(ROOT / "extension/icons", extension / "icons")
        shutil.copytree(ROOT / "extension/dist", extension / "dist")
        shutil.copy2(ROOT / "scripts/configure.py", folder)
        shutil.copytree(ROOT / "adapters/hermes/aitm-observer", folder / "adapters/hermes/aitm-observer", ignore=shutil.ignore_patterns("__pycache__"))
        shutil.copy2(ROOT / "LICENSE", folder)
        shutil.copy2(ROOT / "apps/desktop/assets/Lucide-LICENSE", folder)
        demo = folder / "AITM Demo.command"
        demo.write_text(DEMO, encoding="utf-8")
        demo.chmod(0o755)
        (folder / "README.txt").write_text(
            "AITM.app을 열면 Codex, Antigravity, Hermes의 로컬 세션을 자동 감지합니다. 창을 닫아도 수집은 계속됩니다.\n"
            "사용량 탭에서 클라이언트별 로컬 토큰 사용량과 비용을 확인할 수 있습니다.\n"
            "설정 → 일반 → 화면 상단 작업 상태에서 노치 패널과 메뉴 막대 표시를 켤 수 있습니다.\n"
            "Control+Option+Command+A로 응답 대기와 미확인 결과를 확인합니다. Enter로 원본을 열고 R로 최근 결과를 확인 처리합니다.\n"
            "AITM Demo.command를 열면 임시 데이터로 노치 패널과 화면을 볼 수 있습니다. 메뉴 막대 AITM 아이콘을 우클릭해 AITM 종료를 선택하면 데모가 정리됩니다.\n"
            "Hermes 상세 hook은 adapters/hermes/aitm-observer 폴더를 사용자 plugins에 설치한 뒤 hermes plugins enable aitm-observer로 활성화하세요. AITM_BIN은 AITM.app/Contents/MacOS/aitm의 절대 경로입니다.\n"
            "Chrome 확장은 extension 폴더를 압축해제된 확장으로 로드하세요. 다음 명령에서 EXTENSION_ID를 교체하세요.\n"
            "python3 configure.py chrome --register --binary AITM.app/Contents/MacOS/aitm --extension-id EXTENSION_ID\n"
            "연결 제거: python3 configure.py chrome --unregister\n", encoding="utf-8")
        artifact = f"AITM-macos-{architecture}.zip"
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
