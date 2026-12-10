# Ornament — design notes (pre-CAM, awaiting approval)

Regenerate: `.venv/bin/python make_ornament.py` → `ornament.svg`, `preview.svg`, `preview.png`.

## Dimensions (mm, SVG viewBox = the 101.6 × 101.6 stock, part centred)
- Disc Ø85.0, hang tab R5.4 merged at top, hang hole Ø4.0 (centre 43.6 above disc centre)
- Overall part 85.0 W × 91.5 H → margins 8.3 each side, 5.0 top/bottom (clamp in the side margins)
- Engraved border ring Ø78.6 (3.2 mm in from edge); landscape clipped exactly on the ring
- Script: "Adventure" 42.8 wide, "Awaits" 29.7 wide (9 mm em); names 47.2 wide (4.6 mm em); date 23.3 wide (3.4 mm em)

## Layers
- `engrave` → `engrave-lines` (80 open/closed centreline polylines: V-bit follow-path, ~0.45 mm deep)
  and `engrave-vcarve-text` (filled glyph regions: V-carve / variable-depth, or 0.45 mm-deep pocket w/ V-bit)
- `profile` → `outer-cut` (disc+tab, cut outside the line), `hang-hole` (cut inside). Tabs to be added in CAM.
- `stock-4in` dashed reference rectangle (not a toolpath)

## Fonts
- "Adventure Awaits": Snell Roundhand Black (macOS), outlines offset +0.20 mm so the hairlines are ≥~0.5 mm
  (raw hairlines are ~0.15 mm — a V-bit would skip them and letters would break up)
- Names/date: Didot Bold caps, +0.08 mm offset, letter-spaced
- Rejected: Hershey single-stroke script (too spindly/mechanical at this size), Zapfino (swashes collide).

## Min-feature check
- Line spacing: balloons are hidden-line circles (front balloons occlude back ones), 29 balloons, gaps ≥0.6 mm
  except where strings converge at the roof peak and a few balloon tangencies: 4 enclosed islands <0.1 mm²
  (expected to burn away — harmless) and one 0.78 mm² island. No fills < 1 mm except text counters.
- Preview stroke = 0.55 mm (60° V at ~0.45 mm depth). 30° V-bit at same depth → ~0.24 mm lines (crisper, lighter).
- Hang hole Ø4.0 fits a 1/8" endmill (helix) — use 1/16" if you want a cleaner hole.

## Polish pass (v2)
- Landscape now drawn back-to-front with hidden-line removal (shapely): every object's strokes are trimmed
  where a nearer silhouette covers them, with a 0.6 mm clear gap, so overlaps never make crossed lines.
- Pines: drooping tiered boughs (sagging Bezier upper edges, low-hanging tips), 8 trees in two groups,
  foreground 10–15 mm tall, background 6–8 mm; a far treeline zig-zag along the shore.
- Mountains: back range + front range, main peak with jagged snowline strokes and ridge/shadow strokes.
- Cliff: Half Dome: gentle back slope, rounded crown, sheer vertical face, 3 vertical striations.
- Flourish: a single smooth cubic-Bezier sweep under "Awaits" → loop → ends at heart 1, with a branch to heart 2.
- Water: curved shoreline, broken ripples, short reflection dashes under the peak and the dome.
- Min-feature check (`.venv/bin/python check_features.py`): 136 polylines; 2 islands <0.1 mm², 3 between 0.1 and 1 mm².
