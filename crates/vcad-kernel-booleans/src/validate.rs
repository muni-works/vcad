//! Post-boolean validity checks.
//!
//! Every failure in the 2026-08-11 hemispherical-socket handoff was
//! *silent*: the pipeline returned a closed, plausible-looking mesh of the
//! wrong solid. Structural checks cannot catch that — a no-op difference
//! returns a perfectly valid mesh of the wrong solid.
//!
//! Two sampled oracles were built and measured here before being removed:
//! one comparing per-probe set membership, one integrating the same probes
//! into a predicted volume. Both false-positive on legitimate geometry,
//! because CAD parts routinely carry features thinner than any affordable
//! sample spacing — a 3.2 mm³ thin plate reads as zero predicted volume on
//! a 12³ grid, and a *correct* result was measured disagreeing at 4 of 216
//! probes while a result 32% short of the truth disagreed at 7. Sampling
//! cannot separate those populations.
//!
//! So the guard against wrong solids lives in `boolean_op` instead, as an
//! up-front capability declaration: arrangements the splitters provably
//! cannot represent are routed to the mesh fallback before the B-rep
//! pipeline ever runs. What remains here is the one check that is sound
//! post hoc — signed volume — plus an advisory structural report.

use vcad_kernel_math::{Point3, Vec3};
use vcad_kernel_tessellate::TriangleMesh;

use crate::api::BooleanOp;
use crate::mesh::MeshRayIndex;

/// Signed volume of a triangle mesh via the divergence theorem.
pub fn mesh_signed_volume(mesh: &TriangleMesh) -> f64 {
    let verts = &mesh.vertices;
    let mut vol = 0.0_f64;
    for tri in mesh.indices.chunks(3) {
        let i0 = tri[0] as usize * 3;
        let i1 = tri[1] as usize * 3;
        let i2 = tri[2] as usize * 3;
        let v0 = [verts[i0] as f64, verts[i0 + 1] as f64, verts[i0 + 2] as f64];
        let v1 = [verts[i1] as f64, verts[i1 + 1] as f64, verts[i1 + 2] as f64];
        let v2 = [verts[i2] as f64, verts[i2 + 1] as f64, verts[i2 + 2] as f64];
        vol += v0[0] * (v1[1] * v2[2] - v2[1] * v1[2]) - v1[0] * (v0[1] * v2[2] - v2[1] * v0[2])
            + v2[0] * (v0[1] * v1[2] - v1[1] * v0[2]);
    }
    vol / 6.0
}

/// Why a boolean result was rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValidityError {
    /// Signed volume is negative (inverted orientation) or not finite.
    ///
    /// This is the only *sound* post-hoc check available. Sampled
    /// set-semantics oracles were tried and removed: thin features live
    /// below any affordable grid resolution, so they false-positive on
    /// legitimate geometry (a 3.2 mm³ thin plate reads as 0 predicted
    /// volume on a 12³ grid), and routing correct results into the coarse
    /// fallback is itself a regression. Unrepresentable arrangements are
    /// instead declared up front — see `boolean_op`.
    BadVolume,
}

impl std::fmt::Display for ValidityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ValidityError::BadVolume => {
                write!(f, "result solid has negative or non-finite volume")
            }
        }
    }
}

/// Structural report on a result mesh. Advisory only — see
/// [`validate_boolean_result`] for why closedness cannot gate a boolean.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeshReport {
    /// Signed volume via the divergence theorem.
    pub signed_volume: f64,
    /// Directed edges without an opposite-direction partner. Zero for a
    /// closed, consistently oriented surface.
    pub open_edges: usize,
    /// Triangle count.
    pub triangles: usize,
    /// Undirected edges shared by MORE than two triangles.
    ///
    /// `open_edges` is a *net directed* count, so it cancels to zero on a
    /// doubled surface: two coincident patches with opposite winding are
    /// invisible to it. That is exactly the defect a slicer reports as
    /// "non-manifold edges", and auto-repair resolves it by filling —
    /// which closed a rotor's shaft bore on a real print. Count it
    /// separately. Like `open_edges` it is advisory — known-good results
    /// in this crate's catalogue score up to 13 — but it is the only
    /// number that sees this class at all.
    pub overused_edges: usize,
}

/// Measure a result mesh: signed volume, unpaired directed edges, triangles.
///
/// Exposed for diagnostics and tests. Callers must not treat `open_edges > 0`
/// as "wrong solid": measured on known-good results, a thin-blade
/// intersection scores 3 and a sheet-metal fold union 64, while a
/// known-bad perpendicular-cylinder cut scores 236 — the populations
/// overlap, so no threshold separates them.
pub fn mesh_report(mesh: &TriangleMesh) -> MeshReport {
    let quantum = 1e-5;
    let vkey = |vi: usize| -> [i64; 3] {
        [
            (mesh.vertices[vi * 3] as f64 / quantum).round() as i64,
            (mesh.vertices[vi * 3 + 1] as f64 / quantum).round() as i64,
            (mesh.vertices[vi * 3 + 2] as f64 / quantum).round() as i64,
        ]
    };
    let mut net: vcad_kernel_math::hash::HashMap<([i64; 3], [i64; 3]), i64> =
        vcad_kernel_math::hash::HashMap::default();
    for t in 0..mesh.indices.len() / 3 {
        for k in 0..3 {
            let x = vkey(mesh.indices[t * 3 + k] as usize);
            let y = vkey(mesh.indices[t * 3 + (k + 1) % 3] as usize);
            if x == y {
                continue;
            }
            if x < y {
                *net.entry((x, y)).or_default() += 1;
            } else {
                *net.entry((y, x)).or_default() -= 1;
            }
        }
    }

    let mut uses: vcad_kernel_math::hash::HashMap<([i64; 3], [i64; 3]), usize> =
        vcad_kernel_math::hash::HashMap::default();
    for t in 0..mesh.indices.len() / 3 {
        for k in 0..3 {
            let x = vkey(mesh.indices[t * 3 + k] as usize);
            let y = vkey(mesh.indices[t * 3 + (k + 1) % 3] as usize);
            if x == y {
                continue;
            }
            let e = if x < y { (x, y) } else { (y, x) };
            *uses.entry(e).or_default() += 1;
        }
    }

    MeshReport {
        signed_volume: mesh_signed_volume(mesh),
        open_edges: net.values().map(|n| n.unsigned_abs() as usize).sum(),
        triangles: mesh.indices.len() / 3,
        overused_edges: uses.values().filter(|&&n| n > 2).count(),
    }
}

