"""Assemble a portable Windows x64 build and a ready-to-load Chrome extension."""
import argparse
from pathlib import Path
import tempfile
from zipfile import ZipFile, ZIP_DEFLATED

from install_tokscale import install, install_events

ROOT = Path(__file__).resolve().parents[1]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--bin-dir", required=True, type=Path)
    p.add_argument("--abtop", type=Path, help="Bundle a Windows x64 abtop JSON collector")
    p.add_argument("--llvm-mingw", type=Path, help="Toolchain root for GNU LLVM builds")
    p.add_argument("--output", type=Path, default=ROOT / "target/AITM-windows-x64.zip")
    a=p.parse_args()
    a.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as helpers, ZipFile(a.output, "w", ZIP_DEFLATED) as z:
        z.write(install(Path(helpers), "win32-x64-msvc"), "tokscale.exe")
        triple = "x86_64-pc-windows-gnullvm" if a.llvm_mingw else None
        z.write(install_events(Path(helpers), "win32-x64-msvc", triple), "aitm-usage-events.exe")
        z.write(ROOT/"adapters/tokscale/LICENSE", "licenses/tokscale.txt")
        for name in ("aitm", "aitm-daemon", "aitm-desktop"):
            z.write(a.bin_dir / (name+".exe"), name+".exe")
        if a.abtop:
            z.write(a.abtop,"abtop.exe")
            z.write(ROOT/"adapters/abtop-LICENSE","licenses/abtop.txt")
        for name in ("__init__.py","plugin.yaml"):
            z.write(ROOT/"adapters/hermes/aitm-observer"/name,"adapters/hermes/aitm-observer/"+name)
        if a.llvm_mingw:
            z.write(a.llvm_mingw/"x86_64-w64-mingw32/bin/libunwind.dll","libunwind.dll")
            z.write(a.llvm_mingw/"LICENSE.TXT","licenses/llvm-mingw.txt")
        for f in [ROOT/"extension/manifest.json",*(ROOT/"extension/dist").glob("*.js"),
                  *(ROOT/"extension/icons").glob("*.png"),
                  *sorted((ROOT/"extension/_locales").rglob("*.json"))]:
            z.write(f, f.relative_to(ROOT))
        z.write(ROOT/"LICENSE","licenses/AITM.txt")
        z.write(ROOT/"apps/desktop/assets/Lucide-LICENSE","licenses/Lucide.txt")
        z.write(ROOT/"apps/desktop/assets/providers/ORCA-LICENSE.txt","licenses/Orca.txt")
        z.write(ROOT/"scripts/configure.py","configure.py")
        z.writestr("Start AITM.cmd",'@echo off\r\ncd /d "%~dp0"\r\nstart "" aitm-desktop.exe\r\n')
        z.writestr("Preview AITM Monitor.cmd", '@echo off\r\n'
                   'setlocal DisableDelayedExpansion\r\n'
                   '"%~dp0aitm.exe" demo --preview\r\n'
                   'if errorlevel 1 (\r\n'
                   '    pause\r\n'
                   '    exit /b 1\r\n'
                   ')\r\n')
        z.writestr("README.txt", "Unzip the entire folder and run Start AITM.cmd. The collector stays running after the desktop closes.\r\n"
                   "Settings > General > AI work summary is off by default. Refresh sends short request and public reply excerpts and action type to the same model in eligible Codex or Claude Code profiles. Calls use plan quota and may cost extra.\r\n"
                   "The Usage tab shows local token usage and estimated costs by client.\r\n\r\n"
                   "Preview Monitor\r\n"
                   "Run Preview AITM Monitor.cmd from the extracted folder and select Explorer to see nine sample sessions.\r\n"
                   "The preview uses the bundled apps and a temporary profile. Close the AITM window to end the preview.\r\n\r\n"
                   "Connect Chrome\r\n"
                   "1. If Getting Started appears, click Skip for now. Open Settings > Connections > How to Connect Chrome.\r\n"
                   "2. In Chrome, open chrome://extensions, enable Developer mode, and click Load unpacked.\r\n"
                   "   Select the extension/ folder from this ZIP.\r\n"
                   "3. Copy the 32-character ID from the AITM extension card and paste it into the\r\n"
                   "   Chrome extension ID (32 chars) field in AITM. Click Register now.\r\n"
                   "4. Open or reload a chat tab in ChatGPT, Claude, Gemini, or Grok.\r\n"
                   "   Return to Explorer in AITM and look for the session.\r\n\r\n"
                   "Optional Chrome registration with Python 3, from the extracted folder:\r\n"
                   "py configure.py chrome --binary aitm.exe --extension-id YOUR_ID --register\r\n\r\n"
                   "Remove Chrome native host registration without Python\r\n"
                   "From PowerShell in the extracted folder, run:\r\n"
                   ".\\aitm.exe chrome unregister\r\n"
                   "In chrome://extensions, remove the AITM extension if you're finished with it.\r\n"
                   "If you register again, reload the extension and open or reload a conversation.\r\n\r\n"
                   "Claude Code: py configure.py claude --binary aitm.exe --output aitm-hooks.json\r\n"
                   "Then start Claude Code with --settings and the full path to aitm-hooks.json.\r\n")
    print(a.output.resolve())


if __name__=="__main__":
    main()
