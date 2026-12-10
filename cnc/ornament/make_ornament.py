"""Generate ornament.svg (mm, layers engrave/profile) + preview.png.

Run: .venv/bin/python make_ornament.py                 (V-bit design -> ./)
     .venv/bin/python make_ornament.py --variant flat1mm (1 mm flat endmill design -> ./flat1mm/)
Coordinates: origin = disc centre, +y down (SVG). Units mm.
"""
import math, random, subprocess, sys, os
VARIANT = sys.argv[sys.argv.index("--variant") + 1] if "--variant" in sys.argv else "vbit"
FLAT = VARIANT == "flat1mm"
OUT = os.path.join(os.path.dirname(os.path.abspath(__file__)), "flat1mm" if FLAT else ".")
os.makedirs(OUT, exist_ok=True)
from fontTools.ttLib import TTCollection
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.pens.boundsPen import BoundsPen

R_DISC = 42.5      # outer profile radius (85 mm disc)
R_RING = 39.3      # engraved border ring
TAB_C, TAB_R = -43.6, 5.4   # hang tab circle centre y / radius
HOLE_R = 2.0       # 4.0 mm hole (1/8" endmill fits)
LINE_W = 1.0 if FLAT else 0.55   # cut width: 1 mm flat endmill, or ~60deg V at 0.45 mm deep
TOOL_R = 0.5       # flat variant: text pocket = opening of the glyphs by the tool radius
CLIP = R_RING - 0.9

FONTS = "/System/Library/Fonts/Supplemental/"
random.seed(7)

# ---------------- helpers ----------------
def poly(pts, closed=False):
    d = "M" + " L".join(f"{x:.3f},{y:.3f}" for x, y in pts)
    return d + (" Z" if closed else "")

def clip_circle(pts, r=R_RING, step=0.1):
    """Resample polyline and split it where it leaves the circle."""
    out, cur = [], []
    for (x0, y0), (x1, y1) in zip(pts, pts[1:]):
        n = max(1, int(math.hypot(x1 - x0, y1 - y0) / step))
        for i in range(n + 1):
            t = i / n
            x, y = x0 + (x1 - x0) * t, y0 + (y1 - y0) * t
            if x * x + y * y <= r * r:
                cur.append((x, y))
            elif cur:
                out.append(cur); cur = []
    if len(cur) > 1:
        out.append(cur)
    return [c for c in out if len(c) > 1]

from fontTools.pens.basePen import BasePen
from shapely.geometry import Polygon
from shapely.ops import unary_union

class FlatPen(BasePen):
    def __init__(self, gs):
        super().__init__(gs); self.rings = []; self.cur = []
    def _moveTo(self, p): self.cur = [p]
    def _lineTo(self, p): self.cur.append(p)
    def _curveToOne(self, a, b, c):
        p0 = self.cur[-1]
        for i in range(1, 9):
            t = i / 8; u = 1 - t
            self.cur.append((u**3*p0[0]+3*u*u*t*a[0]+3*u*t*t*b[0]+t**3*c[0],
                             u**3*p0[1]+3*u*u*t*a[1]+3*u*t*t*b[1]+t**3*c[1]))
    def _qCurveToOne(self, a, b):
        p0 = self.cur[-1]
        for i in range(1, 7):
            t = i / 6; u = 1 - t
            self.cur.append((u*u*p0[0]+2*u*t*a[0]+t*t*b[0], u*u*p0[1]+2*u*t*a[1]+t*t*b[1]))
    def _closePath(self):
        if len(self.cur) > 2: self.rings.append(self.cur)
        self.cur = []
    _endPath = _closePath

def geom_to_d(g):
    polys = [g] if g.geom_type == "Polygon" else list(g.geoms)
    d = []
    for p in polys:
        for ring in [p.exterior, *p.interiors]:
            d.append(poly(list(ring.coords)[:-1], True))
    return " ".join(d)

