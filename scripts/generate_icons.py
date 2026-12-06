"""Regenerate AITM icons on macOS with rsvg-convert, Pillow and iconutil."""
import subprocess
import tempfile
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "apps/desktop/assets/icon"
EXTENSION = ROOT / "extension/icons"


def main():
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        master = tmp / "master.png"
        subprocess.run(["rsvg-convert", ASSETS / "aitm.svg", "-o", master], check=True)
        tile = Image.open(master).convert("RGBA")

        def render(size):
            return tile.resize((size, size), Image.Resampling.LANCZOS)

        sizes = (16, 24, 32, 48, 64, 128, 256)
        frames = [render(size) for size in sizes]
        frames[-1].save(ASSETS / "AITM.ico", sizes=[f.size for f in frames],
                        append_images=frames[:-1])
        EXTENSION.mkdir(parents=True, exist_ok=True)
        for size in (16, 32, 48, 128):
            render(size).save(EXTENSION / f"aitm-{size}.png")

        iconset = tmp / "AITM.iconset"
        iconset.mkdir()
        # Standard 824-point face in a transparent 1024-point macOS canvas.
        for base in (16, 32, 128, 256, 512):
            for scale in (1, 2):
                size = base * scale
                face = render(round(size * 824 / 1024))
                offset = (size - face.width) // 2
                canvas = Image.new("RGBA", (size, size))
                canvas.paste(face, (offset, offset))
                suffix = "@2x" if scale == 2 else ""
                canvas.save(iconset / f"icon_{base}x{base}{suffix}.png")
                if size == 1024:
                    canvas.save(ASSETS / "preview.png")
        subprocess.run(["iconutil", "-c", "icns", iconset, "-o", ASSETS / "AITM.icns"], check=True)


if __name__ == "__main__":
    main()