/// Sound post-boolean check: reject only what is unambiguously invalid.
///
/// A bounded solid — outer shells minus enclosed voids — always has
/// positive signed volume, so a negative or non-finite total is a
/// definite defect. Nothing else is checked here, deliberately: both a
/// probe-agreement oracle and a sampled-volume oracle were implemented and
/// measured against this crate's own suites and the torture corpus, and
/// both false-positived on legitimate thin and sliver geometry. Guarding
/// against wrong solids is done by declaring unrepresentable arrangements
/// before the fact rather than sampling after it.
pub(crate) fn validate_boolean_result(result: &TriangleMesh) -> Result<(), ValidityError> {
    if result.indices.is_empty() {
        return Ok(());
    }
    let v = mesh_signed_volume(result);
    if !v.is_finite() || v < -1e-6 {
        return Err(ValidityError::BadVolume);
    }
    Ok(())
}

/// Probes per axis when estimating a boolean's expected volume.
const PROBES_PER_AXIS: usize = 12;

/// Relative volume discrepancy that counts as a wrong solid.
///
/// Chosen from measured separation, not tuned: on flagged arrangements a
/// correct-but-marginal B-rep result lands at 2.3% of the sampled
/// prediction, while genuine wrong solids land at 19% (a cross-drill whose
/// tool surface was merged into the bar instead of removed), 52% (a pocket
/// that never appeared) and 100% (an emptied result).
const VOLUME_RTOL: f64 = 0.10;

/// Relative error allowed on the probe-grid overlap estimate in
/// [`overlap_prediction_agrees`].
const OVERLAP_RTOL: f64 = 0.25;

/// Relative tessellation slack on the larger operand's exact volume in
/// [`overlap_prediction_agrees`]: the operand meshes and the result's are
/// tessellated on different schedules. Kept small because on a thin-walled
/// part this check is the only judge (the full-box grid always trips
/// there), and the slack must stay below the volume of a skipped port.
const OPERAND_RTOL: f64 = 0.005;

/// Probes used when testing whether two operands share interior volume.
const OVERLAP_PROBES: usize = 1728;

/// Fewest probes that must land strictly inside BOTH operands before a
/// no-op Difference is condemned.
///
/// This is a resolution floor, not a size threshold: at 32 hits the
/// estimator's own error is ~18%, so the 4× margin
/// [`NO_OP_REMOVAL_FRACTION`] demands cannot be manufactured by probe noise.
/// Below it the guard stays silent rather than judge a shared region it
/// cannot resolve.
const MIN_OVERLAP_PROBES: usize = 32;

/// Radical inverse of `i` in `base` — the van der Corput sequence.
///
/// The probes below deliberately avoid a regular lattice, which can
/// resonate with planar geometry: rows of a grid may fall wholly inside or
/// wholly outside a thin oblique slab, biasing its measured volume. A
/// Halton sequence has no lattice to resonate, so a thin feature keeps
/// honest √n error bars — measured on the 0.5 mm blade of
/// `torr_boolean_catalogue::b1`, which fills 7.5% of its own bounding box,
/// 1728 Halton probes estimate 143.7 mm³ against a true 146.3. It is
/// deterministic, so the verdict is reproducible run to run.
fn radical_inverse(mut i: usize, base: usize) -> f64 {
    let inv = 1.0 / base as f64;
    let mut f = inv;
    let mut r = 0.0;
    while i > 0 {
        r += (i % base) as f64 * f;
        i /= base;
        f *= inv;
    }
    r
}

/// Share of the demonstrated overlap a Difference must remove to count as
/// having cut at all. A correct cut removes ~100% of it; the 2026-08-11
/// boss-and-bore failure removed 0.6%.
const NO_OP_REMOVAL_FRACTION: f64 = 0.25;

/// How large the predicted removal must be, relative to the minuend, before
/// the guard is willing to judge at all.
///
/// `removed` is a difference of volumes taken from two meshes that
/// discretise the same curved surfaces on *different* schedules: a boolean
/// result's rims are sag-adaptive, a bare operand's are not. The systematic
/// gap between them is of the order of a chord deficit — 0.65% of the volume
/// for a 32-segment circle — and it can dwarf the quantity being measured.
/// Cutting a 147 mm³ blade out of an 82,000 mm³ cylinder measures as a
/// *negative* 382 mm³ removal for exactly this reason
/// (`torr_boolean_catalogue::b1_difference_dual`).
///
/// So the guard only judges wholesale removals, where the signal stands
/// clear of that noise. At 2% it sits 3× above the coarse-circle deficit,
/// while the failures it exists to catch predict removals of 16% (the
/// boss-and-bore bore) and 8% (the oblique-face bore) of their minuends.
/// Below 2% of the part the probes decide instead: a cut that left more than
/// half of the places both operands fill has not happened.
const MIN_PREDICTED_REMOVAL_FRACTION: f64 = 0.02;

