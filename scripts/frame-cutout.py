"""Split the skin's frame art into a plain frame plus ornament sprites.

The window chrome (crates/gui/src/chrome.rs) pushes the frame's eagles,
crest and corner knots outward so they hang past the app body. For that the
ornaments must be separate images, and the frame must have plain rail and
leather where they used to be. This script derives both from the original
frame art (which had the ornaments painted in):

    git show d6a07dc:assets/skin/frame.png    # the original art

usage (needs numpy, pillow, scipy; dev only, nothing ships):

    python3 scripts/frame-cutout.py <original-frame.png> <outdir>

It writes <outdir>/frame-clean.png (becomes assets/skin/frame.png),
<outdir>/orn-<name>.png (assets/skin/parts/) and <outdir>/mask-<name>.png
(for inspection), and prints each sprite's placement in frame pixels: copy
those into `skin::ornament::ALL` (a unit test checks the sizes).

How: under each ornament the rail is rebuilt from a plain span of the same
rail (mitred at the corners) and the leather from a plain patch. The
difference to the original, plus color cues (gold and sapphire are
saturated, rail and leather are grey), gives the ornament mask. Each sprite
gets a feathered edge over a soft baked drop shadow, so it reads on any
desktop behind the transparent window margin.
"""
import sys

import numpy as np
from PIL import Image
from scipy import ndimage as ndi

src, out = sys.argv[1], sys.argv[2]
im = np.asarray(Image.open(src).convert("RGBA")).astype(np.float32)
H, W = im.shape[:2]

# Band depths (frame px) of the outer edge + stone rail + gold pinstripe.
TOP_B, LEFT_B, BOT_B, RIGHT_B = 37, 32, 37, 33


def recon_pixel_map(x0, y0, x1, y1, rail_src, leather_off):
    """Rebuild box [x0,x1)x[y0,y1) from plain rail spans and plain leather.
    rail_src(x, y) -> (sx, sy), or None for leather."""
    out_px = np.zeros((y1 - y0, x1 - x0, 4), np.float32)
    dx, dy = leather_off
    for y in range(y0, y1):
        for x in range(x0, x1):
            s = rail_src(x, y)
            if s is None:
                s = (x + dx, y + dy)
            out_px[y - y0, x - x0] = im[s[1], s[0]]
    return out_px


def rail_src_factory(top_x, bot_x, left_y, right_y):
    """top_x(x) -> sx on a plain top-rail span, etc. None = side absent."""

    def f(x, y):
        dt, db, dl, dr = y, H - 1 - y, x, W - 1 - x
        cands = []
        if top_x is not None and dt < TOP_B:
            cands.append((dt / TOP_B, (top_x(x), y)))
        if bot_x is not None and db < BOT_B:
            cands.append((db / BOT_B, (bot_x(x), y)))
        if left_y is not None and dl < LEFT_B:
            cands.append((dl / LEFT_B, (x, left_y(y))))
        if right_y is not None and dr < RIGHT_B:
            cands.append((dr / RIGHT_B, (x, right_y(y))))
        if not cands:
            return None
        # mitre: the side whose normalized depth is smallest wins
        return min(cands, key=lambda c: c[0])[1]

    return f


# name: search box, rail sources, leather source offset
ORN = {
    "eagle-left": ((0, 0, 172, 205),
                   rail_src_factory(lambda x: 240 + x, None, lambda y: 300 + y, None),
                   (400, 300)),
    "eagle-right": ((1364, 0, 1536, 205),
                    rail_src_factory(lambda x: x - 400, None, None, lambda y: 300 + y),
                    (-400, 300)),
    "crest": ((636, 0, 900, 64),
              rail_src_factory(lambda x: x - 400, None, None, None),
              (0, 300)),
    "knot-left": ((0, 900, 135, 1024),
                  rail_src_factory(None, lambda x: x + 200, lambda y: y - 400, None),
                  (400, -400)),
    "knot-right": ((1400, 900, 1536, 1024),
                   rail_src_factory(None, lambda x: x - 400, None, lambda y: y - 400),
                   (-400, -400)),
}


def keep_big(m, frac=0.05):
    lab, n = ndi.label(m)
    if not n:
        return m
    sizes = ndi.sum(m, lab, range(1, n + 1))
    keep = [i + 1 for i, s in enumerate(sizes) if s >= frac * sizes.max()]
    return np.isin(lab, keep)


def drop_small(m, min_px):
    lab, n = ndi.label(m)
    if not n:
        return m
    sizes = ndi.sum(m, lab, range(1, n + 1))
    keep = [i + 1 for i, s in enumerate(sizes) if s >= min_px]
    return np.isin(lab, keep)


