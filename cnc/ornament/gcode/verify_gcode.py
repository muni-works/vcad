"""Replay the .nc files and check them against the part. Writes toolpath_preview.png.
Usage: verify_gcode.py            -> V-bit set in this folder (../ornament.svg)
       verify_gcode.py flat1mm    -> ../flat1mm/gcode (../flat1mm/ornament.svg), 1 mm flat engrave
Run: ../.venv/bin/python verify_gcode.py   (exit 1 on any FAIL)
"""
import math, re, os, sys
from shapely.geometry import Point
from PIL import Image, ImageDraw
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import importlib.util
HERE = os.path.dirname(os.path.abspath(__file__))
FLAT = len(sys.argv) > 1 and sys.argv[1] == "flat1mm"
SVGPATH = os.path.join(HERE, "..", "flat1mm" if FLAT else ".", "ornament.svg")
if FLAT: HERE = os.path.join(HERE, "..", "flat1mm", "gcode")
spec = importlib.util.spec_from_file_location("mg", os.path.join(HERE, "make_gcode.py"))
# only need geometry constants; re-derive instead of re-running the generator
SVG = open(SVGPATH).read()
vb = list(map(float, re.search(r'viewBox="([^"]+)"', SVG).group(1).split()))
STOCK = 101.6
OX, OY = -vb[0], vb[1] + STOCK
R_DISC, TAB_C, TAB_R, HOLE_R, R_RING = 42.5, -43.6, 5.4, 2.0, 39.3
RT = 3.175 / 2
CX, CY = OX, OY
TX, TY = OX, OY - TAB_C
from shapely.ops import unary_union
PART = unary_union([Point(CX, CY).buffer(R_DISC, 512), Point(TX, TY).buffer(TAB_R, 256)])
TAB_TOP, TAB_ANG = -2.175, [45, 135, 225, 315]

def replay(path):
    """Returns list of segments (x0,y0,z0,x1,y1,z1,rapid,feed)."""
    x = y = 0.0; z = 0.0; mode = 0; feed = 0.0; segs = []; head = []
    for raw in open(path):
        line = re.sub(r"\(.*?\)", "", raw).strip().upper()
        if not line: continue
        words = dict()
        for k, v in re.findall(r"([A-Z])(-?[\d.]+)", line):
            if k == "G":
                gv = float(v)
                if gv in (0, 1, 2, 3): mode = int(gv)
                head.append(gv)
            else:
                words[k] = float(v)
        if "F" in words: feed = words["F"]
        if not any(k in words for k in "XYZ"): continue
        nx, ny, nz = words.get("X", x), words.get("Y", y), words.get("Z", z)
        if mode in (0, 1):
            segs.append((x, y, z, nx, ny, nz, mode == 0, feed))
        else:
            cx, cy = x + words.get("I", 0), y + words.get("J", 0)
            r = math.hypot(x - cx, y - cy)
            a0 = math.atan2(y - cy, x - cx); a1 = math.atan2(ny - cy, nx - cx)
            sweep = a1 - a0
            if mode == 2:
                while sweep >= -1e-9: sweep -= 2 * math.pi
            else:
                while sweep <= 1e-9: sweep += 2 * math.pi
            n = max(8, int(abs(sweep) * r / 0.1))
            px, py, pz = x, y, z
            for i in range(1, n + 1):
                t = i / n; a = a0 + sweep * t
                qx, qy, qz = cx + r * math.cos(a), cy + r * math.sin(a), z + (nz - z) * t
                segs.append((px, py, pz, qx, qy, qz, False, feed)); px, py, pz = qx, qy, qz
        x, y, z = nx, ny, nz
    return segs

fails = []
def check(ok, msg):
    print(("PASS " if ok else "FAIL ") + msg)
    if not ok: fails.append(msg)

files = ["01_engrave_flat1mm.nc" if FLAT else "01_engrave_vbit.nc", "02_hole_endmill.nc", "03_profile_endmill.nc"]
data = {f: replay(os.path.join(HERE, f)) for f in files}