TEXT_BOLDEN = 0.0
def text_path(fontfile, idx, s, size, x, y, anchor="middle", track=0.0, bolden=0.0):
    """Glyph outlines -> shapely geometry (even-odd), optionally offset outward
    by `bolden` mm so hairlines survive the V-bit. Returns (svg d, width, geom)."""
    from fontTools.ttLib import TTFont
    f = TTCollection(FONTS + fontfile).fonts[idx] if fontfile.endswith("ttc") else TTFont(FONTS + fontfile)
    gs, cmap = f.getGlyphSet(), f.getBestCmap()
    sc = size / f["head"].unitsPerEm
    hmtx = f["hmtx"]
    adv = [hmtx[cmap[ord(ch)]][0] * sc + track for ch in s]
    width = sum(adv) - track
    x0 = x - (width / 2 if anchor == "middle" else 0 if anchor == "start" else width)
    glyph_geoms = []
    cx = x0
    for ch, a in zip(s, adv):
        pen = FlatPen(gs)
        gs[cmap[ord(ch)]].draw(TransformPen(pen, (sc, 0, 0, -sc, cx, y)))
        g = None
        for r in pen.rings:
            pg = Polygon(r).buffer(0)
            g = pg if g is None else g.symmetric_difference(pg)
        if g is not None:
            glyph_geoms.append(g)
        cx += a
    geom = unary_union(glyph_geoms)
    if bolden:
        geom = geom.buffer(bolden, join_style=1).buffer(0)
    if FLAT:   # what a 1 mm flat endmill actually clears (morphological opening)
        geom = geom.buffer(-TOOL_R, join_style=1).buffer(TOOL_R, join_style=1)
    return geom_to_d(geom), width, geom

# ---------------- artwork ----------------
lines = []   # centerline engrave polylines
fills = []   # V-carve regions (text)

# border ring as polyline
lines.append([(R_RING * math.cos(t), R_RING * math.sin(t))
              for t in [i * 2 * math.pi / 360 for i in range(361)]])

# --- balloons: hidden-line circles, back to front ---
BX, BY = -17.0, -23.0
balloons = []
for i in range(17 if FLAT else 40):
    for _ in range(2000 if FLAT else 200):
        a = random.uniform(0, 2 * math.pi)
        rr = (11.0 if FLAT else 10.0) * math.sqrt(random.random())
        x, y = BX + rr * math.cos(a) * 1.05, BY + rr * math.sin(a) * 0.85
        r = random.uniform(3.6, 4.6) if FLAT else random.uniform(2.4, 3.3)
        if math.hypot(x, y) + r < CLIP - 0.8 and all(
                math.hypot(x - bx, y - by) > (0.5 if FLAT else 0.48) * (r + br) for bx, by, br in balloons):
            balloons.append((x, y, r)); break
if FLAT:   # no overlaps: a packed bunch with >= 1 mm material between every pair of outlines
    random.seed(11)
    balloons = []
    CXB, CYB = BX + 1.0, BY - 2.0
    while len(balloons) < 18:   # greedy "closest to centre" packing -> tight, round bunch
        best = None
        for _ in range(3000):
            r = random.uniform(1.9, 2.6)
            x, y = CXB + random.uniform(-18, 18), CYB + random.uniform(-16, 16)
            if math.hypot(x, y) + r * 1.12 < R_RING - 2.2 and (x + r < -7 or y + r * 1.12 < -18.5) and y + r * 1.12 < -10.5 and all(
                    math.hypot(x - bx, (y - by) / 1.12) > r + br + 1.95 for bx, by, br in balloons):
                dd = math.hypot((x - CXB) / 1.1, y - CYB)
                if best is None or dd < best[0]: best = (dd, x, y, r)
        if best is None: break
        balloons.append(best[1:])
balloons.sort(key=lambda b: b[1])  # top ones behind, lower ones in front

def covered(px, py, front, pad=0.0):
    return any(math.hypot(px - x, py - y) < r + pad for x, y, r in front)
