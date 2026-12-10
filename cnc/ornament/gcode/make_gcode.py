"""Generate G-code for the ornament from ../ornament.svg.

Machine frame: X right, Y away from operator. WCS origin = stock FRONT-LEFT corner, Z0 = stock TOP.
SVG frame: origin = disc centre, +y down. Mapping: X = x + 50.8 ; Y = (vb_y + 101.6) - y.
Run: ../.venv/bin/python make_gcode.py
"""
import math, re, os
from shapely.geometry import Polygon, Point, LineString
from shapely.ops import unary_union

HERE = os.path.dirname(os.path.abspath(__file__))
SVG = open(os.path.join(HERE, "..", "ornament.svg")).read()

STOCK = 101.6
vb = list(map(float, re.search(r'viewBox="([^"]+)"', SVG).group(1).split()))
OX, OY = -vb[0], vb[1] + STOCK          # X = x + OX ; Y = OY - y
def T(x, y): return (x + OX, OY - y)

SAFE_Z = 5.0
RAPID_EST = 3000.0  # mm/min, for time estimates only

# ---- part geometry (must match make_ornament.py) ----
R_DISC, TAB_C, TAB_R, HOLE_R, R_RING = 42.5, -43.6, 5.4, 2.0, 39.3
CX, CY = T(0, 0)
TX, TY = T(0, TAB_C)
PART = unary_union([Point(CX, CY).buffer(R_DISC, 256), Point(TX, TY).buffer(TAB_R, 128)])

def header(name, tool, notes):
    return [f"( {name} )",
            f"( TOOL: {tool} )",
            "( WCS: X0 Y0 = stock FRONT-LEFT corner, Z0 = stock TOP surface. Stock 101.6 x 101.6 x 3.175 MDF )",
            f"( Disc centre at X{CX:.3f} Y{CY:.3f}; hang hole at X{TX:.3f} Y{TY:.3f} )",
            *[f"( {n} )" for n in notes],
            "G21 G90 G17 G94", f"G0 Z{SAFE_Z:.1f}", "M3 S10000", "G4 P3 ( spindle spin-up: P is SECONDS on Grbl )"]

def footer():
    return [f"G0 Z{SAFE_Z:.1f}", "M5", "G0 X5 Y95 ( park back-left, away from part )", "M30"]

def f3(v): return f"{v:.3f}".rstrip("0").rstrip(".") if abs(v) > 1e-9 else "0"

def nn_order(paths, start=(0.0, 0.0), closed_ok=True):
    """Nearest-neighbour ordering; open paths may be reversed."""
    rem = list(paths); out = []; cur = start
    while rem:
        best, bi, rev = 1e18, 0, False
        for i, p in enumerate(rem):
            d0 = (p[0][0] - cur[0]) ** 2 + (p[0][1] - cur[1]) ** 2
            if d0 < best: best, bi, rev = d0, i, False
            d1 = (p[-1][0] - cur[0]) ** 2 + (p[-1][1] - cur[1]) ** 2
            if d1 < best and p[0] != p[-1]: best, bi, rev = d1, i, True
        p = rem.pop(bi)
        if rev: p = p[::-1]
        out.append(p); cur = p[-1]
    return out

def emit_paths(g, paths, feed, plunge):
    """paths: list of [(x,y,z), ...] in machine coords."""
    for p in paths:
        x, y, z = p[0]
        g.append(f"G0 Z{SAFE_Z:.1f}")
        g.append(f"G0 X{f3(x)} Y{f3(y)}")
        g.append("G0 Z0.5")
        g.append(f"G1 Z{f3(z)} F{plunge:.0f}")
        g.append(f"G1 F{feed:.0f}")
        lz = z
        for x, y, z in p[1:]:
            s = f"G1 X{f3(x)} Y{f3(y)}"
            if abs(z - lz) > 1e-6: s += f" Z{f3(z)}"
            g.append(s); lz = z
    g.append(f"G0 Z{SAFE_Z:.1f}")

# ---------------- 01 V-bit engrave ----------------
def svg_group(gid):
    return SVG.split(f'id="{gid}"')[1].split("</g>")[0]

