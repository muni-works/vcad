#!/usr/bin/env python3
"""A scripted walk -> run -> stop for rose-mini, then a push in on the knee actuator.

  python3 make_walk.py rose-mini.vcad rose-mini.joints.json outdir/

This is a kinematic animation, keyframed for the video. Nothing here was
simulated or trained: vcad has no gait policy yet (that is the series). The feet
follow a treadmill gait (stance foot slides back under a body that stays put), so
the framing never has to chase the robot. Each frame solves two-link sagittal IK
per leg (hip pitch -> knee -> ankle) and keeps the sole flat.

writes:
  rose-walk.vcad   rose-mini on a hidden slider-z (bob) + pitch (lean) rig
  shot_walk.json   joint keys every frame + camera: slow orbit, then Focus on
                   the left knee actuator (rs06-knee_ll) with a dolly in
"""
import copy, json, math, sys

doc_path, joints_path, out = sys.argv[1:4]
doc = json.load(open(doc_path))
links = json.load(open(joints_path))['links']
FPS = 30

# ---- geometry from the joint inventory (mm, Z-up, +X forward) --------------
HIP_Z = links['pitch.l']['origin_mm'][2]            # 468.153
KNEE_Z = links['knee.l']['origin_mm'][2]            # 301.515
ANKLE_Z = links['ankle.l']['origin_mm'][2]          # 40.674 (ankle above the sole)
L1, L2 = HIP_Z - KNEE_Z, KNEE_Z - ANKLE_Z           # thigh 166.6, shin 260.8
PIVOT_Z = links['torso']['origin_mm'][2]            # 587.153, the lean pivot
HIP_X = links['pitch.l']['origin_mm'][0]
_foot = links['ankle.l']                            # heel / toe x, relative to the ankle axis
SOLE_X = [_foot['aabb_mm'][i][0] - _foot['origin_mm'][0] for i in (0, 1)]


def ik(fx, fz):
    """foot (ankle) position relative to the hip pitch axis, body frame ->
    (hip pitch, knee) in degrees. Positive pitch about +Y swings the leg back."""
    d = min(math.hypot(fx, fz), L1 + L2 - 0.5)
    k = math.acos(max(-1.0, min(1.0, (d * d - L1 * L1 - L2 * L2) / (2 * L1 * L2))))
    phi = math.atan2(-fx, -fz)
    h = phi - math.atan2(L2 * math.sin(k), L1 + L2 * math.cos(k))
    return math.degrees(h), math.degrees(k)


def lerp(a, b, u):
    return a + (b - a) * u


def smooth(u):
    u = max(0.0, min(1.0, u))
    return u * u * (3 - 2 * u)


# gait presets: period s, stride mm (foot travel per stance), duty, swing lift mm,
# crouch mm (hip drop), lean deg, arm swing deg, elbow bend deg, bob mm
STAND = dict(T=1.0, S=0.0, duty=1.0, lift=0.0, crouch=6.0, lean=0.0, arm=0.0, elbow=10.0, bob=0.0)
WALK = dict(T=1.05, S=260.0, duty=0.62, lift=45.0, crouch=28.0, lean=3.0, arm=18.0, elbow=22.0, bob=10.0)
RUN = dict(T=0.62, S=480.0, duty=0.36, lift=90.0, crouch=55.0, lean=10.0, arm=42.0, elbow=80.0, bob=26.0)

# timeline: (start s, preset) with smooth blends between
SEG = [(0.0, STAND), (0.8, WALK), (5.0, WALK), (6.6, RUN), (11.0, RUN), (12.6, STAND)]
ZOOM_AT, DUR = 13.4, 17.0


def params(t):
    for (ta, pa), (tb, pb) in zip(SEG, SEG[1:]):
        if ta <= t < tb:
            u = smooth((t - ta) / (tb - ta))
            return {k: lerp(pa[k], pb[k], u) for k in pa}
    return dict(SEG[-1][1])


