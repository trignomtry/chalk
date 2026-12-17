#!/usr/bin/env python3
"""Generate the Chalk mark and every app icon: a chalk-white c, a stick of mint
chalk, and the swipe it leaves, as a layered Liquid Glass icon.

The c is the original Chalk letterform (the tapered bowl in generate_logo.py,
reused here with the hand wobble switched off so the glass edge stays clean).
The mint check arm that used to hand off from its foot is now a real stick of
chalk: a cylinder seen slightly end-on (round white face, pale lit edge, shaded far
edge) tucked against the c's foot behind a board-black outline. Under the c it has
drawn an arched dry-brush swipe, with a few loose grains thrown off to the right.

The composition is sized and centred by its optical centre (see measure()), not by a
box that includes near-invisible dust: a c that is mathematically centred but carries
its chalk and swipe on one side looks pushed off-centre.

One geometry feeds everything:

    design/AppIcon.icon/            Icon Composer document (c, chalk, dust, glow
                                    layers). Open it in Icon Composer to tweak
                                    glass, translucency or the dark/tinted looks.
                                    Xcode compiles it into the Liquid Glass icon
                                    that iOS 26+ and macOS 26+ draw themselves.
    design/chalk-icon-1024.png      the icon, rendered by Apple's own ictool
    design/chalk-icon.svg           glass-styled flat approximation (favicon)
    design/chalk-logo.svg           transparent mark
    design/logo-contact-sheet.png   Default / Dark / Tinted / Clear + size ladder
    src/icon.png, icon-192.png      rounded icon renders
    src/apple-touch-icon.png        180, full-bleed, no alpha
    src/favicon.svg, logo-mark.svg  web icon and mark
    app/src-tauri/icons/            Mac + iPhone icons (via `tauri icon`; iOS icons
                                    are flattened to opaque, full-bleed squares)

Requirements: Xcode 26 or newer (ictool lives inside Icon Composer.app), Pillow, numpy.

    python3 design/generate_glass_logo.py
    python3 design/generate_glass_logo.py --icon-only   # just rewrite AppIcon.icon

generate_logo.py is only imported for the c geometry now; running it directly
would bring back the old icons, so it refuses to.
"""

from __future__ import annotations

import importlib.util
import json
import math
import random
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageOps

ROOT = Path(__file__).resolve().parent.parent
DESIGN = ROOT / "design"

# ---- the original c -------------------------------------------------------
_spec = importlib.util.spec_from_file_location("chalk_c", DESIGN / "generate_logo.py")
gl = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(gl)
gl._chalk = lambda u: (0.0, 1.0)  # Liquid Glass wants clean edges: no wobble

# ---- palette --------------------------------------------------------------
INK = "#F8F5F0"
INK_LOW = "#EDEAE4"
FACE = "#F7FBF8"
HALO = "#050505"
# The stick is a soft, slightly dusty mint with a pale lit edge and a deeper shaded edge,
# sampled from the reference drawing (upper-left edge -> lower-right edge).
STICK_STOPS = ((0.00, "#E0F3E8"), (0.16, "#CDE9D5"), (0.50, "#A5D3B8"),
               (0.78, "#78B898"), (1.00, "#69A98A"))
MINT = "#A5D3B8"     # the stick's mid tone, for flat fallbacks
# Liquid Glass adds its own light on top of a layer, so the stick layer itself is drawn a
# step deeper than the flat versions to land on the same colours once it is rendered.
GLASS_STOPS = ((0.00, "#D6EEDF"), (0.16, "#BDE2C9"), (0.50, "#8EC4A4"),
               (0.78, "#5FA37F"), (1.00, "#4C9170"))

# ---- layout ---------------------------------------------------------------
CANVAS = 1024
BOX = 770            # c + chalk + swipe fit this square on the 1024 icon (was 650)
MARK_FILL = 0.95     # on the transparent 512 mark (was 0.84, and counted invisible dust)
FOCUS_PULL = 0.5     # 0 = centre the box around everything, 1 = centre the ink's weight
CHALK_ANGLE = 41     # degrees above horizontal
CHALK_LEN = 172      # lit end face to the far end, centre to centre
CHALK_R = 29         # half the stick's width
FACE_K = 0.76        # end ellipse minor/major: how far the stick is turned towards us
HALO_W = 12          # the board-black outline that separates the stick from the c

ICTOOL = ("/Applications/Xcode.app/Contents/Applications/Icon Composer.app"
          "/Contents/Executables/ictool")
DESIGN_GENERATION = 26   # the Liquid Glass look; the OS draws the live one itself


# ===========================================================================
# geometry (unit space, y down)
# ===========================================================================

