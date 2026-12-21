#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Draw the ShackHub icon (the tray icon's design: three fader knobs on the
accent colour) and write it for the installers: PNG, Windows .ico and
macOS .icns. Run from the repository root: python3 tools/make_icons.py"""
from PIL import Image, ImageDraw

ACCENT, INK, WHITE = (0xF0, 0xA3, 0x30, 255), (0x1A, 0x12, 0x04, 255), (255, 255, 255, 255)


def draw(size: int) -> Image.Image:
    s = 4  # draw larger, then scale down for smooth edges
    n = size * s
    u = n / 32  # the tray icon's 32-pixel grid
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle([0, 0, n - 1, n - 1], radius=7 * u, fill=ACCENT)
    for x, knob in [(9, 20), (16, 11), (23, 16)]:
        d.rectangle([(x - 1) * u, 6 * u, (x + 1) * u, 26 * u], fill=INK)
        d.rounded_rectangle([(x - 3) * u, (knob - 2) * u, (x + 3) * u, (knob + 2) * u], radius=u, fill=WHITE)
    return img.resize((size, size), Image.LANCZOS)


big = draw(1024)
big.save("packaging/icons/shackhub.png")
draw(256).save("packaging/icons/shackhub-256.png")
big.save("packaging/icons/shackhub.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
big.save("packaging/icons/shackhub.icns")
print("icons written to packaging/icons/")