def foot(p, g):
    """treadmill foot path for gait phase p in [0,1): returns (x, lift) in mm."""
    S, duty = g['S'], min(g['duty'], 0.999)
    if p < duty:
        return S / 2 - S * (p / duty), 0.0
    s = (p - duty) / (1 - duty)
    return -S / 2 + S * (0.5 - 0.5 * math.cos(math.pi * s)), g['lift'] * math.sin(math.pi * s)


def body_z(phase, g):
    """vertical body offset: low at mid-stance, high at mid-swing (twice per
    stride). Running gets its height in flight; walking a small vault."""
    return -g['crouch'] + g['bob'] * (0.5 - 0.5 * math.cos(4 * math.pi * phase)) - g['bob'] / 2


J = {j['name']: j['id'] for j in doc['joints'] if j['kind']['type'] == 'Revolute'}
names = ['l_hip_pitch', 'l_knee_pitch', 'l_ankle_pitch', 'r_hip_pitch', 'r_knee_pitch', 'r_ankle_pitch',
         'l_shoulder_pitch', 'r_shoulder_pitch', 'l_elbow', 'r_elbow', 'l_shoulder_roll', 'r_shoulder_roll']
keys = {n: [] for n in names}
keys['rig_z'], keys['rig_pitch'] = [], []

phase = 0.0
for f in range(int(DUR * FPS) + 1):
    t = f / FPS
    g = params(t)
    if t > 0:
        phase = (phase + 1.0 / (FPS * g['T'])) % 1.0
    bz = body_z(phase, g)
    lean = math.radians(g['lean'])
    for side, p in (('l', phase), ('r', (phase + 0.5) % 1.0)):
        fx, lift = foot(p, g)
        # hip axis in world after the rig: pivot + R(lean) (hip - pivot), + bz
        hx = math.sin(lean) * (HIP_Z - PIVOT_Z) + HIP_X * math.cos(lean)
        hz = PIVOT_Z + math.cos(lean) * (HIP_Z - PIVOT_Z) + bz
        rise = 0.0
        for _ in range(4):  # re-solve with the heel/toe rise the ankle clamp forces
            # world target: ankle over the ground (+lift), body lowered by bz
            wx, wz = fx + HIP_X, ANKLE_Z + lift + rise
            dx, dz = wx - hx, wz - hz
            # into the body frame (undo the lean about +Y)
            bx = dx * math.cos(lean) - dz * math.sin(lean)
            bzz = dx * math.sin(lean) + dz * math.cos(lean)
            h, k = ik(bx, bzz)
            a = -(h + k) - g['lean']                   # sole stays flat on the world ground
            a = max(-49.0, min(19.0, a))
            # where the clamp leaves the sole tilted, its heel or toe would dip
            # below the floor: raise the ankle by that dip (a heel rise / toe-off)
            # sole corner (x, -ANKLE_Z) about the ankle, pitched by the residual tilt e
            e = math.radians(a + h + k + g['lean'])
            low = min(-x * math.sin(e) - ANKLE_Z * math.cos(e) for x in SOLE_X)
            need = max(0.0, -(ANKLE_Z + lift + low))
            if abs(need - rise) < 0.05:
                break
            rise = need
        keys[f'{side}_hip_pitch'].append(h)
        keys[f'{side}_knee_pitch'].append(k)
        keys[f'{side}_ankle_pitch'].append(a)
        # arm opposite the same-side leg: leg forward -> arm back (+pitch)
        sw = g['arm'] * (fx / (g['S'] / 2) if g['S'] > 1 else 0.0)
        keys[f'{side}_shoulder_pitch'].append(sw)
    keys['l_elbow'].append(-g['elbow'])
    keys['r_elbow'].append(g['elbow'])
    keys['l_shoulder_roll'].append(4.0)                # arms clear the hips
    keys['r_shoulder_roll'].append(-4.0)
    keys['rig_z'].append(bz)
    keys['rig_pitch'].append(g['lean'])