for i, (x, y, r) in enumerate(balloons):
    front = balloons[i + 1:]
    n = 90
    seg = []
    for k in range(n + 1):
        t = 2 * math.pi * k / n
        p = (x + r * math.cos(t), y + r * 1.12 * math.sin(t))   # slightly tall balloons
        if not FLAT and covered(*p, [(fx, fy, fr * 1.06) for fx, fy, fr in front], 0.35):
            if len(seg) > 1: lines.append(seg)
            seg = []
        else:
            seg.append(p)
    if len(seg) > 1: lines.append(seg)
    # highlight tick on visible front balloons
    hx, hy = x - r * 0.45, y - r * 0.5
    if not FLAT and r > 3.0 and not covered(hx, hy, front, 0.8):
        lines.append([(x - r * 0.62, y - r * 0.12), (x - r * 0.5, y - r * 0.5), (x - r * 0.2, y - r * 0.78)])

house_start = len(lines)
# house (Up-style): two stories, gable roof, porch, chimney
HX, HY = (-21.0, 7.4) if FLAT else (-20.0, 8.6)   # base centre of house
W, H1 = 10.0, 5.0
L, Rr = HX - W / 2, HX + W / 2
lines += [
    [(L, HY), (Rr, HY)],
    [(L, HY), (L, HY - 2 * H1 + 1.0)], [(Rr, HY), (Rr, HY - 2 * H1 + 1.0)],
    [(L - 1.0, HY - 2 * H1 + 1.0), (HX, HY - 2 * H1 - 4.0), (Rr + 1.0, HY - 2 * H1 + 1.0)],  # roof
    [(L, HY - H1), (Rr, HY - H1)],                       # floor line
    [(HX + 2.6, HY - 2 * H1 - 1.5), (HX + 2.6, HY - 2 * H1 - 4.6), (HX + (5.0 if FLAT else 4.2), HY - 2 * H1 - 4.6), (HX + (5.0 if FLAT else 4.2), HY - 2 * H1 + (0.6 if FLAT else -0.2))],  # chimney
]
# door + porch roof
lines += [[(HX - 1.0, HY), (HX - 1.0, HY - 3.6), (HX + 1.0, HY - 3.6), (HX + 1.0, HY)]]
if not FLAT:
    lines += [[(HX - 2.4, HY - 3.8), (HX, HY - 4.8), (HX + 2.4, HY - 3.8)]]
# windows (simple squares w/ cross)
for wx, wy in ([(HX - 2.4, HY - H1 - 2.6), (HX + 2.4, HY - H1 - 2.6)] if FLAT else [(L + 2.0, HY - 3.6), (Rr - 2.0, HY - 3.6), (HX - 2.6, HY - H1 - 3.4), (HX + 2.6 - 2.4 + 2.4, HY - H1 - 3.4)]):
    s = 2.6 if FLAT else 2.3
    x0 = wx - s / 2 if wx not in (HX - 2.6, ) else wx - s / 2
    lines.append([(x0, wy - s / 2), (x0 + s, wy - s / 2), (x0 + s, wy + s / 2), (x0, wy + s / 2), (x0, wy - s / 2)])
# attic round window
if not FLAT: lines.append([(HX + 1.1 * math.cos(t), HY - 2 * H1 - 0.8 + 1.1 * math.sin(t)) for t in [k * math.pi / 18 for k in range(37)]])

