"""Min-feature check: buffer engrave centerlines by half the V cut width, report tiny enclosed islands."""
import re, sys
from shapely.geometry import LineString, Polygon
from shapely.ops import unary_union
W = float(sys.argv[1]) if len(sys.argv) > 1 else 0.55
src = open(sys.argv[2] if len(sys.argv) > 2 else "ornament.svg").read()
g = src.split('id="engrave-lines"')[1].split("</g>")[0]
ls = []
for d in re.findall(r'd="([^"]+)"', g):
    pts = [tuple(map(float, p.split(","))) for p in re.findall(r"-?[\d.]+,-?[\d.]+", d)]
    if len(pts) > 1: ls.append(LineString(pts))
cut = unary_union([l.buffer(W / 2) for l in ls])
isl = sorted(Polygon(i).area for p in getattr(cut, "geoms", [cut]) for i in p.interiors)
print(f"polylines {len(ls)}; islands <0.1mm2: {sum(a<0.1 for a in isl)}, 0.1-1mm2: {sum(0.1<=a<1 for a in isl)}; smallest {[round(a,3) for a in isl[:6]]}")

# material narrower than W between cuts (inside the ring): uncut area that a W-wide ridge can't hold
from shapely.geometry import Point
tgrp = re.search(r'id="engrave-(?:pocket|vcarve)-text"[^>]*>(.*?)</g>', src, re.S).group(1)
txt = []
for d in re.findall(r'd="([^"]+)"', tgrp):
    g = None
    for chunk in re.split(r"(?=M)", d):
        pts = [tuple(map(float, p.split(","))) for p in re.findall(r"-?[\d.]+,-?[\d.]+", chunk)]
        if len(pts) > 2:
            pg = Polygon(pts).buffer(0); g = pg if g is None else g.symmetric_difference(pg)
    if g is not None: txt.append(g)
allcut = unary_union([cut] + txt)
comps = list(getattr(allcut, "geoms", [allcut]))
pure_text = [not c.intersects(cut) for c in comps]
close = []; intra = 0
for i in range(len(comps)):
    for j in range(i + 1, len(comps)):
        d = comps[i].distance(comps[j])
        if d < W - 1e-6 and pure_text[i] and pure_text[j]:
            intra += 1; continue
        if d < W - 1e-6:
            p = comps[i].centroid if comps[i].area < comps[j].area else comps[j].centroid
            close.append((round(d, 2), round(p.x, 1), round(p.y, 1), [tuple(round(v, 1) for v in c.bounds) for c in (comps[i], comps[j])]))
close.sort()
print(f"separate cut features closer than {W} mm: {len(close)}  (gap, near x,y svg): {close[:8]}")
print(f"(text-internal slivers < {W} mm between pieces of the same lettering, ignored: {intra})")