for f, segs in data.items():
    txt = open(os.path.join(HERE, f)).read()
    check(txt.split("G21")[0].count("(") >= 3 and "G21 G90 G17 G94" in txt and "M3 S" in txt and txt.rstrip().endswith("M30") and "M5" in txt,
          f"{f}: header G21 G90 G17 G94 / M3 / M5 / M30 present")
    check(not re.search(r"\bM0?6\b|\bT\d", txt) and not re.search(r"G4[12]\b", txt), f"{f}: no tool-change or cutter-comp codes")
    pts = [(s[3], s[4], s[5]) for s in segs]
    cuts = [s for s in segs if not s[6] and min(s[2], s[5]) < 0]
    xs = [p[0] for s in cuts for p in ((s[0], s[1]), (s[3], s[4]))]
    ys = [p[1] for s in cuts for p in ((s[0], s[1]), (s[3], s[4]))]
    margin = min(min(xs), min(ys), STOCK - max(xs), STOCK - max(ys))
    rad = RT if f != files[0] else 0.0
    check(margin >= 3.0, f"{f}: tool-centre XY >= 3 mm from stock edges (min {margin:.2f}; cutting edge {margin - rad:.2f} mm)")
    check(min(p[2] for p in pts) >= -3.5, f"{f}: min Z {min(p[2] for p in pts):.3f} >= -3.5")
    air = sum(math.hypot(s[3] - s[0], s[4] - s[1]) for s in segs if not s[6] and min(s[2], s[5]) > 0.01 and s[0:2] != s[3:5])
    check(air < 5.0, f"{f}: horizontal feed moves in air {air:.1f} mm")
    t = sum(math.dist(s[0:3], s[3:6]) / (3000 if s[6] else max(s[7], 1)) for s in segs)
    print(f"     est. run time {t:.1f} min (feeds as programmed, rapids at 3000 mm/min, no accel)")

# engrave containment
e = [s for s in data[files[0]] if not s[6] and min(s[2], s[5]) < 0]
far = max(math.hypot(s[3] - CX, s[4] - CY) for s in e)
check(far <= R_RING + 0.35, f"engrave tool centre stays inside border ring (max r {far:.2f} <= {R_RING + 0.35})")
check(min(min(s[2], s[5]) for s in e) >= (-0.6 if FLAT else -1.0) - 1e-6, f"engrave max depth {min(min(s[2], s[5]) for s in e):.3f} >= {-0.6 if FLAT else -1.0}")
if FLAT:
    # swept area of the 1 mm tool vs the design's cut area (lines + 0.5 mm, text regions)
    from shapely.geometry import LineString, Polygon
    swept = unary_union([LineString([(s[0], s[1]), (s[3], s[4])]).buffer(0.5, 8) for s in e if (s[0], s[1]) != (s[3], s[4])])
    def T(x, y): return (x + OX, OY - y)
    def grp(gid): return SVG.split(f'id="{gid}"')[1].split("</g>")[0]
    want = []
    for d in re.findall(r'd="([^"]+)"', grp("engrave-lines")):
        pts = [T(*map(float, p.split(","))) for p in re.findall(r"-?[\d.]+,-?[\d.]+", d)]
        want.append(LineString(pts).buffer(0.5, 8))
    for d in re.findall(r'd="([^"]+)"', grp("engrave-pocket-text")):
        gg = None
        for ch in re.split(r"(?=M)", d):
            pts = [T(*map(float, p.split(","))) for p in re.findall(r"-?[\d.]+,-?[\d.]+", ch)]
            if len(pts) > 2:
                pg = Polygon(pts).buffer(0); gg = pg if gg is None else gg.symmetric_difference(pg)
        if gg is not None: want.append(gg)
    want = unary_union(want)
    over = swept.difference(want.buffer(0.05)).area
    miss = want.difference(swept.buffer(0.05)).area
    check(over < 0.5, f"1 mm tool cuts outside the design by {over:.2f} mm2 total (< 0.5)")
    check(miss < 0.02 * want.area, f"design area the tool misses {miss:.2f} mm2 of {want.area:.0f} mm2 (< 2 %)")

# hole
h = [s for s in data[files[1]] if not s[6] and min(s[2], s[5]) < 0]
hr = max(math.hypot(s[3] - TX, s[4] - TY) for s in h) + RT
check(abs(hr - HOLE_R) < 0.02, f"hang hole cut diameter {2 * hr:.3f} mm (target {2 * HOLE_R})")
check(min(s[5] for s in h) <= -3.3, f"hang hole goes through (Z {min(s[5] for s in h):.2f})")