class _Noise:
    """Smooth 2D value noise on a wrapped lattice (for the dry-brush grain)."""

    def __init__(self, seed, w=128, h=32):
        r = random.Random(seed)
        self.w, self.h = w, h
        self.g = [[r.random() for _ in range(w)] for _ in range(h)]

    def __call__(self, x, y):
        xi, yi = math.floor(x), math.floor(y)
        fx, fy = x - xi, y - yi
        fx, fy = fx * fx * (3 - 2 * fx), fy * fy * (3 - 2 * fy)
        v = lambda i, j: self.g[j % self.h][i % self.w]
        return ((v(xi, yi) * (1 - fx) + v(xi + 1, yi) * fx) * (1 - fy)
                + (v(xi, yi + 1) * (1 - fx) + v(xi + 1, yi + 1) * fx) * fy)


def cylinder(A, d, nrm, length, rmaj, rmin, steps=48):
    """Outline of a stick seen from slightly in front of its lit end: the straight sides
    plus an elliptical end at each tip (the near one bulges back, the far one forward)."""
    B = (A[0] + d[0] * length, A[1] + d[1] * length)

    def ell(P, th):
        c, s = math.cos(th), math.sin(th)
        return (P[0] + nrm[0] * rmaj * c + d[0] * rmin * s,
                P[1] + nrm[1] * rmaj * c + d[1] * rmin * s)

    pts = [ell(A, -math.pi * i / steps) for i in range(steps + 1)]          # +n -> -d -> -n
    pts += [ell(B, math.pi - math.pi * i / steps) for i in range(steps + 1)]  # -n -> +d -> +n
    return pts


def ellipse(P, d, nrm, rmaj, rmin, steps=72):
    return [(P[0] + nrm[0] * rmaj * math.cos(2 * math.pi * i / steps) + d[0] * rmin * math.sin(2 * math.pi * i / steps),
             P[1] + nrm[1] * rmaj * math.cos(2 * math.pi * i / steps) + d[1] * rmin * math.sin(2 * math.pi * i / steps))
            for i in range(steps)]


def clip_halfplane(poly, p0, n, limit):
    """Sutherland-Hodgman against the half-plane {p : (p - p0) . n <= limit}."""
    side = lambda p: (p[0] - p0[0]) * n[0] + (p[1] - p0[1]) * n[1] - limit
    out = []
    for i, a in enumerate(poly):
        b = poly[(i + 1) % len(poly)]
        sa, sb = side(a), side(b)
        if sa <= 0:
            out.append(a)
        if (sa < 0 < sb) or (sb < 0 < sa):
            t = sa / (sa - sb)
            out.append((a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t))
    return out


def swipe(rnd):
    """The chalk's swipe: an arched dry-brush streak that starts under the stick, runs left
    under the c and thins to a point, with coarse torn grain and a few loose specks."""
    P0, P1, P2, P3 = (92, 216), (0, 196), (-172, 198), (-252, 246)

    def bez(t):
        u = 1 - t
        return (u ** 3 * P0[0] + 3 * u * u * t * P1[0] + 3 * u * t * t * P2[0] + t ** 3 * P3[0],
                u ** 3 * P0[1] + 3 * u * u * t * P1[1] + 3 * u * t * t * P2[1] + t ** 3 * P3[1])

    def tangent(t):
        a, b = bez(max(0.0, t - 0.01)), bez(min(1.0, t + 0.01))
        L = math.hypot(b[0] - a[0], b[1] - a[1]) or 1.0
        return (b[0] - a[0]) / L, (b[1] - a[1]) / L

    def half_width(t):                       # blunt at the stick, pointed at the far tip
        ramp = 0.6 + 0.4 * min(1.0, t / 0.14)
        fall = 1.0 if t < 0.36 else max(0.0, 1.0 - ((t - 0.36) / 0.64) ** 1.3)
        return 13.0 * ramp * fall

    n1, n2 = _Noise(5), _Noise(17)
    grains = []
    for _ in range(5200):
        t = rnd.random()
        hw = half_width(t)
        if hw < 0.4:
            continue
        u = rnd.uniform(-1, 1)
        if rnd.random() > 1 - abs(u) ** 2.6:              # soft-cored across the stroke
            continue
        # dry brush: gaps that run along the stroke (long cells along t, thin across it)
        n = 0.55 * n1(t * 15, u * 3.6) + 0.45 * n2(t * 38, u * 8.5)
        thr = (0.33 + 0.24 * (abs(2 * t - 0.70) ** 2)       # more broken near both ends,
               + 0.30 * max(0.0, 1 - t / 0.16))             # and fraying out where it meets the stick
        if n < thr:
            continue
        x, y = bez(t)
        tx, ty = tangent(t)
        x += -ty * u * hw + rnd.gauss(0, 0.5)
        y += tx * u * hw + rnd.gauss(0, 0.5)
        r = rnd.uniform(1.0, 1.9)
        core = 1 - abs(u) ** 2
        op = min(1.0, 0.72 + 0.28 * core + 0.12 * rnd.random())
        for k in range(rnd.choice((1, 2, 2, 3))):          # short dashes, not round dots
            grains.append((x + tx * r * 1.15 * k, y + ty * r * 1.15 * k, r * rnd.uniform(0.8, 1.0), op))
    return grains


