"""Draw the tray icons from PekoHub's favicon (`public/favicon.svg`, the
same file PekoHub serves): two white leaves on a teal rounded tile, the
tile showing through the gap between them.

- `tray.png` (Windows, Linux): the favicon itself, 32 px, filling the
  square like the icons beside it.
- `tray-template.png` (macOS): the same design as a template image, black
  where the tile shows and clear where the leaves are, so the menu bar
  tints it for light and dark mode. 36 px for an 18 pt slot at 2x, with a
  little air around the tile like other menu bar icons.

The favicon's leaves are plain filled outlines (the brand generator
writes them), so this only reads them and fills polygons. Rendered large
and scaled down for clean edges.

    python -I scripts/gen-tray-icon.py   # writes into src-tauri/icons/
"""

import re
import sys
from pathlib import Path

from PIL import Image, ImageDraw

HERE = Path(__file__).resolve().parent
FAVICON = HERE.parent / "public" / "favicon.svg"

SCALE = 32  # supersampling factor
TEAL = (0, 136, 128, 255)  # #008880
WHITE = (255, 255, 255, 255)

NUMBER = r"(-?\d+(?:\.\d+)?)"


def outline(d):
    """A path of straight segments (`M x yL x y…Z`) as a list of points."""
    if re.search(r"[^MLZ\d\s.\-]", d):
        raise ValueError("expected a path of M, L and Z only")
    return [(float(x), float(y)) for x, y in re.findall(rf"{NUMBER} {NUMBER}", d)]


def read_favicon(path=FAVICON):
    """The tile's corner radius and its leaves, in the 100x100 viewBox."""
    svg = path.read_text(encoding="utf-8")
    radius = float(re.search(rf'<rect[^>]*rx="{NUMBER}"', svg).group(1))
    dx, dy, k = map(float, re.search(rf"translate\({NUMBER} {NUMBER}\) scale\({NUMBER}\)", svg).groups())
    leaves = [[(dx + x * k, dy + y * k) for x, y in outline(d)] for d in re.findall(r'<path d="([^"]+)"', svg)]
    if len(leaves) != 2:
        raise ValueError(f"expected two leaves in {path}, found {len(leaves)}")
    return radius, leaves


def favicon(size_px):
    """The favicon at `size_px` (supersampled), RGBA."""
    radius, leaves = read_favicon()
    k = size_px / 100
    img = Image.new("RGBA", (size_px, size_px), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((0, 0, size_px - 1, size_px - 1), radius=radius * k, fill=TEAL)
    for leaf in leaves:
        d.polygon([(x * k, y * k) for x, y in leaf], fill=WHITE)
    return img


def scaled(img, size):
    # Premultiplied, so clear pixels don't bleed colour into the edges.
    return img.convert("RGBa").resize((size, size), Image.LANCZOS).convert("RGBA")


def tray(size=32):
    return scaled(favicon(size * SCALE), size)


def tray_template(size=36, margin=2):
    """Black where the tile shows, clear where the leaves are."""
    inner = size - 2 * margin
    art = favicon(inner * SCALE)
    # Leaves are white (red 255), the tile teal (red 0).
    r, _, _, a = art.split()
    alpha = Image.eval(r, lambda v: 255 - v)
    alpha = Image.composite(alpha, Image.new("L", art.size, 0), a)
    black = Image.new("RGBA", art.size, (0, 0, 0, 255))
    black.putalpha(alpha)
    out = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    out.paste(scaled(black, inner), (margin, margin))
    return out


def main(out_dir: Path) -> None:
    tray().save(out_dir / "tray.png", optimize=True)
    tray_template().save(out_dir / "tray-template.png", optimize=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]) if len(sys.argv) > 1 else HERE.parent / "src-tauri" / "icons")