# profile: outside + tabs
p = [s for s in data[files[2]] if not s[6] and min(s[2], s[5]) < 0]
worst = min(PART.exterior.distance(Point(s[3], s[4])) * (-1 if PART.contains(Point(s[3], s[4])) else 1) for s in p)
check(worst >= RT - 0.01, f"profile tool centre OUTSIDE part by >= {RT - 0.01:.3f} everywhere (min {worst:.4f})")
check(min(s[5] for s in p) <= -3.3, f"profile cuts through (Z {min(s[5] for s in p):.2f})")
# split into laps by angle unwrap
laps, cur, acc, la = [], [], 0.0, None
for s in p:
    a = math.atan2(s[4] - CY, s[3] - CX)
    if la is not None:
        d = (a - la + math.pi) % (2 * math.pi) - math.pi; acc += d
        if abs(acc) >= 2 * math.pi - 1e-6: laps.append(cur); cur = []; acc = 0.0
    la = a; cur.append(s)
if cur: laps.append(cur)
for i, lap in enumerate(laps):
    zmin = min(s[5] for s in lap)
    if zmin >= TAB_TOP - 1e-6: print(f"     lap {i}: min Z {zmin:.2f} (above tab top, tabs n/a)"); continue
    ok = True
    for ta in TAB_ANG:
        near = [s[5] for s in lap if abs((math.degrees(math.atan2(s[4] - CY, s[3] - CX)) - ta + 180) % 360 - 180) < 2.0
                and math.hypot(s[3] - CX, s[4] - CY) < R_DISC + RT + 0.5]
        if not near: continue      # partial lap (final ramp clean-up) doesn't reach this tab
        ok &= min(near) >= TAB_TOP - 1e-6
    # tab width on the part edge
    check(ok, f"lap {i} (min Z {zmin:.2f}): all 4 tabs held at Z{TAB_TOP} or above")
dirs = []
for lap in laps:
    area = sum((s[0] - CX) * (s[4] - CY) - (s[3] - CX) * (s[1] - CY) for s in lap)
    dirs.append("CW" if area < 0 else "CCW")
check(len(set(dirs)) == 1, f"profile direction consistent: {dirs} (CW = climb on an outside contour)")

# ---------------- preview ----------------
S = 8; PAD = 20; W = int(STOCK * S) + 2 * PAD
im = Image.new("RGB", (W, W + 40), (245, 242, 236)); dr = ImageDraw.Draw(im)
def P(x, y): return (PAD + x * S, PAD + (STOCK - y) * S)
dr.rectangle([P(0, STOCK), P(STOCK, 0)], outline=(150, 150, 150), width=2)
dr.rectangle([P(3, STOCK - 3), P(STOCK - 3, 3)], outline=(210, 200, 200), width=1)
dr.line(list(map(lambda c: P(*c), PART.exterior.coords)), fill=(60, 60, 60), width=2)
col = {files[0]: (40, 90, 200), files[1]: (0, 150, 60), files[2]: (210, 50, 40)}
for f, segs in data.items():
    for s in segs:
        if s[6]:
            if s[0:2] != s[3:5] and min(s[2], s[5]) > 0:
                x0, y0 = P(s[0], s[1]); x1, y1 = P(s[3], s[4]); L = math.hypot(x1 - x0, y1 - y0)
                n = int(L / 6)
                for k in range(0, n, 2):
                    dr.line([(x0 + (x1 - x0) * k / n, y0 + (y1 - y0) * k / n), (x0 + (x1 - x0) * (k + 1) / n, y0 + (y1 - y0) * (k + 1) / n)], fill=(170, 170, 170), width=1)
        elif min(s[2], s[5]) < 0:
            c = col[f]
            if f == files[2] and max(s[2], s[5]) >= TAB_TOP - 1e-6 and min(s[2], s[5]) >= TAB_TOP - 1e-6 and min(s[2], s[5]) < -1.2:
                c = (240, 170, 0)   # tab segments
            dr.line([P(s[0], s[1]), P(s[3], s[4])], fill=c, width=(S if FLAT and f == files[0] else 2))
dr.text((PAD, W + 5), ("blue: 01 1mm flat" if FLAT else "blue: 01 V-bit") + "  green: 02 hole  red: 03 profile  orange: tabs  dashed grey: rapids  pink box: 3 mm margin   origin = front-left", fill=(0, 0, 0))
im.save(os.path.join(HERE, "toolpath_preview.png"))
print("\nRESULT:", "ALL PASS" if not fails else f"{len(fails)} FAIL")
sys.exit(1 if fails else 0)
