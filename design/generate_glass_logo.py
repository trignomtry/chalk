#!/usr/bin/env python3
"""Generate the Chalk mark and every app icon: a chalk-white c, a stick of mint
chalk, and the dust it leaves, as a layered Liquid Glass icon.

The c is the original Chalk letterform (the tapered bowl in generate_logo.py,
reused here with the hand wobble switched off so the glass edge stays clean).
The mint check arm that used to hand off from its foot is now a real stick of
chalk, leaning at the same angle across the same deliberate gap, and the chalk
has drawn a short trail of dust underneath.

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
    ios/Chalk/Assets.xcassets/AppIcon.appiconset/AppIcon.png
                                    full-bleed fallback for Xcode before 26
    ios/Chalk/Assets.xcassets/ChalkMark.imageset/   transparent marks 1x/2x/3x
    mac/Chalk/AppIcon.icns          pre-26 fallback (built by mac/make-icon.py)
    mac/Chalk/ChalkMark.png         transparent mark for native headers
    src/icon.png, icon-192.png      rounded icon renders
    src/apple-touch-icon.png        180, full-bleed, no alpha
    src/favicon.svg, logo-mark.svg  web icon and mark

Requirements: Xcode 26 or newer (ictool lives inside Icon Composer.app), Pillow.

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
INK = "#F2F1ED"
INK_LOW = "#E0DFDA"
MINT = "#8FCBB4"
MINT_LIGHT = "#BFE9D8"
MINT_DARK = "#6BB297"
FACE = "#E9F7F0"

# ---- layout ---------------------------------------------------------------
CANVAS = 1024
BOX = 690            # c + chalk + dust fit this square on the 1024 icon
MARK_FILL = 0.84     # on the transparent 512 mark
CHALK_ANGLE = 38     # degrees above horizontal: the old check arm's lean
CHALK_LEN = 215
CHALK_R = 29
GAP = 13             # the deliberate gap between the c's foot and the chalk

ICTOOL = ("/Applications/Xcode.app/Contents/Applications/Icon Composer.app"
          "/Contents/Executables/ictool")
DESIGN_GENERATION = 26   # the Liquid Glass look; the OS draws the live one itself


# ===========================================================================
# geometry (unit space, y down)
# ===========================================================================

def build() -> dict:
    c_pts, c_w = gl._build_c(gl.MARK, 88)
    c = gl.stroke_polygon(c_pts, c_w, cap0=8, cap1=0, round_start=0)
    n = len(c_pts)
    for idx in sorted([0, n - 1, n, 2 * n - 1], reverse=True):
        c = gl._round_corner(c, idx, 5.0, steps=6)

    ex, ey = c_pts[-1]                       # the c's foot
    a = math.radians(CHALK_ANGLE)
    d = (math.cos(a), -math.sin(a))          # stick axis: up and to the right
    nrm = (-d[1], d[0])                      # across the stick, down-right
    A = (ex + GAP + CHALK_R * 0.80, ey + 9)  # centre of the lit end face
    B = (A[0] + d[0] * CHALK_LEN, A[1] + d[1] * CHALK_LEN)

    def rrect(p0, p1, half, shift, corner):
        ox, oy = nrm[0] * shift, nrm[1] * shift
        poly = [(p[0] + ox + nrm[0] * half * side, p[1] + oy + nrm[1] * half * side)
                for p, side in ((p0, -1), (p1, -1), (p1, 1), (p0, 1))]
        for i in range(len(poly) - 1, -1, -1):
            poly = gl._round_corner(poly, i, corner, steps=8)
        return poly

    body = rrect(A, B, CHALK_R, 0, 10)
    lit = rrect(A, B, CHALK_R * 0.74, -CHALK_R * 0.20, 8)
    spec = rrect((A[0] + d[0] * 22, A[1] + d[1] * 22),
                 (B[0] - d[0] * 16, B[1] - d[1] * 16), CHALK_R * 0.15, -CHALK_R * 0.52, 3)
    face = dict(c=A, rmaj=CHALK_R * 0.97, rmin=CHALK_R * 0.34, rot=math.degrees(a))

    # The dust: a powdery trail that starts at the chalk's lower edge and thins out
    # to the left under the c, plus a few specks lifted off the board at the tip.
    rnd = random.Random(11)
    p0 = (A[0] + 2, A[1] + CHALK_R + 5)
    p1 = (ex - 120, ey + 104)
    p2 = (ex - 225, ey + 48)

    def bez(t):
        u = 1 - t
        return (u * u * p0[0] + 2 * u * t * p1[0] + t * t * p2[0],
                u * u * p0[1] + 2 * u * t * p1[1] + t * t * p2[1])

    dust = []
    for _ in range(300):
        t = rnd.random() ** 1.5
        x, y = bez(t)
        spread = 2.6 + 12.0 * t
        x += rnd.gauss(0, spread * 0.9)
        y += rnd.gauss(0, spread * 0.5)
        r = max(0.7, (2.3 - 1.5 * t) * (0.5 + rnd.random() * 0.9))
        op = max(0.22, 1.0 - 0.72 * t - rnd.random() * 0.18)
        dust.append((x, y, r, op))
    for _ in range(10):  # crumbs at the tip
        x, y = bez(rnd.random() * 0.12)
        dust.append((x + rnd.gauss(0, 3), y + rnd.gauss(0, 2.5), rnd.uniform(2.4, 3.6), 0.95))
    for _ in range(28):  # specks in the air
        ang = rnd.uniform(-0.5, 1.2)
        dist = rnd.uniform(18, 95)
        dust.append((p0[0] + 10 + math.cos(ang) * dist, p0[1] - 6 + math.sin(ang) * dist * 0.75,
                     rnd.uniform(0.9, 2.2), rnd.uniform(0.3, 0.85)))

    return dict(c=c, body=body, lit=lit, spec=spec, face=face, dust=dust, axis=(A, B),
                nrm=nrm)


def fitter(g, box, canvas):
    """Uniform fit of the whole composition to a square box centred on the canvas."""
    pts = list(g["c"]) + list(g["body"])
    xs = [p[0] for p in pts]
    ys = [p[1] for p in pts]
    x0 = min(min(xs), min(x - r for x, _, r, _ in g["dust"]))
    x1 = max(xs)
    y0 = min(ys)
    y1 = max(max(ys), max(y + r for _, y, r, _ in g["dust"]))
    s = box / max(x1 - x0, y1 - y0)
    cx, cy = (x0 + x1) / 2, (y0 + y1) / 2
    return (lambda p: ((p[0] - cx) * s + canvas / 2, (p[1] - cy) * s + canvas / 2)), s


def path_d(poly, dec=2, tol=0.06):
    return gl._path(poly, decimals=dec, tol=tol)


# ===========================================================================
# Icon Composer layers + document
# ===========================================================================

def svg_wrap(inner, title, size=CANVAS):
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" '
            f'width="{size}" height="{size}"><title>{title}</title>{inner}</svg>\n')


def chalk_shapes(g, T, s):
    """The stick as flat shapes in canvas space: SVG fragments in paint order."""
    tp = lambda poly: [T(p) for p in poly]
    f = g["face"]
    fx, fy = T(f["c"])
    return (
        f'<path d="{path_d(tp(g["body"]))}" fill="{MINT_DARK}"/>'
        f'<path d="{path_d(tp(g["lit"]))}" fill="{MINT}"/>'
        f'<path d="{path_d(tp(g["spec"]))}" fill="{MINT_LIGHT}"/>'
        f'<ellipse cx="{fx:.2f}" cy="{fy:.2f}" rx="{f["rmin"] * s:.2f}" ry="{f["rmaj"] * s:.2f}" '
        f'transform="rotate({-f["rot"]:.2f} {fx:.2f} {fy:.2f})" fill="{FACE}"/>'
    )


def dust_shapes(g, T, s, boost=1.0, extra=""):
    out = []
    for x, y, r, op in g["dust"]:
        X, Y = T((x, y))
        out.append(f'<circle cx="{X:.2f}" cy="{Y:.2f}" r="{r * s * boost:.2f}" '
                   f'fill="{INK}" fill-opacity="{op:.2f}"{extra}/>')
    return "".join(out)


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
        "dust.svg": svg_wrap(dust_shapes(g, T, s), "dust"),
        "glow.svg": glow_svg(),
    }


def icon_json():
    def group(name, glass, trans=None, shadow=0.5):
        gr = {
            "layers": [{
                "glass": glass,
                "image-name": f"{name}.svg",
                "name": name,
                "position": {"scale": 1, "translation-in-points": [0, 0]},
            }],
            "shadow": {"kind": "neutral", "opacity": shadow},
            "specular": True,
        }
        if trans is not None:
            gr["translucency"] = {"enabled": trans > 0, "value": trans}
        return gr

    return {
        "fill": {
            "linear-gradient": ["srgb:0.07843,0.09020,0.09020,1.00000",
                                "srgb:0.02745,0.03137,0.03137,1.00000"],
            "orientation": {"start": {"x": 0.5, "y": 0}, "stop": {"x": 0.5, "y": 1}},
        },
        # first group is the front: chalk over c over dust over the glow
        "groups": [
            group("chalk", True, 0.45),
            group("c", True, 0.12),
            group("dust", False, None, 0.0),
            group("glow", False, None, 0.0),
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


def ellipse_poly(cx, cy, rmaj, rmin, rot_deg, n=96):
    """Ellipse whose long axis is perpendicular to the stick (see chalk_shapes)."""
    a = math.radians(-rot_deg)
    pts = []
    for i in range(n):
        t = 2 * math.pi * i / n
        x, y = rmin * math.cos(t), rmaj * math.sin(t)
        pts.append((cx + x * math.cos(a) - y * math.sin(a), cy + x * math.sin(a) + y * math.cos(a)))
    return pts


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

    # chalk: dark body, lit side, glint, end face
    bm = _mask((W, W), [tp(g["body"])])
    layers = ((tp(g["body"]), MINT_DARK), (tp(g["lit"]), MINT), (tp(g["spec"]), MINT_LIGHT))
    for poly, colour in layers:
        m = _mask((W, W), [poly])
        fillc = Image.new("RGBA", (W, W), _hex(colour) + (255,))
        fillc.putalpha(m)
        canvas.alpha_composite(fillc)
    f = g["face"]
    fx, fy = T(f["c"])
    fm = _mask((W, W), [ellipse_poly(fx, fy, f["rmaj"] * s, f["rmin"] * s, f["rot"])])
    face = Image.new("RGBA", (W, W), _hex(FACE) + (255,))
    face.putalpha(fm)
    canvas.alpha_composite(face)
    _bevel(canvas, bm, k * 0.9, hi=0.55, lo=0.22)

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
    A, B = g["axis"]
    a0, a1 = T(A), T(B)
    nx, ny = g["nrm"]
    mid = ((a0[0] + a1[0]) / 2, (a0[1] + a1[1]) / 2)
    half = CHALK_R * s
    return (
        f'<linearGradient id="{uid}ink" x1="0" y1="0" x2="0" y2="1">'
        f'<stop offset="0" stop-color="#FFFFFF"/><stop offset="1" stop-color="{INK_LOW}"/></linearGradient>'
        f'<linearGradient id="{uid}rim" x1="0.15" y1="0" x2="0.85" y2="1">'
        f'<stop offset="0" stop-color="#FFFFFF" stop-opacity="0.95"/>'
        f'<stop offset="0.5" stop-color="#FFFFFF" stop-opacity="0.0"/>'
        f'<stop offset="1" stop-color="#000000" stop-opacity="0.35"/></linearGradient>'
        f'<linearGradient id="{uid}ch" gradientUnits="userSpaceOnUse" '
        f'x1="{mid[0] - nx * half:.1f}" y1="{mid[1] - ny * half:.1f}" '
        f'x2="{mid[0] + nx * half:.1f}" y2="{mid[1] + ny * half:.1f}">'
        f'<stop offset="0" stop-color="#CFEFE1"/><stop offset="0.35" stop-color="{MINT}"/>'
        f'<stop offset="1" stop-color="#5E9F87"/></linearGradient>'
    )


def _mark_body(g, T, s, uid, dust_boost):
    tp = lambda poly: [T(p) for p in poly]
    cd = path_d(tp(g["c"]))
    bd = path_d(tp(g["body"]))
    f = g["face"]
    fx, fy = T(f["c"])
    rim = max(2.0, 7.0 * s / 1.5)
    return (
        f'<clipPath id="{uid}cc"><path d="{cd}"/></clipPath>'
        f'<clipPath id="{uid}bc"><path d="{bd}"/></clipPath>'
        f'<path d="{cd}" fill="url(#{uid}ink)"/>'
        f'<path d="{cd}" fill="none" stroke="url(#{uid}rim)" stroke-width="{rim * 2:.1f}" '
        f'clip-path="url(#{uid}cc)"/>'
        f'<path d="{bd}" fill="url(#{uid}ch)"/>'
        f'<path d="{path_d(tp(g["spec"]))}" fill="{MINT_LIGHT}" fill-opacity="0.8"/>'
        f'<path d="{bd}" fill="none" stroke="url(#{uid}rim)" stroke-width="{rim * 1.6:.1f}" '
        f'clip-path="url(#{uid}bc)"/>'
        f'<ellipse cx="{fx:.2f}" cy="{fy:.2f}" rx="{f["rmin"] * s:.2f}" ry="{f["rmaj"] * s:.2f}" '
        f'transform="rotate({-f["rot"]:.2f} {fx:.2f} {fy:.2f})" fill="{FACE}"/>'
        + dust_shapes(g, T, s, dust_boost)
    )


def svg_mark(g):
    size = 512
    T, s = fitter(g, MARK_FILL * size, size)
    return (f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {size} {size}" '
            f'width="{size}" height="{size}"><title>Chalk</title>'
            f'<desc>A chalk-white c, a stick of mint chalk and the dust it leaves.</desc>'
            f'<defs>{_defs(g, T, s, "m")}</defs>{_mark_body(g, T, s, "m", 1.35)}</svg>\n')


def svg_icon(g):
    T, s = fitter(g, BOX, CANVAS)
    r = 230
    return (
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {CANVAS} {CANVAS}" '
        f'width="{CANVAS}" height="{CANVAS}"><title>Chalk</title>'
        f'<desc>A chalk-white c, a stick of mint chalk and the dust it leaves, on glass.</desc>'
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
    d.text((40, 66), "The original c, a stick of mint chalk and its dust. Rendered by ictool "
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

    ios = ROOT / "ios/Chalk/Assets.xcassets"
    mac = ROOT / "mac/Chalk"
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
        # Apple touch icons and the pre-26 iOS icon must be opaque, full-bleed squares.
        save_png(full_bleed(icon, 180, tmp), src / "apple-touch-icon.png", rgb=True)
        save_png(full_bleed(icon, 1024, tmp), ios / "AppIcon.appiconset/AppIcon.png", rgb=True)
        contact_sheet(icon, DESIGN / "logo-contact-sheet.png", tmp)

    for size, name in ((512, "ChalkMark@3x.png"), (341, "ChalkMark@2x.png"), (170, "ChalkMark.png")):
        save_png(raster_mark(g, size), ios / "ChalkMark.imageset" / name)
    save_png(raster_mark(g, 512), mac / "ChalkMark.png")

    subprocess.run([sys.executable, str(ROOT / "mac/make-icon.py")], check=True)

    print("wrote the Liquid Glass icon, fallbacks, marks and web icons")


if __name__ == "__main__":
    main()