/// Did a Difference leave its minuend essentially untouched while the two
/// operands demonstrably share interior volume?
///
/// This is the one wrong-solid mode the pipeline cannot see from the inside:
/// every stage reports success, the result mesh is closed with positive
/// volume, and the answer is (near enough) the minuend — the cut never
/// happened. Both 2026-08-11 field reports landed here (a bore breaking out
/// through the side face of a union'd boss, and a bore crossing a 45°
/// derived face), and in each the only symptom was the number.
///
/// Note it is *near enough*, not exactly zero: the boss-and-bore failure
/// still shaved 0.1% off the union, because the bore's wall was partly
/// present even though its interior was never removed. A strict
/// zero-removal test would have let that through, so the measure is
/// removal against the overlap the probes actually demonstrate.
///
/// Unlike the sampled oracles this module used to carry (see the header),
/// this one cannot false-positive on thin geometry, because it errs in the
/// only direction sampling is allowed to:
///
/// * a probe reports overlap only by landing strictly inside BOTH operands,
///   which a coarse grid can miss but cannot invent — so a thin cut the grid
///   cannot resolve predicts *less* removal, never more, and stays exempt.
///   That is exactly the population the old oracles tripped over (a 3.2 mm³
///   plate, a sheet-metal wall);
/// * the verdict needs the removal to fall a full 4× short of a prediction
///   built from at least [`MIN_OVERLAP_PROBES`] hits, a gap wider than the
///   grid's own sampling error at that count.
///
/// The grid spans the *overlap* of the two bounding boxes, not the whole
/// scene, so its cells are as small as the shared region itself.
pub(crate) fn difference_removed_nothing(
    result: &TriangleMesh,
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
) -> bool {
    let (Some((min_a, max_a)), Some((min_b, max_b))) = (mesh_aabb(mesh_a), mesh_aabb(mesh_b))
    else {
        return false;
    };
    let vol_a = mesh_signed_volume(mesh_a).abs();
    if !vol_a.is_finite() || vol_a <= 0.0 {
        return false;
    }
    let removed = vol_a - mesh_signed_volume(result).abs();
    if !removed.is_finite() {
        return false;
    }

    // Overlap box — `boolean_op` has already established the AABBs meet.
    let mut min = [0.0f64; 3];
    let mut span = [0.0f64; 3];
    for k in 0..3 {
        min[k] = min_a[k].max(min_b[k]);
        let hi = max_a[k].min(max_b[k]);
        span[k] = hi - min[k];
        if !span[k].is_finite() || span[k] <= 0.0 {
            return false;
        }
    }
    let box_vol = span[0] * span[1] * span[2];
    if !box_vol.is_finite() || box_vol <= 0.0 {
        return false;
    }

    // Thousands of probes against the same pair of meshes: index them
    // once instead of re-scanning every triangle per probe. The index
    // answers exactly what `point_in_mesh` does (see `MeshRayIndex`).
    let idx_a = MeshRayIndex::new(mesh_a);
    let idx_b = MeshRayIndex::new(mesh_b);

    let n = OVERLAP_PROBES;
    let mut shared: Vec<Point3> = Vec::new();
    for i in 0..n {
        // Halton, bases 2/3/5 — see `radical_inverse`.
        let p = Point3::new(
            min[0] + span[0] * radical_inverse(i + 1, 2),
            min[1] + span[1] * radical_inverse(i + 1, 3),
            min[2] + span[2] * radical_inverse(i + 1, 5),
        );
        if idx_a.contains(&p) && idx_b.contains(&p) {
            shared.push(p);
        }
    }
    let both = shared.len();
    if both < MIN_OVERLAP_PROBES {
        // Shared region too small to resolve — stay silent rather than guess.
        return false;
    }
    let predicted = box_vol * both as f64 / n as f64;
    // Under the boolean diagnostics flag, show the numbers behind the
    // verdict. This is what identified `torture::chain-17` step 2 as an
    // EXACT no-op (removed 0.000 against a 1068 mm³ overlap resolved by
    // 1031 of 1728 probes) rather than a marginal cut.
    if std::env::var_os("VCAD_BOOLEAN_WARN").is_some() {
        eprintln!(
            "vcad boolean: no-op probe — minuend {vol_a:.3}, removed {removed:.3}, \
             overlap {both}/{n} probes ≈ {predicted:.3}, floor {:.3}",
            MIN_PREDICTED_REMOVAL_FRACTION * vol_a
        );
    }
    if predicted < MIN_PREDICTED_REMOVAL_FRACTION * vol_a {
        // Below the tessellation noise floor the volumes prove nothing. See
        // `MIN_PREDICTED_REMOVAL_FRACTION`. Whether the places both operands
        // fill are still filled does.
        let idx = MeshRayIndex::new(result);
        let left = shared.iter().filter(|p| idx.contains(p)).count();
        return 2 * left > both;
    }
    removed < NO_OP_REMOVAL_FRACTION * predicted
}

fn mesh_aabb(mesh: &TriangleMesh) -> Option<([f64; 3], [f64; 3])> {
    if mesh.vertices.is_empty() {
        return None;
    }
    let mut min = [f64::INFINITY; 3];
    let mut max = [f64::NEG_INFINITY; 3];
    for v in mesh.vertices.chunks(3) {
        for k in 0..3 {
            min[k] = min[k].min(v[k] as f64);
            max[k] = max[k].max(v[k] as f64);
        }
    }
    Some((min, max))
}

/// Did a Difference return the minuend untouched, or nothing at all, although
/// the operands' surfaces prove that both are wrong?
///
/// [`difference_removed_nothing`] cannot judge a cut that few of its probes
/// hit. An untouched
/// minuend is another matter: the same triangles come back, there is no such
/// noise. One stretch of either surface that runs inside the other solid then
/// proves that the cut is missing. A drill through a torus fails this way,
/// because that pair of surfaces has no exact intersection.
///
/// Likewise nothing may be left only if no part of the minuend's surface runs
/// outside the subtrahend.
///
/// Stretches nearer to the other surface than the meshes are to the true
/// shape don't count: a plug in a hole of its own radius overlaps it by the
/// chord sag.
pub(crate) fn difference_lost_the_cut(
    result: &TriangleMesh,
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
    segments: u32,
) -> bool {
    let empty = result.indices.is_empty();
    let vol_a = mesh_signed_volume(mesh_a);
    let untouched = result.indices.len() == mesh_a.indices.len()
        && (mesh_signed_volume(result) - vol_a).abs() <= 1e-9 * vol_a.abs();
    if !empty && !untouched {
        return false;
    }
    let (Some((min_a, max_a)), Some((min_b, max_b))) = (mesh_aabb(mesh_a), mesh_aabb(mesh_b))
    else {
        return false;
    };
    let skin = mesh_skin((min_a, max_a), (min_b, max_b), segments);
    if empty {
        return surface_runs(mesh_a, mesh_b, skin, false, Depth::Sampled);
    }
    surface_runs(mesh_b, mesh_a, skin, true, Depth::Sampled)
        || surface_runs(mesh_a, mesh_b, skin, true, Depth::Sampled)
}

