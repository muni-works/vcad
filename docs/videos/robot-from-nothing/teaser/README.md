# robot-from-nothing — ep 1 teaser

`teaser.mp4`: about 28 s, 1920×1080, 30 fps, silent (sound goes in the edit). No
titles or captions: every frame is `vcad-render --photoreal` (warm-studio lighting,
studio sweep, 64 spp). `poster.png` is the frame at 15 s, mid-walk.

The cut: rose-mini assembles itself (feet up, out of an exploded view, on a
turntable), dissolves to it walking, breaking into a run, slowing to a stand, then
the camera pushes in on the left knee while that leg's covers come off and bare the
RS06 actuator.

**The walk and run are keyframed, not simulated or trained.** `make_walk.py`
scripts a treadmill gait (the body stays put and the stance foot slides back) and
solves two-link sagittal IK per frame. vcad has no gait policy yet; getting one is
what the series is about.

rebuild (on mew, never the Mac; needs a `vcad-render` with muni-works/vcad#1248):

```bash
# inputs: rose-mini.vcad + rose-mini.joints.json (../poc), trace.csv (gym hold, ../poc/data)
python3 make_shots.py rose-mini.vcad rose-mini.joints.json trace.csv .   # rose-anim.vcad, shot_assemble.json (+ cut/fall, see below)
python3 make_walk.py rose-mini.vcad rose-mini.joints.json .              # rose-walk.vcad, shot_walk.json
sh render_pr.sh                                                          # pr_frames_{assemble,walk}, ~2 h at 64 spp
python3 comp.py . out
ffmpeg -framerate 30 -i out/f_%05d.png -c:v libx264 -pix_fmt yuv420p -crf 18 -movflags +faststart teaser.mp4
```

notes:
- assemble: Visibility tracks bring the parts in link by link, and an Explode
  track collapses per-instance `explode` offsets: 0.6 × (link centre − robot
  centre) horizontally, and vertically upward from the feet.
- walk: a hidden slider-z (bob) and pitch (lean) rig carries the robot. Every
  joint is keyed every frame. The camera Orbits, then Focuses on `rs06-knee_ll`
  with a dolly, while the left leg's `cover-*` / `trim-*` shells step out.
- the photoreal floor sits at the lowest posed point of any visible part over the
  **whole** shot. One part below z=0 in one frame floats the robot in every other
  frame. That is why the rig cubes are hidden, the explode never goes below the
  feet, and the IK raises the ankle wherever its clamp would tilt a heel or toe
  into the floor.
- the walk renders at 2496×1404 and `comp.py` centre-crops it to 1080p, which gets
  the robot to about half the frame height (`--fill` isn't accepted with
  `--animate`).
- `make_shots.py` still writes the cut and fall inputs, and `render_shots.sh` still
  renders them as drafting line art. They were in the earlier carded cuts
  (5f2e3d5ab, 805039b91), not this one.