def specks(rnd, A, d, B, keep_out):
    """Loose grains thrown up to the right of the stick's base, and a few strays on the left."""
    out = []
    while len(out) < 46:
        x = 96 + 108 * rnd.random() ** 1.4
        y = 220 - 92 * rnd.random() ** 1.3 + rnd.gauss(0, 5) * (x - 96) / 108
        if keep_out(x, y):
            continue
        out.append((x, y, rnd.uniform(0.7, 1.6), rnd.uniform(0.45, 0.95)))
    for _ in range(7):
        out.append((rnd.uniform(-246, -196), rnd.uniform(232, 250), rnd.uniform(0.7, 1.3), rnd.uniform(0.4, 0.8)))
    return out


def build() -> dict:
    cfg = dict(gl.MARK, n=2.0, rx=142, ry=142, a0=-33, w_top=78, w_belly=88, w_end=80, peak=0.6)
    c_pts, c_w = gl._build_c(cfg, 80)
    c = gl.stroke_polygon(c_pts, c_w, cap0=8, cap1=0, round_start=0)
    n = len(c_pts)
    for idx in sorted([0, n - 1, n, 2 * n - 1], reverse=True):
        c = gl._round_corner(c, idx, 5.0, steps=6)

    ex, ey = c_pts[-1]                       # the c's foot
    a = math.radians(CHALK_ANGLE)
    d = (math.cos(a), -math.sin(a))          # stick axis: up and to the right
    nrm = (-d[1], d[0])                      # across the stick, down-right
    A = (ex + 22, ey + 27)                   # centre of the lit end face
    B = (A[0] + d[0] * CHALK_LEN, A[1] + d[1] * CHALK_LEN)
    rmin = CHALK_R * FACE_K

    body = cylinder(A, d, nrm, CHALK_LEN, CHALK_R, rmin)
    halo = cylinder(A, d, nrm, CHALK_LEN, CHALK_R + HALO_W, rmin + HALO_W)
    face = ellipse(A, d, nrm, CHALK_R * 0.99, rmin * 0.99)

    def near_stick(x, y):                    # keep loose grains off the stick itself
        t = max(0.0, min(CHALK_LEN, (x - A[0]) * d[0] + (y - A[1]) * d[1]))
        px, py = A[0] + d[0] * t, A[1] + d[1] * t
        return math.hypot(x - px, y - py) < CHALK_R + HALO_W + 4

    rnd = random.Random(11)
    streak = swipe(rnd)
    loose = specks(rnd, A, d, B, near_stick)

    # The outline only exists to part the white stick from the c's white foot. It is trimmed
    # to the stretch that crosses the c (the c's side of the stick, near the foot), so it
    # never reads as a sticker outline on a background that isn't pure black.
    halo_near = clip_halfplane(clip_halfplane(halo, A, nrm, 8), A, d, 45)

    g = dict(c=c, halo=halo, halo_near=halo_near, body=body, face=face, swipe=streak,
             dust=streak + loose, axis=(A, B), nrm=nrm)
    g["core"], g["focus"] = measure(g)
    return g


def measure(g):
    """The composition's core box (c, stick, swipe; the loose specks don't count) and its
    optical centre. A box that includes near-invisible dust, or a centre that ignores where
    the white actually is, is what made the old mark look pushed up and to the right."""
    pts = list(g["c"]) + list(g["body"]) + list(g["halo_near"])
    xs = [p[0] for p in pts] + [x - r for x, _, r, _ in g["swipe"]]
    ys = [p[1] for p in pts] + [y - r for _, y, r, _ in g["swipe"]]
    xe = [p[0] for p in pts] + [x + r for x, _, r, _ in g["swipe"]]
    ye = [p[1] for p in pts] + [y + r for _, y, r, _ in g["swipe"]]
    core = (min(xs), min(ys), max(xe), max(ye))

    import numpy as np
    ox, oy, W, H = 400, 400, 900, 900          # 1 px per unit, origin at the c's centre
    im = Image.new("L", (W, H), 0)
    dr = ImageDraw.Draw(im)
    sh = lambda poly: [(x + ox, y + oy) for x, y in poly]
    dr.polygon(sh(g["c"]), fill=255)
    dr.polygon(sh(g["body"]), fill=190)        # tinted chalk reads dimmer than white
    dr.polygon(sh(g["face"]), fill=255)
    for x, y, r, op in g["swipe"]:
        dr.ellipse((x + ox - r, y + oy - r, x + ox + r, y + oy + r), fill=int(255 * op))
    w = np.asarray(im, dtype=float)
    yy, xx = np.mgrid[0:H, 0:W]
    ink = ((w * xx).sum() / w.sum() - ox, (w * yy).sum() / w.sum() - oy)

    mid = ((core[0] + core[2]) / 2, (core[1] + core[3]) / 2)
    focus = tuple(mid[i] + FOCUS_PULL * (ink[i] - mid[i]) for i in range(2))
    return core, focus