if FLAT:   # 1 mm-tool house: every gap between cuts >= 1 mm (centrelines >= 2 mm apart)
    lines = lines[:house_start]
    HW, WALL, PEAK = 6.0, 10.0, 14.6
    L, Rr = HX - HW, HX + HW
    def roof_y(x): return HY - PEAK + (abs(x - HX) / (HW + 1.0)) * (PEAK - WALL)
    lines += [
        [(L, HY), (Rr, HY)],
        [(L, HY), (L, HY - WALL)], [(Rr, HY), (Rr, HY - WALL)],
        [(L - 1.0, HY - WALL), (HX, HY - PEAK), (Rr + 1.0, HY - WALL)],
        [(HX - 1.0, HY), (HX - 1.0, HY - 3.2), (HX + 1.0, HY - 3.2), (HX + 1.0, HY)],
        [(HX + 3.0, roof_y(HX + 3.0) - 0.9), (HX + 3.0, HY - PEAK - 0.8), (HX + 5.2, HY - PEAK - 0.8), (HX + 5.2, roof_y(HX + 5.2) - 0.9)],
    ]
    for wx in (HX - 2.6, HX + 2.6):
        s2 = 1.1
        lines.append([(wx - s2, HY - 7.6), (wx + s2, HY - 7.6), (wx + s2, HY - 5.4), (wx - s2, HY - 5.4), (wx - s2, HY - 7.6)])
    H1 = (PEAK - 4.0) / 2      # so the string anchor below sits on the peak

# strings: from chimney top to balloon bottoms (a fan of ~9)
anchor = (HX, HY - 2 * H1 - 4.0)
bottoms = sorted(balloons, key=lambda b: -b[1])[:6 if FLAT else 8]
if FLAT:
    bottoms = [b for b in bottoms if abs(b[0] - HX) < 10][:5]
for bx, by, br in bottoms:
    tip = (bx, by + br * 1.12)
    mx = (anchor[0] + tip[0]) / 2 + 0.6
    my = (anchor[1] + tip[1]) / 2
    pts = []
    for k in range(13):
        t = k / 12
        pts.append(((1 - t) ** 2 * anchor[0] + 2 * (1 - t) * t * mx + t * t * tip[0],
                    (1 - t) ** 2 * anchor[1] + 2 * (1 - t) * t * my + t * t * tip[1]))
    # stop strings where they hit a balloon in front
    seg = []
    for p in pts:
        if covered(*p, [(x, y, r * 1.12) for x, y, r in balloons], 0.0 if FLAT else 0.2):
            break
        seg.append(p)
    if len(seg) > 1:
        lines.append(seg)

# --- script text (V-carve fill) ---
if FLAT:   # heavier brush script: strokes >= 1 mm after a 0.3 mm grow, so the 1 mm tool keeps them
    d, w1, g1 = text_path("Brush Script.ttf", 0, "Adventure", 11.0, 14.5, -8.0, bolden=0.3)
    fills.append(d)
    d, w2, g2 = text_path("Brush Script.ttf", 0, "Awaits", 11.0, 18.5, 1.6, bolden=0.3)
else:
  d, w1, g1 = text_path("SnellRoundhand.ttc", 2, "Adventure", 9.0, 14.0, -8.5, bolden=0.2)
  fills.append(d)
  d, w2, g2 = text_path("SnellRoundhand.ttc", 2, "Awaits", 9.0, 19.0, 0.5, bolden=0.2)
fills.append(d)
# flourish: one smooth Bezier sweep from under "Awaits" up into a loop,
# ending as the "string" of two little hearts.
def heart(cx, cy, s):
    pts = []
    for k in range(61):
        t = 2 * math.pi * k / 60
        x = 16 * math.sin(t) ** 3
        y = 13 * math.cos(t) - 5 * math.cos(2 * t) - 2 * math.cos(3 * t) - math.cos(4 * t)
        pts.append((cx + x * s / 16, cy - y * s / 16))
    return pts
def bez(*segs, n=24):
    out = []
    for p0, c1, c2, p1 in segs:
        for k in range(n + (0 if out else 1)):
            t = (k + (1 if out else 0)) / n
            u = 1 - t
            out.append((u**3*p0[0]+3*u*u*t*c1[0]+3*u*t*t*c2[0]+t**3*p1[0],
                        u**3*p0[1]+3*u*u*t*c1[1]+3*u*t*t*c2[1]+t**3*p1[1]))
    return out
