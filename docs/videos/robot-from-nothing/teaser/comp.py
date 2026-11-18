#!/usr/bin/env python3
"""Cut the text-free teaser from the photoreal passes.

  python3 comp.py <shots_dir> <out_frames_dir>
  ffmpeg -framerate 30 -i out/f_%05d.png -c:v libx264 -pix_fmt yuv420p -crf 18 teaser.mp4

build-up (pr_frames_assemble) -> dissolve -> walk, run, stop, push in on the
knee actuator as its covers come off (pr_frames_walk) -> hold -> fade out.
No titles, no captions: every frame is vcad-render --photoreal. Silent; sound
goes in the edit. (The earlier carded cut lives in git history.)
"""
import os, sys
from PIL import Image

shots, out = sys.argv[1:3]
os.makedirs(out, exist_ok=True)
W, H, FPS = 1920, 1080, 30
XF, FADE, HOLD = 15, 20, 45  # dissolve, fade in/out, end hold (frames)
n = 0


def frames(name):
    d = os.path.join(shots, name)
    return [os.path.join(d, f) for f in sorted(os.listdir(d)) if f.endswith('.png')]


def load(path):
    im = Image.open(path).convert('RGB')
    if im.size != (W, H):  # oversized pass: centre crop (fixed camera, robot centred)
        x0, y0 = (im.size[0] - W) // 2, (im.size[1] - H) // 2
        im = im.crop((x0, y0, x0 + W, y0 + H))
    return im


def emit(im):
    global n
    im.save(os.path.join(out, f'f_{n:05d}.png'))
    n += 1


black = Image.new('RGB', (W, H), 'black')
a, b = frames('pr_frames_assemble'), frames('pr_frames_walk')
seq = [('a', p) for p in a[:-XF]] + [('x', k) for k in range(XF)] + [('b', p) for p in b[XF:]]
seq += [('b', b[-1])] * HOLD
total = len(seq)
for i, (kind, v) in enumerate(seq):
    if kind == 'x':
        im = Image.blend(load(a[len(a) - XF + v]), load(b[v]), (v + 1) / (XF + 1))
    else:
        im = load(v)
    k = min(i, total - 1 - i)
    if k < FADE:
        im = Image.blend(black, im, k / FADE)
    emit(im)
print(f'{n} frames, {n / FPS:.1f} s')