def fitter(g, box, canvas):
    """Centre the composition's optical focus on the canvas and scale it until the farthest
    edge of the core box reaches `box`/2 from that focus, so nothing is cropped."""
    x0, y0, x1, y1 = g["core"]
    cx, cy = g["focus"]
    s = (box / 2) / max(cx - x0, x1 - cx, cy - y0, y1 - cy)
    return (lambda p: ((p[0] - cx) * s + canvas / 2, (p[1] - cy) * s + canvas / 2)), s


def path_d(poly, dec=2, tol=0.06):
    return gl._path(poly, decimals=dec, tol=tol)


# ===========================================================================
# Icon Composer layers + document
# ===========================================================================

def svg_wrap(inner, title, size=CANVAS):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" '
            f'width="{size}" height="{size}"><title>{title}</title>{inner}</svg>\n')


def stops_svg(stops=STICK_STOPS):
    return "".join(f'<stop offset="{o}" stop-color="{c}"/>' for o, c in stops)


def chalk_gradient(g, T, s, uid="c", stops=STICK_STOPS):
    """Lit upper-left edge to shaded lower-right edge, across the stick."""
    A, B = g["axis"]
    a0, a1 = T(A), T(B)
    nx, ny = g["nrm"]
    mid = ((a0[0] + a1[0]) / 2, (a0[1] + a1[1]) / 2)
    h = CHALK_R * s
    return (f'<linearGradient id="{uid}g" gradientUnits="userSpaceOnUse" '
            f'x1="{mid[0] - nx * h:.1f}" y1="{mid[1] - ny * h:.1f}" x2="{mid[0] + nx * h:.1f}" y2="{mid[1] + ny * h:.1f}">'
            f'{stops_svg(stops)}</linearGradient>')


def chalk_shapes(g, T, s):
    """The stick itself: one shaded cylinder and one round white end face. The board-black
    outline that separates it from the c is a separate, flat layer (halo.svg)."""
    tp = lambda poly: [T(p) for p in poly]
    return (
        f'<defs>{chalk_gradient(g, T, s, stops=GLASS_STOPS)}</defs>'
        f'<path d="{path_d(tp(g["body"]))}" fill="url(#cg)"/>'
        f'<path d="{path_d(tp(g["face"]))}" fill="{FACE}"/>'
    )


def dust_shapes(g, T, s, boost=1.0, extra="", lite=False):
    """The swipe and loose grains as circles, grouped by opacity so the file stays small.
    `lite` keeps a fifth of the swipe's grains at a larger radius: the web marks are drawn at
    30 px, where the full grain only costs bytes."""
    grains = list(g["dust"])
    grow = 1.0
    if lite:
        n = len(g["swipe"])
        grains = grains[:n:5] + grains[n:]
        grow = 2.0
    buckets = {}
    for x, y, r, op in grains:
        X, Y = T((x, y))
        key = max(1, min(4, round(op * 4))) / 4
        buckets.setdefault(key, []).append(
            f'<circle cx="{X:.1f}" cy="{Y:.1f}" r="{r * s * boost * (grow if r > 0.95 else 1):.2f}"/>')
    return "".join(f'<g fill="{INK}" fill-opacity="{k}"{extra}>' + "".join(c) + '</g>'
                   for k, c in sorted(buckets.items()))


def glow_svg():
    return svg_wrap(
        '<defs>'
        '<radialGradient id="m"><stop offset="0" stop-color="#8FCBB4" stop-opacity="0.30"/>'
        '<stop offset="1" stop-color="#8FCBB4" stop-opacity="0"/></radialGradient>'
        '<radialGradient id="l"><stop offset="0" stop-color="#B4A8E0" stop-opacity="0.10"/>'
        '<stop offset="1" stop-color="#B4A8E0" stop-opacity="0"/></radialGradient>'
        '</defs>'
        '<circle cx="760" cy="760" r="470" fill="url(#m)"/>'
        '<circle cx="250" cy="250" r="430" fill="url(#l)"/>', "glow")


