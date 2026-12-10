"""1 mm flat-endmill engrave for the flat1mm design variant.

Writes flat1mm/gcode/01_engrave_flat1mm.nc. Hole + profile reuse ../gcode/02_hole_endmill.nc and
../gcode/03_profile_endmill.nc (same outline, same WCS) -- copied next to it for convenience.
WCS: X0 Y0 = stock FRONT-LEFT corner, Z0 = stock TOP. Run: ../.venv/bin/python make_gcode_flat.py
"""
import math, re, os, shutil
from shapely.geometry import Polygon, LineString
from shapely.ops import unary_union

HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "gcode"); os.makedirs(OUT, exist_ok=True)
SVG = open(os.path.join(HERE, "ornament.svg")).read()
STOCK = 101.6
vb = list(map(float, re.search(r'viewBox="([^"]+)"', SVG).group(1).split()))
OX, OY = -vb[0], vb[1] + STOCK
def T(x, y): return (x + OX, OY - y)

SAFE_Z, DEPTH, FEED, PLUNGE = 5.0, 0.6, 500, 100
TOOL_R, STEPOVER = 0.5, 0.4      # 40 % stepover for text pockets

def f3(v): return f"{v:.3f}".rstrip("0").rstrip(".") if abs(v) > 1e-9 else "0"
def group(gid): return SVG.split(f'id="{gid}"')[1].split("</g>")[0]
def subpaths(d):
    for chunk in re.split(r"(?=M)", d):
        pts = [tuple(map(float, p.split(","))) for p in re.findall(r"-?[\d.]+,-?[\d.]+", chunk)]
        if pts: yield pts

# centerline strokes
paths = []
for d in re.findall(r'd="([^"]+)"', group("engrave-lines")):
    for pts in subpaths(d):
        if len(pts) > 1:
            paths.append(list(LineString([T(*p) for p in pts]).simplify(0.01).coords))

# text pockets: the SVG already holds the region the 1 mm tool can clear (opening by r=0.5),
# so the tool-centre region is that region eroded by 0.5; cut its boundary, then rings inward.
geoms = []
for d in re.findall(r'd="([^"]+)"', group("engrave-pocket-text")):
    g = None
    for pts in subpaths(d):
        if len(pts) > 2:
            pg = Polygon([T(*p) for p in pts]).buffer(0)
            g = pg if g is None else g.symmetric_difference(pg)
    if g is not None: geoms.append(g)
TEXT = unary_union(geoms)
centre = TEXT.buffer(-TOOL_R + 0.005, join_style=1)   # +5 um so exactly-1 mm strokes keep a path
pocket = []
k = 0
while True:
    region = centre.buffer(-k * STEPOVER, join_style=1) if k else centre
    if region.is_empty: break
    for poly in getattr(region, "geoms", [region]):
        for ring in [poly.exterior, *poly.interiors]:
            c = list(ring.simplify(0.01).coords)
            if len(c) > 2: pocket.append(c)
    k += 1
# strokes exactly ~1 mm wide erode to slivers; their ring traces the stroke centreline: fine.

def nn(ps, cur):
    rem, out = list(ps), []
    while rem:
        best = min(range(len(rem)), key=lambda i: min(math.dist(rem[i][0], cur), math.dist(rem[i][-1], cur) if rem[i][0] != rem[i][-1] else 1e9))
        p = rem.pop(best)
        if p[0] != p[-1] and math.dist(p[-1], cur) < math.dist(p[0], cur): p = p[::-1]
        out.append(p); cur = p[-1]
    return out

order = nn(paths + pocket, T(0, 0))
g = ["( 01_engrave_flat1mm.nc )",
     "( TOOL: 1.0 mm 2-flute FLAT endmill (AnoleX set). Engrave lines + pocket text, single pass Z-0.6 )",
     "( WCS: X0 Y0 = stock FRONT-LEFT corner, Z0 = stock TOP surface. Stock 101.6 x 101.6 x 3.175 MDF )",
     f"( Disc centre at X{OX:.3f} Y{OY:.3f}. F{FEED} plunge F{PLUNGE}. Run FIRST, then 02 hole, then 03 profile )",
     "G21 G90 G17 G94", f"G0 Z{SAFE_Z:.1f}", "M3 S10000 ( $30=10000 on this machine; router speed set by its dial )",
     "G4 P3 ( spindle spin-up: P is SECONDS on Grbl )"]
for p in order:
    g += [f"G0 Z{SAFE_Z:.1f}", f"G0 X{f3(p[0][0])} Y{f3(p[0][1])}", "G0 Z0.5", f"G1 Z{f3(-DEPTH)} F{PLUNGE}", f"G1 F{FEED}"]
    g += [f"G1 X{f3(x)} Y{f3(y)}" for x, y in p[1:]]
g += [f"G0 Z{SAFE_Z:.1f}", "M5", "G0 X5 Y95 ( park back-left )", "M30"]
open(os.path.join(OUT, "01_engrave_flat1mm.nc"), "w").write("\n".join(g) + "\n")
for f in ("02_hole_endmill.nc", "03_profile_endmill.nc"):
    shutil.copy(os.path.join(HERE, "..", "gcode", f), os.path.join(OUT, f))
print(f"strokes {len(paths)}, pocket rings {len(pocket)}, lines {len(g)}")