def parse_subpaths(d):
    subs = []
    for chunk in re.split(r"(?=M)", d):
        pts = [tuple(map(float, p.split(","))) for p in re.findall(r"-?[\d.]+,-?[\d.]+", chunk)]
        if pts: subs.append((pts, "Z" in chunk))
    return subs

ENGRAVE_DEPTH = 0.45
V_HALF = math.radians(30)        # 60 deg included
V_CAP = 1.0                       # max V-carve depth
lines = []
for d in re.findall(r'd="([^"]+)"', svg_group("engrave-lines")):
    for pts, _ in parse_subpaths(d):
        if len(pts) > 1:
            ls = LineString([T(*p) for p in pts]).simplify(0.01)
            lines.append([(x, y, -ENGRAVE_DEPTH) for x, y in ls.coords])

# text: rebuild filled regions (even-odd), then offset-inward V-carve
text_geoms = []
for d in re.findall(r'd="([^"]+)"', svg_group("engrave-vcarve-text")):
    g = None
    for pts, _ in parse_subpaths(d):
        if len(pts) > 2:
            pg = Polygon([T(*p) for p in pts]).buffer(0)
            g = pg if g is None else g.symmetric_difference(pg)
    if g is not None: text_geoms.append(g)
TEXT = unary_union(text_geoms)

STEP = 0.07                      # inward offset step (residual ridge <= STEP/tan30 = 0.12 mm)
d_cap = V_CAP * math.tan(V_HALF) # 0.577 mm: offset at which depth hits the cap
vpaths = []
k = 0
while True:
    d = 0.02 + k * STEP if 0.02 + k * STEP < d_cap else d_cap + (0.02 + k * STEP - d_cap) * 4.0
    # beyond the cap, flat-bottom clearing at V_CAP with wider steps (V cuts 2*d_cap wide there)
    z = -min(V_CAP, d / math.tan(V_HALF))
    inner = TEXT.buffer(-d, join_style=1)
    if inner.is_empty: break
    for poly in getattr(inner, "geoms", [inner]):
        for ring in [poly.exterior, *poly.interiors]:
            ring = ring.simplify(0.01)
            c = list(ring.coords)
            if len(c) > 2:
                vpaths.append([(x, y, z) for x, y in c])
    k += 1
    if k > 200: break
# deepest point: medial-axis touch-up -- for each collapsed region the final ring
# leaves at most a ~0.12 mm ridge; good enough in MDF.

eng_paths = nn_order(lines + vpaths, start=(CX, CY))
g = header("01_engrave_vbit.nc", "60 deg V-bit (engrave lines 0.45 mm, V-carve text up to 1.0 mm)",
           ["Centerline engrave Z-0.45 F800; text = offset-inward V-carve, depth = offset/tan(30), cap 1.0",
            "Run FIRST, before any through-cuts."])
emit_paths(g, eng_paths, 800, 200)
g += footer()
open(os.path.join(HERE, "01_engrave_vbit.nc"), "w").write("\n".join(g) + "\n")

# ---------------- 02 hang hole (helix) ----------------
RT = 3.175 / 2
HR = HOLE_R - RT                 # 0.4125 tool-centre radius
THRU = -3.4
g = header("02_hole_endmill.nc", "1/8in (3.175 mm) 2-flute flat endmill",
           [f"Helical bore 4.0 mm hang hole, tool-centre r={HR:.4f}, 0.4 mm/rev to Z{THRU}",
            "Run BEFORE the profile (part still fully held)."])
g += [f"G0 X{f3(TX + HR)} Y{f3(TY)}", "G0 Z0.5", "G1 Z0 F150", "G1 F300"]
z = 0.0
while z > THRU + 1e-9:
    z = max(THRU, z - 0.4)
    g.append(f"G2 X{f3(TX + HR)} Y{f3(TY)} Z{f3(z)} I{f3(-HR)} J0")
g.append(f"G2 X{f3(TX + HR)} Y{f3(TY)} I{f3(-HR)} J0 ( clean-up lap at bottom )")
g.append(f"G1 X{f3(TX)} Y{f3(TY)} ( move to centre before retract )")
g += footer()
open(os.path.join(HERE, "02_hole_endmill.nc"), "w").write("\n".join(g) + "\n")