FY = 1.7
def F(x, y): return (x, y + FY)
H1C, H2C = F(29.6, 1.3), F(33.0, 3.4)
curl = bez((F(6.5, 6.6), F(12.0, 8.4), F(18.0, 8.2), F(22.6, 5.6)),     # sweep under the word
           (F(22.6, 5.6), F(25.6, 3.8), F(24.6, 1.0), F(22.6, 1.8)),    # rise into the loop
           (F(22.6, 1.8), F(20.6, 2.6), F(21.6, 6.2), F(25.0, 5.4)),    # close the loop
           (F(25.0, 5.4), F(27.4, 4.8), F(28.8, 4.4), (H1C[0], H1C[1] + 1.55)))  # up to heart 1
if FLAT:   # bigger loop + hearts so the 1 mm line leaves open counters
    FY = 3.8
    H1C, H2C = F(32.4, 1.4), F(34.0, 2.2)
    curl = bez((F(4.0, 5.8), F(10.0, 7.2), F(17.0, 7.2), F(21.8, 5.4)),
               (F(21.8, 5.4), F(25.6, 3.0), F(24.0, -0.8), F(21.4, 0.4)),
               (F(21.4, 0.4), F(18.8, 1.6), F(20.0, 6.4), F(24.6, 5.6)),
               (F(24.6, 5.6), F(27.2, 5.0), F(29.0, 4.8), (H1C[0], H1C[1] + 2.2)))
    lines.append(curl)
    lines.append(heart(*H1C, 2.4))
else:
  lines.append(curl)
  lines.append(bez(((27.6, 5.0 + FY), (29.6, 5.6 + FY), (31.6, 5.6 + FY), (H2C[0], H2C[1] + 1.2))))
  lines.append(heart(*H1C, 1.7))
  lines.append(heart(*H2C, 1.3))

# names + date (serif caps, V-carve fill)
if FLAT:   # slab serif: Didot's hairlines vanish under a 1 mm tool
    d, wn, g3 = text_path("Rockwell.ttc", 2, "EMILY & CHRIS", 4.7, 1.5, 15.8, track=1.4, bolden=0.3)
    fills.append(d)
    d, wd, g4 = text_path("Rockwell.ttc", 2, "10.23.2026", 4.1, -1.0, 21.2, track=1.0, bolden=0.28)
else:
  d, wn, g3 = text_path("Didot.ttc", 2, "EMILY & CHRIS", 4.6, 0.0, 13.6, track=0.8, bolden=0.08)
  fills.append(d)
  d, wd, g4 = text_path("Didot.ttc", 2, "10.23.2026", 3.4, 0.0, 18.6, track=0.7, bolden=0.08)
fills.append(d)

# --- landscape band (back-to-front with hidden-line removal) ---
from shapely.geometry import LineString, Polygon as SPoly
GAP = 1.0 if FLAT else 0.6                      # min clear gap kept between an object and what's in front
scene = []                     # list of (outline_polylines, silhouette_polygon_or_None), back -> front
def add(polys, sil=None):
    scene.append(([p for p in polys if len(p) > 1], sil))

def ridge(pts, base):          # silhouette polygon for a ridgeline
    return SPoly(pts + [(pts[-1][0], base), (pts[0][0], base)])

# back range (faint, lower, no snow detail)
back = [(-21, 29.6), (-16, 26.6), (-12.5, 27.6), (-9, 25.6), (-6.5, 26.4), (6, 26.4), (9.5, 24.4), (13, 26.6), (16, 27.8)]
if not FLAT: add([back], ridge(back, 33))
# front range: main peak + two shoulders
front = [(-19, 30.5), (-14.2, 25.6), (-11.8, 26.4), (-7.8, 22.6), (-5.6, 23.4), (-1.0, 19.0),
         (3.0, 23.0), (4.8, 22.4), (8.8, 26.2), (12, 27.8)]
snow = [[(-9.5, 24.3), (-8.6, 25.0), (-7.8, 24.3), (-7.0, 25.2), (-6.3, 24.6)],
        [(-3.3, 21.2), (-2.4, 22.6), (-1.5, 21.6), (-0.6, 23.0), (0.4, 21.8), (1.4, 22.8), (2.1, 22.1)]]
