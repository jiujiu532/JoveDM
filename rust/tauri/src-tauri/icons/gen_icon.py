# -*- coding: utf-8 -*-
"""Generate JoveDM app icon: mint plate + letter D.

All sizes downsample from a 512px master so the D stays a single
connected glyph in the 16px title-bar ICO layer.
"""
from __future__ import annotations

import os
from PIL import Image, ImageDraw, ImageFont

HERE = os.path.dirname(os.path.abspath(__file__))
BG = (251, 254, 252, 255)
SOFT = (216, 240, 230, 255)
ACCENT = (31, 138, 112, 255)
MASTER = 512


def font_path() -> str:
    for path in (
        r"C:\Windows\Fonts\segoeuib.ttf",
        r"C:\Windows\Fonts\calibrib.ttf",
        r"C:\Windows\Fonts\arialbd.ttf",
    ):
        if os.path.exists(path):
            return path
    raise FileNotFoundError("no bold sans font")


def make_master() -> Image.Image:
    img = Image.new("RGBA", (MASTER, MASTER), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    pad = MASTER // 28
    d.rounded_rectangle(
        [pad, pad, MASTER - 1 - pad, MASTER - 1 - pad],
        radius=int(MASTER * 0.24),
        fill=SOFT,
    )
    inset = int(MASTER * 0.08)
    d.rounded_rectangle(
        [inset, inset, MASTER - 1 - inset, MASTER - 1 - inset],
        radius=int(MASTER * 0.18),
        fill=BG,
    )
    font = ImageFont.truetype(font_path(), int(MASTER * 0.56))
    text = "D"
    # 字形墨迹框几何居中（不再人为上移，避免任务栏图标里 D 偏高）
    ink = font.getbbox(text)
    tw, th = ink[2] - ink[0], ink[3] - ink[1]
    x = (MASTER - tw) / 2 - ink[0]
    y = (MASTER - th) / 2 - ink[1]
    d.text((x, y), text, font=font, fill=ACCENT)
    return img


def main() -> None:
    master = make_master()
    sizes = (16, 24, 32, 48, 64, 128, 256)
    images = {
        s: master.resize((s, s), Image.Resampling.LANCZOS) for s in sizes
    }
    for s in (16, 32, 128, 256):
        images[s].save(os.path.join(HERE, f"{s}x{s}.png"))
    # ICO 各层独立写入，避免 16px 再走一次几何描边
    images[256].save(
        os.path.join(HERE, "icon.ico"),
        format="ICO",
        append_images=[images[s] for s in (128, 64, 48, 32, 24, 16)],
        sizes=[(s, s) for s in (256, 128, 64, 48, 32, 24, 16)],
    )
    print("wrote", HERE)


if __name__ == "__main__":
    main()
