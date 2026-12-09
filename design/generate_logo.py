#!/usr/bin/env python3
"""SUPERSEDED by generate_glass_logo.py, which reuses this file's c outline (the tapered
bowl) for the Liquid Glass icon. Running this directly needs --legacy.

Generate the Chalk mark and every app icon from one deterministic geometry.

The shipped mark is "Check-C": a tapered c bowl that stops at the bottom,
leaves a deliberate chalk gap, and hands off to a mint check arm that cuts
across the lower-right opening. The gap is the check's vertex; the c's lower
bowl is its short arm. The edge carries a very slight, fixed chalk wobble;
the tile carries a fine warm paper grain. The contact sheet compares it with
a one-silhouette Cut Check and a Cross Stroke at 512/128/32/16; both are
bolder at 512 but lose clarity at 16, so Check-C remains the shipped mark.

Everything is drawn from vector outlines, so every PNG is rendered from the
same SVG that ships in the repo. Requirements:

    python3 -m pip install pillow playwright
    python3 -m playwright install chromium
    # macOS, for the .icns:
    iconutil

Outputs:
    design/chalk-logo.svg             transparent mark, 512 viewBox
    design/chalk-icon.svg             rounded-square icon, 1024
    design/chalk-icon-1024.png        1024 icon, rounded corners
    design/logo-contact-sheet.png     three directions at 256/64/32/16
    ios/Chalk/Assets.xcassets/AppIcon.appiconset/AppIcon.png
                                      1024, full-bleed, no alpha
    ios/Chalk/Assets.xcassets/ChalkMark.imageset/
                                      transparent marks at 1x/2x/3x
    mac/Chalk/AppIcon.icns            rounded icon, small transparent margin
    mac/Chalk/ChalkMark.png           transparent mark for native headers
    src/icon.png                     512
    src/icon-192.png                 192
    src/apple-touch-icon.png         180, full-bleed, no alpha
    src/favicon.svg                  rounded icon
    src/logo-mark.svg                transparent mark

No external fonts or images are used. The script only writes the paths above.
"""

from __future__ import annotations

import math
import os
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

ROOT = Path(__file__).resolve().parent.parent
DESIGN = ROOT / "design"

INK = "#F2F1ED"
MINT = "#8FCBB4"
BG = "#0B0C0D"

# The icon canvas and the mark's optical box. 630 / 1024 = 61.5%.
ICON = 1024
MARK_BOX = 630
MARK_DX = 4          # tiny optical nudge right, because the tail adds weight right
MARK_DY = -1
TILE_RADIUS = 230    # 22.5% of 1024, the familiar app-icon squircle

# The mark-only artboard is 512; the mark fills 84% of it.
MARK_ART = 512
MARK_ART_BOX = 430
MARK_ART_DX = 1.5

# Mark geometry, in its own arbitrary units before fitting. The shipped mark is
# "Check-C": a tapered c bowl that stops at the bottom, leaves a deliberate
# chalk gap, and hands off to a mint check arm. The comparison sheet also
# renders a one-silhouette Cut Check and a Cross Stroke (mint tick over the
# foot); both are bolder at 512 but lose clarity at 16, so Check-C ships.
MARK = dict(
    n=2.15,          # superellipse exponent: a circle at 2, a soft squircle above
    rx=146,
    ry=143,
    a0=-54,          # top mouth terminal
    w_top=52,        # thin at the mouth
    w_belly=82,      # broad upper-left / belly
    w_end=58,        # thin again at the bottom exit
    peak=0.72,       # weight peak sits toward the upper left
)