shade = [[(-1.0, 19.0), (-0.2, 21.2)], [(0.0, 23.6), (1.2, 26.2)], [(-7.8, 22.6), (-7.2, 23.8)], [(-2.6, 24.0), (-3.8, 26.6)]]
front = [(x, y + 1.6) for x, y in front]
snow = [[(x, y + 1.6) for x, y in p] for p in snow]
shade = [[(x, y + 1.6) for x, y in p] for p in shade]
if FLAT:
    snow = [[(-3.6, 23.6), (-2.2, 25.4), (-0.9, 23.9), (0.4, 25.6), (1.8, 24.2)]]
    shade = []
if FLAT:
    LDY = 2.6
    front = [(x, y + LDY) for x, y in front][1:-1]
    snow = [[(x, y + LDY) for x, y in p] for p in snow]
add([front] + snow + shade, ridge(front, 33))
# Half Dome: gentle back slope, rounded crown, sheer vertical face on the right
dome = bez(((10.0, 29.6), (13.0, 26.0), (15.0, 20.6), (19.2, 17.8)),
           ((19.2, 17.8), (21.6, 16.4), (24.6, 17.0), (25.4, 18.4)), n=20)
dome += [(25.2, 21.0), (25.0, 29.6)]
striae = ([[(20.8, 20.6), (21.0, 24.6)], [(22.9, 20.0), (23.0, 26.0)]] if FLAT else
          [[(22.4, 19.0), (22.6, 24.0)], [(23.6, 18.6), (23.8, 26.2)], [(20.6, 19.4), (20.9, 22.4)]])
if FLAT:
    dome = [(x, y + LDY) for x, y in dome]
    striae = [[(x, y + LDY) for x, y in p] for p in striae]
add([dome] + striae, SPoly(dome + [(25.0, 33), (10.0, 33)]))
# far treeline along the shore: tiny zig-zag silhouette
tl = [(-18.0, 31.2)]
x = -18.0
i = 0
while x < 22.0:
    h = (1.0, 1.7, 1.3, 2.0, 1.1)[i % 5]
    tl += [(x + 1.0, 31.2 - h), (x + 2.0, 31.2 - 0.2)]
    x += 2.0; i += 1
if not FLAT: add([tl], SPoly(tl + [(tl[-1][0], 33), (tl[0][0], 33)]))

TAPER = 0.5 if FLAT else 0.72
def pine(cx, base, h, w, tiers=4):
    """Drooping-bough pine. Each tier: short underside out to a low-hanging tip,
    then a sagging (concave) upper edge back in to the next tier's notch."""
    trunk = min(1.5, h * 0.12)
    th = (h - trunk) / (tiers + 0.5)          # tier pitch; top tier gets the extra half
    left = [(cx - 0.45, base), (cx - 0.45, base - trunk)]
    yb = base - trunk
    for i in range(tiers):
        ww = w * (1 - TAPER * i / max(1, tiers - 1)) if tiers > 1 else w
        notch = (cx - (0.25 + ww * 0.12), yb - 0.15)
        tip = (cx - ww / 2, yb + 0.25)
        left += [notch, tip]
        if i < tiers - 1:
            nyb = yb - th
            nxt = (cx - (0.25 + w * (1 - TAPER * (i + 1) / max(1, tiers - 1)) * 0.12), nyb - 0.15)
        else:
            nxt = (cx, base - h)
        dx, dy = nxt[0] - tip[0], nxt[1] - tip[1]
        c1 = (tip[0] + 0.45 * dx, tip[1] + 0.05 * dy)     # sag: stays low, then climbs
        c2 = (tip[0] + 0.8 * dx, tip[1] + 0.45 * dy)
        left += bez((tip, c1, c2, nxt), n=10)[1:]
        if i < tiers - 1:
            left.pop()                                   # next loop re-adds its notch
            yb = nyb
    right = [(2 * cx - px, py) for px, py in reversed(left[:-1])]
    return left + right

