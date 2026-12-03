"""Draw the Windows installer's sidebar, shown on its welcome and finish
pages: the sprout from `docs/media/logo.svg` (lime leaf behind, teal in
front) on the app icon's mint ground, which lightens towards the top.

NSIS wants a 24-bit BMP and stretches it to fit the page, 164x314 at
100% scaling. It is drawn at twice that so it stays sharp on a high-DPI
screen; Windows scales it down on others.

    python -I scripts/gen-installer-art.py   # writes src-tauri/installer/sidebar.bmp
"""

import importlib.util
import re
import sys
from pathlib import Path

from PIL import Image, ImageDraw

HERE = Path(__file__).resolve().parent

# The tray icon script knows how to read the outlines.
_spec = importlib.util.spec_from_file_location("tray", HERE / "gen-tray-icon.py")
tray = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(tray)

SIDEBAR = (164, 314)  # MUI's welcome/finish bitmap at 100% scaling
DENSITY = 2  # drawn for 200% scaling
SCALE = 8  # supersampling, on top of DENSITY

LIME = (183, 221, 107)  # #b7dd6b
TEAL = (0, 136, 128)  # #008880
# The app icon's ground (src-tauri/icons/icon.png), top and bottom.
MINT_TOP = (250, 254, 253)
MINT_BOTTOM = (214, 244, 238)

# The sprout's width, as a share of the sidebar's, and where its centre sits.
SPROUT_WIDTH = 0.62
SPROUT_CENTRE_Y = 0.40


def gradient(w, h):
    img = Image.new("RGB", (w, h))
    d = ImageDraw.Draw(img)
    for y in range(h):
        t = y / (h - 1)
        d.line([(0, y), (w, y)], fill=tuple(round(a + (b - a) * t) for a, b in zip(MINT_TOP, MINT_BOTTOM)))
    return img


LOGO = HERE.parent / "docs" / "media" / "logo.svg"


def read_logo(path=LOGO):
    """The back and front leaves of the sprout, as the logo draws them."""
    svg = path.read_text(encoding="utf-8")
    leaves = [tray.outline(d) for d in re.findall(r'<path[^>]*? d="([^"]+)"', svg)]
    if len(leaves) != 2:
        raise ValueError(f"expected two leaves in {path}, found {len(leaves)}")
    return leaves


def sprout(width_px):
    """The two leaves, `width_px` wide, RGBA on clear."""
    back, front = read_logo()
    pts = back + front
    x0 = min(x for x, _ in pts)
    y0 = min(y for _, y in pts)
    x1 = max(x for x, _ in pts)
    y1 = max(y for _, y in pts)

    k = width_px * SCALE / (x1 - x0)
    size = (round((x1 - x0) * k), round((y1 - y0) * k))
    img = Image.new("RGBA", size, (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    place = lambda outline: [((x - x0) * k, (y - y0) * k) for x, y in outline]
    d.polygon(place(back), fill=LIME + (255,))
    d.polygon(place(front), fill=TEAL + (255,))
    out = (round(size[0] / SCALE), round(size[1] / SCALE))
    return img.convert("RGBa").resize(out, Image.LANCZOS).convert("RGBA")


def sidebar():
    w, h = SIDEBAR[0] * DENSITY, SIDEBAR[1] * DENSITY
    img = gradient(w, h).convert("RGBA")
    leaves = sprout(round(w * SPROUT_WIDTH))
    img.alpha_composite(leaves, ((w - leaves.width) // 2, round(h * SPROUT_CENTRE_Y - leaves.height / 2)))
    return img.convert("RGB")


def main(out_dir: Path) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    sidebar().save(out_dir / "sidebar.bmp")


if __name__ == "__main__":
    main(Path(sys.argv[1]) if len(sys.argv) > 1 else HERE.parent / "src-tauri" / "installer")