CHOSEN_STYLE = "check_c"
STYLES = {
    "check_c": dict(kind="check", end=88, gap=12, angle=50, length=125,
                    root=48, tip=24, bow=3.0),
    "cut_check": dict(kind="cut", end=90, gap=-4, angle=48, length=150,
                      root=40, tip=20, bow=3.0, inlay_off=-24, inlay_w=14),
    "cross": dict(kind="cross", end=48, start=(-15, 70), angle=-26,
                  length=170, root=32, tip=16, bow=4.0, rot=-4.0),
}
CANDIDATE_NAMES = {
    "check_c": "Check-C · chosen",
    "cut_check": "Cut Check",
    "cross": "Cross Stroke",
}

GRAIN = dict(base_frequency=0.72, octaves=4, seed=37, slope=0.050, opacity=0.50)

def _unit(dx: float, dy: float) -> tuple[float, float]:
    length = math.hypot(dx, dy) or 1.0
    return dx / length, dy / length


def _superellipse(rx: float, ry: float, angle: float, n: float) -> tuple[float, float]:
    t = math.radians(angle)
    c, s = math.cos(t), math.sin(t)
    return (rx * math.copysign(abs(c) ** (2.0 / n), c),
            ry * math.copysign(abs(s) ** (2.0 / n), s))


def _arc(rx: float, ry: float, a0: float, a1: float, n: float, steps: int = 420):
    return [
        _superellipse(rx, ry, a0 + (a1 - a0) * i / (steps - 1), n)
        for i in range(steps)
    ]


def _normals(points):
    out = []
    last = len(points) - 1
    for i in range(len(points)):
        p0 = points[max(0, i - 1)]
        p1 = points[min(last, i + 1)]
        tx, ty = _unit(p1[0] - p0[0], p1[1] - p0[1])
        out.append((-ty, tx))
    return out


def _chalk(u: float) -> tuple[float, float]:
    """Deterministic hand-made variation: (normal offset, width factor)."""
    offset = (0.40 * math.sin(2 * math.pi * 1.25 * u + 0.8)
              + 0.20 * math.sin(2 * math.pi * 3.7 * u + 2.6)
              + 0.08 * math.sin(2 * math.pi * 8.3 * u + 4.2))
    scale = (1.0
             + 0.0060 * math.sin(2 * math.pi * 1.1 * u + 1.4)
             + 0.0030 * math.sin(2 * math.pi * 4.4 * u + 3.1)
             + 0.0015 * math.sin(2 * math.pi * 9.7 * u + 5.3))
    return offset, scale

def _round_corner(poly, i, radius, steps=4):
    """Replace one polygon corner with a small quadratic, in place."""
    n = len(poly)
    p = poly[i]
    a = poly[(i - 1) % n]
    b = poly[(i + 1) % n]
    da = math.hypot(a[0] - p[0], a[1] - p[1])
    db = math.hypot(b[0] - p[0], b[1] - p[1])
    if da < 1e-6 or db < 1e-6:
        return poly
    ra = min(radius, da * 0.42)
    rb = min(radius, db * 0.42)
    pa = (p[0] + (a[0] - p[0]) * ra / da, p[1] + (a[1] - p[1]) * ra / da)
    pb = (p[0] + (b[0] - p[0]) * rb / db, p[1] + (b[1] - p[1]) * rb / db)
    curve = []
    for k in range(steps + 1):
        t = k / steps
        curve.append(((1 - t) ** 2 * pa[0] + 2 * (1 - t) * t * p[0] + t ** 2 * pb[0],
                      (1 - t) ** 2 * pa[1] + 2 * (1 - t) * t * p[1] + t ** 2 * pb[1]))
    return poly[:i] + curve + poly[i + 1:]