# ---- rig doc ------------------------------------------------------------------
walk = copy.deepcopy(doc)
for pid, nid in (('rig_world', 990001), ('rig_z', 990003)):
    walk['nodes'][str(nid)] = {'id': nid, 'name': pid, 'op': {'type': 'Cube', 'size': {'x': 0.01, 'y': 0.01, 'z': 0.01}}}
    walk['partDefs'][pid] = {'id': pid, 'name': pid, 'root': nid, 'defaultMaterial': 'default'}
walk['instances'] = [{'id': f'{p}_i', 'partDefId': p, 'name': p} for p in ('rig_world', 'rig_z')] + walk['instances']
zero = {'x': 0.0, 'y': 0.0, 'z': 0.0}
walk['joints'] = [
    {'id': 'rig_z', 'name': 'rig_z', 'parentInstanceId': 'rig_world_i', 'childInstanceId': 'rig_z_i',
     'parentAnchor': zero, 'childAnchor': zero, 'kind': {'type': 'Slider', 'axis': {'x': 0.0, 'y': 0.0, 'z': 1.0}}, 'state': 0.0},
    {'id': 'rig_pitch', 'name': 'rig_pitch', 'parentInstanceId': 'rig_z_i', 'childInstanceId': doc['groundInstanceId'],
     'parentAnchor': {'x': 0.0, 'y': 0.0, 'z': PIVOT_Z}, 'childAnchor': zero,
     'kind': {'type': 'Revolute', 'axis': {'x': 0.0, 'y': 1.0, 'z': 0.0}}, 'state': 0.0},
] + walk['joints']
walk['groundInstanceId'] = 'rig_world_i'
json.dump(walk, open(f'{out}/rose-walk.vcad', 'w'))

tracks = []
for n, vals in keys.items():
    jid = n if n.startswith('rig_') else J[n]
    tracks.append({'target': {'type': 'Joint', 'jointId': jid},
                   'keys': [{'t': round(i / FPS, 4), 'value': round(v, 4)} for i, v in enumerate(vals)]})
shot = {'durationS': DUR, 'fps': FPS, 'tracks': tracks, 'camera': [
    {'startS': 0, 'endS': ZOOM_AT, 'kind': {'type': 'Orbit', 'from': [-70, 12], 'to': [-35, 10]}},
    # shots are [start, end): run past DUR so the last frame stays in Focus
    {'startS': ZOOM_AT, 'endS': DUR + 1, 'kind': {'type': 'Focus', 'target': 'rs06-knee_ll_i', 'dolly': 0.55}},
]}
# reveal: the left leg's shells step off one by one once the camera is in,
# baring the RS06 knee motor and the leg's plate structure
REVEAL_AT, REVEAL_STEP = ZOOM_AT + 0.9, 0.12
shells = [i['id'] for i in doc['instances']
          if i['partDefId'].startswith(('cover-', 'trim-')) and i['partDefId'].endswith('_ll')]
# the rig's carrier cubes ride the slider down with the crouch; hidden, they
# stay out of the bounds union that places the studio floor
for inst in ('rig_world_i', 'rig_z_i'):
    shot['tracks'].append({'target': {'type': 'Visibility', 'instanceId': inst}, 'keys': [{'t': 0, 'value': 0}]})
for k, inst in enumerate(shells):
    shot['tracks'].append({'target': {'type': 'Visibility', 'instanceId': inst},
                           'keys': [{'t': 0, 'value': 1}, {'t': REVEAL_AT + REVEAL_STEP * k, 'value': 0, 'ease': 'step'}]})
json.dump(shot, open(f'{out}/shot_walk.json', 'w'))
print(f'walk: {len(keys["rig_z"])} frames, {DUR} s, L1 {L1:.1f} L2 {L2:.1f}')
for n in names:
    print(f'  {n:18s} {min(keys[n]):7.1f} .. {max(keys[n]):7.1f}')