def layer_svgs(g):
    T, s = fitter(g, BOX, CANVAS)
    return {
        "c.svg": svg_wrap(f'<path d="{path_d([T(p) for p in g["c"]])}" fill="{INK}"/>', "c"),
        "chalk.svg": svg_wrap(chalk_shapes(g, T, s), "chalk"),
        "halo.svg": svg_wrap(f'<path d="{path_d([T(p) for p in g["halo_near"]])}" fill="{HALO}"/>', "halo"),
        "dust.svg": svg_wrap(dust_shapes(g, T, s), "dust"),
    }


def icon_json():
    def group(name, glass, trans=None, shadow=0.5, specular=True):
        gr = {
            "layers": [{
                "glass": glass,
                "image-name": f"{name}.svg",
                "name": name,
                "position": {"scale": 1, "translation-in-points": [0, 0]},
            }],
            "shadow": {"kind": "neutral", "opacity": shadow},
            "specular": specular,
        }
        if trans is not None:
            gr["translucency"] = {"enabled": trans > 0, "value": trans}
        return gr

    return {
        "fill": {
            "linear-gradient": ["srgb:0.02745,0.02745,0.02745,1.00000",
                                "srgb:0.01961,0.01961,0.01961,1.00000"],
            "orientation": {"start": {"x": 0.5, "y": 0}, "stop": {"x": 0.5, "y": 1}},
        },
        # first group is the front: the stick, then the swipe, the outline that parts the
        # stick from the c's foot, and the c at the back
        "groups": [
            group("chalk", True, 0.0),
            group("dust", False, None, 0.0),
            group("halo", False, None, 0.0, specular=False),
            group("c", True, 0.0),
        ],
        "supported-platforms": {"circles": ["watchOS"], "squares": "shared"},
    }


def write_icon(g):
    dest = DESIGN / "AppIcon.icon"
    if dest.exists():
        shutil.rmtree(dest)
    (dest / "Assets").mkdir(parents=True)
    for name, svg in layer_svgs(g).items():
        (dest / "Assets" / name).write_text(svg, encoding="utf-8")
    (dest / "icon.json").write_text(json.dumps(icon_json(), indent=2) + "\n", encoding="utf-8")
    return dest


# ===========================================================================
# ictool renders
# ===========================================================================

def ictool(icon, out, size, platform="iOS", rendition="Default"):
    subprocess.run(
        [ICTOOL, str(icon), "--export-image", "--output-file", str(out),
         "--platform", platform, "--rendition", rendition,
         "--width", str(size), "--height", str(size), "--scale", "1",
         "--design-generation", str(DESIGN_GENERATION)],
        check=True, capture_output=True)
    return Image.open(out).convert("RGBA")


def synth_background(size):
    """The icon's own fill, drawn full-bleed: the linear gradient from AppIcon.icon plus the
    two soft glows from the glow layer. Same numbers, so it joins the ictool render invisibly."""
    top, bot = (20, 23, 23), (7, 8, 8)
    col = Image.new("RGB", (1, size))
    px = col.load()
    for y in range(size):
        t = y / (size - 1)
        px[0, y] = tuple(round(top[i] + (bot[i] - top[i]) * t) for i in range(3))
    bg = col.resize((size, size)).convert("RGBA")
    k = size / CANVAS
    for cx, cy, r, rgb, peak in ((760, 760, 470, (143, 203, 180), 0.30),
                                 (250, 250, 430, (180, 168, 224), 0.10)):
        glow = Image.new("L", (size, size), 0)
        steps = 48
        for i in range(steps, 0, -1):
            rr = r * k * i / steps
            a = round(255 * peak * (1 - (i - 1) / steps))
            ImageDraw.Draw(glow).ellipse((cx * k - rr, cy * k - rr, cx * k + rr, cy * k + rr), fill=a)
        glow = glow.filter(ImageFilter.GaussianBlur(size / 256))
        layer = Image.new("RGBA", (size, size), rgb + (0,))
        layer.putalpha(glow)
        bg.alpha_composite(layer)
    return bg