def stroke_polygon(points, widths, cap0=0.0, cap1=0.0, round_start=0.0):
    """Offset a centreline into a closed, flat/angled-capped ribbon."""
    ns = _normals(points)
    n = len(points)
    left, right = [], []
    for p, w, nv in zip(points, widths, ns):
        hw = w / 2.0
        left.append((p[0] + nv[0] * hw, p[1] + nv[1] * hw))
        right.append((p[0] - nv[0] * hw, p[1] - nv[1] * hw))

    def slant(i, cap):
        if not cap:
            return
        p0 = points[max(0, i - 1)]
        p1 = points[min(n - 1, i + 1)]
        tx, ty = _unit(p1[0] - p0[0], p1[1] - p0[1])
        hw = math.hypot(left[i][0] - right[i][0], left[i][1] - right[i][1]) / 2.0
        shift = hw * math.tan(math.radians(cap))
        left[i] = (left[i][0] + tx * shift, left[i][1] + ty * shift)
        right[i] = (right[i][0] - tx * shift, right[i][1] - ty * shift)

    slant(0, cap0)
    slant(n - 1, cap1)
    poly = left + right[::-1]
    if round_start:
        poly = _round_corner(poly, 0, round_start)
        poly = _round_corner(poly, len(poly) - 1, round_start)
    return poly


def fit_polygons(polygons, box, center, dx=0.0, dy=0.0):
    """Scale a set of polygons together to a square optical box and centre them."""
    pts = [p for poly in polygons for p in poly]
    xs = [p[0] for p in pts]
    ys = [p[1] for p in pts]
    span = max(max(xs) - min(xs), max(ys) - min(ys))
    scale = box / span
    cx = (max(xs) + min(xs)) / 2.0
    cy = (max(ys) + min(ys)) / 2.0
    return [
        [((x - cx) * scale + center[0] + dx, (y - cy) * scale + center[1] + dy)
         for x, y in poly]
        for poly in polygons
    ]


def _build_c(cfg, end):
    """A tapered c arc: thin mouth, broad upper-left/belly, thin bottom exit."""
    arc = _arc(cfg["rx"], cfg["ry"], cfg["a0"], end - 360, cfg["n"], 420)
    widths = []
    for i in range(len(arc)):
        u = i / (len(arc) - 1)
        w = (cfg["w_top"]
             + (cfg["w_belly"] - cfg["w_top"])
             * math.sin(math.pi * u ** cfg["peak"]) ** 0.78
             + (cfg["w_end"] - cfg["w_top"]) * u)
        widths.append(w)
    ns = _normals(arc)
    points = [
        (p[0] + nv[0] * _chalk(i / (len(arc) - 1))[0],
         p[1] + nv[1] * _chalk(i / (len(arc) - 1))[0])
        for i, (p, nv) in enumerate(zip(arc, ns))
    ]
    widths = [w * _chalk(i / (len(arc) - 1))[1] for i, w in enumerate(widths)]
    return points, widths


def _build_arm(c_points, gap, angle, length, root, tip, bow):
    """A short tapered chalk arm, detached by `gap` from the c's exit."""
    e = c_points[-1]
    tx, ty = _unit(e[0] - c_points[-4][0], e[1] - c_points[-4][1])
    start = (e[0] + tx * gap, e[1] + ty * gap)
    beta = math.radians(-angle)
    ax, ay = math.cos(beta), math.sin(beta)
    nx, ny = -ay, ax
    points = []
    for i in range(120):
        u = i / 119
        points.append((start[0] + ax * length * u + nx * bow * math.sin(math.pi * u),
                       start[1] + ay * length * u + ny * bow * math.sin(math.pi * u)))
    widths = []
    for i in range(120):
        u = i / 119
        widths.append(max(12.0, root + 4.0 * math.sin(math.pi * u)
                          - (root - tip) * u ** 1.15))
    ns = _normals(points)
    points = [
        (p[0] + nv[0] * _chalk(i / 119 * 0.65 + 0.22)[0] * 0.55,
         p[1] + nv[1] * _chalk(i / 119 * 0.65 + 0.22)[0] * 0.55)
        for i, (p, nv) in enumerate(zip(points, ns))
    ]
    widths = [w * _chalk(i / 119 * 0.65 + 0.22)[1] for i, w in enumerate(widths)]
    return points, widths