/// How far two meshes may lie from the true shapes together: stretches of one
/// that are nearer to the other don't count.
fn mesh_skin(a: ([f64; 3], [f64; 3]), b: ([f64; 3], [f64; 3]), segments: u32) -> f64 {
    let reach = |(lo, hi): ([f64; 3], [f64; 3])| {
        (0..3).map(|k| (hi[k] - lo[k]).powi(2)).sum::<f64>().sqrt() * 0.5
    };
    let sag = 1.0 - (std::f64::consts::PI / f64::from(segments.max(3))).cos();
    (1.5 * sag * reach(a).min(reach(b))).max(1e-3)
}

/// Did a Union return both operands side by side or only one of them, or an
/// Intersection one of them whole or nothing, although their surfaces prove
/// that wrong?
///
/// That is what a boolean falls back to when it finds no crossing or can't
/// split a surface, or when it splits one and keeps the wrong pieces. It is
/// right when the operands don't meet. If they do, the result is closed all the
/// same, and its volume can be off by less than a rough estimate notices: a
/// thin bar on a ball counts what it shares with the ball twice. So the volume
/// only says where to look, and the surfaces decide, as in
/// [`difference_lost_the_cut`].
pub(crate) fn operands_left_uncut(
    result: &TriangleMesh,
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
    op: BooleanOp,
    segments: u32,
) -> bool {
    let (Some(box_a), Some(box_b)) = (mesh_aabb(mesh_a), mesh_aabb(mesh_b)) else {
        return false;
    };
    let volume = mesh_signed_volume(result);
    let (vol_a, vol_b) = (mesh_signed_volume(mesh_a), mesh_signed_volume(mesh_b));
    let (count_a, count_b) = (mesh_a.indices.len(), mesh_b.indices.len());
    // The very same triangles, or a volume that could be theirs.
    let same = |indices: usize, other: f64| {
        result.indices.len() == indices && (volume - other).abs() <= 1e-9 * other.abs()
    };
    // Generous: the result can be meshed much finer than the operands were.
    let slack = 0.05 * vol_a.abs().min(vol_b.abs());
    let near = |other: f64| (volume - other).abs() <= slack;
    let skin = mesh_skin(box_a, box_b, segments);
    let runs = |mesh, other, inside| surface_runs(mesh, other, skin, inside, Depth::Measured);
    // The result has triangles of its own along the round faces of both.
    let wide = mesh_skin(box_a, box_a, segments).max(mesh_skin(box_b, box_b, segments));
    let strays = |mesh, other, inside| surface_runs(mesh, other, wide, inside, Depth::Measured);
    // Where two faces meet at a flat angle, the straight steps along their
    // curve cut its corners, and by more than `wide`. What such a step leaves
    // in the other body is little next to how deep the bodies overlap.
    let leftover = |mesh, other| {
        strays(result, other, true) && {
            let steps = 0.4 * overlap_depth(mesh, other);
            surface_runs(result, other, wide, true, Depth::Curve { steps })
        }
    };
    match op {
        BooleanOp::Union => {
            if same(count_a + count_b, vol_a + vol_b) {
                return runs(mesh_a, mesh_b, true) || runs(mesh_b, mesh_a, true);
            }
            if same(count_a, vol_a) {
                return runs(mesh_b, mesh_a, false);
            }
            if same(count_b, vol_b) {
                return runs(mesh_a, mesh_b, false);
            }
            (volume >= vol_a + vol_b - slack
                && (leftover(mesh_b, mesh_a) || leftover(mesh_a, mesh_b)))
                || (near(vol_a) && strays(mesh_b, result, false))
                || (near(vol_b) && strays(mesh_a, result, false))
        }
        BooleanOp::Intersection if result.indices.is_empty() => {
            runs(mesh_a, mesh_b, true) || runs(mesh_b, mesh_a, true)
        }
        BooleanOp::Intersection => {
            if same(count_a, vol_a) {
                return runs(mesh_a, mesh_b, false);
            }
            if same(count_b, vol_b) {
                return runs(mesh_b, mesh_a, false);
            }
            (near(vol_a) && strays(result, mesh_b, false))
                || (near(vol_b) && strays(result, mesh_a, false))
        }
        BooleanOp::Difference => false,
    }
}

/// How [`surface_runs`] makes sure of a stretch.
#[derive(Clone, Copy)]
enum Depth {
    /// By sample points around its middle.
    Sampled,
    /// By the true distance as well. A stretch that lies in the surface of the
    /// other body, down in a narrow notch, has all sample points around it on
    /// one side. A result shares stretches with its operands all the time.
    Measured,
    /// Like `Measured`, and an edge with both ends on the other body's surface,
    /// as near as the two meshes can tell, has to run deeper than `steps`: it
    /// can be a step along the curve where the bodies meet. Edges across a piece
    /// that was left in go deeper: one of them passes within half the piece's
    /// radius of its middle.
    Curve { steps: f64 },
}

/// The distance from `p` to the nearest of the triangles.
fn distance_to(p: &Point3, tris: &[[Point3; 3]]) -> f64 {
    tris.iter()
        .map(|[a, b, c]| crate::classify::point_triangle_dist(p, a, b, c))
        .fold(f64::INFINITY, f64::min)
}

fn triangles(mesh: &TriangleMesh) -> Vec<[Point3; 3]> {
    let point = |i: u32| {
        let v = &mesh.vertices[i as usize * 3..i as usize * 3 + 3];
        Point3::new(f64::from(v[0]), f64::from(v[1]), f64::from(v[2]))
    };
    let tris = mesh.indices.as_chunks::<3>().0;
    tris.iter().map(|t| t.map(point)).collect()
}

/// How deep the surface of `mesh` goes into the solid bounded by `other`, from
/// the ends of its triangle edges and the middles of their pieces inside.
fn overlap_depth(mesh: &TriangleMesh, other: &TriangleMesh) -> f64 {
    let tris = triangles(other);
    let index = MeshRayIndex::new(other);
    let mut deepest = 0.0f64;
    for [a, b, c] in triangles(mesh) {
        for (p, q) in [(a, b), (b, c), (c, a)] {
            let d = q - p;
            let mut cuts = vec![0.0, 0.0, 1.0];
            cuts.extend(tris.iter().filter_map(|t| crossing(&p, &d, t)));
            cuts.sort_by(f64::total_cmp);
            for w in cuts.windows(2) {
                let m = p + d * (0.5 * (w[0] + w[1]));
                if index.contains(&m) {
                    deepest = deepest.max(distance_to(&m, &tris));
                }
            }
        }
    }
    deepest
}

