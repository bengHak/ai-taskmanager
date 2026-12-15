"""Verify Chrome extension _locales catalogs, manifest tokens, and packaging coverage."""
import json
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
EXT = ROOT / "extension"
LOCALES = ("en", "ko", "ja", "zh_CN", "zh_TW", "es", "de", "fr")
HANGUL_RE = re.compile(r"[\uAC00-\uD7A3]")
MSG_RE = re.compile(r"__MSG_([A-Za-z0-9_]+)__")


def main():
    manifest = json.loads((EXT / "manifest.json").read_text(encoding="utf-8"))
    assert manifest.get("default_locale") == "en", manifest

    referenced = set(MSG_RE.findall(json.dumps(manifest)))
    assert referenced == {"extName", "extDescription"}, referenced

    catalogs = {}
    for loc in LOCALES:
        path = EXT / "_locales" / loc / "messages.json"
        assert path.is_file(), f"Missing {path}"
        data = json.loads(path.read_text(encoding="utf-8"))
        assert isinstance(data, dict), path
        catalogs[loc] = data

    en_keys = set(catalogs["en"].keys())
    assert referenced.issubset(en_keys), (referenced, en_keys)

    for loc, data in catalogs.items():
        assert set(data.keys()) == en_keys, f"{loc}: key mismatch {set(data.keys()) ^ en_keys}"
        for key, entry in data.items():
            assert isinstance(entry, dict) and isinstance(entry.get("message"), str), (loc, key)
            msg = entry["message"].strip()
            assert msg, f"Empty message for {loc}.{key}"
            if loc != "ko":
                assert not HANGUL_RE.search(msg), f"Hangul found in {loc}.{key}: {msg}"

    assert catalogs["zh_CN"]["extName"]["message"] != catalogs["zh_TW"]["extName"]["message"]
    assert catalogs["zh_CN"]["extDescription"]["message"] != catalogs["zh_TW"]["extDescription"]["message"]

    # Verify both macOS and Windows packaging scripts include extension/_locales and compile.
    import py_compile
    for rel in ("scripts/package_macos.py", "scripts/package_windows.py"):
        script_path = ROOT / rel
        py_compile.compile(str(script_path), doraise=True)
        text = script_path.read_text(encoding="utf-8")
        assert "extension/_locales" in text, f"{rel} must package extension/_locales"

    # Verify built extension/dist/detect.js includes multi-language fallback selectors.
    detect_js = (EXT / "dist/detect.js").read_text(encoding="utf-8")
    for token in ("コピー", "复制", "複製", "Copiar", "Kopieren", "Copier"):
        assert token in detect_js, f"Missing built selector token {token!r} in extension/dist/detect.js"

    print(f"Verified Chrome extension _locales across {len(LOCALES)} languages and both packaging scripts.")


if __name__ == "__main__":
    main()