# pine groups: background small first, then foreground tall
PINES = ([(-17.5, 30.6, 7.5, 4.4, 3), (-27.4, 31.0, 13.0, 6.4, 3),
          (30.4, 29.6, 12.0, 6.2, 3)] if FLAT else
         [(-17.0, 30.6, 6.5, 3.4, 3), (21.6, 30.4, 6.0, 3.2, 3), (33.4, 27.0, 8.0, 4.0, 3),
          (-31.5, 29.6, 11.0, 5.6, 4), (-21.0, 32.4, 9.5, 4.8, 4),
          (-26.3, 31.6, 15.0, 6.8, 5),
          (25.6, 31.2, 10.0, 5.0, 4), (30.0, 29.8, 13.5, 6.2, 5)])
for cx, base, h, w, t in PINES:
    p = pine(cx, base, h, w * 1.35, t)
    add([p], SPoly(p).buffer(0))

SHORE = bez(((-22, 33.6), (-10, 32.4), (6, 32.6), (14, 32.2)), ((14, 32.2), (20, 31.9), (26, 32.6), (32, 33.4)))
if FLAT:   # the lake is the front-most silhouette: nothing may come within 1 mm of the shoreline cut
    add([], SPoly([(-45, SHORE[0][1])] + SHORE + [(45, SHORE[-1][1]), (45, 45), (-45, 45)]))
# hidden-line removal: each object's strokes minus everything in front (+gap), then clip to ring
from shapely.ops import unary_union as _uu
for i, (polys, _) in enumerate(scene):
    fronts = [sil for _, sil in scene[i + 1:] if sil is not None]
    occ = _uu(fronts).buffer((GAP + LINE_W) if FLAT else (GAP * 0.5 + LINE_W * 0.5)) if fronts else None
    for p in polys:
        g = LineString(p)
        if occ is not None:
            g = g.difference(occ)
        for part in getattr(g, "geoms", [g]):
            if part.length > 0.4:
                lines += clip_circle(list(part.coords))

# water: shoreline, ripples, and a broken reflection of the peak + dome
lines += clip_circle(SHORE)
RIPPLES = ([(35.4, -13, 0), (35.4, 4, 12), (37.6, -6, 6)] if FLAT else
           [(34.6, -15, -2), (34.6, 1, 9), (35.8, -6, 13), (37.0, -18, -6), (37.0, 3, 10), (38.1, -8, 6)])
for y, x0, x1 in RIPPLES:
    lines += clip_circle([(x0, y), (x1, y)], r=R_RING - (2.2 if FLAT else 0))
if not FLAT:
  for y, x0, x1 in [(33.8, -2.6, 0.6), (35.2, -1.8, 0.0), (33.4, 13.6, 18.4), (34.5, 14.0, 16.4)]:
    lines += clip_circle([(x0, y), (x1, y)], r=R_RING - 1.2)

if FLAT:   # drop stubs a 1 mm tool would turn into blobs
    lines = [p for p in lines if sum(math.dist(u, v) for u, v in zip(p, p[1:])) > 2.0]

# ---------------- profile ----------------
# outer = disc circle unioned with tab circle; find intersections
dy = -TAB_C
yi = (R_DISC ** 2 - TAB_R ** 2 + dy ** 2) / (2 * dy)
xi = math.sqrt(R_DISC ** 2 - yi ** 2)
# SVG arc: from left intersection around the disc (large arc) to right, then over the tab
profile_d = (f"M{-xi:.3f},{-yi:.3f} A{R_DISC},{R_DISC} 0 1 0 {xi:.3f},{-yi:.3f} "
             f"A{TAB_R},{TAB_R} 0 1 0 {-xi:.3f},{-yi:.3f} Z")