def full_bleed(icon, size, tmp):
    """The icon with no mask, for the places that apply their own (pre-26 iOS, apple-touch-icon).
    The ictool render supplies the middle; the glass rim and the transparent corners are
    replaced by the same background, so nothing bright or empty survives at the edge."""
    big = ictool(icon, tmp / "bleed.png", 1024)
    pad = 32                                   # filters replicate the border: pad with empty
    inner = ImageOps.expand(big.getchannel("A").point(lambda v: 255 if v > 250 else 0), pad, 0)
    for _ in range(22):                        # erode ~22 px: past the rim and its shadow
        inner = inner.filter(ImageFilter.MinFilter(3))
    inner = inner.filter(ImageFilter.GaussianBlur(4)).crop((pad, pad, pad + big.width, pad + big.height))
    flat = synth_background(1024)
    flat.paste(big, (0, 0), inner)
    return flat.resize((size, size), Image.LANCZOS).convert("RGB")


# ===========================================================================
# transparent mark, rasterised with a glass-like bevel (no ictool, no browser)
# ===========================================================================

def _hex(h):
    h = h.lstrip("#")
    return tuple(int(h[i:i + 2], 16) for i in (0, 2, 4))


def _mask(size, polys):
    im = Image.new("L", size, 0)
    d = ImageDraw.Draw(im)
    for p in polys:
        d.polygon(p, fill=255)
    return im


def _vgrad(size, top, bottom, y0, y1):
    w, h = size
    col = Image.new("RGB", (1, h))
    px = col.load()
    for y in range(h):
        t = min(1.0, max(0.0, (y - y0) / max(1, y1 - y0)))
        px[0, y] = tuple(round(top[i] + (bottom[i] - top[i]) * t) for i in range(3))
    return col.resize((w, h))


def _bevel(canvas, mask, k, hi=0.65, lo=0.20):
    """Lit upper-left lip and shaded lower-right lip, clipped to the shape."""
    k = max(1, round(k))
    lip_hi = ImageChops.subtract(mask, ImageChops.offset(mask, k, k))
    lip_lo = ImageChops.subtract(mask, ImageChops.offset(mask, -k, -k))
    for lip, rgb, a in ((lip_hi.filter(ImageFilter.GaussianBlur(k * 0.35)), (255, 255, 255), hi),
                        (lip_lo.filter(ImageFilter.GaussianBlur(k * 0.5)), (0, 0, 0), lo)):
        alpha = ImageChops.multiply(lip, mask).point(lambda v: int(v * a))
        layer = Image.new("RGBA", canvas.size, rgb + (0,))
        layer.putalpha(alpha)
        canvas.alpha_composite(layer)


def _stick_gradient(W, T, g, s):
    """The stick's shading as an RGBA image: lit upper-left edge to shaded lower-right edge."""
    import numpy as np
    A, B = g["axis"]
    a0, a1 = T(A), T(B)
    nx, ny = g["nrm"]
    mid = ((a0[0] + a1[0]) / 2, (a0[1] + a1[1]) / 2)
    yy, xx = np.mgrid[0:W, 0:W].astype(np.float32)
    u = np.clip(((xx - mid[0]) * nx + (yy - mid[1]) * ny) / (CHALK_R * s) * 0.5 + 0.5, 0, 1)
    offs = [o for o, _ in STICK_STOPS]
    chans = [np.interp(u, offs, [_hex(c)[i] for _, c in STICK_STOPS]) for i in range(3)]
    return Image.fromarray(np.stack(chans + [np.full_like(u, 255)], axis=-1).astype(np.uint8), "RGBA")


def raster_mark(g, size, fill=MARK_FILL, ss=4, dust_boost=1.35):
    W = size * ss
    T, s = fitter(g, fill * W, W)
    canvas = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    tp = lambda poly: [T(p) for p in poly]
    k = W * 0.0042

    # c: soft top-to-bottom ink, then the bevel
    cm = _mask((W, W), [tp(g["c"])])
    ys = [p[1] for p in tp(g["c"])]
    ink = _vgrad((W, W), _hex("#FFFFFF"), _hex(INK_LOW), int(min(ys)), int(max(ys))).convert("RGBA")
    ink.putalpha(cm)
    canvas.alpha_composite(ink)
    _bevel(canvas, cm, k)

    # chalk: board-black outline, shaded cylinder, round white end face
    bm = _mask((W, W), [tp(g["body"])])
    halo = Image.new("RGBA", (W, W), _hex("#0B0C0D") + (255,))
    halo.putalpha(_mask((W, W), [tp(g["halo_near"])]))
    canvas.alpha_composite(halo)
    stick = _stick_gradient(W, T, g, s)
    stick.putalpha(bm)
    canvas.alpha_composite(stick)
    face = Image.new("RGBA", (W, W), _hex(FACE) + (255,))
    face.putalpha(_mask((W, W), [tp(g["face"])]))
    canvas.alpha_composite(face)
    _bevel(canvas, bm, k * 0.9, hi=0.32, lo=0.14)

    # dust
    dl = Image.new("RGBA", (W, W), (0, 0, 0, 0))
    dd = ImageDraw.Draw(dl)
    for x, y, r, op in g["dust"]:
        X, Y = T((x, y))
        rr = r * s * dust_boost
        dd.ellipse((X - rr, Y - rr, X + rr, Y + rr), fill=_hex(INK) + (round(255 * op),))
    canvas.alpha_composite(dl)
    return canvas.resize((size, size), Image.LANCZOS)