def _free_arm(start, angle, length, root, tip, bow, steps=120):
    """A tapered mint arm from an arbitrary start, crossing the c's foot."""
    beta = math.radians(-angle)
    ax, ay = math.cos(beta), math.sin(beta)
    nx, ny = -ay, ax
    points = []
    for i in range(steps):
        u = i / (steps - 1)
        points.append((start[0] + ax * length * u + nx * bow * math.sin(math.pi * u),
                       start[1] + ay * length * u + ny * bow * math.sin(math.pi * u)))
    widths = []
    for i in range(steps):
        u = i / (steps - 1)
        widths.append(max(10.0, root + 4.0 * math.sin(math.pi * u)
                          - (root - tip) * u ** 1.15))
    ns = _normals(points)
    points = [
        (p[0] + nv[0] * _chalk(i / (steps - 1) * 0.65 + 0.22)[0] * 0.55,
         p[1] + nv[1] * _chalk(i / (steps - 1) * 0.65 + 0.22)[0] * 0.55)
        for i, (p, nv) in enumerate(zip(points, ns))
    ]
    widths = [w * _chalk(i / (steps - 1) * 0.65 + 0.22)[1] for i, w in enumerate(widths)]
    return points, widths


def _rotate(points, deg):
    if not deg:
        return list(points)
    c, s = math.cos(math.radians(deg)), math.sin(math.radians(deg))
    return [(x * c - y * s, x * s + y * c) for x, y in points]


def _inlay(arm_points, t0, t1, offset, width):
    """A thin mint line inside the cut, following the white check arm."""
    n = len(arm_points)
    ns = _normals(arm_points)
    a, b = int(n * t0), int(n * t1)
    pts, ws = [], []
    for i in range(a, b):
        u = (i - a) / max(1, b - a)
        p, nv = arm_points[i], ns[i]
        pts.append((p[0] + nv[0] * offset, p[1] + nv[1] * offset))
        ws.append(width * (0.45 + 0.55 * math.sin(math.pi * u)))
    return pts, ws


def mark_shapes(style=CHOSEN_STYLE, box=MARK_BOX, center=(ICON / 2, ICON / 2),
                dx=MARK_DX, dy=MARK_DY):
    """Return [(polygon, colour), ...] in draw order for one mark style."""
    st = STYLES[style]
    c_points, c_widths = _build_c(MARK, st["end"])

    if st["kind"] == "check":
        white = stroke_polygon(c_points, c_widths, cap0=8, cap1=0, round_start=5.0)
        arm_points, arm_widths = _build_arm(
            c_points, st["gap"], st["angle"], st["length"],
            st["root"], st["tip"], st["bow"])
        arm = stroke_polygon(arm_points, arm_widths, cap0=-8, cap1=25)
        shapes = [(arm, MINT), (white, INK)]

    elif st["kind"] == "cut":
        white = stroke_polygon(c_points, c_widths, cap0=8, cap1=0, round_start=5.0)
        arm_points, arm_widths = _build_arm(
            c_points, st["gap"], st["angle"], st["length"],
            st["root"], st["tip"], st["bow"])
        white_arm = stroke_polygon(arm_points, arm_widths, cap0=-8, cap1=25)
        inlay_points, inlay_widths = _inlay(
            arm_points, 0.18, 0.70, st["inlay_off"], st["inlay_w"])
        inlay = stroke_polygon(inlay_points, inlay_widths, cap0=0, cap1=25)
        shapes = [(white, INK), (white_arm, INK), (inlay, MINT)]

    else:  # cross
        white = stroke_polygon(c_points, c_widths, cap0=8, cap1=8, round_start=5.0)
        arm_points, arm_widths = _free_arm(
            st["start"], st["angle"], st["length"], st["root"], st["tip"], st["bow"])
        mint = stroke_polygon(arm_points, arm_widths, cap0=-10, cap1=22)
        shapes = [(white, INK), (mint, MINT)]
        if st["rot"]:
            shapes = [(_rotate(poly, st["rot"]), color) for poly, color in shapes]

    fitted = fit_polygons([poly for poly, _ in shapes], box, center, dx, dy)
    return [(poly, color) for poly, (_, color) in zip(fitted, shapes)]