hole_d = (f"M{-HOLE_R:.3f},{TAB_C:.3f} A{HOLE_R},{HOLE_R} 0 1 0 {HOLE_R:.3f},{TAB_C:.3f} "
          f"A{HOLE_R},{HOLE_R} 0 1 0 {-HOLE_R:.3f},{TAB_C:.3f} Z")

top = TAB_C - TAB_R
SHIFT = (-top - R_DISC) / 2        # centre the part vertically in the stock
VB = (-50.8, -50.8 - SHIFT, 101.6, 101.6)   # stock square, part centred
def svg(preview=False):
    o = []
    vb = " ".join(f"{v:g}" for v in VB)
    o.append(f'<svg xmlns="http://www.w3.org/2000/svg" xmlns:inkscape="http://www.inkscape.org/namespaces/inkscape" '
             f'width="101.6mm" height="101.6mm" viewBox="{vb}">')
    if preview:
        o.append('<defs><radialGradient id="wood" cx="45%" cy="40%" r="70%">'
                 '<stop offset="0" stop-color="#c79a63"/><stop offset="1" stop-color="#a87a45"/></radialGradient>'
                 '<filter id="burn"><feGaussianBlur stdDeviation="0.08"/></filter></defs>')
        o.append(f'<rect x="{VB[0]}" y="{VB[1]}" width="101.6" height="101.6" fill="#e9e4dc"/>')
        o.append(f'<path d="{profile_d}" transform="translate(0.7,0.9)" fill="#00000030"/>')
        o.append(f'<path d="{profile_d} {hole_d}" fill-rule="evenodd" fill="url(#wood)" stroke="#6e4a22" stroke-width="0.4"/>')
        col = "#3d250e"
    o.append(f'<g id="engrave" inkscape:groupmode="layer" inkscape:label="engrave"'
             + (' filter="url(#burn)"' if preview and not FLAT else '') + '>')
    st = (f'fill="none" stroke="{col}" stroke-width="{LINE_W}" stroke-linecap="round" stroke-linejoin="round"'
          if preview else 'fill="none" stroke="#0000ff" stroke-width="0.1"')
    o.append(f'<g id="engrave-lines" {st}>')
    for p in lines:
        o.append(f'<path d="{poly(p)}"/>')
    o.append('</g>')
    fst = f'fill="{col}" fill-rule="evenodd"' if preview else 'fill="#0000ff" fill-opacity="0.35" stroke="#0000ff" stroke-width="0.05"'
    o.append(f'<g id="{"engrave-pocket-text" if FLAT else "engrave-vcarve-text"}" {fst}>')
    for d in fills:
        o.append(f'<path d="{d}"/>')
    o.append('</g></g>')
    if not preview:
        o.append('<g id="profile" inkscape:groupmode="layer" inkscape:label="profile" fill="none" stroke="#ff0000" stroke-width="0.1">')
        o.append(f'<path id="outer-cut" d="{profile_d}"/>')
        o.append(f'<path id="hang-hole" d="{hole_d}"/>')
        o.append('</g>')
        o.append(f'<rect id="stock-4in" x="{VB[0]}" y="{VB[1]}" width="101.6" height="101.6" fill="none" stroke="#999" stroke-width="0.1" stroke-dasharray="1,1"/>')
    o.append('</svg>')
    return "\n".join(o)

open(os.path.join(OUT, "ornament.svg"), "w").write(svg())
open(os.path.join(OUT, "preview.svg"), "w").write(svg(True))
subprocess.run(["rsvg-convert", "-w", "1600", "-h", "1600", os.path.join(OUT, "preview.svg"), "-o", os.path.join(OUT, "preview.png")], check=True)
print(f"shift {SHIFT:.2f}; overall: {2*R_DISC:.1f} wide x {R_DISC - top:.1f} tall; tab top y={top:.1f}; margins x {(101.6-2*R_DISC)/2:.1f}, y {(101.6-(R_DISC-top))/2:.1f} each")
print(f"text widths: Adventure {w1:.1f}, Awaits {w2:.1f}, names {wn:.1f}, date {wd:.1f}; balloons {len(balloons)}")