/// Does some stretch of `mesh`'s triangle edges run inside (or outside) the
/// solid bounded by `other`, at least `skin` away from its surface?
///
/// The edges are taken apart where they pass through `other`, and the middle
/// of each piece is tested. So a thin wall in the middle of a long edge is
/// found, which looking at end points and mid points misses.
fn surface_runs(
    mesh: &TriangleMesh,
    other: &TriangleMesh,
    skin: f64,
    inside: bool,
    depth: Depth,
) -> bool {
    let Some((lo, hi)) = mesh_aabb(other) else {
        return false;
    };
    let point = |m: &TriangleMesh, i: u32| {
        let v = &m.vertices[i as usize * 3..i as usize * 3 + 3];
        Point3::new(f64::from(v[0]), f64::from(v[1]), f64::from(v[2]))
    };
    let tris = triangles(other);
    let index = MeshRayIndex::new(other);
    // Along the axes and the diagonals: where faces of the two solids lie in
    // one plane, a step along an axis can stay in that plane, where inside and
    // outside are a matter of luck.
    let around = |p: Point3| {
        let steps = [-1.0, 0.0, 1.0];
        steps.into_iter().flat_map(move |x| {
            steps.into_iter().flat_map(move |y| {
                steps.into_iter().map(move |z| {
                    let d = Vec3::new(x, y, z);
                    p + d * (skin / d.norm().max(1.0))
                })
            })
        })
    };
    let apart = |m: Point3, p: &Point3, q: &Point3| match depth {
        Depth::Sampled => true,
        Depth::Measured => distance_to(&m, &tris) >= 0.99 * skin,
        Depth::Curve { steps } => {
            let deep = distance_to(&m, &tris);
            deep >= 0.99 * skin
                && (deep >= steps || [p, q].iter().any(|e| distance_to(e, &tris) >= 2.0 * skin))
        }
    };
    let clear = |m: Point3, p: &Point3, q: &Point3| {
        around(m).all(|s| index.contains(&s) == inside) && apart(m, p, q)
    };
    let mut seen = vcad_kernel_math::hash::HashSet::default();
    for t in mesh.indices.as_chunks::<3>().0 {
        for (i, j) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (p, q) = (point(mesh, i), point(mesh, j));
            let key = |v: Point3| [v.x, v.y, v.z].map(f64::to_bits);
            let (kp, kq) = (key(p), key(q));
            if kp == kq || !seen.insert((kp.min(kq), kp.max(kq))) {
                continue;
            }
            let d = q - p;
            let meets = (0..3).all(|k| {
                let (a, b) = (coordinate(&p, k), coordinate(&q, k));
                a.min(b) <= hi[k] && a.max(b) >= lo[k]
            });
            let mut cuts = vec![0.0, 1.0];
            if meets {
                cuts.extend(tris.iter().filter_map(|t| crossing(&p, &d, t)));
            }
            cuts.sort_by(f64::total_cmp);
            let length = d.norm();
            for w in cuts.windows(2) {
                if (w[1] - w[0]) * length > skin && clear(p + d * (0.5 * (w[0] + w[1])), &p, &q) {
                    return true;
                }
            }
        }
    }
    false
}

fn coordinate(p: &Point3, k: usize) -> f64 {
    [p.x, p.y, p.z][k]
}

/// Where along `p + t d`, `0 < t < 1`, the triangle is met.
fn crossing(p: &Point3, d: &Vec3, [a, b, c]: &[Point3; 3]) -> Option<f64> {
    for k in 0..3 {
        let (s, e) = (coordinate(p, k), coordinate(&(*p + *d), k));
        let v = [a, b, c].map(|v| coordinate(v, k));
        if s.max(e) < v[0].min(v[1]).min(v[2]) || s.min(e) > v[0].max(v[1]).max(v[2]) {
            return None;
        }
    }
    let (u, v) = (*b - *a, *c - *a);
    let h = d.cross(v);
    let det = u.dot(h);
    if det.abs() < 1e-14 {
        return None;
    }
    let s = *p - *a;
    let x = s.dot(h) / det;
    let g = s.cross(u);
    let y = d.dot(g) / det;
    let t = v.dot(g) / det;
    (x >= 0.0 && y >= 0.0 && x + y <= 1.0 && t > 0.0 && t < 1.0).then_some(t)
}

/// Slack on the union volume bound, as a fraction of `vol(A) + vol(B)`.
///
/// The bound itself is exact; the slack absorbs tessellation schedules. A
/// result's rims are re-sampled sag-adaptively, so its curved faces can read a
/// fraction of a percent larger than the operands' inscribed polygons (0.64%
/// at 32 segments). 2% keeps every such difference out and still catches the
/// failures this guards against, which are gross: the rana-60 stator's tangent
/// fillet blocks read +46% and −46%.
const UNION_VOLUME_SLACK: f64 = 0.02;

/// Sound post-hoc check for a Union: `max(vol A, vol B) ≤ vol(A ∪ B) ≤ vol A +
/// vol B`, always. Unlike the sampled oracles this module tried and removed,
/// the bound is a theorem, not an estimate — thin features cannot fool it —
/// so a result outside it (beyond tessellation slack) is definitely the wrong
/// solid.
///
/// Measured on the rana-60 stator: a ring, a tab and fillet blocks whose cut
/// cylinders are tangent to the ring's face. The sixth union returned a
/// 7314 mm³ "analytic" solid from operands totalling 5006 mm³ (298
/// non-manifold edges), and the whole 50-stage part came out at a third of
/// its true volume while reporting `Analytic` throughout.
pub(crate) fn union_volume_out_of_bounds(
    result: &TriangleMesh,
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
) -> bool {
    let (va, vb, vr) = (
        mesh_signed_volume(mesh_a),
        mesh_signed_volume(mesh_b),
        mesh_signed_volume(result),
    );
    // An operand that does not read as a positive solid cannot bound anything.
    if !(va.is_finite() && vb.is_finite() && vr.is_finite()) || va <= 0.0 || vb <= 0.0 {
        return false;
    }
    let slack = UNION_VOLUME_SLACK * (va + vb);
    vr > va + vb + slack || vr < va.max(vb) - slack
}