# ---------------------------------------------------------------------------
# svg helpers


def _simplify(points, tol):
    """Douglas-Peucker; a 1024 canvas does not need 400 points per edge."""
    if len(points) < 3:
        return points

    def rdp(seq):
        if len(seq) < 3:
            return seq
        x0, y0 = seq[0]
        x1, y1 = seq[-1]
        dx, dy = x1 - x0, y1 - y0
        den = math.hypot(dx, dy)
        best_i, best_d = 0, -1.0
        for i in range(1, len(seq) - 1):
            px, py = seq[i]
            if den:
                d = abs(dy * px - dx * py + x1 * y0 - y1 * x0) / den
            else:
                d = math.hypot(px - x0, py - y0)
            if d > best_d:
                best_i, best_d = i, d
        if best_d > tol:
            return rdp(seq[:best_i + 1])[:-1] + rdp(seq[best_i:])
        return [seq[0], seq[-1]]

    return rdp(points)


def _path(poly, decimals=1, tol=0.22):
    pts = _simplify(poly, tol)
    if pts[0] == pts[-1]:
        pts = pts[:-1]
    fmt = f"{{:.{decimals}f}}"
    parts = []
    for i, (x, y) in enumerate(pts):
        parts.append(("M" if i == 0 else "L") + fmt.format(x) + "," + fmt.format(y))
    return "".join(parts) + "Z"


def _paper_filter():
    g = GRAIN
    return f"""<filter id="chalk-paper" x="0%" y="0%" width="100%" height="100%" color-interpolation-filters="sRGB">
      <feTurbulence type="fractalNoise" baseFrequency="{g['base_frequency']}" numOctaves="{g['octaves']}" seed="{g['seed']}" stitchTiles="stitch" result="noise"/>
      <feColorMatrix in="noise" type="saturate" values="0" result="mono"/>
      <feComponentTransfer in="mono" result="alpha"><feFuncA type="linear" slope="{g['slope']}" intercept="-0.012"/></feComponentTransfer>
      <feFlood flood-color="#E6D2B4" result="warm"/>
      <feComposite in="warm" in2="alpha" operator="in"/>
    </filter>"""


def _mark_group(shapes, desc, decimals=1, tol=0.28):
    paths = []
    for poly, color in shapes:
        paths.append(f'<path d="{_path(poly, decimals, tol)}" fill="{color}"/>')
    body = "\n".join(paths)
    return f'<g aria-label="{desc}">\n{body}\n</g>'


def _svg(mark_group, rounded=True, margin=0.0, title="Chalk"):
    tile = (f'<clipPath id="chalk-tile"><rect width="{ICON}" height="{ICON}" '
            f'rx="{TILE_RADIUS}" ry="{TILE_RADIUS}"/></clipPath>')
    inner = f"""<g clip-path="url(#chalk-tile)">
      <rect width="{ICON}" height="{ICON}" fill="{BG}"/>
      <rect width="{ICON}" height="{ICON}" filter="url(#chalk-paper)" opacity="{GRAIN['opacity']}"/>
      {mark_group}
    </g>"""
    if not rounded:
        inner = f"""<rect width="{ICON}" height="{ICON}" fill="{BG}"/>
      <rect width="{ICON}" height="{ICON}" filter="url(#chalk-paper)" opacity="{GRAIN['opacity']}"/>
      {mark_group}"""
    if margin:
        # macOS: a slightly inset tile with a transparent margin, for the Dock.
        s = 1.0 - 2.0 * margin
        inner = f'<g transform="translate({ICON * margin:.3f} {ICON * margin:.3f}) scale({s:.6f})">{inner}</g>'
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {ICON} {ICON}" width="{ICON}" height="{ICON}">
  <title>{title}</title>
  <desc>A chalk-white lowercase c that stops at the bottom, leaves a deliberate gap, and hands off to a mint check arm.</desc>
  <defs>
    {tile}
    {_paper_filter()}
  </defs>
  {inner}
