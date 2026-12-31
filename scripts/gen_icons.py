"""Generate FocusNoise Tauri icon assets from the web/index.html SVG logo.

Uses Pillow with 16x supersampling so curves and rounded corners match the
favicon SVG accurately without requiring external SVG rasterizers.
"""

from pathlib import Path
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
ICONS_DIR = ROOT / "src-tauri" / "icons"

BG_COLOR = (0x16, 0x1B, 0x26, 255)
STROKE_COLOR = (0x63, 0xB3, 0xED, 255)


def cubic_bezier(p0, p1, p2, p3, steps=96):
    pts = []
    for i in range(steps + 1):
        t = i / steps
        mt = 1.0 - t
        x = mt**3 * p0[0] + 3 * mt**2 * t * p1[0] + 3 * mt * t**2 * p2[0] + t**3 * p3[0]
        y = mt**3 * p0[1] + 3 * mt**2 * t * p1[1] + 3 * mt * t**2 * p2[1] + t**3 * p3[1]
        pts.append((x, y))
    return pts


def draw_icon(size: int) -> Image.Image:
    # Supersample at 1024px (16x the 64x64 viewBox) for crisp anti-aliasing.
    ss = max(1024, size * 4)
    scale = ss / 64.0
    img = Image.new("RGBA", (ss, ss), (0, 0, 0, 0))
    draw = ImageDraw.Draw(img)

    # <rect width="64" height="64" rx="16" fill="#161b26"/>
    draw.rounded_rectangle(
        [0, 0, ss - 1, ss - 1],
        radius=16.0 * scale,
        fill=BG_COLOR,
    )

    # <path d="M16 36c4-12 8-12 12 0s8 12 12 0 8-12 8 0"
    #       fill="none" stroke="#63b3ed" stroke-width="5" stroke-linecap="round"/>
    # Segment 1: M(16,36) c(4,-12 8,-12 12,0) -> (16,36),(20,24),(24,24),(28,36)
    # Segment 2: s(8,12 12,0) -> reflection of (24,24) over (28,36) is (32,48)
    #            -> (28,36),(32,48),(36,48),(40,36)
    # Segment 3: s(8,-12 8,0) -> reflection of (36,48) over (40,36) is (44,24)
    #            -> (40,36),(44,24),(48,24),(48,36)
    segs = [
        ((16, 36), (20, 24), (24, 24), (28, 36)),
        ((28, 36), (32, 48), (36, 48), (40, 36)),
        ((40, 36), (44, 24), (48, 24), (48, 36)),
    ]
    pts = []
    for seg_idx, (p0, p1, p2, p3) in enumerate(segs):
        sampled = cubic_bezier(p0, p1, p2, p3, steps=96)
        if seg_idx > 0:
            sampled = sampled[1:]
        pts.extend([(x * scale, y * scale) for x, y in sampled])

    stroke_w = 5.0 * scale
    r = stroke_w / 2.0

    # Draw thick polyline plus round caps and round joints via filled discs.
    for i in range(len(pts) - 1):
        draw.line([pts[i], pts[i + 1]], fill=STROKE_COLOR, width=int(round(stroke_w)))
    for x, y in pts:
        draw.ellipse([x - r, y - r, x + r, y + r], fill=STROKE_COLOR)

    return img.resize((size, size), Image.Resampling.LANCZOS)


def main() -> None:
    ICONS_DIR.mkdir(parents=True, exist_ok=True)
    master = draw_icon(512)

    png_targets = {
        "32x32.png": 32,
        "128x128.png": 128,
        "128x128@2x.png": 256,
        "icon.png": 512,
    }
    for name, sz in png_targets.items():
        img = master if sz == 512 else draw_icon(sz)
        img.save(ICONS_DIR / name, format="PNG")
        print(f"wrote {ICONS_DIR / name}")

    ico_sizes = [16, 24, 32, 48, 64, 128, 256]
    # Pillow saves multi-size ICO reliably from the largest image with sizes=...
    master.resize((256, 256), Image.Resampling.LANCZOS).save(
        ICONS_DIR / "icon.ico",
        format="ICO",
        sizes=[(s, s) for s in ico_sizes],
    )
    print(f"wrote {ICONS_DIR / 'icon.ico'} ({ico_sizes})")


if __name__ == "__main__":
    main()