# ---------------- 03 profile with tabs ----------------
# Tool-centre path = boundary of the part dilated by RT (exact for a union of disks: union of
# disks with radius + RT). Concave neck corners become sharp intersections (correct: the tool
# can't go into them anyway).
TOOLPATH = unary_union([Point(CX, CY).buffer(R_DISC + RT, 720), Point(TX, TY).buffer(TAB_R + RT, 240)])
ring = list(TOOLPATH.exterior.coords)[:-1]
# make it CLOCKWISE (climb milling an outside contour with an M3 spindle)
if Polygon(ring).exterior.is_ccw:
    ring = ring[::-1]
# start at the disc's 0 deg point (east), away from tabs and the hang tab
i0 = min(range(len(ring)), key=lambda i: (ring[i][0] - (CX + R_DISC + RT)) ** 2 + (ring[i][1] - CY) ** 2)
ring = ring[i0:] + ring[:i0]

TAB_W, TAB_H = 3.0, 1.0
TAB_TOP = -3.175 + TAB_H         # -2.175
TAB_ANG = [45, 135, 225, 315]
half_ang = math.degrees((TAB_W / 2 + RT) / (R_DISC + RT))   # tool-centre span covering a 3 mm tab
def in_tab(x, y):
    if math.hypot(x - CX, y - CY) > R_DISC + RT + 0.5: return False   # only on the disc arc
    a = math.degrees(math.atan2(y - CY, x - CX)) % 360
    return any(abs((a - t + 180) % 360 - 180) <= half_ang for t in TAB_ANG)

# densify so tab edges are crisp (<=0.3 mm segments)
dense = []
for (x0, y0), (x1, y1) in zip(ring, ring[1:] + ring[:1]):
    n = max(1, int(math.hypot(x1 - x0, y1 - y0) / 0.3))
    for i in range(n): dense.append((x0 + (x1 - x0) * i / n, y0 + (y1 - y0) * i / n))
dense.append(dense[0])

PASSES = [-1.15, -2.3, THRU]
RAMP_LEN = 15.0
g = header("03_profile_endmill.nc", "1/8in (3.175 mm) 2-flute flat endmill",
           [f"OUTSIDE profile, tool-centre offset +{RT:.4f} mm outside part, CLIMB (clockwise), 3 passes {PASSES}",
            f"4 tabs {TAB_W} mm wide x {TAB_H} mm tall (top Z{TAB_TOP}) at {TAB_ANG} deg on the disc, on EVERY pass below Z{TAB_TOP}",
            "Ramp entry along the path; Run LAST."])
sx, sy = dense[0]
g += [f"G0 X{f3(sx)} Y{f3(sy)}", "G0 Z0.5", "G1 Z0 F150", "G1 F700"]
prev = 0.0
cum = [0.0]
for (x0, y0), (x1, y1) in zip(dense, dense[1:]): cum.append(cum[-1] + math.hypot(x1 - x0, y1 - y0))
lastz = 0.0
for zp in PASSES:
    for i, (x, y) in enumerate(dense[1:], 1):
        s = cum[i]
        z = prev + (zp - prev) * min(1.0, s / RAMP_LEN)          # ramp down over the first 15 mm
        if z < TAB_TOP and in_tab(x, y): z = TAB_TOP
        line = f"G1 X{f3(x)} Y{f3(y)}"
        if abs(z - lastz) > 1e-6: line += f" Z{f3(z)}"
        g.append(line); lastz = z
    prev = zp
# finish: re-cut the final ramp section at full depth
for i, (x, y) in enumerate(dense[1:], 1):
    if cum[i] > RAMP_LEN + 1: break
    z = TAB_TOP if in_tab(x, y) else THRU
    line = f"G1 X{f3(x)} Y{f3(y)}"
    if abs(z - lastz) > 1e-6: line += f" Z{f3(z)}"
    g.append(line); lastz = z
g += footer()
open(os.path.join(HERE, "03_profile_endmill.nc"), "w").write("\n".join(g) + "\n")
print("engrave paths:", len(eng_paths), "(lines", len(lines), "+ vcarve rings", len(vpaths), ")")
print("tab half-angle deg:", round(half_ang, 2))