</svg>
"""


def make_icon_svg(style=CHOSEN_STYLE, rounded=True, margin=0.0):
    shapes = mark_shapes(style, MARK_BOX, (ICON / 2, ICON / 2), MARK_DX, MARK_DY)
    group = _mark_group(shapes, "Chalk mark: a c resolving into a check")
    return _svg(group, rounded=rounded, margin=margin)


def make_mark_svg():
    shapes = mark_shapes(CHOSEN_STYLE, MARK_ART_BOX,
                         (MARK_ART / 2, MARK_ART / 2), MARK_ART_DX, 0)
    group = _mark_group(shapes, "Chalk mark: a c resolving into a check",
                        decimals=2, tol=0.18)
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {MARK_ART} {MARK_ART}" width="{MARK_ART}" height="{MARK_ART}">
  <title>Chalk</title>
  <desc>A chalk-white lowercase c whose lower terminal hands off to a mint check arm, with one deliberate chalk gap.</desc>
  {group}
</svg>
"""


# ---------------------------------------------------------------------------
# raster + assets


def render_svgs(jobs):
    """Render (svg_text, size, path, opaque) jobs with Chromium, in one browser."""
    try:
        from playwright.sync_api import sync_playwright
    except ImportError:
        sys.exit("Playwright is required: python3 -m pip install playwright && "
                 "python3 -m playwright install chromium")

    with sync_playwright() as p:
        browser = p.chromium.launch()
        try:
            for svg, size, path, opaque in jobs:
                page = browser.new_page(viewport={"width": size, "height": size},
                                        device_scale_factor=1)
                page.set_content(
                    "<style>html,body{margin:0;padding:0;width:100%;height:100%;"
                    "background:transparent;overflow:hidden}"
                    "svg{display:block;width:100%;height:100%}</style>" + svg,
                    wait_until="load",
                )
                page.screenshot(path=str(path), omit_background=not opaque)
                page.close()
        finally:
            browser.close()


def _font(size, weight=None):
    candidates = [
        "/System/Library/Fonts/SFNS.ttf",
        "/System/Library/Fonts/HelveticaNeue.ttc",
        "/System/Library/Fonts/Helvetica.ttc",
    ]
    for candidate in candidates:
        if os.path.exists(candidate):
            try:
                font = ImageFont.truetype(candidate, size)
                if weight:
                    try:
                        font.set_variation_by_name(weight)
                    except (AttributeError, OSError, ValueError):
                        pass
                return font
            except OSError:
                continue
    return ImageFont.load_default(size=size)