# ===========================================================================
# SVG approximations (favicon + marks): gradients and rims, no filters needed
# ===========================================================================

def _defs(g, T, s, uid):
    return (
        f'<linearGradient id="{uid}ink" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="#FFFFFF"/><stop offset="1" stop-color="{INK_LOW}"/></linearGradient>'
        f'<linearGradient id="{uid}rim" x1="0.15" y1="0" x2="0.85" y2="1">'
        f'<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.95"/>'
        f'<stop offset="0.5" stop-color="#FFFFFF" stop-opacity="0.0"/>'
        f'<stop offset="1" stop-color="#000000" stop-opacity="0.35"/></linearGradient>'
        + chalk_gradient(g, T, s, uid + "c")
    )


def _mark_body(g, T, s, uid, dust_boost):
    tp = lambda poly: [T(p) for p in poly]
    cd = path_d(tp(g["c"]))
    bd = path_d(tp(g["body"]))
    rim = max(2.0, 7.0 * s / 1.5)
    return (
        f'<clipPath id="{uid}cc"><path d="{cd}"/></clipPath>'
        f'<path d="{cd}" fill="url(#{uid}ink)"/>'
        f'<path d="{cd}" fill="none" stroke="url(#{uid}rim)" stroke-width="{rim * 2:.1f}" '
        f'clip-path="url(#{uid}cc)"/>'
        f'<path d="{path_d(tp(g["halo_near"]))}" fill="#0B0C0D"/>'
        f'<path d="{bd}" fill="url(#{uid}cg)"/>'
        f'<path d="{path_d(tp(g["face"]))}" fill="{FACE}"/>'
        + dust_shapes(g, T, s, dust_boost, lite=True)
    )


def svg_mark(g):
    size = 512
    T, s = fitter(g, MARK_FILL * size, size)
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" '
            f'width="{size}" height="{size}"><title>Chalk</title>'
            f'<desc>A chalk-white c, a stick of mint chalk and the swipe it leaves.</desc>'
            f'<defs>{_defs(g, T, s, "m")}</defs>{_mark_body(g, T, s, "m", 1.35)}</svg>\n')


def svg_icon(g):
    T, s = fitter(g, BOX, CANVAS)
    r = 230
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {CANVAS} {CANVAS}" '
        f'width="{CANVAS}" height="{CANVAS}"><title>Chalk</title>'
        f'<desc>A chalk-white c, a stick of mint chalk and the swipe it leaves, on glass.</desc>'
        f'<defs><clipPath id="tile"><rect width="{CANVAS}" height="{CANVAS}" rx="{r}" ry="{r}"/></clipPath>'
        f'<linearGradient id="bg" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#141717"/>'
        f'<stop offset="1" stop-color="#070808"/></linearGradient>'
        f'<radialGradient id="gm"><stop offset="0" stop-color="#8FCBB4" stop-opacity="0.30"/>'
        f'<stop offset="1" stop-color="#8FCBB4" stop-opacity="0"/></radialGradient>'
        f'<radialGradient id="gl"><stop offset="0" stop-color="#B4A8E0" stop-opacity="0.10"/>'
        f'<stop offset="1" stop-color="#B4A8E0" stop-opacity="0"/></radialGradient>'
        f'<linearGradient id="edge" x1="0.1" y1="0" x2="0.9" y2="1">'
        f'<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.55"/>'
        f'<stop offset="0.45" stop-color="#FFFFFF" stop-opacity="0.04"/>'
        f'<stop offset="1" stop-color="#FFFFFF" stop-opacity="0.22"/></linearGradient>'
        f'{_defs(g, T, s, "i")}</defs>'
        f'<g clip-path="url(#tile)"><rect width="{CANVAS}" height="{CANVAS}" fill="url(#bg)"/>'
        f'<circle cx="760" cy="760" r="470" fill="url(#gm)"/><circle cx="250" cy="250" r="430" fill="url(#gl)"/>'
        f'{_mark_body(g, T, s, "i", 1.0)}'
        f'<rect x="3" y="3" width="{CANVAS - 6}" height="{CANVAS - 6}" rx="{r - 3}" ry="{r - 3}" '
        f'fill="none" stroke="url(#edge)" stroke-width="6"/></g></svg>\n')


