#!/usr/bin/env python3
"""Draw the Chalk app icon from the shipped ChalkMark.png.

The mark is the same transparent 512 px artwork the app loads in its header, so
the dock icon, About window and in-app brand never drift apart.
"""
import os
import subprocess
import tempfile

from PIL import Image, ImageDraw, ImageFilter

S = 1024
BG = (11, 12, 13, 255)

here = os.path.dirname(os.path.abspath(__file__))
mark_path = os.path.join(here, "Chalk", "ChalkMark.png")
out = os.path.join(here, "Chalk", "AppIcon.icns")

# A dark rounded tile with the faintest mint/lilac wash.
img = Image.new("RGBA", (S, S), (0, 0, 0, 0))
tile = Image.new("RGBA", (S, S), (0, 0, 0, 0))
td = ImageDraw.Draw(tile)
td.rounded_rectangle((44, 44, S - 44, S - 44), radius=228, fill=BG)

glow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
gd = ImageDraw.Draw(glow)
gd.ellipse((520, 70, 1110, 660), fill=(143, 203, 180, 30))
gd.ellipse((10, 510, 570, 1070), fill=(180, 168, 224, 22))
glow = glow.filter(ImageFilter.GaussianBlur(115))
tile.alpha_composite(glow)

mask = Image.new("L", (S, S), 0)
ImageDraw.Draw(mask).rounded_rectangle((44, 44, S - 44, S - 44), radius=228, fill=255)
tile.putalpha(mask)
img.alpha_composite(tile)

# The real mark, cropped to its drawn bounds and centred on the tile.
mark = Image.open(mark_path).convert("RGBA")
mark = mark.crop(mark.getbbox())
target_height = 612
scale = target_height / mark.height
mark = mark.resize(
    (max(1, round(mark.width * scale)), target_height),
    Image.LANCZOS,
)
img.alpha_composite(
    mark,
    ((S - mark.width) // 2, (S - mark.height) // 2 + 4),
)

# A hairline border keeps the tile crisp on light and dark desktops.
border = Image.new("RGBA", (S, S), (0, 0, 0, 0))
ImageDraw.Draw(border).rounded_rectangle(
    (44, 44, S - 44, S - 44), radius=228, outline=(255, 255, 255, 22), width=2
)
img.alpha_composite(border)

with tempfile.TemporaryDirectory() as tmp:
    iconset = os.path.join(tmp, "AppIcon.iconset")
    os.makedirs(iconset)
    for size in (16, 32, 64, 128, 256, 512, 1024):
        resized = img.resize((size, size), Image.LANCZOS)
        resized.save(os.path.join(iconset, f"icon_{size}x{size}.png"))
        if size <= 512:
            resized2 = img.resize((size * 2, size * 2), Image.LANCZOS)
            resized2.save(os.path.join(iconset, f"icon_{size}x{size}@2x.png"))
    subprocess.run(["iconutil", "-c", "icns", iconset, "-o", out], check=True)

print(out)