def contact_sheet(paths, out_path):
    """Three directions at 512/128/32/16, with 16 px zooms for judging."""
    bg = (141, 142, 136)
    canvas = Image.new("RGB", (1680, 950), bg)
    draw = ImageDraw.Draw(canvas)
    title = _font(32, "Bold")
    label = _font(18, "Semibold")
    small = _font(14, "Regular")
    tiny = _font(12, "Regular")

    draw.text((40, 26), "Chalk — final directions", font=title, fill=(27, 29, 28))
    draw.text((40, 70),
              "512 / 128 / 32 / 16 px on neutral grey. Check-C is applied to every shipped asset.",
              font=small, fill=(55, 57, 55))

    notes = {
        "check_c": ("Chosen at 16: the c stays intact", "and the mint check stays readable."),
        "cut_check": ("One silhouette; the white arm", "swallows the check at 16."),
        "cross": ("Bolder at 512; at 16 the tick", "breaks the c foot into white shards."),
    }
    columns = [("check_c", CANDIDATE_NAMES["check_c"]),
               ("cut_check", CANDIDATE_NAMES["cut_check"]),
               ("cross", CANDIDATE_NAMES["cross"])]
    x0 = 40
    colw = 535
    for ci, (style, name) in enumerate(columns):
        x = x0 + ci * colw
        draw.text((x, 112), name, font=label, fill=(30, 32, 30))
        big = Image.open(paths[style][512]).convert("RGBA")
        canvas.paste(big, (x, 144), big)
        draw.text((x, 662), "512 px", font=tiny, fill=(45, 47, 45))
        for li, line in enumerate(notes[style]):
            draw.text((x, 684 + li * 19), line, font=small, fill=(55, 57, 55))

        # 128 / 32 / 16 actual, bottom aligned; 16 px 8x zoom on the right.
        base = 870
        im128 = Image.open(paths[style][128]).convert("RGBA")
        im32 = Image.open(paths[style][32]).convert("RGBA")
        im16 = Image.open(paths[style][16]).convert("RGBA")
        canvas.paste(im128, (x, base - 128), im128)
        canvas.paste(im32, (x + 150, base - 32), im32)
        canvas.paste(im16, (x + 205, base - 16), im16)
        zoom = im16.resize((128, 128), Image.NEAREST)
        canvas.paste(zoom, (x + 260, base - 128), zoom)
        draw.text((x + 40, 880), "128", font=tiny, fill=(45, 47, 45))
        draw.text((x + 158, 880), "32", font=tiny, fill=(45, 47, 45))
        draw.text((x + 211, 880), "16", font=tiny, fill=(45, 47, 45))
        draw.text((x + 290, 880), "16 px · 8×", font=tiny, fill=(45, 47, 45))

    draw.text((40, 914),
              "Chosen: Check-C. Both bolder directions lose clarity at 16 px.",
              font=tiny, fill=(55, 57, 55))
    canvas.save(out_path)


def make_icns(mac_svg, out_path):
    with tempfile.TemporaryDirectory() as tmp:
        iconset = Path(tmp) / "AppIcon.iconset"
        iconset.mkdir()
        specs = [
            ("icon_16x16.png", 16),
            ("icon_16x16@2x.png", 32),
            ("icon_32x32.png", 32),
            ("icon_32x32@2x.png", 64),
            ("icon_128x128.png", 128),
            ("icon_128x128@2x.png", 256),
            ("icon_256x256.png", 256),
            ("icon_256x256@2x.png", 512),
            ("icon_512x512.png", 512),
            ("icon_512x512@2x.png", 1024),
        ]
        jobs = [(mac_svg, size, iconset / name, False) for name, size in specs]
        render_svgs(jobs)
        subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(out_path)],
                       check=True)
    return out_path


