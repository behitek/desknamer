#!/usr/bin/env python3
"""Assemble screencast frames into a GIF (README-inline) + MP4 (HD).

Usage: python3 assemble.py <frames-dir> <out-gif> <out-mp4-frames-dir>
"""
import json
import sys
from pathlib import Path

from PIL import Image

SRC = Path(sys.argv[1])
GIF_OUT = Path(sys.argv[2])
MP4_FRAMES = Path(sys.argv[3])

FPS = 12
WIDTH = 820  # px

frames = sorted(SRC.glob("f*.png"))
if not frames:
    sys.exit("no frames")
ts = json.loads((SRC / "timestamps.json").read_text())
assert len(ts) == len(frames), "frame/timestamp mismatch"

# Resample to a fixed fps grid by nearest timestamp.
t0, t1 = ts[0], ts[-1]
dur = (t1 - t0) / 1000.0
n_out = max(1, int(dur * FPS))
print(f"{len(frames)} screencast frames over {dur:.2f}s -> {n_out} output frames @ {FPS}fps")

MP4_FRAMES.mkdir(parents=True, exist_ok=True)
imgs = []
for i in range(n_out):
    target = t0 + (i / FPS) * 1000.0
    # nearest frame index
    lo, hi = 0, len(ts) - 1
    while lo < hi:
        mid = (lo + hi) // 2
        if ts[mid] < target:
            lo = mid + 1
        else:
            hi = mid
    idx = lo
    if idx > 0 and abs(ts[idx - 1] - target) < abs(ts[idx] - target):
        idx = idx - 1
    img = Image.open(frames[idx]).convert("RGB")
    # scale to WIDTH, keep aspect, even height for mp4
    ratio = WIDTH / img.width
    h = int(round(img.height * ratio))
    h -= h % 2
    img = img.resize((WIDTH, h), Image.LANCZOS)
    img.save(MP4_FRAMES / f"o{i:05d}.png")
    imgs.append(img)

# GIF: adaptive palette, infinite loop
gif_imgs = [im.convert("P", palette=Image.ADAPTIVE, colors=255) for im in imgs]
gif_imgs[0].save(
    GIF_OUT,
    save_all=True,
    append_images=gif_imgs[1:],
    duration=int(1000 / FPS),
    loop=0,
    optimize=True,
)
size_mb = GIF_OUT.stat().st_size / 1e6
print(f"GIF: {GIF_OUT} ({size_mb:.2f} MB, {len(gif_imgs)} frames, {WIDTH}px wide)")