clean = im.copy()
for name, (box, rsrc, loff) in ORN.items():
    x0, y0, x1, y1 = box
    orig = im[y0:y1, x0:x1]
    rec = recon_pixel_map(x0, y0, x1, y1, rsrc, loff)
    a = ndi.gaussian_filter(orig[..., :3], (2.0, 2.0, 0))
    b = ndi.gaussian_filter(rec[..., :3], (2.0, 2.0, 0))
    diff = np.abs(a - b).sum(axis=2)
    rgb = orig[..., :3]
    sat = rgb.max(axis=2) - rgb.min(axis=2)
    lum = rgb.mean(axis=2)
    # which pixels lie in the edge band (rail + pinstripe) vs on leather
    yy, xx = np.mgrid[y0:y1, x0:x1]
    band = (yy < TOP_B) | (yy >= H - BOT_B) | (xx < LEFT_B) | (xx >= W - RIGHT_B)
    lum_b = ndi.gaussian_filter(lum, 1.0)
    on_leather = (~band) & (lum_b > 40)
    m = (diff > 70) | ((sat > 60) & (diff > 25)) | on_leather
    m = ndi.binary_closing(m, iterations=3)
    m = ndi.binary_fill_holes(m)
    m = ndi.binary_opening(m, iterations=2)
    m = keep_big(m)
    m = ndi.binary_fill_holes(ndi.binary_closing(m, iterations=5))
    # trim rail fringe: band pixels that match the rebuilt rail closely
    m &= ~(band & (diff < 45) & (sat < 60))
    m = ndi.binary_opening(m, iterations=2)
    m = keep_big(m, frac=0.5)
    m = ndi.binary_fill_holes(m)

    # sprite: the solid metal (no leather chunks)
    core = m & ((lum_b > 30) | (sat > 40))
    core = ndi.binary_closing(core, iterations=2)
    core = ndi.binary_fill_holes(core)
    core = ndi.binary_opening(core, iterations=1)
    # rail chips: thin grey slivers inside the edge band. A harder opening
    # there drops them; gold (saturated) pixels in the band always stay.
    # The side rails get a gentler pass: the eagles' long tail feathers run
    # down inside them and must not be cut.
    hband = (yy < TOP_B) | (yy >= H - BOT_B)
    vband = band & ~hband
    wide = ndi.binary_opening(core, structure=np.ones((3, 3)), iterations=4)
    soft = ndi.binary_opening(core, structure=np.ones((3, 3)), iterations=1)
    gold = core & (ndi.gaussian_filter(sat, 1.0) > 55)
    core = (core & ~band) | (wide & hband) | (soft & vband) | (gold & band)
    core = ndi.binary_opening(core, iterations=1)
    core = drop_small(core, 250)
    core = keep_big(core, frac=0.04)
    core = ndi.binary_fill_holes(core)

    # feathered metal over a soft drop shadow (straight alpha out)
    calpha = np.clip(ndi.gaussian_filter(core.astype(np.float32), 0.7) * 1.2, 0, 1)
    pad = 10
    ch, cw = core.shape
    shadow = np.zeros((ch + 2 * pad, cw + 2 * pad), np.float32)
    shadow[pad + 2:pad + 2 + ch, pad + 1:pad + 1 + cw] = core
    shadow = ndi.gaussian_filter(shadow, 3.0) * 0.7
    a_core = np.zeros_like(shadow)
    a_core[pad:pad + ch, pad:pad + cw] = calpha
    rgb_p = np.zeros((ch + 2 * pad, cw + 2 * pad, 3), np.float32)
    rgb_p[pad:pad + ch, pad:pad + cw] = orig[..., :3]
    out_a = a_core + shadow * (1 - a_core)
    out_rgb = np.where(out_a[..., None] > 0,
                       rgb_p * (a_core / np.maximum(out_a, 1e-6))[..., None], 0)

    # clean frame: replace a wide zone, feathered, so neither a ghost rim
    # nor the ornament's cast shadow on the leather remains
    zone = ndi.binary_dilation(m, iterations=14).astype(np.float32)
    zone = np.clip(ndi.gaussian_filter(zone, 3.0) * 1.3, 0, 1)[..., None]
    clean[y0:y1, x0:x1] = orig * (1 - zone) + rec * zone

    ys, xs = np.nonzero(out_a > 0.02)
    by0, by1, bx0, bx1 = ys.min(), ys.max() + 1, xs.min(), xs.max() + 1
    spr = np.zeros((by1 - by0, bx1 - bx0, 4), np.float32)
    spr[..., :3] = out_rgb[by0:by1, bx0:bx1]
    spr[..., 3] = out_a[by0:by1, bx0:bx1] * 255
    Image.fromarray(spr.clip(0, 255).astype(np.uint8), "RGBA").save(f"{out}/orn-{name}.png")
    Image.fromarray((core * 255).astype(np.uint8)).save(f"{out}/mask-{name}.png")
    # placement in frame px (the sprite canvas carries `pad` px of shadow)
    print(f"{name}: at=[{x0 + bx0 - pad}, {y0 + by0 - pad}] size=[{bx1 - bx0}, {by1 - by0}]")

Image.fromarray(clean.clip(0, 255).astype(np.uint8), "RGBA").save(f"{out}/frame-clean.png")