def main():
    DESIGN.mkdir(exist_ok=True)
    ios = ROOT / "ios/Chalk/Assets.xcassets/AppIcon.appiconset"
    ios_mark = ROOT / "ios/Chalk/Assets.xcassets/ChalkMark.imageset"
    mac = ROOT / "mac/Chalk"
    src = ROOT / "src"
    ios_mark.mkdir(parents=True, exist_ok=True)

    chosen_svg = make_icon_svg(CHOSEN_STYLE, rounded=True)
    full_svg = make_icon_svg(CHOSEN_STYLE, rounded=False)
    mac_svg = make_icon_svg(CHOSEN_STYLE, rounded=True, margin=0.05)
    mark_svg = make_mark_svg()
    candidate_svgs = {
        "cut_check": make_icon_svg("cut_check", rounded=True),
        "cross": make_icon_svg("cross", rounded=True),
    }

    (DESIGN / "chalk-icon.svg").write_text(chosen_svg, encoding="utf-8")
    (DESIGN / "chalk-logo.svg").write_text(mark_svg, encoding="utf-8")
    (src / "favicon.svg").write_text(chosen_svg, encoding="utf-8")
    (src / "logo-mark.svg").write_text(mark_svg, encoding="utf-8")

    size_paths = {
        1024: DESIGN / "chalk-icon-1024.png",
        512: src / "icon.png",
        192: src / "icon-192.png",
    }
    sheet_sizes = (512, 128, 32, 16)
    sheet_paths = {
        style: {size: DESIGN / f"_sheet-{style}-{size}.png" for size in sheet_sizes}
        for style in ("check_c", "cut_check", "cross")
    }
    jobs = [(chosen_svg, size, path, False) for size, path in size_paths.items()]
    jobs += [(chosen_svg, size, sheet_paths["check_c"][size], False)
             for size in sheet_sizes]
    for style, svg in candidate_svgs.items():
        jobs += [(svg, size, sheet_paths[style][size], False) for size in sheet_sizes]
    jobs += [
        # Apple touch icons must be opaque; the OS supplies the mask.
        (full_svg, 180, src / "apple-touch-icon.png", True),
        # iOS wants one opaque 1024 square; the system applies the squircle.
        (full_svg, 1024, ios / "AppIcon.png", True),
        # Transparent marks for the native clients' headers and sign-in screens.
        (mark_svg, 512, ios_mark / "ChalkMark@3x.png", False),
        (mark_svg, 341, ios_mark / "ChalkMark@2x.png", False),
        (mark_svg, 170, ios_mark / "ChalkMark.png", False),
        (mark_svg, 512, mac / "ChalkMark.png", False),
    ]
    render_svgs(jobs)

    # Apple icons must not contain alpha. The full-bleed render is already
    # opaque, but convert explicitly so the asset catalog is unambiguous.
    for path in (src / "apple-touch-icon.png", ios / "AppIcon.png"):
        Image.open(path).convert("RGB").save(path, format="PNG",
                                             optimize=True, compress_level=9)

    # Re-encode the other PNGs lightly; the grain otherwise carries browser
    # metadata and a little redundant entropy.
    for path in (DESIGN / "chalk-icon-1024.png", src / "icon.png",
                 src / "icon-192.png"):
        Image.open(path).save(path, optimize=True, compress_level=9)

    contact_paths = {
        "check_c": {**sheet_paths["check_c"], 512: src / "icon.png"},
        "cut_check": sheet_paths["cut_check"],
        "cross": sheet_paths["cross"],
    }
    contact_sheet(contact_paths, DESIGN / "logo-contact-sheet.png")

    for tmp in DESIGN.glob("_sheet-*.png"):
        tmp.unlink()

    make_icns(mac_svg, mac / "AppIcon.icns")

    print("chosen: Check-C — tapered c, deliberate chalk gap, mint check arm")
    print("wrote:")
    for path in [
        DESIGN / "chalk-logo.svg",
        DESIGN / "chalk-icon.svg",
        DESIGN / "chalk-icon-1024.png",
        DESIGN / "logo-contact-sheet.png",
        ios / "AppIcon.png",
        ios_mark / "ChalkMark.png",
        ios_mark / "ChalkMark@2x.png",
        ios_mark / "ChalkMark@3x.png",
        mac / "AppIcon.icns",
        mac / "ChalkMark.png",
        src / "icon.png",
        src / "icon-192.png",
        src / "apple-touch-icon.png",
        src / "favicon.svg",
        src / "logo-mark.svg",
    ]:
        print(f"  {path.relative_to(ROOT)}  ({path.stat().st_size:,} bytes)")


if __name__ == "__main__":
    if "--legacy" not in sys.argv:
        sys.exit("Superseded by design/generate_glass_logo.py (Liquid Glass icon), which still "
                 "imports this file for the c outline. Pass --legacy to rebuild the old "
                 "Check-C icons anyway.")
    main()
