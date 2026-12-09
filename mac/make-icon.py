#!/usr/bin/env python3
"""Build mac/Chalk/AppIcon.icns, the pre-Liquid-Glass fallback, from design/AppIcon.icon.

macOS 26 and newer draw the real Liquid Glass icon from the Assets.car that build.sh
compiles out of the same .icon with actool. This .icns is only what older macOS, and
builds made without Xcode 26+, show, so it is rendered by ictool (Icon Composer's
command line renderer) from that one document. Edit the icon in design/, not here.

    python3 mac/make-icon.py        # needs Xcode 26+ and iconutil, no Pillow
"""
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
ICON = ROOT / "design" / "AppIcon.icon"
OUT = ROOT / "mac" / "Chalk" / "AppIcon.icns"
ICTOOL = ("/Applications/Xcode.app/Contents/Applications/Icon Composer.app"
          "/Contents/Executables/ictool")

# iconset file name -> pixel size
NAMES = {
    "icon_16x16.png": 16, "icon_16x16@2x.png": 32,
    "icon_32x32.png": 32, "icon_32x32@2x.png": 64,
    "icon_128x128.png": 128, "icon_128x128@2x.png": 256,
    "icon_256x256.png": 256, "icon_256x256@2x.png": 512,
    "icon_512x512.png": 512, "icon_512x512@2x.png": 1024,
}

if not Path(ICTOOL).exists():
    sys.exit("ictool not found: install Xcode 26 or newer.")

with tempfile.TemporaryDirectory() as tmp:
    iconset = Path(tmp) / "AppIcon.iconset"
    iconset.mkdir()
    rendered = {}
    for size in sorted(set(NAMES.values())):
        png = Path(tmp) / f"{size}.png"
        subprocess.run(
            [ICTOOL, str(ICON), "--export-image", "--output-file", str(png),
             "--platform", "macOS", "--rendition", "Default",
             "--width", str(size), "--height", str(size), "--scale", "1",
             "--design-generation", "26"],
            check=True, capture_output=True)
        rendered[size] = png
    for name, size in NAMES.items():
        shutil.copy(rendered[size], iconset / name)
    subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(OUT)], check=True)

print(OUT)