/// Does `result` disagree grossly with the volume the operation's set
/// semantics predict from the operands?
///
/// **Only sound on arrangements already flagged as unrepresentable.** The
/// prediction comes from a stratified point grid, which cannot resolve
/// features thinner than its cell size — a 3.2 mm³ sheet-metal plate reads
/// as zero predicted volume on a 12³ grid — so applying this to every
/// boolean false-positives on legitimate thin geometry and routes correct
/// results into the coarse fallback. Restricted to flagged arrangements it
/// is decisive, because those are curved-surface crossings whose failures
/// are wholesale (an entire pocket missing) rather than sliver-scale.
pub(crate) fn volume_disagrees_grossly(
    result: &TriangleMesh,
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
    op: BooleanOp,
) -> bool {
    let (Some((min_a, max_a)), Some((min_b, max_b))) = (mesh_aabb(mesh_a), mesh_aabb(mesh_b))
    else {
        return false;
    };
    let min = [
        min_a[0].min(min_b[0]),
        min_a[1].min(min_b[1]),
        min_a[2].min(min_b[2]),
    ];
    let max = [
        max_a[0].max(max_b[0]),
        max_a[1].max(max_b[1]),
        max_a[2].max(max_b[2]),
    ];
    let span = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    let box_vol = span[0] * span[1] * span[2];
    if !box_vol.is_finite() || box_vol <= 0.0 {
        return false;
    }

    let idx_a = MeshRayIndex::new(mesh_a);
    let idx_b = MeshRayIndex::new(mesh_b);
    let got = mesh_signed_volume(result).abs();

    // Coarse pass: a 12³ cell-centred grid. Cheap, and decisive for the
    // wholesale failures this check exists for (a missing pocket, an
    // emptied result).
    let (predicted, cell) = sampled_volume(&idx_a, &idx_b, op, min, span, PROBES_PER_AXIS);
    // Absolute slack of a few cells: the estimator cannot resolve a
    // prediction finer than its own cell, so tiny results must not trip on
    // quantisation alone.
    // Measure against the prediction, not against whichever value is
    // larger: a result that is wrong by *gaining* the tool's volume would
    // otherwise widen its own tolerance and slip through.
    let disagrees = |predicted: f64, cell: f64| {
        let slack = VOLUME_RTOL * predicted + 3.0 * cell;
        (got - predicted).abs() > slack
    };
    if std::env::var_os("VCAD_BOOLEAN_WARN").is_some() {
        eprintln!(
            "vcad boolean: {op:?} volume oracle: predicted {predicted:.1} got {got:.1} \
             slack {:.1}",
            VOLUME_RTOL * predicted + 3.0 * cell
        );
    }
    if !disagrees(predicted, cell) {
        return false;
    }
    // Second opinion before condemning. The grid above spans both
    // operands, so on a thin-walled part almost no probe lands in material:
    // a 3.5 mm vacuum-chamber wall in a 160 mm box put 112 of 1728 probes
    // inside, predicted 327k mm³ for a (correct, analytic) 410k result, and
    // the port bore was swapped for triangle soup. The operands' own mesh
    // volumes are exact, so only the overlap needs estimating — and that
    // lives in the intersection of the two boxes, where the same probe
    // budget resolves it far more finely.
    !overlap_prediction_agrees(got, mesh_a, mesh_b, &idx_a, &idx_b, op)
}

/// Does `got` agree with the volume predicted from the operands' exact mesh
/// volumes and a probe-grid estimate of their overlap `|A ∩ B|`, taken over
/// the intersection of their bounding boxes?
fn overlap_prediction_agrees(
    got: f64,
    mesh_a: &TriangleMesh,
    mesh_b: &TriangleMesh,
    idx_a: &MeshRayIndex,
    idx_b: &MeshRayIndex,
    op: BooleanOp,
) -> bool {
    let (Some((min_a, max_a)), Some((min_b, max_b))) = (mesh_aabb(mesh_a), mesh_aabb(mesh_b))
    else {
        return false;
    };
    let va = mesh_signed_volume(mesh_a);
    let vb = mesh_signed_volume(mesh_b);
    // An inside-out or open operand has no trustworthy volume to build on.
    if !(va.is_finite() && vb.is_finite() && va > 0.0 && vb > 0.0) {
        return false;
    }
    let lo = [0, 1, 2].map(|c| min_a[c].max(min_b[c]));
    let hi = [0, 1, 2].map(|c| max_a[c].min(max_b[c]));
    let span = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
    let agrees = |points: &mut dyn ExactSizeIterator<Item = [f64; 3]>| {
        let count = points.len();
        let (overlap, cell) = if span.iter().all(|&s| s > 0.0) {
            let cell = span[0] * span[1] * span[2] / count as f64;
            let inside = points
                .map(|f| {
                    Point3::new(
                        lo[0] + span[0] * f[0],
                        lo[1] + span[1] * f[1],
                        lo[2] + span[2] * f[2],
                    )
                })
                .filter(|p| idx_a.contains(p) && idx_b.contains(p))
                .count();
            (cell * inside as f64, cell)
        } else {
            (0.0, 0.0)
        };
        let predicted = match op {
            BooleanOp::Union => va + vb - overlap,
            BooleanOp::Difference => va - overlap,
            BooleanOp::Intersection => overlap,
        };
        // The estimate's error scales with the overlap, not with the part; the
        // operand term covers tessellation differences between the operand
        // meshes and the result's.
        let slack = OVERLAP_RTOL * overlap + 3.0 * cell + OPERAND_RTOL * va.max(vb);
        if std::env::var_os("VCAD_BOOLEAN_WARN").is_some() {
            eprintln!(
                "vcad boolean: {op:?} overlap oracle ({count} probes): |A| {va:.1} |B| {vb:.1} \
                 overlap {overlap:.1} predicted {predicted:.1} got {got:.1} slack {slack:.1}"
            );
        }
        (got - predicted).abs() <= slack
    };
    let n = PROBES_PER_AXIS;
    let frac = |t: usize| (t as f64 + 0.5) / n as f64;
    let mut grid = (0..n * n * n).map(|t| [frac(t / (n * n)), frac(t / n % n), frac(t % n)]);
    // The rows of a grid can all pass beside a thin overlap: a flange let
    // 1.2 mm into the wall round a hole read as no overlap at all.
    agrees(&mut grid) || agrees(&mut (0..FINE_PROBES).map(scattered))
}

