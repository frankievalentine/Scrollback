#!/usr/bin/env python3
"""Makes the heading fonts in crates/app/assets/fonts from Geist and Geist Pixel.

GPUI cannot set letter spacing, so the tight spacing the headings are drawn
with is built into our own copies: every glyph's advance is made narrower.
The copies are renamed so they are never confused with an installed Geist.

    pip install fonttools brotli
    scripts/tighten-fonts.py FOLDER

FOLDER holds Geist-Regular.woff2, Geist-Medium.woff2 and
GeistPixel-Square.woff2 from the `geist` package on npm (1.10.0 was used).
Both families are under the SIL Open Font License; see OFL.txt beside the
fonts.
"""

import sys
from pathlib import Path

from fontTools.ttLib import TTFont

# Source file, family, style, and what to take off each advance, in
# thousandths of the type size.
FONTS = [
    ("Geist-Regular", "Geist Tight", "Regular", 50),
    ("Geist-Medium", "Geist Tight", "Medium", 25),
    ("GeistPixel-Square", "Geist Pixel Tight", "Regular", 70),
]

out = Path(__file__).resolve().parent.parent / "crates/app/assets/fonts"
for source, family, style, tighten in FONTS:
    font = TTFont(Path(sys.argv[1]) / f"{source}.woff2")
    font.flavor = None
    assert font["head"].unitsPerEm == 1000
    metrics = font["hmtx"].metrics
    for glyph, (advance, left) in metrics.items():
        # Combining marks take no room of their own, and stay that way.
        if advance:
            metrics[glyph] = (max(advance - tighten, 0), left)
    font["hhea"].advanceWidthMax = max(advance for advance, _ in metrics.values())

    names = font["name"]
    postscript = f"{family.replace(' ', '')}-{style}"
    ribbi = style == "Regular"
    for record in [r for r in names.names if r.nameID in (16, 17, 21, 22, 25)]:
        names.names.remove(record)
    for name_id, value in {
        1: family if ribbi else f"{family} {style}",
        2: "Regular",
        3: f"Scrollback;{postscript}",
        4: f"{family} {style}",
        6: postscript,
        **({} if ribbi else {16: family, 17: style}),
    }.items():
        names.setName(value, name_id, 3, 1, 0x409)
        names.setName(value, name_id, 1, 0, 0)
    font.save(out / f"{postscript}.ttf")
    print(f"{postscript}.ttf")