# ===========================================================================
# outputs
# ===========================================================================

def save_png(img, path, rgb=False):
    path.parent.mkdir(parents=True, exist_ok=True)
    (img.convert("RGB") if rgb else img).save(path, optimize=True, compress_level=9)


def contact_sheet(icon, path, tmp):
    from PIL import ImageFont

    def font(sz):
        for cand in ("/System/Library/Fonts/SFNS.ttf", "/System/Library/Fonts/Helvetica.ttc",
                     "/System/Library/Fonts/HelveticaNeue.ttc"):
            try:
                return ImageFont.truetype(cand, sz)
            except OSError:
                continue
        return ImageFont.load_default(size=sz)

    grey = (126, 130, 126)
    W, H = 1580, 700
    sheet = Image.new("RGB", (W, H), grey)
    d = ImageDraw.Draw(sheet)
    d.text((40, 24), "Chalk: Liquid Glass icon", font=font(30), fill=(24, 26, 25))
    d.text((40, 66), "The original c, a stick of mint chalk and its swipe. Rendered by ictool "
                     "from design/AppIcon.icon.", font=font(15), fill=(48, 50, 49))
    x = 40
    for label, rendition in (("Default", "Default"), ("Dark", "Dark"),
                             ("Tinted", "TintedLight"), ("Clear", "ClearDark")):
        im = ictool(icon, tmp / f"s-{rendition}.png", 330, rendition=rendition)
        sheet.paste(im, (x, 110), im)
        d.text((x + 6, 450), label, font=font(17), fill=(30, 32, 31))
        x += 380
    x = 40
    d.text((x, 500), "Default at 128 / 64 / 32 / 16 px", font=font(15), fill=(48, 50, 49))
    for sz in (128, 64, 32, 16):
        im = ictool(icon, tmp / f"s{sz}.png", sz)
        sheet.paste(im, (x, 540 + (128 - sz)), im)
        x += sz + 40
    save_png(sheet, path, rgb=True)


def main():
    icon_only = "--icon-only" in sys.argv
    if not Path(ICTOOL).exists() and not icon_only:
        sys.exit("ictool not found: install Xcode 26 or newer (it ships inside Icon Composer.app).")

    g = build()
    icon = write_icon(g)
    print(f"wrote {icon.relative_to(ROOT)}")
    if icon_only:
        return

    src = ROOT / "src"

    (DESIGN / "chalk-icon.svg").write_text(svg_icon(g), encoding="utf-8")
    (src / "favicon.svg").write_text(svg_icon(g), encoding="utf-8")
    (DESIGN / "chalk-logo.svg").write_text(svg_mark(g), encoding="utf-8")
    (src / "logo-mark.svg").write_text(svg_mark(g), encoding="utf-8")

    with tempfile.TemporaryDirectory() as t:
        tmp = Path(t)
        rounded = ictool(icon, tmp / "r1024.png", 1024)
        save_png(rounded, DESIGN / "chalk-icon-1024.png")
        for size, name in ((512, "icon.png"), (192, "icon-192.png")):
            save_png(rounded.resize((size, size), Image.LANCZOS), src / name)
        # Apple touch icons must be opaque, full-bleed squares.
        save_png(full_bleed(icon, 180, tmp), src / "apple-touch-icon.png", rgb=True)
        contact_sheet(icon, DESIGN / "logo-contact-sheet.png", tmp)

        npx = shutil.which("npx")
        app_dir = ROOT / "app"
        if npx and (app_dir / "node_modules/@tauri-apps/cli").exists():
            subprocess.run(
                [npx, "tauri", "icon", str(DESIGN / "chalk-icon-1024.png"), "-o", "src-tauri/icons"],
                cwd=str(app_dir), check=True, stdout=subprocess.DEVNULL)
            # iOS app icons must be opaque, full-bleed squares (no alpha).
            ios_icons = app_dir / "src-tauri/icons/ios"
            gen_icons = app_dir / "src-tauri/gen/apple/Assets.xcassets/AppIcon.appiconset"
            for path in sorted(ios_icons.glob("AppIcon-*.png")):
                size = Image.open(path).size[0]
                save_png(full_bleed(icon, size, tmp), path, rgb=True)
                if gen_icons.is_dir():
                    shutil.copyfile(path, gen_icons / path.name)
        else:
            print("  Tauri icons not refreshed; run: cd app && npm install && "
                  "npx tauri icon ../design/chalk-icon-1024.png -o src-tauri/icons")

    print("wrote the Liquid Glass icon, Tauri icons and web icons")


if __name__ == "__main__":
    main()