/// How many scattered probes settle an overlap the grid disagrees about.
const FINE_PROBES: usize = 16 * PROBES_PER_AXIS * PROBES_PER_AXIS * PROBES_PER_AXIS;

/// Point `i` of an even scatter over the unit cube that never falls into rows
/// (multiples of the powers of the root of x⁴ = x + 1).
fn scattered(i: usize) -> [f64; 3] {
    const ROOT: f64 = 1.220_744_084_605_759_5;
    [ROOT, ROOT * ROOT, ROOT * ROOT * ROOT].map(|g| (0.5 + (i + 1) as f64 / g).fract())
}

/// Volume the operation's set semantics predict from `n³` point probes of
/// the operands over the box `min + [0, span]`, cell-centred. Returns the
/// prediction and the cell volume.
fn sampled_volume(
    idx_a: &MeshRayIndex,
    idx_b: &MeshRayIndex,
    op: BooleanOp,
    min: [f64; 3],
    span: [f64; 3],
    n: usize,
) -> (f64, f64) {
    let expect = |in_a: bool, in_b: bool| match op {
        BooleanOp::Union => in_a || in_b,
        BooleanOp::Difference => in_a && !in_b,
        BooleanOp::Intersection => in_a && in_b,
    };
    let mut inside = 0usize;
    for i in 0..n {
        for j in 0..n {
            for l in 0..n {
                let at =
                    |axis: usize, t: usize| min[axis] + span[axis] * (t as f64 + 0.5) / n as f64;
                let p = Point3::new(at(0, i), at(1, j), at(2, l));
                if expect(idx_a.contains(&p), idx_b.contains(&p)) {
                    inside += 1;
                }
            }
        }
    }
    let box_vol = span[0] * span[1] * span[2];
    let cells = (n * n * n) as f64;
    (box_vol * inside as f64 / cells, box_vol / cells)
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_kernel_math::Transform;
    use vcad_kernel_primitives::{make_cube, make_cylinder, BRepSolid};
    use vcad_kernel_tessellate::tessellate_brep;

    const SEGMENTS: u32 = 32;

    fn translated_cube(s: f64, dx: f64, dy: f64, dz: f64) -> BRepSolid {
        translated(make_cube(s, s, s), dx, dy, dz)
    }

    fn translated(mut c: BRepSolid, dx: f64, dy: f64, dz: f64) -> BRepSolid {
        let t = Transform::translation(dx, dy, dz);
        for (_, v) in &mut c.topology.vertices {
            v.point = t.apply_point(&v.point);
        }
        c.geometry.surfaces = c
            .geometry
            .surfaces
            .drain(..)
            .map(|s| s.transform(&t))
            .collect();
        c
    }

    /// A Difference that returned its minuend untouched, against a
    /// subtrahend sitting wholly inside it, is unambiguously wrong.
    #[test]
    fn no_op_difference_against_a_contained_tool_is_caught() {
        let a = make_cube(20.0, 20.0, 20.0);
        let b = translated_cube(10.0, 5.0, 5.0, 5.0);
        let mesh_a = tessellate_brep(&a, SEGMENTS);
        let mesh_b = tessellate_brep(&b, SEGMENTS);
        // The wrong answer the guard exists to catch: the minuend, verbatim.
        assert!(difference_removed_nothing(&mesh_a, &mesh_a, &mesh_b));
    }

    /// The same operands cut correctly must not trip it.
    #[test]
    fn a_correct_difference_is_not_flagged() {
        let a = make_cube(20.0, 20.0, 20.0);
        let b = translated_cube(10.0, 5.0, 5.0, 5.0);
        let mesh_a = tessellate_brep(&a, SEGMENTS);
        let mesh_b = tessellate_brep(&b, SEGMENTS);
        let result = crate::boolean_op(&a, &b, BooleanOp::Difference, SEGMENTS)
            .expect("difference should succeed")
            .to_mesh(SEGMENTS);
        assert!(!difference_removed_nothing(&result, &mesh_a, &mesh_b));
    }

    /// Operands whose bounding boxes meet but whose solids do not share
    /// interior volume: the Difference correctly removes nothing, and the
    /// guard must stay silent. This is the case a naive "bboxes overlap but
    /// nothing was removed" rule would condemn.
    #[test]
    fn touching_but_disjoint_operands_are_not_flagged() {
        let a = make_cube(20.0, 20.0, 20.0);
        // Shares only the x = 20 plane — zero shared interior.
        let b = translated_cube(20.0, 20.0, 0.0, 0.0);
        let mesh_a = tessellate_brep(&a, SEGMENTS);
        let mesh_b = tessellate_brep(&b, SEGMENTS);
        assert!(!difference_removed_nothing(&mesh_a, &mesh_a, &mesh_b));
    }

    /// A thin-walled tube cut correctly must not be condemned. A 12³
    /// cell-centred grid over a 0.8 mm wall on r = 20 has no probe inside
    /// the wall at all and predicts an empty result (the same aliasing read
    /// a correct DN40 tee 18% light and sent it to the mesh fallback); the
    /// overlap oracle, judging only the overlap from exact operand volumes,
    /// acquits it.
    #[test]
    fn thin_walled_tube_is_not_condemned_by_grid_aliasing() {
        let a = make_cylinder(20.0, 100.0, SEGMENTS);
        let b = translated(make_cylinder(19.2, 110.0, SEGMENTS), 0.0, 0.0, -5.0);
        let mesh_a = tessellate_brep(&a, SEGMENTS);
        let mesh_b = tessellate_brep(&b, SEGMENTS);
        let result = crate::boolean_op(&a, &b, BooleanOp::Difference, SEGMENTS)
            .expect("difference should succeed")
            .to_mesh(SEGMENTS);
        let truth = std::f64::consts::PI * (20.0f64.powi(2) - 19.2f64.powi(2)) * 100.0;
        let got = mesh_signed_volume(&result);
        assert!(
            (got - truth).abs() < 0.02 * truth,
            "tube volume {got} vs {truth}"
        );
        // Pin the premise: the coarse grid alone would condemn this.
        let ((a0, a1), (b0, b1)) = (mesh_aabb(&mesh_a).unwrap(), mesh_aabb(&mesh_b).unwrap());
        let min = [a0[0].min(b0[0]), a0[1].min(b0[1]), a0[2].min(b0[2])];
        let span = [0, 1, 2].map(|k| a1[k].max(b1[k]) - min[k]);
        let (coarse, _) = sampled_volume(
            &MeshRayIndex::new(&mesh_a),
            &MeshRayIndex::new(&mesh_b),
            BooleanOp::Difference,
            min,
            span,
            PROBES_PER_AXIS,
        );
        assert!(
            coarse < 0.5 * truth,
            "coarse grid should alias here: {coarse}"
        );
        assert!(!volume_disagrees_grossly(
            &result,
            &mesh_a,
            &mesh_b,
            BooleanOp::Difference
        ));
    }

    /// A flange let into the wall round a hole overlaps it by a ring 1.2 mm
    /// wide and 1.5 mm deep. Every row of the probe grid misses that ring; the
    /// union is right all the same, and the two pieces just put together are
    /// not.
    #[test]
    fn a_thin_ring_of_overlap_is_measured() {
        let plate = {
            let block = translated(make_cube(90.0, 90.0, 20.0), -45.0, -45.0, 0.0);
            let hole = translated(make_cylinder(36.0, 30.0, SEGMENTS), 0.0, 0.0, -5.0);
            crate::boolean_op(&block, &hole, BooleanOp::Difference, SEGMENTS)
                .ok()
                .and_then(|r| r.into_brep())
                .expect("a plate with a hole")
        };
        let flange = {
            let disc = translated(make_cylinder(37.2, 5.0, SEGMENTS), 0.0, 0.0, 18.5);
            let hole = translated(make_cylinder(30.0, 9.0, SEGMENTS), 0.0, 0.0, 16.0);
            crate::boolean_op(&disc, &hole, BooleanOp::Difference, SEGMENTS)
                .ok()
                .and_then(|r| r.into_brep())
                .expect("a flange")
        };
        let mesh_a = tessellate_brep(&plate, SEGMENTS);
        let mesh_b = tessellate_brep(&flange, SEGMENTS);
        let (a, b) = (MeshRayIndex::new(&mesh_a), MeshRayIndex::new(&mesh_b));
        let (va, vb) = (mesh_signed_volume(&mesh_a), mesh_signed_volume(&mesh_b));
        let ring = std::f64::consts::PI * (37.2f64.powi(2) - 36.0f64.powi(2)) * 1.5;
        let ok = |got| overlap_prediction_agrees(got, &mesh_a, &mesh_b, &a, &b, BooleanOp::Union);
        assert!(ok(va + vb - ring));
        assert!(!ok(va + vb + 2.0 * ring));
        assert!(!ok(va));
        let points: Vec<_> = (0..FINE_PROBES).map(scattered).collect();
        for axis in 0..3 {
            let mean = points.iter().map(|p| p[axis]).sum::<f64>() / points.len() as f64;
            assert!((mean - 0.5).abs() < 1e-3, "axis {axis}: {mean}");
        }
    }

    /// The confirming pass only acquits: a result that is wholesale wrong
    /// (the cut never happened) is still condemned.
    #[test]
    fn skipped_cut_is_still_condemned() {
        let a = make_cylinder(20.0, 100.0, SEGMENTS);
        let b = translated(make_cylinder(18.5, 110.0, SEGMENTS), 0.0, 0.0, -5.0);
        let mesh_a = tessellate_brep(&a, SEGMENTS);
        let mesh_b = tessellate_brep(&b, SEGMENTS);
        assert!(volume_disagrees_grossly(
            &mesh_a,
            &mesh_a,
            &mesh_b,
            BooleanOp::Difference
        ));
    }

    /// A thin-walled vessel with a port bore: the full-box probe grid
    /// cannot resolve the 3.5 mm wall and misjudges every result, so the
    /// overlap-based second opinion is the only judge. It must acquit the
    /// correct cut and still condemn a skipped one.
    #[test]
    fn thin_wall_port_bore_is_judged_on_its_overlap() {
        use crate::{boolean_op, BooleanOp};
        use vcad_kernel_primitives::make_cylinder;

        let moved = |mut c: BRepSolid, t: Transform| {
            for (_, v) in &mut c.topology.vertices {
                v.point = t.apply_point(&v.point);
            }
            c.geometry.surfaces = c
                .geometry
                .surfaces
                .drain(..)
                .map(|s| s.transform(&t))
                .collect();
            c
        };
        let z = |r: f64, z0: f64, z1: f64| {
            moved(
                make_cylinder(r, z1 - z0, SEGMENTS),
                Transform::translation(0.0, 0.0, z0),
            )
        };
        let y = |r: f64, y0: f64, y1: f64| {
            moved(
                make_cylinder(r, y1 - y0, SEGMENTS),
                Transform::translation(0.0, y0, 0.0)
                    .then(&Transform::rotation_x(-std::f64::consts::FRAC_PI_2)),
            )
        };
        let cut = |a: &BRepSolid, b: &BRepSolid, op| {
            boolean_op(a, b, op, SEGMENTS)
                .expect("boolean")
                .into_brep()
                .expect("brep")
        };
        let shell = cut(
            &z(79.5, -79.5, 79.5),
            &y(22.5, 70.0, 112.0),
            BooleanOp::Union,
        );
        let shell = cut(&shell, &z(76.0, -76.0, 76.0), BooleanOp::Difference);
        let bore = y(19.0, 60.0, 120.0);
        let bored = cut(&shell, &bore, BooleanOp::Difference);

        let mesh_shell = tessellate_brep(&shell, SEGMENTS);
        let mesh_bore = tessellate_brep(&bore, SEGMENTS);
        let mesh_bored = tessellate_brep(&bored, SEGMENTS);
        let op = BooleanOp::Difference;
        assert!(
            !volume_disagrees_grossly(&mesh_bored, &mesh_shell, &mesh_bore, op),
            "the correct cut was condemned"
        );
        assert!(
            volume_disagrees_grossly(&mesh_shell, &mesh_shell, &mesh_bore, op),
            "a skipped bore (the minuend, verbatim) was acquitted"
        );
        assert!(
            volume_disagrees_grossly(&mesh_bore, &mesh_shell, &mesh_bore, op),
            "the tool returned in place of the result was acquitted"
        );
    }
}
