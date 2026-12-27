//! Splitting of cylindrical faces along oblique (sampled) intersection curves.
//!
//! An oblique plane cutting a cylinder produces a closed ellipse that, in the
//! cylinder's (u, v) parameter space, is a single-valued sinusoid v = f(u).
//! More generally, every face this module produces is a **v-band**: a region
//! `{ (u, v) : u ∈ [u₀, u₁], lo(u) ≤ v ≤ hi(u) }` whose chains `lo`/`hi` are
//! piecewise-linear in u. The family is closed under splitting by another
//! single-valued curve — the pieces are again bands (possibly over smaller
//! u-intervals when the curve crosses a chain and pinches the region off).
//!
//! # Chains are explicit, independent vertex lists
//!
//! Each chain owns its own `(u, v)` vertex list; the two chains of a band
//! need NOT share u-columns. This is the load-bearing design decision: every
//! split operation slices the surviving chain segments VERBATIM and inserts
//! only exact cut/crossing points, so a chain that is somebody's shared rim
//! (a frozen cap ring, a neighboring band's profile) keeps exactly the
//! vertex set the neighbor carries. The former paired-column representation
//! interpolated each chain onto the union grid, which invented rim vertices
//! the neighboring face never had — a guaranteed seam crack for every
//! column the neighbor didn't share.
//!
//! Band faces are materialized as loops of two vertex chains (bottom chain
//! u-ascending, then top chain u-descending), the exact shape
//! `tessellate_ruled_two_chain` in vcad-kernel-tessellate renders verbatim
//! (its zipper triangulation accepts rails with different vertex sets), so
//! slanted/wavy boundaries survive to the mesh.
//!
//! This replaces the former behavior of returning oblique-cut cylinder faces
//! unsplit, which silently corrupted every boolean touching them (empty
//! near-containment intersections, un-trimmed pattern children, asymmetric
//! instance trimming — see `vcad-eval/tests/torr_boolean_catalogue.rs`).

use std::f64::consts::PI;

use vcad_kernel_geom::{ConeSurface, CylinderSurface, Surface};
use vcad_kernel_math::{Dir3, Point3};
use vcad_kernel_primitives::BRepSolid;
use vcad_kernel_topo::FaceId;

use crate::split::SplitResult;

/// Numeric slop for u comparisons (radians).
const U_EPS: f64 = 1e-9;
/// Minimum band height (in v) for a region to count as real material.
const V_EPS: f64 = 1e-9;
/// Largest u step (radians) a loop parse reads as carrying no direction.
///
/// A vertex another face T-inserts into this loop sits on ITS polyline, up
/// to chord sag (~1e-3 mm) off this cylinder, so its u lands a few µrad off
/// the column it should share with its neighbours. The x-wall of a tee puts
/// its seam vertex on the z-wall's saddle strip exactly so: a 3.6e-6 rad
/// spike past the strip's end column, which a strict parse read as two
/// extra direction flips and refused — skipping the flange face's cut
/// through the bore wall (a 1 mm lip, 294 open edges). Real chain steps are
/// orders of magnitude larger (rims at 1e-3 mm sag step ~1e-2 rad; even the
/// saddle samples crowding a u-extreme step ~1e-4).
const SPIKE_U: f64 = 1e-5;

/// A piecewise-linear chain v(u): `(u, v)` vertices with ascending u.
pub(crate) type Chain = Vec<(f64, f64)>;

/// A cylindrical face region `lo(u) ≤ v ≤ hi(u)`. The chains are
/// independent vertex lists (they need not share u-columns); both span the
/// same u-interval up to roughly one column of slack at either end (a pinch
/// collapsed into a single shared vertex shortens one chain). For a
/// `full_wrap` band each chain's last u equals its first u + 2π and the
/// region closes on itself around the axis.
#[derive(Debug, Clone)]
pub(crate) struct CylBand {
    /// Lower chain, ascending u.
    pub lo: Chain,
    /// Upper chain, ascending u.
    pub hi: Chain,
    /// Whether the band wraps the full circumference.
    pub full_wrap: bool,
    /// Loop-winding convention of the ORIGINAL face: false = the loop walks
    /// the lower chain ascending in u (outer-wall convention), true =
    /// descending (bore walls wind the other way).
    ///
    /// Recorded for diagnostics only — `realize_bands` emits every band in
    /// the outer-wall cycle regardless. Replaying it there double-applies an
    /// orientation the sewing stage already establishes: it inverted the
    /// r20 bore wall of a two-half-annuli union, inflating that wall's area
    /// 628 → 890 mm² and cutting the solid's volume 7777 → 6031 mm³
    /// (`half_annuli_union_full_annulus`). Replaying it earns nothing
    /// anywhere measurable — the 752-case torture corpus scores identically
    /// with and without, as does every other boolean and tessellate test.
    /// Restore the replay only alongside a case that demonstrates it is
    /// needed.
    pub reversed_winding: bool,
}

/// A closed single-valued curve on a cylinder: v = f(u), periodic in 2π.
/// `us` ascend over one period starting at `us[0]`; evaluation wraps.
#[derive(Debug, Clone)]
pub(crate) struct CylProfile {
    us: Vec<f64>,
    vs: Vec<f64>,
}

/// Whether `VCAD_BAND_DEBUG` is set, read once per process. `band_dbg!` sits
/// inside `try_parse_two_chain`, which runs per-face and up to four times per
/// face (once per tie policy), so a per-call `env::var` — which allocates and
/// takes the environment lock — is not affordable here. Mirrors
/// `split::split_debug_enabled`.
fn band_debug_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("VCAD_BAND_DEBUG").is_ok())
}

macro_rules! band_dbg {
    ($($arg:tt)*) => {
        if crate::cyl_band::band_debug_enabled() {
            eprintln!($($arg)*);
        }
    };
}

/// The surface a band lies on: a cylinder, or a cone measured from its tip.
/// `v` is the distance along the axis on both.
#[derive(Debug, Clone)]
pub(crate) struct Wall {
    pub center: Point3,
    pub axis: Dir3,
    pub ref_dir: Dir3,
    /// Radius at v = 0.
    pub radius: f64,
    /// Growth of the radius along the axis; 0 on a cylinder.
    slope: f64,
}

impl Wall {
    fn of(surface: &dyn Surface) -> Option<Wall> {
        if let Some(c) = surface.as_any().downcast_ref::<CylinderSurface>() {
            return Some(Wall {
                center: c.center,
                axis: c.axis,
                ref_dir: c.ref_dir,
                radius: c.radius,
                slope: 0.0,
            });
        }
        let c = surface.as_any().downcast_ref::<ConeSurface>()?;
        Some(Wall {
            center: c.apex,
            axis: c.axis,
            ref_dir: c.ref_dir,
            radius: 0.0,
            slope: c.half_angle.tan(),
        })
    }
}

/// Compute (u, v) cylinder coordinates of a point, u normalized to [0, 2π).
fn uv_of(p: &Point3, cyl: &Wall) -> (f64, f64) {
    let d = *p - cyl.center;
    let v = d.dot(cyl.axis.as_ref());
    let ref_dir = cyl.ref_dir.as_ref();
    let y_dir = cyl.axis.as_ref().cross(ref_dir);
    let mut u = d.dot(y_dir).atan2(d.dot(ref_dir));
    if u < 0.0 {
        u += 2.0 * PI;
    }
    if (u - 2.0 * PI).abs() < U_EPS {
        u = 0.0;
    }
    (u, v)
}

/// Evaluate the 3D point on the cylinder at (u, v).
fn point_at(cyl: &Wall, u: f64, v: f64) -> Point3 {
    let ref_dir = cyl.ref_dir.as_ref();
    let y_dir = cyl.axis.as_ref().cross(ref_dir);
    let (sin_u, cos_u) = u.sin_cos();
    cyl.center
        + (cyl.radius + cyl.slope * v) * (cos_u * *ref_dir + sin_u * y_dir)
        + v * *cyl.axis.as_ref()
}

/// Clamped linear interpolation of a chain at `u`.
fn chain_interp(chain: &Chain, u: f64) -> f64 {
    let n = chain.len();
    if u <= chain[0].0 {
        return chain[0].1;
    }
    if u >= chain[n - 1].0 {
        return chain[n - 1].1;
    }
    let i = chain.partition_point(|p| p.0 < u);
    let (ua, va) = chain[i - 1];
    let (ub, vb) = chain[i];
    if (ub - ua).abs() < U_EPS {
        va
    } else {
        va + (u - ua) / (ub - ua) * (vb - va)
    }
}

/// One-sided value of a chain at `u`. A chain may carry a vertical step — two
/// or more vertices on one column, e.g. the pair of saddle samples at a patch
/// loop's u-extreme, or a pinch connector — where `chain_interp` returns the
/// FIRST (left-hand) vertex. Code that reasons about the linear segment on one
/// side of a grid node must use the limit from that side instead: the value
/// approaching from the right is the column's LAST vertex.
fn chain_limit(chain: &Chain, u: f64, from_right: bool) -> f64 {
    let first = chain.partition_point(|p| p.0 < u - U_EPS);
    let past = chain.partition_point(|p| p.0 <= u + U_EPS);
    if first < past {
        return if from_right {
            chain[past - 1].1
        } else {
            chain[first].1
        };
    }
    chain_interp(chain, u)
}

/// Slice `chain` to `[a, b]`: exact interpolated endpoints plus every chain
/// vertex strictly inside, verbatim. A chain vertex within `U_EPS` of an
/// endpoint is absorbed into the endpoint (no duplicates).
fn cut_chain(chain: &Chain, a: f64, b: f64) -> Chain {
    let mut out: Chain = vec![(a, chain_limit(chain, a, true))];
    for &(u, v) in chain {
        if u > a + U_EPS && u < b - U_EPS {
            out.push((u, v));
        }
    }
    out.push((b, chain_limit(chain, b, false)));
    out
}

/// Slice a chain of a FULL-WRAP band to `[a, b]` where the interval may
/// extend past the chain's end (wrapping). The chain covers one period with
/// duplicated first/last u (u₀ and u₀ + 2π); values are periodic.
fn cut_chain_wrap(chain: &Chain, a: f64, b: f64) -> Chain {
    let end = chain[chain.len() - 1].0;
    if b <= end + U_EPS {
        return cut_chain(chain, a, b);
    }
    // [a, end) from the chain tail, then [start, b − 2π] shifted +2π.
    let mut out: Chain = vec![(a, chain_limit(chain, a, true))];
    for &(u, v) in chain {
        if u > a + U_EPS && u < end - U_EPS {
            out.push((u, v));
        }
    }
    let b2 = b - 2.0 * PI;
    let start = chain[0].0;
    // The chain's duplicated period endpoint (u = end, same point as start)
    // becomes an interior vertex of the wrapped slice.
    out.push((end, chain_interp(chain, end)));
    for &(u, v) in chain {
        if u > start + U_EPS && u < b2 - U_EPS {
            out.push((u + 2.0 * PI, v));
        }
    }
    out.push((b, chain_limit(chain, b2.max(start), false)));
    out
}

/// Interpret a sampled intersection polyline as a closed single-valued
/// profile v = f(u) around the cylinder. Returns `None` when the samples do
/// not wind monotonically around the full circumference (e.g. a bounded
/// cylinder-cylinder quartic arc) — callers must leave such faces unsplit.
pub(crate) fn profile_from_samples(cyl: &Wall, points: &[Point3]) -> Option<CylProfile> {
    if points.len() < 8 {
        return None;
    }

    /// Accumulate (unwrapped u, v) pairs; `None` when u is not monotonic.
    fn build<'a>(
        cyl: &Wall,
        pts: impl Iterator<Item = &'a Point3>,
    ) -> Option<(Vec<f64>, Vec<f64>)> {
        let mut us: Vec<f64> = Vec::new();
        let mut vs: Vec<f64> = Vec::new();
        let mut dir = 0.0f64;
        for p in pts {
            let (u, v) = uv_of(p, cyl);
            match us.last() {
                None => {
                    us.push(u);
                    vs.push(v);
                }
                Some(&prev) => {
                    let mut du = (u - prev).rem_euclid(2.0 * PI);
                    if du > PI {
                        du -= 2.0 * PI;
                    }
                    if du.abs() < U_EPS {
                        continue; // duplicate angle
                    }
                    if dir == 0.0 {
                        dir = du.signum();
                    } else if du.signum() != dir {
                        return None; // not single-valued in u
                    }
                    us.push(prev + du);
                    vs.push(v);
                }
            }
        }
        if us.len() < 8 {
            return None;
        }
        Some((us, vs))
    }

    let (us, vs) = build(cyl, points.iter())?;
    let total = us.last().unwrap() - us[0];

    // Closed around the axis: the samples must cover (almost) a full turn.
    // SSI samples the ellipse at uniform angles without repeating the start,
    // so |total| lands one step short of 2π.
    let step = total.abs() / (us.len() - 1) as f64;
    if (total.abs() - 2.0 * PI).abs() > step + 1e-6 {
        return None;
    }

    if total < 0.0 {
        // Descending: rebuild ascending from the reversed point order.
        let (us, vs) = build(cyl, points.iter().rev())?;
        return Some(CylProfile { us, vs });
    }
    Some(CylProfile { us, vs })
}

impl CylProfile {
    /// Evaluate f(u) with periodic wrap-around and linear interpolation.
    pub(crate) fn eval(&self, u: f64) -> f64 {
        let n = self.us.len();
        let u0 = self.us[0];
        // Map u into [u0, u0 + 2π).
        let mut x = (u - u0).rem_euclid(2.0 * PI) + u0;
        if x >= u0 + 2.0 * PI - U_EPS {
            x = u0;
        }
        // Binary search for the containing segment; the final segment wraps
        // from us[n−1] back to us[0] + 2π.
        match self
            .us
            .binary_search_by(|a| a.partial_cmp(&x).unwrap_or(std::cmp::Ordering::Equal))
        {
            Ok(i) => self.vs[i],
            Err(0) => self.vs[0],
            Err(i) if i >= n => {
                // Wrap segment: us[n−1] .. us[0]+2π
                let span = self.us[0] + 2.0 * PI - self.us[n - 1];
                let t = if span.abs() < U_EPS {
                    0.0
                } else {
                    (x - self.us[n - 1]) / span
                };
                self.vs[n - 1] + t * (self.vs[0] - self.vs[n - 1])
            }
            Err(i) => {
                let (ua, ub) = (self.us[i - 1], self.us[i]);
                let t = if (ub - ua).abs() < U_EPS {
                    0.0
                } else {
                    (x - ua) / (ub - ua)
                };
                self.vs[i - 1] + t * (self.vs[i] - self.vs[i - 1])
            }
        }
    }

    /// Does the profile own a vertex at (an unwrapped translate of) `u`?
    fn has_node(&self, u: f64) -> bool {
        let u0 = self.us[0];
        let x = u0 + (u - u0).rem_euclid(2.0 * PI);
        self.us
            .iter()
            .any(|&pu| (pu - x).abs() < U_EPS || (pu - x + 2.0 * PI).abs() < U_EPS)
    }
}

impl CylBand {
    /// Lower chain value at u.
    pub(crate) fn lo_at(&self, u: f64) -> f64 {
        chain_interp(&self.lo, u)
    }

    /// Upper chain value at u.
    pub(crate) fn hi_at(&self, u: f64) -> f64 {
        chain_interp(&self.hi, u)
    }

    /// Start of the band's u-interval.
    fn u_start(&self) -> f64 {
        self.lo[0].0.min(self.hi[0].0)
    }

    /// End of the band's u-interval.
    fn u_end(&self) -> f64 {
        self.lo[self.lo.len() - 1]
            .0
            .max(self.hi[self.hi.len() - 1].0)
    }
}

/// Parse a cylindrical face into band form. Handles three loop shapes:
/// degenerate seam loops (full tube), 4-vertex rectangles, and the dense
/// two-chain loops this module itself emits. Returns `None` for anything
/// else.
pub(crate) fn parse_band(brep: &BRepSolid, face_id: FaceId) -> Option<(Wall, CylBand)> {
    let face = &brep.topology.faces[face_id];
    let surface = &brep.geometry.surfaces[face.surface_index];
    let cyl = Wall::of(surface.as_ref())?;

    let verts: Vec<Point3> = brep
        .topology
        .loop_half_edges(face.outer_loop)
        .map(|he| brep.topology.vertices[brep.topology.half_edges[he].origin].point)
        .collect();
    // Faces with holes are outside this family.
    if !face.inner_loops.is_empty() {
        if crate::split::split_debug_enabled() {
            eprintln!(
                "parse_band: {face_id:?} rejected — {} inner loop(s), {} outer verts",
                face.inner_loops.len(),
                verts.len()
            );
        }
        return None;
    }

    let raw_uvs: Vec<(f64, f64)> = verts.iter().map(|p| uv_of(p, &cyl)).collect();
    // The tip of a cone has no angle.
    if cyl.slope != 0.0 && raw_uvs.iter().any(|(_, v)| v.abs() < V_EPS) {
        return None;
    }

    // Degenerate full-tube loop: all vertices on the seam angle, two v levels.
    let all_same_u = raw_uvs
        .iter()
        .all(|(u, _)| angle_close(*u, raw_uvs[0].0, 1e-6));
    if all_same_u {
        let v_min = raw_uvs.iter().map(|(_, v)| *v).fold(f64::MAX, f64::min);
        let v_max = raw_uvs.iter().map(|(_, v)| *v).fold(f64::MIN, f64::max);
        if v_max - v_min < V_EPS {
            return None;
        }
        let u0 = raw_uvs[0].0;
        return Some((
            cyl,
            CylBand {
                lo: vec![(u0, v_min), (u0 + 2.0 * PI, v_min)],
                hi: vec![(u0, v_max), (u0 + 2.0 * PI, v_max)],
                full_wrap: true,
                reversed_winding: false,
            },
        ));
    }

    // Collapsed-pinch wedge. When a band's two chains meet at a shared
    // vertex, sewing leaves a THREE-vertex loop: the pinch corner, plus the
    // two chain endpoints at the opposite column. `try_parse_two_chain`
    // cannot express the resulting one-vertex chain and the `n < 4` floor
    // below refuses the loop outright, so build the band directly — the
    // downstream machinery already expects chains that share an endpoint
    // (see the end-slack close below, which manufactures exactly this
    // shape). Left unparsed, these wedges come back from
    // `split_cylindrical_face_by_sampled` unsplit and the boolean keeps
    // material it should have trimmed.
    if raw_uvs.len() == 3 {
        let u0 = raw_uvs[0].0;
        // Unwrap onto vertex 0 by shortest path; a wedge spans far less
        // than a half turn, so there is no ambiguity to resolve here.
        let unwrap = |u: f64| {
            let mut du = (u - u0).rem_euclid(2.0 * PI);
            if du > PI {
                du -= 2.0 * PI;
            }
            u0 + du
        };
        let p: Vec<(f64, f64)> = raw_uvs.iter().map(|&(u, v)| (unwrap(u), v)).collect();
        // The pinch is the lone vertex at its own column: the other two
        // share a column, and it does not sit on theirs.
        let pinch = (0..3).find(|&i| {
            let (a, b) = (p[(i + 1) % 3].0, p[(i + 2) % 3].0);
            (a - b).abs() <= U_EPS && (p[i].0 - a).abs() > U_EPS
        });
        if let Some(pinch) = pinch {
            let (q, r) = (p[(pinch + 1) % 3], p[(pinch + 2) % 3]);
            // A zero-height far column is a sliver with no material.
            if (q.1 - r.1).abs() > V_EPS {
                let (far_lo, far_hi) = if q.1 < r.1 { (q, r) } else { (r, q) };
                let mut lo = vec![p[pinch], far_lo];
                let mut hi = vec![p[pinch], far_hi];
                if far_lo.0 < p[pinch].0 {
                    // Chains must ascend in u.
                    lo.reverse();
                    hi.reverse();
                }
                band_dbg!("parse_band: collapsed-pinch wedge lo {lo:?} hi {hi:?}");
                return Some((
                    cyl,
                    CylBand {
                        lo,
                        hi,
                        full_wrap: false,
                        reversed_winding: false,
                    },
                ));
            }
        }
    }

    // Two-chain loop (covers 4-vertex rectangles too): the loop must
    // decompose into exactly two monotonic runs of angle — the lower chain
    // walked one way and the upper chain walked back. Runs tolerate
    // zero-Δu steps (seam edges, pinch columns), and the two chains'
    // ranges may differ by up to ~one column (a pinch collapsed into a
    // single shared vertex after sewing/vertex-merging shortens one
    // chain). This mirrors `tessellate_ruled_two_chain` in
    // vcad-kernel-tessellate — the parser and the renderer must accept
    // the same loop family or split faces silently degrade to
    // full-rectangle geometry.
    two_chain_band(&raw_uvs)
        .or_else(|| two_chain_band(&without_spurs(&raw_uvs)?))
        .map(|band| (cyl, band))
        .or_else(|| {
            if crate::split::split_debug_enabled() {
                eprintln!(
                    "parse_band: {face_id:?} rejected — two-chain parse failed on {} verts",
                    raw_uvs.len()
                );
            }
            None
        })
}

/// A loop without the places where it runs out to a point and straight back.
/// Both ways are the same edge, so nothing lies between them. `None` for a
/// loop that has none.
fn without_spurs(uvs: &[(f64, f64)]) -> Option<Vec<(f64, f64)>> {
    let mut out = uvs.to_vec();
    let spur = |loop_: &[(f64, f64)]| {
        let n = loop_.len();
        (0..n).find(|&i| {
            let (before, after) = (loop_[(i + n - 1) % n], loop_[(i + 1) % n]);
            angle_close(before.0, after.0, 1e-9) && (before.1 - after.1).abs() < 1e-7
        })
    };
    while out.len() > 5 {
        let Some(tip) = spur(&out) else { break };
        let back = (tip + 1) % out.len();
        out.remove(tip.max(back));
        out.remove(tip.min(back));
    }
    (out.len() < uvs.len()).then_some(out)
}

/// The two chains of a loop, whatever vertex it starts at.
fn two_chain_band(uvs: &[(f64, f64)]) -> Option<CylBand> {
    let n = uvs.len();
    if n < 4 {
        return None;
    }
    // A step of exactly half a turn is directionally ambiguous (an
    // antipodal 2-point ring reads the same forwards and backwards). The
    // two chains of a valid band travel in opposite directions, so try the
    // four sign policies (constant, and flipping at the first vertical
    // connector between the chains); accept whichever parses into a valid
    // two-run band.
    for policy in [
        TiePolicy::Const(1.0),
        TiePolicy::Const(-1.0),
        TiePolicy::FlipAtConnector(1.0),
        TiePolicy::FlipAtConnector(-1.0),
    ] {
        if let Some(band) = try_parse_two_chain(uvs, policy) {
            return Some(band);
        }
    }

    // The scan above walks the loop linearly, so it only sees a direction
    // change that falls strictly inside the vertex list — the change carried
    // by the CLOSING edge (v[n-1] → v[0]) is invisible to it. A loop whose
    // starting half-edge sits mid-chain therefore presents just one visible
    // flip, and the decomposition hands the tail few-or-one vertices and
    // bails ("short chains N 1"). The loop is cyclic and its parse must be
    // start-phase-independent the same way `reversed_winding` below already
    // is, so re-anchor at each true cyclic turning point and retry.
    for start in cyclic_turning_points(uvs) {
        // Anchoring at vertex 0 is the identity rotation, which the linear
        // pass above just tried and failed; retrying it would only spend
        // four more parses per face in a hot path.
        if start == 0 {
            continue;
        }
        let rotated: Vec<(f64, f64)> = uvs[start..].iter().chain(&uvs[..start]).copied().collect();
        for policy in [
            TiePolicy::Const(1.0),
            TiePolicy::Const(-1.0),
            TiePolicy::FlipAtConnector(1.0),
            TiePolicy::FlipAtConnector(-1.0),
        ] {
            if let Some(band) = try_parse_two_chain(&rotated, policy) {
                band_dbg!("parse_band: parsed after rotating to turning point {start}");
                return Some(band);
            }
        }
    }
    None
}

/// Vertices where the loop's angular direction reverses, judged on the full
/// CYCLIC step sequence (including the closing edge back to vertex 0).
///
/// A well-formed band loop has exactly two such turning points — the columns
/// where the lower chain hands over to the upper. Which of them vertex 0
/// happens to precede is an accident of the half-edge the face records as its
/// loop start, so these are the anchors the linear parse needs to be retried
/// from. Zero-Δu steps (seam edges, collapsed pinches) carry no direction and
/// are skipped rather than treated as reversals.
fn cyclic_turning_points(uvs: &[(f64, f64)]) -> Vec<usize> {
    let n = uvs.len();
    if n < 4 {
        return Vec::new();
    }
    // Direction of the step leaving each vertex, 0 where the step is vertical.
    let dirs: Vec<i8> = (0..n)
        .map(|i| {
            let mut du = (uvs[(i + 1) % n].0 - uvs[i].0).rem_euclid(2.0 * PI);
            if du > PI {
                du -= 2.0 * PI;
            }
            if du > SPIKE_U {
                1
            } else if du < -SPIKE_U {
                -1
            } else {
                0
            }
        })
        .collect();
    // Vertex i is a turning point when the last directed step arriving at it
    // opposes the first directed step leaving it.
    //
    // A vertex whose OWN outgoing step is vertical is deliberately not a
    // candidate: it is the foot of a connector, and anchoring the parse there
    // would open the rotated list with the connector rather than with a
    // chain. The vertex at the far end of that connector — the first one that
    // actually leaves in the reversed direction — is the anchor the linear
    // parse wants, and it is reported here. This mirrors the existing
    // `split_at` walk-back, which likewise pushes connector vertices onto the
    // chain that follows them.
    let mut out = Vec::new();
    for i in 0..n {
        let leaving = dirs[i];
        if leaving == 0 {
            continue;
        }
        let arriving = (1..n)
            .map(|k| dirs[(i + n - k) % n])
            .find(|&d| d != 0)
            .unwrap_or(0);
        if arriving != 0 && arriving != leaving {
            out.push(i);
        }
    }
    out
}

/// How to resolve directionally ambiguous exactly-π unwrap steps.
#[derive(Clone, Copy)]
enum TiePolicy {
    /// All ties take this sign.
    Const(f64),
    /// Ties take this sign until the first vertical connector (Δu ≈ 0,
    /// Δv ≠ 0 — the edge joining the two chains), then the opposite.
    FlipAtConnector(f64),
}

/// Attempt the two-run decomposition of a loop's (u, v) sequence, resolving
/// exactly-π steps with `policy`.
fn try_parse_two_chain(uvs: &[(f64, f64)], policy: TiePolicy) -> Option<CylBand> {
    let n = uvs.len();
    let mut unwrapped: Vec<f64> = Vec::with_capacity(n);
    unwrapped.push(uvs[0].0);
    let mut connector_seen = false;
    for (k, uv) in uvs.iter().enumerate().skip(1) {
        let prev = *unwrapped.last().unwrap();
        let mut du = (uv.0 - prev).rem_euclid(2.0 * PI);
        if du > PI {
            du -= 2.0 * PI;
        }
        if du.abs() < U_EPS && (uv.1 - uvs[k - 1].1).abs() > V_EPS {
            connector_seen = true;
        }
        if (du.abs() - PI).abs() < 1e-9 {
            let sign = match policy {
                TiePolicy::Const(s) => s,
                TiePolicy::FlipAtConnector(s) => {
                    if connector_seen {
                        -s
                    } else {
                        s
                    }
                }
            };
            du = sign * PI;
        }
        unwrapped.push(prev + du);
    }
    let mut run_dir = 0i8;
    let mut flips: Vec<usize> = Vec::new();
    for i in 0..n - 1 {
        let du = unwrapped[i + 1] - unwrapped[i];
        let d = if du > SPIKE_U {
            1i8
        } else if du < -SPIKE_U {
            -1
        } else {
            0
        };
        if d == 0 {
            continue;
        }
        if run_dir == 0 {
            run_dir = d;
        } else if d != run_dir {
            flips.push(i);
            run_dir = d;
        }
    }
    if flips.len() != 1 || run_dir == 0 {
        band_dbg!(
            "parse_band: {} flips (need 1), run_dir {}, n {}, uvs head {:?} tail {:?}",
            flips.len(),
            run_dir,
            n,
            &uvs[..n.min(4)],
            &uvs[n.saturating_sub(3)..]
        );
        for &i in &flips {
            let lo = i.saturating_sub(2);
            let hi = (i + 3).min(n);
            band_dbg!(
                "  flip at {}: unwrapped {:?} uvs {:?}",
                i,
                &unwrapped[lo..hi],
                &uvs[lo..hi]
            );
        }
        return None;
    }
    // The run boundary may be preceded by zero-Δu connector steps (the
    // vertical edge joining the chains at a shared column, or a collapsed
    // pinch). Those connector vertices belong to the SECOND chain — leaving
    // them on the first truncates the second chain's range and the clamped
    // interpolation would fabricate a wedge of area.
    let mut split_at = flips[0] + 1;
    while split_at > 1 && (unwrapped[split_at - 1] - unwrapped[split_at - 2]).abs() <= SPIKE_U {
        split_at -= 1;
    }
    let mut chain_a: Chain = (0..split_at).map(|i| (unwrapped[i], uvs[i].1)).collect();
    let mut chain_b: Chain = (split_at..n).map(|i| (unwrapped[i], uvs[i].1)).collect();
    // A wedge standing on a vertical side with corners along it (the corners
    // of two holes in line): the walk back above leaves nothing but that side
    // to the second chain. The wedge runs from the side's two outer corners to
    // the point where the first chain ends. A side read as part of a chain
    // has no direction, so one of its inner corners can count as the chain's
    // start, and the wedge loses everything beyond it. The inner corners are
    // put back when the faces are sewn. (A second chain of one corner away
    // from the side is not this: there the loop merely starts on the side.)
    let side = chain_a[0].0;
    if chain_b.iter().all(|p| {
        let turns = ((p.0 - side) / (2.0 * PI)).round();
        (p.0 - side - turns * 2.0 * PI).abs() <= SPIKE_U
    }) {
        while chain_a.len() > 2 && (chain_a[1].0 - chain_a[0].0).abs() <= SPIKE_U {
            chain_a.remove(0);
        }
        chain_b = vec![chain_a[chain_a.len() - 1], chain_b[0]];
    }
    if chain_a.len() < 2 || chain_b.len() < 2 {
        band_dbg!(
            "parse_band: short chains {} {}",
            chain_a.len(),
            chain_b.len()
        );
        return None;
    }
    let a_was_reversed_flag = chain_a[0].0 > chain_a[chain_a.len() - 1].0;
    if a_was_reversed_flag {
        chain_a.reverse();
    }
    if chain_b[0].0 > chain_b[chain_b.len() - 1].0 {
        chain_b.reverse();
    }
    // Sub-SPIKE_U back-steps (see the constant) would leave the chains
    // non-monotone, and every interpolation below binary-searches them:
    // clamp each onto the running maximum. The vertex moves along the
    // surface by at most SPIKE_U · r, inside repair's seam weld.
    for c in [&mut chain_a, &mut chain_b] {
        for i in 1..c.len() {
            if c[i].0 < c[i - 1].0 {
                c[i].0 = c[i - 1].0;
            }
        }
    }
    let shift = ((chain_a[0].0 - chain_b[0].0) / (2.0 * PI)).round() * 2.0 * PI;
    for p in &mut chain_b {
        p.0 += shift;
    }
    let (a0, a1) = (chain_a[0].0, chain_a[chain_a.len() - 1].0);
    let (b0, b1) = (chain_b[0].0, chain_b[chain_b.len() - 1].0);
    let span = (a1 - a0).max(b1 - b0);
    if !(U_EPS..=2.0 * PI + 1e-6).contains(&span) {
        band_dbg!("parse_band: bad span {span}");
        return None;
    }
    // A pinch collapsed into a single shared vertex (realize dedups the
    // duplicate point) shortens one chain by up to one of ITS OWN steps.
    // Chains now carry heterogeneous vertex spacings (a sag-dense rim vs a
    // profile at SSI sampling), so the slack must be the largest actual
    // step, not the average.
    let max_step = |c: &Chain| c.windows(2).map(|w| w[1].0 - w[0].0).fold(0.0f64, f64::max);
    // Cap: a 2-point analytic chain has max_step = its whole span, which
    // would make the tolerance unbounded and let a tiny wedge pair with a
    // full-circle chain as a "band" (whose clamped interpolation then
    // paints a phantom flat ring around the cylinder).
    let range_tol = (1.5 * max_step(&chain_a).max(max_step(&chain_b))).clamp(1e-6, 0.35);
    if (a0 - b0).abs() > range_tol || (a1 - b1).abs() > range_tol {
        band_dbg!(
            "parse_band: range mismatch a=[{a0:.6},{a1:.6}] b=[{b0:.6},{b1:.6}] tol {range_tol:.6}"
        );
        return None;
    }
    let full_wrap = (span - 2.0 * PI).abs() < 1e-6;

    // Chains must not cross (a band has a well-defined lower/upper chain).
    // Compare on the union of both chains' sample angles — but ONLY where
    // both are actually defined. The chains may legitimately differ by up to
    // the end slack the range check above allows, and `chain_interp` CLAMPS
    // outside a chain's range, so probing past the shorter chain's end
    // compares a real value against a flat extrapolation. That manufactures
    // a crossing out of nothing: a tangent blade wedge on a cylinder wall
    // whose chains ended 0.31° apart read as "chains cross", the face came
    // back unsplit, and the boolean over-trimmed. The end-slack close below
    // is what reconciles the ends; it just runs after this test, because it
    // needs the lo/hi answer this test produces.
    let common_lo = chain_a[0].0.max(chain_b[0].0);
    let common_hi = chain_a[chain_a.len() - 1]
        .0
        .min(chain_b[chain_b.len() - 1].0);
    if common_hi < common_lo - U_EPS {
        band_dbg!("parse_band: chains share no u-interval");
        return None;
    }
    let mut probe_us: Vec<f64> = chain_a.iter().map(|p| p.0).collect();
    probe_us.extend(chain_b.iter().map(|p| p.0));
    probe_us.retain(|&u| u >= common_lo - U_EPS && u <= common_hi + U_EPS);
    probe_us.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    probe_us.dedup_by(|x, y| (*x - *y).abs() < U_EPS);
    let a_below = probe_us
        .iter()
        .all(|&u| chain_interp(&chain_a, u) <= chain_interp(&chain_b, u) + V_EPS);
    let b_below = probe_us
        .iter()
        .all(|&u| chain_interp(&chain_b, u) <= chain_interp(&chain_a, u) + V_EPS);
    let _ = a_was_reversed_flag;
    let (mut lo, mut hi) = if a_below {
        (chain_a, chain_b)
    } else if b_below {
        (chain_b, chain_a)
    } else {
        band_dbg!("parse_band: chains cross");
        return None;
    };
    // Winding convention, start-phase-independent: the standard
    // (outer-wall) cycle walks the lower chain ascending and the upper
    // descending — counterclockwise in (u, v), positive shoelace area.
    // Bores wind the other way. (Judging by "which run came first" breaks
    // when the loop's starting half-edge sits mid-chain.)
    let reversed_winding = {
        let mut area2 = 0.0;
        for i in 0..n {
            let j = (i + 1) % n;
            area2 += unwrapped[i] * uvs[j].1 - unwrapped[j] * uvs[i].1;
        }
        area2 < 0.0
    };
    // Close residual end slack: both chains must span the same interval or
    // downstream splits clamp-extend the shorter one into phantom area. At
    // a collapsed pinch the extension point IS the pinch point (the longer
    // chain's endpoint), so this is exact, not a fudge.
    let (start_u, end_u) = (
        lo[0].0.min(hi[0].0),
        lo[lo.len() - 1].0.max(hi[hi.len() - 1].0),
    );
    let (lo_head_v, lo_tail_v) = (lo[0].1, lo[lo.len() - 1].1);
    let (hi_head_v, hi_tail_v) = (hi[0].1, hi[hi.len() - 1].1);
    for (c, other_head, other_tail) in [
        (&mut lo, hi_head_v, hi_tail_v),
        (&mut hi, lo_head_v, lo_tail_v),
    ] {
        if c[0].0 > start_u + U_EPS {
            // The missing endpoint is the collapsed pinch — i.e. the OTHER
            // chain's endpoint, where the two chains met.
            c.insert(0, (start_u, other_head));
        }
        if c[c.len() - 1].0 < end_u - U_EPS {
            c.push((end_u, other_tail));
        }
    }
    // A vertical side with both its corners in ONE chain (the edge at a hole's
    // widest place): cutting that chain later keeps a single point per angle
    // and would lose the other corner. The side runs between the chains'
    // ends, so each chain starts at its own corner of it.
    for at_end in [false, true] {
        if at_end {
            lo.reverse();
            hi.reverse();
        }
        while hi.len() > 2
            && (hi[1].0 - hi[0].0).abs() <= U_EPS
            && hi[1].1 >= hi[0].1
            && hi[0].1 >= lo[0].1 - V_EPS
        {
            hi.remove(0);
        }
        while lo.len() > 2
            && (lo[1].0 - lo[0].0).abs() <= U_EPS
            && lo[1].1 <= lo[0].1
            && lo[0].1 <= hi[0].1 + V_EPS
        {
            lo.remove(0);
        }
        if at_end {
            lo.reverse();
            hi.reverse();
        }
    }
    band_dbg!(
        "parse: n {} full_wrap {} rev_wind {} lo[0] {:?} hi[0] {:?}",
        n,
        full_wrap,
        reversed_winding,
        lo[0],
        hi[0]
    );
    Some(CylBand {
        lo,
        hi,
        full_wrap,
        reversed_winding,
    })
}

/// Are two angles equal on the circle (mod 2π)?
fn angle_close(a: f64, b: f64, tol: f64) -> bool {
    let mut d = (a - b).rem_euclid(2.0 * PI);
    if d > PI {
        d = 2.0 * PI - d;
    }
    d.abs() < tol
}

/// Does a chain own a vertex at `u` (exact column, within U_EPS)?
fn chain_has_node(chain: &Chain, u: f64) -> bool {
    let i = chain.partition_point(|p| p.0 < u - U_EPS);
    i < chain.len() && (chain[i].0 - u).abs() < U_EPS
}

/// Build the min- or max-envelope of the profile `f` and a parent chain
/// over `[a, b]`, preserving vertex provenance: on stretches where `f`
/// wins, only f's own vertices are emitted; where the chain wins, only the
/// chain's own vertices; the grid nodes at switches (crossings, inserted
/// into `grid` by the caller) and the interval endpoints are always
/// emitted with exact envelope values.
///
/// `grid` must contain every node of both curves inside `[a, b]` plus all
/// crossing points, sorted ascending; `a` and `b` must be grid nodes.
#[allow(clippy::too_many_arguments)]
fn envelope_chain(
    grid: &[f64],
    a: f64,
    b: f64,
    f: &CylProfile,
    chain: &Chain,
    chain_wraps: bool,
    take_min: bool,
) -> Chain {
    let chain_val = |u: f64, from_right: bool| -> f64 {
        if chain_wraps {
            let end = chain[chain.len() - 1].0;
            if u > end + U_EPS {
                return chain_limit(chain, chain[0].0 + (u - end), from_right);
            }
        }
        chain_limit(chain, u, from_right)
    };
    // A sparse chain (an analytic seam loop or 4-corner rectangle, < 8
    // nodes) has no explicit polyline to conform to — treat every grid
    // node as its own so the envelope densifies there, as the paired-column
    // implementation did. Dense (frozen / profile) chains pin their exact
    // vertex set.
    let sparse = chain.len() < 8;
    let chain_node = |u: f64| -> bool {
        if sparse || chain_has_node(chain, u) {
            return true;
        }
        if chain_wraps {
            let end = chain[chain.len() - 1].0;
            if u > end + U_EPS {
                return chain_has_node(chain, chain[0].0 + (u - end));
            }
        }
        false
    };
    let env = |u: f64, from_right: bool| -> f64 {
        let fv = f.eval(u);
        let cv = chain_val(u, from_right);
        if take_min {
            fv.min(cv)
        } else {
            fv.max(cv)
        }
    };
    let mut out: Chain = vec![(a, env(a, true))];
    // A wrapped region ([a, b] extending past the parent's period end)
    // needs the +2π translates of the grid nodes too.
    let translated: Vec<f64> = if b > grid[grid.len() - 1] + U_EPS {
        grid.iter()
            .map(|&u| u + 2.0 * PI)
            .filter(|&u| u < b - U_EPS)
            .collect()
    } else {
        Vec::new()
    };
    for &u in grid.iter().chain(translated.iter()) {
        if u <= a + U_EPS || u >= b - U_EPS {
            continue;
        }
        // An upright edge has two corners.
        let (before, after) = (env(u, false), env(u, true));
        if (before - after).abs() > V_EPS {
            out.extend([(u, before), (u, after)]);
            continue;
        }
        let fv = f.eval(u);
        let cv = chain_val(u, false);
        let f_wins = if take_min {
            fv <= cv + V_EPS
        } else {
            fv >= cv - V_EPS
        };
        let c_wins = if take_min {
            cv <= fv + V_EPS
        } else {
            cv >= fv - V_EPS
        };
        let emit = (f_wins && f.has_node(u)) || (c_wins && chain_node(u)) || (f_wins && c_wins);
        if emit {
            out.push((u, before));
        }
    }
    out.push((b, env(b, false)));
    out
}

/// Split `band` by the closed profile `f`, producing the sub-bands below f
/// (`lo ≤ v ≤ min(f, hi)`) and above f (`max(f, lo) ≤ v ≤ hi`). Returns
/// `None` when the profile misses the band interior (no split needed).
pub(crate) fn split_band_by_profile(
    band: &CylBand,
    f: &CylProfile,
) -> Option<(Vec<CylBand>, Vec<CylBand>)> {
    let (u_start, u_end) = (band.u_start(), band.u_end());

    // Analysis grid: both chains' nodes ∪ profile nodes mapped into the
    // band's u-interval ∪ profile/chain crossing points. Between adjacent
    // grid nodes all three curves are linear, so sign-change localization
    // below is exact.
    let mut grid: Vec<f64> = Vec::new();
    grid.push(u_start);
    grid.push(u_end);
    for p in band.lo.iter().chain(band.hi.iter()) {
        if p.0 > u_start - U_EPS && p.0 < u_end + U_EPS {
            grid.push(p.0.clamp(u_start, u_end));
        }
    }
    for &pu in &f.us {
        // Every 2π translate of pu that lands inside [u_start, u_end].
        let mut x = u_start + (pu - u_start).rem_euclid(2.0 * PI);
        while x <= u_end + U_EPS {
            if x >= u_start - U_EPS {
                grid.push(x.clamp(u_start, u_end));
            }
            x += 2.0 * PI;
        }
    }
    grid.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    grid.dedup_by(|a, b| (*a - *b).abs() < U_EPS);

    // Insert exact crossing points of f against each chain.
    let mut refined: Vec<f64> = Vec::with_capacity(grid.len() * 2);
    for i in 0..grid.len() {
        refined.push(grid[i]);
        if i + 1 == grid.len() {
            break;
        }
        let (ua, ub) = (grid[i], grid[i + 1]);
        for lower in [true, false] {
            // The chains are linear on (ua, ub), but a vertical step at
            // either node makes the node value ambiguous: localize against
            // THIS interval's segment (right limit at ua, left limit at ub).
            // With the plain left-hand value, a strip whose chain steps at
            // the saddle's u-extreme put the crossing on the wrong segment,
            // the "crossing" node kept positive width, and the region ran
            // on to a slanted end where lo > hi.
            let g = |u: f64, from_right: bool| -> f64 {
                if lower {
                    f.eval(u) - chain_limit(&band.lo, u, from_right)
                } else {
                    chain_limit(&band.hi, u, from_right) - f.eval(u)
                }
            };
            let (ga, gb) = (g(ua, true), g(ub, false));
            if (ga > 0.0) != (gb > 0.0) && (ga - gb).abs() > 1e-15 {
                let t = ga / (ga - gb);
                let uc = ua + t * (ub - ua);
                if uc > ua + U_EPS && uc < ub - U_EPS {
                    refined.push(uc);
                }
            }
        }
    }
    refined.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    refined.dedup_by(|a, b| (*a - *b).abs() < U_EPS);

    // The two regions' reach just before and just after each grid node.
    let (mut below_r, mut above_r) = (Vec::new(), Vec::new());
    for &u in &refined {
        let fv = f.eval(u);
        let [before, after] = [false, true].map(|from_right| {
            (
                chain_limit(&band.lo, u, from_right),
                chain_limit(&band.hi, u, from_right),
            )
        });
        below_r.push([before, after].map(|(lo, hi)| (lo, hi.min(fv))));
        above_r.push([before, after].map(|(lo, hi)| (lo.max(fv), hi)));
    }

    let below = extract_regions(band, f, &refined, &below_r, true);
    let above = extract_regions(band, f, &refined, &above_r, false);

    // A real split leaves material on both sides; otherwise the profile
    // missed the band (entirely above or below it).
    if below.is_empty() || above.is_empty() {
        return None;
    }
    // Range validation: every output chain value must stay within the
    // parent band's v-range (children are subsets). A value outside it is
    // an envelope/region bug about to become phantom geometry.
    {
        let v_min = band.lo.iter().map(|p| p.1).fold(f64::MAX, f64::min) - 1e-6;
        let v_max = band.hi.iter().map(|p| p.1).fold(f64::MIN, f64::max) + 1e-6;
        for b in below.iter().chain(above.iter()) {
            for p in b.lo.iter().chain(b.hi.iter()) {
                if p.1 < v_min || p.1 > v_max {
                    band_dbg!(
                        "RANGE BUG: child v {:.4} outside parent [{:.4},{:.4}] at u {:.4}; parent lo {} hi {} pts, full_wrap {}",
                        p.1,
                        v_min,
                        v_max,
                        p.0,
                        band.lo.len(),
                        band.hi.len(),
                        band.full_wrap
                    );
                }
            }
        }
    }
    // Also require the split to actually change the geometry: if the below
    // side reproduces the whole band, nothing was cut.
    let below_area: f64 = below.iter().map(band_area).sum();
    let above_area: f64 = above.iter().map(band_area).sum();
    let band_a = band_area(band);
    if below_area < 1e-9 * band_a || above_area < 1e-9 * band_a {
        return None;
    }
    Some((below, above))
}

/// Approximate (u, v) parameter area of a band (trapezoid rule over the
/// union of both chains' nodes).
pub(crate) fn band_area(b: &CylBand) -> f64 {
    let mut us: Vec<f64> = b.lo.iter().map(|p| p.0).collect();
    us.extend(b.hi.iter().map(|p| p.0));
    us.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    us.dedup_by(|x, y| (*x - *y).abs() < U_EPS);
    let mut a = 0.0;
    for w in us.windows(2) {
        let w0 = (b.hi_at(w[0]) - b.lo_at(w[0])).max(0.0);
        let w1 = (b.hi_at(w[1]) - b.lo_at(w[1])).max(0.0);
        a += 0.5 * (w0 + w1) * (w[1] - w[0]);
    }
    a
}

/// Extract the maximal positive-width sub-bands of one side of a profile
/// split. `reach[i]` is the region's low and high end just before and just
/// after `grid[i]`; `take_min` selects the below side (`lo ≤ v ≤ min(f, hi)`) vs the above side
/// (`max(f, lo) ≤ v ≤ hi`). Each region's chains are built by slicing the
/// surviving parent chain verbatim and taking the provenance-preserving
/// envelope for the profile-bounded side.
fn extract_regions(
    band: &CylBand,
    f: &CylProfile,
    grid: &[f64],
    reach: &[[(f64, f64); 2]],
    take_min: bool,
) -> Vec<CylBand> {
    let n = grid.len();
    // Whether the region goes on from one node to the next, and whether it goes
    // on through a node: at an upright edge it can stop dead or start.
    let open: Vec<bool> = reach
        .windows(2)
        .map(|w| {
            let ((a, b), (c, d)) = (w[0][1], w[1][0]);
            b - a > V_EPS || d - c > V_EPS
        })
        .collect();
    let through = |before: (f64, f64), after: (f64, f64)| {
        before.1.min(after.1) - before.0.max(after.0) > V_EPS
    };
    let mut joined: Vec<bool> = reach.iter().map(|r| through(r[0], r[1])).collect();
    let seam = band.full_wrap && through(reach[n - 1][0], reach[0][1]);
    joined[0] = seam;
    joined[n - 1] = seam;

    // Slice a parent rim to [a, b]. A sparse rim (analytic seam loop /
    // 4-corner rectangle) is densified at the analysis-grid columns — it
    // has no explicit polyline to conform to and the two-chain renderer
    // needs comparable rail density. A dense rim stays verbatim.
    let rim_slice = |chain: &Chain, a: f64, b: f64| -> Chain {
        let wrapping = band.full_wrap && b > band.u_end() + U_EPS;
        let mut out = if wrapping {
            cut_chain_wrap(chain, a, b)
        } else {
            cut_chain(chain, a, b)
        };
        if chain.len() < 8 {
            let period = 2.0 * PI;
            let mut extra: Chain = Vec::new();
            for &u in grid {
                for cand in [u, u + period] {
                    if cand > a + U_EPS
                        && cand < b - U_EPS
                        && !out.iter().any(|p| (p.0 - cand).abs() < U_EPS)
                    {
                        let base = if cand > band.u_end() + U_EPS {
                            chain[0].0 + (cand - band.u_end())
                        } else {
                            cand
                        };
                        extra.push((cand, chain_interp(chain, base)));
                    }
                }
            }
            out.extend(extra);
            out.sort_by(|x, y| x.0.partial_cmp(&y.0).unwrap_or(std::cmp::Ordering::Equal));
        }
        out
    };
    let make = |a: f64, b: f64, wrap: bool| -> CylBand {
        if take_min {
            // below: lo = parent lo slice, hi = min(f, parent hi)
            let lo = rim_slice(&band.lo, a, b);
            let hi = envelope_chain(grid, a, b, f, &band.hi, band.full_wrap, true);
            CylBand {
                lo,
                hi,
                full_wrap: wrap,
                reversed_winding: band.reversed_winding,
            }
        } else {
            let lo = envelope_chain(grid, a, b, f, &band.lo, band.full_wrap, false);
            let hi = rim_slice(&band.hi, a, b);
            CylBand {
                lo,
                hi,
                full_wrap: wrap,
                reversed_winding: band.reversed_winding,
            }
        }
    };

    if open.iter().all(|&o| o) && joined[1..n - 1].iter().all(|&j| j) && (seam || !band.full_wrap) {
        // Region spans the whole interval — a single band, preserving wrap.
        return vec![make(grid[0], grid[n - 1], band.full_wrap)];
    }

    // Runs of open stretches, starting where nothing goes through. The grid's
    // last node is a full wrap's first, one turn up.
    let m = n - 1;
    let anchor = if band.full_wrap {
        (0..m).find(|&i| !joined[i]).unwrap_or(0)
    } else {
        0
    };
    let at = |k: usize| grid[(anchor + k) % m] + ((anchor + k) / m) as f64 * 2.0 * PI;
    let end_of = |k: usize| {
        if band.full_wrap {
            at(k)
        } else {
            grid[k]
        }
    };
    let mut out = Vec::new();
    let mut k = 0;
    while k < m {
        if !open[(anchor + k) % m] {
            k += 1;
            continue;
        }
        let start = k;
        k += 1;
        while k < m && open[(anchor + k) % m] && joined[(anchor + k) % m] {
            k += 1;
        }
        let (a, b) = (end_of(start), end_of(k));
        if b > a + U_EPS {
            out.push(make(a, b, false));
        }
    }
    out
}

/// Split a band at a constant angle (a vertical intersection line at
/// `u_split`). Returns the two halves, or `None` when the line misses the
/// band interior.
pub(crate) fn split_band_at_u(band: &CylBand, u_split: f64) -> Option<(CylBand, CylBand)> {
    let (u_start, u_end) = (band.u_start(), band.u_end());
    // Map u_split into the band's interval.
    let x = u_start + (u_split - u_start).rem_euclid(2.0 * PI);
    if x <= u_start + 1e-6 || x >= u_end - 1e-6 {
        return None;
    }
    let cut = |a: f64, b: f64| -> CylBand {
        CylBand {
            lo: cut_chain(&band.lo, a, b),
            hi: cut_chain(&band.hi, a, b),
            full_wrap: false,
            reversed_winding: band.reversed_winding,
        }
    };
    Some((cut(u_start, x), cut(x, u_end)))
}

/// Materialize band faces in the topology, replacing `parent`. Returns the
/// new face ids (the parent is removed from its shell and the face arena).
pub(crate) fn realize_bands(
    brep: &mut BRepSolid,
    parent: FaceId,
    cyl: &Wall,
    bands: &[CylBand],
) -> Vec<FaceId> {
    let surface_index = brep.topology.faces[parent].surface_index;
    let orientation = brep.topology.faces[parent].orientation;
    let shell = brep.topology.faces[parent].shell;

    #[allow(unused_variables)]
    let parent_v_range = {
        let mut mn = f64::MAX;
        let mut mx = f64::MIN;
        for he in brep
            .topology
            .loop_half_edges(brep.topology.faces[parent].outer_loop)
        {
            let p = brep.topology.vertices[brep.topology.half_edges[he].origin].point;
            let v = (p - cyl.center).dot(cyl.axis.as_ref());
            mn = mn.min(v);
            mx = mx.max(v);
        }
        (mn, mx)
    };
    let mut new_faces = Vec::with_capacity(bands.len());
    let mut vertices: Option<crate::split::VertexLookup> = None;
    for band in bands {
        // A band's chains must co-span its u-interval; a wedge paired with
        // a (clamped) full ring is a malformed region that would realize
        // as phantom geometry. Skip it — the area it claims is already
        // covered by the well-formed siblings.
        let span = |c: &Chain| c[c.len() - 1].0 - c[0].0;
        if (span(&band.lo) - span(&band.hi)).abs() > 0.35 {
            band_dbg!(
                "realize: skipping malformed band lo span {:.3} hi span {:.3}",
                span(&band.lo),
                span(&band.hi)
            );
            continue;
        }
        for p in band.lo.iter().chain(band.hi.iter()) {
            if p.1 < parent_v_range.0 - 1e-6 || p.1 > parent_v_range.1 + 1e-6 {
                band_dbg!(
                    "REALIZE RANGE BUG: v {:.4} outside parent [{:.4},{:.4}] at u {:.4}; lo {} hi {} wrap {}",
                    p.1,
                    parent_v_range.0,
                    parent_v_range.1,
                    p.0,
                    band.lo.len(),
                    band.hi.len(),
                    band.full_wrap
                );
            }
        }
        // Each chain is emitted VERBATIM — its vertices are exactly the
        // parent chain / profile / cut vertices the neighboring faces also
        // carry, which is the whole point of the chain representation.
        // Pinch endpoints (chains meeting at a shared point) may duplicate;
        // repair collapses the resulting zero-length half-edges later.
        let mut loop_pts: Vec<Point3> = Vec::with_capacity(band.lo.len() + band.hi.len());
        // Always the outer-wall cycle: bottom chain ascending u, top chain
        // descending. `band.reversed_winding` records the parent loop's
        // orientation but is deliberately NOT replayed here — see the note on
        // the field.
        for &(u, v) in &band.lo {
            loop_pts.push(point_at(cyl, u, v));
        }
        for &(u, v) in band.hi.iter().rev() {
            loop_pts.push(point_at(cyl, u, v));
        }
        // Keep pinch-column duplicates: dropping the shared endpoint
        // shortens one chain, the re-parsed band then carries end slack,
        // and the NEXT split's region grid clamp-extends the short chain
        // flat — phantom overlapping geometry that compounds per split.
        // Zero-length half-edges are collapsed by repair after all splits.
        loop_pts.dedup_by(|a, b| (*a - *b).norm() < 1e-12);
        // A real face needs at least 3 distinct positions.
        // Only "at least 3" matters, so stop counting there: a band's loop
        // is two dense rims (hundreds of points each) and the full count was
        // quadratic in it.
        let mut distinct = 0usize;
        for (i, p) in loop_pts.iter().enumerate() {
            if loop_pts[..i].iter().all(|q| (*p - *q).norm() > 1e-9) {
                distinct += 1;
                if distinct >= 3 {
                    break;
                }
            }
        }
        if distinct < 3 {
            continue;
        }

        let mut hes = Vec::with_capacity(loop_pts.len());
        let vertices = vertices.get_or_insert_with(|| {
            // Every band's loop is drawn from these chain points.
            let all: Vec<Point3> = bands
                .iter()
                .flat_map(|b| b.lo.iter().chain(b.hi.iter()))
                .map(|&(u, v)| point_at(cyl, u, v))
                .collect();
            crate::split::VertexLookup::near(brep, 1e-9, &all)
        });
        for p in &loop_pts {
            let vid = vertices.find_or_create(brep, p);
            hes.push(brep.topology.add_half_edge(vid));
        }
        let loop_id = brep.topology.add_loop(&hes);
        let fid = brep.topology.add_face(loop_id, surface_index, orientation);
        band_dbg!(
            "realize {:?}: lo {} pts u[{:.4},{:.4}] v[{:.3},{:.3}], hi {} pts v[{:.3},{:.3}] wrap {}",
            fid,
            band.lo.len(),
            band.lo[0].0,
            band.lo[band.lo.len() - 1].0,
            band.lo.iter().map(|p| p.1).fold(f64::MAX, f64::min),
            band.lo.iter().map(|p| p.1).fold(f64::MIN, f64::max),
            band.hi.len(),
            band.hi.iter().map(|p| p.1).fold(f64::MAX, f64::min),
            band.hi.iter().map(|p| p.1).fold(f64::MIN, f64::max),
            band.full_wrap
        );
        new_faces.push(fid);
    }

    if new_faces.is_empty() {
        return vec![parent];
    }

    if let Some(shell_id) = shell {
        for &f in &new_faces {
            brep.topology.shells[shell_id].faces.push(f);
            brep.topology.faces[f].shell = Some(shell_id);
        }
        brep.topology.shells[shell_id]
            .faces
            .retain(|&f| f != parent);
    }
    brep.topology.faces.remove(parent);
    new_faces
}

/// Whether an outline has an edge straight along the wall's axis.
pub(crate) fn has_upright_edge(brep: &BRepSolid, face_id: FaceId, outline: &[Point3]) -> bool {
    let Some((cyl, _)) = parse_band(brep, face_id) else {
        return false;
    };
    outline.windows(2).any(|w| {
        let ((u, v), (s, t)) = (uv_of(&w[0], &cyl), uv_of(&w[1], &cyl));
        let turn = (s - u + PI).rem_euclid(2.0 * PI) - PI;
        turn.abs() < U_EPS && (t - v).abs() > 1e-6
    })
}

/// Cut a wall in two along an outline that runs all the way round it with
/// upright steps on the way. `None` for any other outline: one without steps is
/// a profile, see [`split_cylindrical_face_by_sampled`].
pub(crate) fn split_cylindrical_face_by_stepped_ring(
    brep: &mut BRepSolid,
    face_id: FaceId,
    outline: &[Point3],
) -> Option<SplitResult> {
    let (cyl, band) = parse_band(brep, face_id)?;
    let uv: Vec<(f64, f64)> = outline.iter().map(|p| uv_of(p, &cyl)).collect();
    let mut ring: Chain = vec![*uv.first()?];
    for &(u, v) in &uv[1..] {
        let at = ring[ring.len() - 1].0;
        ring.push((at + (u - at + PI).rem_euclid(2.0 * PI) - PI, v));
    }
    if ring[ring.len() - 1].0 < ring[0].0 {
        ring.reverse();
    }
    let step = |w: &[(f64, f64)]| (w[1].0 - w[0].0).abs() < U_EPS && (w[1].1 - w[0].1).abs() > 1e-6;
    let forward = ring.windows(2).all(|w| w[1].0 > w[0].0 - U_EPS);
    // The last point is the first again, a turn on.
    let turn = ring[ring.len() - 1].0 - ring[0].0;
    if !forward || (turn - 2.0 * PI).abs() > 1e-6 || !ring.windows(2).any(step) {
        return None;
    }
    ring.pop();
    let (from, to) = (band.u_start(), band.u_end());
    let first = ((from - ring[0].0) / (2.0 * PI)).floor() - 1.0;
    let unrolled: Chain = (0..4)
        .flat_map(|k| {
            let by = (first + f64::from(k)) * 2.0 * PI;
            ring.iter().map(move |&(u, v)| (u + by, v))
        })
        .collect();
    let mut cut: Chain = vec![(from, chain_limit(&unrolled, from, true))];
    cut.extend(
        unrolled
            .iter()
            .filter(|p| p.0 > from + U_EPS && p.0 < to - U_EPS),
    );
    cut.push((to, chain_limit(&unrolled, to, false)));
    if band.full_wrap && (cut[0].1 - cut[cut.len() - 1].1).abs() > 1e-9 {
        return None;
    }
    let margin = 1e-6;
    let sides = |inside: &dyn Fn(f64, f64) -> bool| cut.iter().all(|&(u, v)| inside(u, v));
    if sides(&|u, v| v < chain_interp(&band.lo, u) + margin)
        || sides(&|u, v| v > chain_interp(&band.hi, u) - margin)
    {
        return Some(SplitResult {
            sub_faces: vec![face_id],
        });
    }
    if !sides(&|u, v| {
        v > chain_interp(&band.lo, u) + margin && v < chain_interp(&band.hi, u) - margin
    }) {
        return None;
    }
    let mut below = band.clone();
    below.hi.clone_from(&cut);
    let mut above = band;
    above.lo = cut;
    let sub_faces = realize_bands(brep, face_id, &cyl, &[below, above]);
    (sub_faces.len() == 2).then_some(SplitResult { sub_faces })
}

/// Split a cylindrical face along an oblique sampled intersection curve
/// (e.g. the ellipse where a tilted plane crosses the cylinder). Returns
/// `None` when the face or curve is outside the band family; the caller
/// then falls back to leaving the face unsplit.
pub(crate) fn split_cylindrical_face_by_sampled(
    brep: &mut BRepSolid,
    face_id: FaceId,
    points: &[Point3],
) -> Option<SplitResult> {
    let dbg = crate::split::split_debug_enabled();
    let Some((cyl, band)) = parse_band(brep, face_id) else {
        if dbg {
            eprintln!("sampled split: parse_band rejected face {face_id:?}");
        }
        return None;
    };
    let Some(profile) = profile_from_samples(&cyl, points) else {
        if dbg {
            eprintln!(
                "sampled split: profile_from_samples rejected {} points on {face_id:?}",
                points.len()
            );
        }
        return None;
    };
    // A profile that misses this band's interior is a legitimate no-op
    // (the curve crosses the cylinder elsewhere): report "split into just
    // this face" so the caller keeps it without logging a failure.
    let Some((below, above)) = split_band_by_profile(&band, &profile) else {
        return Some(SplitResult {
            sub_faces: vec![face_id],
        });
    };
    let mut bands = below;
    bands.extend(above);
    let sub_faces = realize_bands(brep, face_id, &cyl, &bands);
    if sub_faces.len() < 2 {
        return None;
    }
    Some(SplitResult { sub_faces })
}

/// Split a conical face along the section [`crate::cone_section`] computed.
///
/// An open section leaves the face through its wide rim. Beyond its ends the
/// profile is carried on above that rim, where it cuts nothing.
pub(crate) fn split_conical_face_by_section(
    brep: &mut BRepSolid,
    face_id: FaceId,
    points: &[Point3],
) -> Option<SplitResult> {
    let (cone, band) = parse_band(brep, face_id)?;
    let closed = points.len() > 3 && (points[0] - points[points.len() - 1]).norm() < 1e-9;
    let profile = if closed {
        let turns: f64 = points
            .windows(2)
            .map(|w| {
                let du = uv_of(&w[1], &cone).0 - uv_of(&w[0], &cone).0;
                (du + PI).rem_euclid(2.0 * PI) - PI
            })
            .sum();
        if turns.abs() < PI {
            return split_by_patch(brep, face_id, points, true);
        }
        profile_from_samples(&cone, points)?
    } else {
        let mut us: Vec<f64> = Vec::with_capacity(points.len() + 64);
        let mut vs: Vec<f64> = Vec::with_capacity(points.len() + 64);
        for p in points {
            let (u, v) = uv_of(p, &cone);
            let u = match us.last() {
                None => u,
                Some(&prev) => prev + (u - prev).rem_euclid(2.0 * PI),
            };
            if us.last().is_none_or(|&prev| u > prev + U_EPS) {
                us.push(u);
                vs.push(v);
            }
        }
        let top = band.hi.iter().map(|p| p.1).fold(f64::MIN, f64::max);
        let (from, to) = (*us.last()?, us[0] + 2.0 * PI);
        if from >= to || vs[0] <= top || *vs.last()? <= top {
            return None;
        }
        let steps = ((to - from) / 0.1).ceil() as usize + 1;
        for k in 1..steps {
            us.push(from + (to - from) * k as f64 / steps as f64);
            vs.push(2.0 * top);
        }
        CylProfile { us, vs }
    };
    let (below, above) = split_band_by_profile(&band, &profile)?;
    let bands: Vec<CylBand> = below.into_iter().chain(above).collect();
    let sub_faces = realize_bands(brep, face_id, &cone, &bands);
    (sub_faces.len() >= 2).then_some(SplitResult { sub_faces })
}

/// Split a wavy band face by a constant-v circle (a perpendicular plane
/// cut). Rectangular faces are NOT routed here — the legacy splitter
/// preserves their degenerate seam-loop representation.
pub(crate) fn split_wavy_band_by_circle(
    brep: &mut BRepSolid,
    face_id: FaceId,
    circle: &vcad_kernel_geom::Circle3d,
    require_wavy: bool,
    segments: u32,
) -> Option<SplitResult> {
    let (cyl, band) = parse_band(brep, face_id)?;
    if require_wavy && band_is_rectangular(&band) {
        return None;
    }
    let v_c = (circle.center - cyl.center).dot(cyl.axis.as_ref());
    // The cut ring must be emitted at the canonical sag-dense grid — a
    // 2-node constant-v profile would realize the ring as a chord pair,
    // which neither the tessellator (density gate) nor the frozen caps the
    // ring pairs with can conform to.
    let u0 = band.u_start();
    let p0 = point_at(&cyl, u0, v_c);
    let ring = crate::split::canonical_arc_points(
        circle.center,
        circle.radius,
        *cyl.axis.as_ref(),
        p0,
        p0,
        segments,
    );
    let uvs: Vec<(f64, f64)> = ring.iter().map(|p| uv_of(p, &cyl)).collect();
    // Unwrap ascending from u0.
    let mut us: Vec<f64> = Vec::with_capacity(uvs.len());
    let mut vs: Vec<f64> = Vec::with_capacity(uvs.len());
    for (u, _v) in &uvs {
        let x = match us.last() {
            None => *u,
            Some(&prev) => prev + (*u - prev).rem_euclid(2.0 * PI),
        };
        if us.last().is_some_and(|&prev| (x - prev).abs() < U_EPS) {
            continue;
        }
        us.push(x);
        vs.push(v_c);
    }
    // Drop a duplicated closing point one full turn up.
    while us.len() > 1 && us[us.len() - 1] - us[0] > 2.0 * PI - U_EPS {
        us.pop();
        vs.pop();
    }
    let profile = CylProfile { us, vs };
    let (below, above) = split_band_by_profile(&band, &profile)?;
    let mut bands = below;
    bands.extend(above);
    let sub_faces = realize_bands(brep, face_id, &cyl, &bands);
    if sub_faces.len() < 2 {
        return None;
    }
    Some(SplitResult { sub_faces })
}

/// Split a wavy band face by an axis-parallel line at fixed angle.
/// Rectangular faces keep the legacy path.
pub(crate) fn split_wavy_band_by_line(
    brep: &mut BRepSolid,
    face_id: FaceId,
    line: &vcad_kernel_geom::Line3d,
    require_wavy: bool,
) -> Option<SplitResult> {
    let (cyl, band) = parse_band(brep, face_id)?;
    if require_wavy && band_is_rectangular(&band) {
        return None;
    }
    // The line must be axis-parallel and on the surface.
    let d = line.direction.normalize();
    if d.cross(cyl.axis.as_ref()).norm() > 1e-6 {
        return None;
    }
    let (u_split, _) = uv_of(&line.origin, &cyl);
    let (left, right) = split_band_at_u(&band, u_split)?;
    let sub_faces = realize_bands(brep, face_id, &cyl, &[left, right]);
    if sub_faces.len() < 2 {
        return None;
    }
    Some(SplitResult { sub_faces })
}

/// Split a conical band along the ruling `line` (a line through the tip).
pub(crate) fn split_wavy_cone_by_ruling(
    brep: &mut BRepSolid,
    face_id: FaceId,
    line: &vcad_kernel_geom::Line3d,
) -> Option<SplitResult> {
    let (cone, band) = parse_band(brep, face_id)?;
    let up = line.direction.dot(cone.axis.as_ref());
    let (u_split, v) = uv_of(&(cone.center + line.direction * up.signum()), &cone);
    let on_cone = point_at(&cone, u_split, v);
    if (on_cone - cone.center).cross(line.direction).norm() > 1e-6 * line.direction.norm() {
        return None;
    }
    let (left, right) = split_band_at_u(&band, u_split)?;
    let sub_faces = realize_bands(brep, face_id, &cone, &[left, right]);
    (sub_faces.len() >= 2).then_some(SplitResult { sub_faces })
}

/// A FULL-WRAP band face, to test points against.
pub(crate) struct FullWrap {
    wall: Wall,
    band: CylBand,
}

impl FullWrap {
    /// `None` when the face is not a full-wrap band.
    pub(crate) fn of(brep: &BRepSolid, face_id: FaceId) -> Option<Self> {
        let (wall, band) = parse_band(brep, face_id)?;
        band.full_wrap.then_some(Self { wall, band })
    }

    /// `lo(u) ≤ v ≤ hi(u)`, with a small slack, for a point on the face's
    /// surface.
    pub(crate) fn contains(&self, p: &Point3) -> bool {
        const TOL: f64 = 1e-6;
        let (u, v) = uv_of(p, &self.wall);
        let u0 = self.band.u_start();
        let x = u0 + (u - u0).rem_euclid(2.0 * PI);
        v >= self.band.lo_at(x) - TOL && v <= self.band.hi_at(x) + TOL
    }
}

/// How an axis-parallel cut segment `entry → exit` relates to a band face
/// along its generator.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LineCover {
    /// The segment spans the face from its lower rim to its upper rim at
    /// that angle: a cut that partitions the face.
    Full,
    /// The segment does not reach this face at that angle at all.
    Miss,
    /// The segment ends inside the face: not (yet) a partitioning cut.
    Partial,
}

/// Classify a generator cut `entry → exit` against a band-shaped
/// cylindrical face. `None` when the face does not parse as a band, the
/// segment is not a generator of it, or its angle sits on the band's own
/// u-boundary — callers keep their old behaviour there.
pub(crate) fn line_cover(
    brep: &BRepSolid,
    face_id: FaceId,
    entry: &Point3,
    exit: &Point3,
) -> Option<LineCover> {
    /// Rim slack (mm): trim endpoints are bisected onto the face boundary
    /// to ~1e-6, so a real partial cut is always far outside this.
    const TOL: f64 = 1e-4;
    let (cyl, band) = parse_band(brep, face_id)?;
    let d = *exit - *entry;
    if d.norm() < 1e-9 || d.normalize().cross(cyl.axis.as_ref()).norm() > 1e-6 {
        return None;
    }
    let (u, va) = uv_of(entry, &cyl);
    let (_, vb) = uv_of(exit, &cyl);
    let (u0, u1) = (band.u_start(), band.u_end());
    let x = u0 + (u - u0).rem_euclid(2.0 * PI);
    if !band.full_wrap && (x <= u0 + 1e-6 || x >= u1 - 1e-6) {
        return None;
    }
    let (lo, hi) = (band.lo_at(x), band.hi_at(x));
    let (v0, v1) = (va.min(vb), va.max(vb));
    if v1 <= lo + TOL || v0 >= hi - TOL {
        return Some(LineCover::Miss);
    }
    if v0 <= lo + TOL && v1 >= hi - TOL {
        return Some(LineCover::Full);
    }
    Some(LineCover::Partial)
}

/// Is the band a plain rectangle (both chains constant v)? Those faces are
/// handled by the pre-existing splitters and keep their degenerate loop
/// representations.
pub(crate) fn band_is_rectangular(band: &CylBand) -> bool {
    let flat = |c: &Chain| {
        let (mn, mx) = c
            .iter()
            .fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
        mx - mn < 1e-9
    };
    flat(&band.lo) && flat(&band.hi)
}

/// Does this cylindrical face carry a wavy (non-constant-v) band boundary?
/// Such faces come exclusively from oblique boolean splits and must be
/// handled by the band machinery — the legacy rectangular splitters would
/// reconstruct them as full-height rectangles and emit phantom geometry.
pub(crate) fn face_is_wavy_band(brep: &BRepSolid, face_id: FaceId) -> bool {
    parse_band(brep, face_id).is_some_and(|(_, band)| !band_is_rectangular(&band))
}

/// Interior sample point for a band-shaped cylindrical face: the middle of
/// the widest column gap, evaluated on the surface. Guaranteed to lie
/// strictly inside the band (away from both chains), unlike the u-range
/// midpoint heuristic which can leave wavy faces entirely.
pub(crate) fn band_sample_point(brep: &BRepSolid, face_id: FaceId) -> Option<Point3> {
    let (cyl, band) = parse_band(brep, face_id)?;
    if band_is_rectangular(&band) {
        return None; // legacy sampling is fine (and battle-tested) for these
    }
    let mut us: Vec<f64> = band.lo.iter().map(|p| p.0).collect();
    us.extend(band.hi.iter().map(|p| p.0));
    us.sort_by(|x, y| x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal));
    us.dedup_by(|x, y| (*x - *y).abs() < U_EPS);
    if us.len() < 2 {
        return None;
    }
    let widths: Vec<f64> = us
        .windows(2)
        .map(|w| {
            let width = |u: f64| band.hi_at(u) - band.lo_at(u);
            0.5 * (width(w[0]) + width(w[1]))
        })
        .collect();
    let widest = widths.iter().copied().fold(f64::MIN, f64::max);
    if widest <= V_EPS {
        return None;
    }
    // A strip as wide in many places as in one is sampled in the middle of its
    // longest such stretch: at an end it may be just about to be cut off.
    let mut best = (0, 0);
    let mut from = 0;
    for (k, w) in widths.iter().enumerate() {
        if *w < widest * (1.0 - 1e-3) {
            from = k + 1;
        } else if us[k + 1] - us[from] > us[best.1] - us[best.0] {
            best = (from, k + 1);
        }
    }
    let u = 0.5 * (us[best.0] + us[best.1]);
    let v = 0.5 * (band.lo_at(u) + band.hi_at(u));
    Some(point_at(&cyl, u, v))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_band(v0: f64, v1: f64) -> CylBand {
        CylBand {
            lo: vec![(0.0, v0), (2.0 * PI, v0)],
            hi: vec![(0.0, v1), (2.0 * PI, v1)],
            full_wrap: true,
            reversed_winding: false,
        }
    }

    fn sinusoid(center: f64, amp: f64, phase: f64, n: usize) -> CylProfile {
        let us: Vec<f64> = (0..n).map(|i| 2.0 * PI * i as f64 / n as f64).collect();
        let vs: Vec<f64> = us
            .iter()
            .map(|u| center + amp * (u + phase).sin())
            .collect();
        CylProfile { us, vs }
    }

    #[test]
    fn profile_inside_band_splits_into_two_full_bands() {
        let band = flat_band(0.0, 10.0);
        let f = sinusoid(5.0, 2.0, 0.0, 64);
        let (below, above) = split_band_by_profile(&band, &f).expect("split");
        assert_eq!(below.len(), 1);
        assert_eq!(above.len(), 1);
        assert!(below[0].full_wrap);
        assert!(above[0].full_wrap);
        // Areas partition the parent.
        let total = band_area(&below[0]) + band_area(&above[0]);
        assert!((total - band_area(&band)).abs() < 1e-9 * band_area(&band));
        assert!(below[0].hi.len() >= 64, "profile side keeps its sampling");
    }

    #[test]
    fn dense_rim_stays_verbatim_under_profile_split() {
        // A frozen (sag-dense) rim must keep EXACTLY its own vertex set
        // when a profile splits the band — no columns invented from the
        // profile's sampling. (Sparse analytic rims, by contrast, densify;
        // see profile_inside_band_splits_into_two_full_bands.)
        let n = 100usize;
        let lo: Chain = (0..=n)
            .map(|i| (2.0 * PI * i as f64 / n as f64, 0.0))
            .collect();
        let hi: Chain = (0..=n)
            .map(|i| (2.0 * PI * i as f64 / n as f64, 10.0))
            .collect();
        let band = CylBand {
            lo: lo.clone(),
            hi,
            full_wrap: true,
            reversed_winding: false,
        };
        let f = sinusoid(5.0, 2.0, 0.123, 64);
        let (below, above) = split_band_by_profile(&band, &f).expect("split");
        assert_eq!(below.len(), 1);
        assert_eq!(above.len(), 1);
        // The rim slice is the parent's own vertices, nothing more.
        assert_eq!(below[0].lo.len(), lo.len(), "dense rim must stay verbatim");
        let total = band_area(&below[0]) + band_area(&above[0]);
        assert!((total - band_area(&band)).abs() < 1e-9 * band_area(&band));
    }

    #[test]
    fn profile_crossing_top_chain_pinches_above_region() {
        let band = flat_band(0.0, 10.0);
        // Sinusoid pokes above the band top: above-region splits into arcs.
        let f = sinusoid(8.0, 4.0, 0.0, 128);
        let (below, above) = split_band_by_profile(&band, &f).expect("split");
        // Below region always spans the full circle (f > 0 everywhere here).
        assert_eq!(below.len(), 1);
        // Above region exists only where f < 10 → a single arc piece
        // (possibly seam-rotated).
        assert!(!above.is_empty());
        let total: f64 =
            below.iter().map(band_area).sum::<f64>() + above.iter().map(band_area).sum::<f64>();
        assert!((total - band_area(&band)).abs() < 1e-6 * band_area(&band));
    }

    #[test]
    fn crossing_profiles_stay_partitioned() {
        // Two sinusoids with different phases cross; sequential splits must
        // keep partitioning exactly (the doc_10 multi-instance regime).
        let band = flat_band(0.0, 10.0);
        let f1 = sinusoid(5.0, 3.0, 0.0, 64);
        let (mut pieces, above) = split_band_by_profile(&band, &f1).expect("first split");
        pieces.extend(above);
        let f2 = sinusoid(5.0, 3.0, 1.3, 64);
        let mut final_pieces = Vec::new();
        for p in &pieces {
            match split_band_by_profile(p, &f2) {
                Some((b, a)) => {
                    final_pieces.extend(b);
                    final_pieces.extend(a);
                }
                None => final_pieces.push(p.clone()),
            }
        }
        let total: f64 = final_pieces.iter().map(band_area).sum();
        assert!(
            (total - band_area(&band)).abs() < 1e-6 * band_area(&band),
            "area {total} vs parent {}",
            band_area(&band)
        );
        assert!(
            final_pieces.len() >= 4,
            "expected ≥4 pieces, got {}",
            final_pieces.len()
        );
    }

    #[test]
    fn split_at_u_partitions() {
        let band = flat_band(0.0, 5.0);
        let (l, r) = split_band_at_u(&band, 1.0).expect("split");
        let total = band_area(&l) + band_area(&r);
        assert!((total - band_area(&band)).abs() < 1e-9 * band_area(&band));
        // Rim conservation: no invented columns beyond the exact cut point.
        assert_eq!(l.lo.len(), 2);
        assert_eq!(r.lo.len(), 2);
    }

    #[test]
    fn split_at_u_preserves_interior_vertices() {
        let band = CylBand {
            lo: vec![(0.0, 0.0), (1.0, 0.0), (3.0, 0.0), (2.0 * PI, 0.0)],
            hi: vec![(0.0, 5.0), (2.5, 5.0), (2.0 * PI, 5.0)],
            full_wrap: true,
            reversed_winding: false,
        };
        let (l, r) = split_band_at_u(&band, 2.0).expect("split");
        // Left keeps lo vertex at 1.0 verbatim; right keeps 3.0 and hi 2.5.
        assert!(l.lo.iter().any(|p| (p.0 - 1.0).abs() < 1e-12));
        assert!(r.lo.iter().any(|p| (p.0 - 3.0).abs() < 1e-12));
        assert!(r.hi.iter().any(|p| (p.0 - 2.5).abs() < 1e-12));
        // And no chain gained the other chain's columns.
        assert_eq!(l.lo.len(), 3); // 0.0, 1.0, cut@2.0
        assert_eq!(l.hi.len(), 2); // 0.0, cut@2.0
    }
}

#[cfg(test)]
mod parse_tests {
    use super::*;
    use vcad_kernel_primitives::make_cylinder;

    #[test]
    fn parse_primitive_tube_wall() {
        let cyl = make_cylinder(45.0, 13.0, 32);
        let mut parsed = 0;
        for (fid, face) in cyl.topology.faces.iter() {
            let surf = &cyl.geometry.surfaces[face.surface_index];
            if surf.as_any().downcast_ref::<CylinderSurface>().is_some() {
                let verts: Vec<Point3> = cyl
                    .topology
                    .loop_half_edges(face.outer_loop)
                    .map(|he| cyl.topology.vertices[cyl.topology.half_edges[he].origin].point)
                    .collect();
                eprintln!("wall loop verts: {verts:?}");
                match parse_band(&cyl, fid) {
                    Some((_, band)) => {
                        parsed += 1;
                        eprintln!(
                            "band: lo={:?} hi={:?} wrap={}",
                            band.lo, band.hi, band.full_wrap
                        );
                        assert!(band.full_wrap);
                        assert!((band.hi[0].1 - band.lo[0].1 - 13.0).abs() < 1e-9);
                    }
                    None => panic!("wall face failed to parse as band"),
                }
            }
        }
        assert_eq!(parsed, 1);
    }
}

#[cfg(test)]
mod ssi_profile_tests {
    use super::*;
    use crate::ssi;
    use vcad_kernel_math::Transform;
    use vcad_kernel_primitives::{make_cube, make_cylinder};

    #[test]
    fn blade_plane_ellipses_parse_and_split() {
        let cyl_solid = make_cylinder(45.0, 13.0, 32);
        let mut blade = make_cube(23.5, 0.5, 12.57);
        let rot = Transform::rotation_x(39.29_f64.to_radians());
        let tr = Transform::translation(21.5, 0.0, 0.0);
        let combined = tr.then(&rot);
        for (_id, v) in &mut blade.topology.vertices {
            v.point = combined.apply_point(&v.point);
        }
        for s in &mut blade.geometry.surfaces {
            *s = s.transform(&combined);
        }

        // The cylinder's lateral surface
        let wall = cyl_solid
            .geometry
            .surfaces
            .iter()
            .find(|s| s.as_any().downcast_ref::<CylinderSurface>().is_some())
            .unwrap();
        let cyl = &Wall::of(wall.as_ref()).unwrap();

        let band = CylBand {
            lo: vec![(0.0, 0.0), (2.0 * PI, 0.0)],
            hi: vec![(0.0, 13.0), (2.0 * PI, 13.0)],
            full_wrap: true,
            reversed_winding: false,
        };

        let mut sampled_seen = 0;
        let mut parsed_ok = 0;
        let mut split_ok = 0;
        for surf in &blade.geometry.surfaces {
            let curve = ssi::intersect_surfaces(wall.as_ref(), surf.as_ref()).expect("ssi");
            let kind = match &curve {
                ssi::IntersectionCurve::Sampled(pts) => {
                    sampled_seen += 1;
                    match profile_from_samples(cyl, pts) {
                        Some(profile) => {
                            parsed_ok += 1;
                            match split_band_by_profile(&band, &profile) {
                                Some((below, above)) => {
                                    split_ok += 1;
                                    format!(
                                        "Sampled({}) → profile ok → split {}+{}",
                                        pts.len(),
                                        below.len(),
                                        above.len()
                                    )
                                }
                                None => format!("Sampled({}) → profile ok → SPLIT NONE", pts.len()),
                            }
                        }
                        None => {
                            // Diagnose: print the first few (u, v)
                            let uvs: Vec<(f64, f64)> =
                                pts.iter().take(6).map(|p| uv_of(p, cyl)).collect();
                            format!("Sampled({}) → PROFILE NONE, head uvs {uvs:?}", pts.len())
                        }
                    }
                }
                other => format!("{other:?}").chars().take(60).collect::<String>(),
            };
            eprintln!("blade surface × wall: {kind}");
        }
        assert!(sampled_seen >= 2, "expected sampled ellipses");
        assert_eq!(parsed_ok, sampled_seen, "all sampled ellipses must parse");
        assert!(split_ok >= 2, "side-plane ellipses must split the band");
    }
}

#[cfg(test)]
mod realize_tests {
    use super::*;
    use crate::ssi;
    use vcad_kernel_math::{Transform, Vec3};
    use vcad_kernel_primitives::{make_cube, make_cylinder};
    use vcad_kernel_tessellate::tessellate_brep;

    fn mesh_vol_area(mesh: &vcad_kernel_tessellate::TriangleMesh) -> (f64, f64) {
        let (mut vol, mut area) = (0.0, 0.0);
        for t in mesh.indices.chunks(3) {
            let p = |i: u32| {
                let b = i as usize * 3;
                Vec3::new(
                    mesh.vertices[b] as f64,
                    mesh.vertices[b + 1] as f64,
                    mesh.vertices[b + 2] as f64,
                )
            };
            let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
            vol += a.dot(b.cross(c)) / 6.0;
            area += 0.5 * (b - a).cross(c - a).norm();
        }
        (vol, area)
    }

    #[test]
    fn wall_split_by_one_ellipse_preserves_solid() {
        let mut cyl_solid = make_cylinder(45.0, 13.0, 32);
        let (vol0, area0) = mesh_vol_area(&tessellate_brep(&cyl_solid, 64));

        // Build the blade side-plane ellipse via real SSI.
        let mut blade = make_cube(23.5, 0.5, 12.57);
        let combined = Transform::translation(21.5, 0.0, 0.0)
            .then(&Transform::rotation_x(39.29_f64.to_radians()));
        for (_id, v) in &mut blade.topology.vertices {
            v.point = combined.apply_point(&v.point);
        }
        for s in &mut blade.geometry.surfaces {
            *s = s.transform(&combined);
        }
        let wall_idx = cyl_solid
            .geometry
            .surfaces
            .iter()
            .position(|s| s.as_any().downcast_ref::<CylinderSurface>().is_some())
            .unwrap();
        let wall_face = cyl_solid
            .topology
            .faces
            .iter()
            .find(|(_, f)| f.surface_index == wall_idx)
            .map(|(id, _)| id)
            .unwrap();
        let curve = ssi::intersect_surfaces(
            cyl_solid.geometry.surfaces[wall_idx].as_ref(),
            blade.geometry.surfaces[0].as_ref(),
        )
        .expect("ssi");
        let ssi::IntersectionCurve::Sampled(pts) = curve else {
            panic!("expected sampled ellipse, got {curve:?}");
        };
        let result = split_cylindrical_face_by_sampled(&mut cyl_solid, wall_face, &pts)
            .expect("split should apply");
        eprintln!("split into {} sub-faces", result.sub_faces.len());

        let (vol1, area1) = mesh_vol_area(&tessellate_brep(&cyl_solid, 64));
        eprintln!("vol {vol0:.3} -> {vol1:.3}; area {area0:.3} -> {area1:.3}");
        assert!(
            (vol1 - vol0).abs() < vol0 * 0.002,
            "volume changed: {vol0:.3} -> {vol1:.3}"
        );
        assert!(
            (area1 - area0).abs() < area0 * 0.002,
            "area changed: {area0:.3} -> {area1:.3}"
        );
    }
}

#[cfg(test)]
mod full_split_tests {
    use super::*;
    use crate::ssi;
    use vcad_kernel_math::{Transform, Vec3};
    use vcad_kernel_primitives::{make_cube, make_cylinder};
    use vcad_kernel_tessellate::tessellate_brep;

    #[test]
    fn wall_split_by_all_blade_curves_conserves_area() {
        let mut cyl_solid = make_cylinder(45.0, 13.0, 32);
        let mesh0 = tessellate_brep(&cyl_solid, 64);
        let area0: f64 = mesh0
            .indices
            .chunks(3)
            .map(|t| {
                let p = |i: u32| {
                    let b = i as usize * 3;
                    Vec3::new(
                        mesh0.vertices[b] as f64,
                        mesh0.vertices[b + 1] as f64,
                        mesh0.vertices[b + 2] as f64,
                    )
                };
                0.5 * (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0])).norm()
            })
            .sum();

        let mut blade = make_cube(23.5, 0.5, 12.57);
        let combined = Transform::translation(21.5, 0.0, 0.0)
            .then(&Transform::rotation_x(39.29_f64.to_radians()));
        for (_id, v) in &mut blade.topology.vertices {
            v.point = combined.apply_point(&v.point);
        }
        for s in &mut blade.geometry.surfaces {
            *s = s.transform(&combined);
        }
        let wall_idx = cyl_solid
            .geometry
            .surfaces
            .iter()
            .position(|s| s.as_any().downcast_ref::<CylinderSurface>().is_some())
            .unwrap();
        let wall_face = cyl_solid
            .topology
            .faces
            .iter()
            .find(|(_, f)| f.surface_index == wall_idx)
            .map(|(id, _)| id)
            .unwrap();

        let mut current = vec![wall_face];
        for surf in &blade.geometry.surfaces {
            let curve = ssi::intersect_surfaces(
                cyl_solid.geometry.surfaces[wall_idx].as_ref(),
                surf.as_ref(),
            )
            .expect("ssi");
            let ssi::IntersectionCurve::Sampled(pts) = curve else {
                continue;
            };
            let mut next = Vec::new();
            for fid in current {
                if !cyl_solid.topology.faces.contains_key(fid) {
                    continue;
                }
                match split_cylindrical_face_by_sampled(&mut cyl_solid, fid, &pts) {
                    Some(r) => next.extend(r.sub_faces),
                    None => next.push(fid),
                }
            }
            current = next;
        }
        eprintln!("wall now {} sub-faces", current.len());

        let mesh1 = tessellate_brep(&cyl_solid, 64);
        let area1: f64 = mesh1
            .indices
            .chunks(3)
            .map(|t| {
                let p = |i: u32| {
                    let b = i as usize * 3;
                    Vec3::new(
                        mesh1.vertices[b] as f64,
                        mesh1.vertices[b + 1] as f64,
                        mesh1.vertices[b + 2] as f64,
                    )
                };
                0.5 * (p(t[1]) - p(t[0])).cross(p(t[2]) - p(t[0])).norm()
            })
            .sum();
        eprintln!("area {area0:.3} -> {area1:.3}");
        assert!(
            (area1 - area0).abs() < area0 * 0.005,
            "area not conserved: {area0:.3} -> {area1:.3}"
        );
    }
}

#[cfg(test)]
mod result_band_tests {
    use super::*;
    use crate::api::{boolean_op, BooleanOp, BooleanResult};
    use vcad_kernel_math::Transform;
    use vcad_kernel_primitives::{make_cube, make_cylinder};

    /// Every cylinder face surviving the near-containment intersection must
    /// be representable to the tessellator: either a parseable band or a
    /// small-angular-span sliver (fan path). A face that is neither would
    /// fall to the rectangular grid path and paint phantom geometry.
    #[test]
    fn b1_result_cylinder_faces_are_bands_or_slivers() {
        let cyl_solid = make_cylinder(45.0, 13.0, 32);
        let mut blade = make_cube(23.5, 0.5, 12.57);
        let combined = Transform::translation(21.5, 0.0, 0.0)
            .then(&Transform::rotation_x(39.29_f64.to_radians()));
        for (_id, v) in &mut blade.topology.vertices {
            v.point = combined.apply_point(&v.point);
        }
        for s in &mut blade.geometry.surfaces {
            *s = s.transform(&combined);
        }
        let BooleanResult::BRep(result) =
            boolean_op(&cyl_solid, &blade, BooleanOp::Intersection, 64).expect("boolean");
        let mut checked = 0;
        for (fid, face) in result.topology.faces.iter() {
            let surface = result.geometry.surfaces[face.surface_index].as_ref();
            let Some(cyl) = Wall::of(surface).filter(|w| w.slope == 0.0) else {
                continue;
            };
            checked += 1;
            if let Some((_c, band)) = parse_band(&result, fid) {
                // Kept wall pieces must be sliver-scale, not tube-scale.
                let area = band_area(&band) * cyl.radius;
                assert!(
                    area < 20.0,
                    "{fid:?}: kept wall band area {area:.3} is tube-scale"
                );
            } else {
                // Not a band: must be a small-arc sliver the fan handles.
                let verts: Vec<Point3> = result
                    .topology
                    .loop_half_edges(face.outer_loop)
                    .map(|he| result.topology.vertices[result.topology.half_edges[he].origin].point)
                    .collect();
                let mut span = 0.0f64;
                for i in 0..verts.len() {
                    for j in i + 1..verts.len() {
                        let (ui, _) = uv_of(&verts[i], &cyl);
                        let (uj, _) = uv_of(&verts[j], &cyl);
                        let mut d = (ui - uj).rem_euclid(2.0 * PI);
                        if d > PI {
                            d = 2.0 * PI - d;
                        }
                        span = span.max(d);
                    }
                }
                assert!(
                    span <= PI / 16.0,
                    "{fid:?}: {} verts, span {span:.4} — neither band nor sliver",
                    verts.len()
                );
            }
        }
        assert!(checked >= 1, "expected kept cylinder faces in the result");
    }
}

#[cfg(test)]
mod frozen_chain_tests {
    use super::*;
    use crate::ssi;
    use vcad_kernel_math::Transform;
    use vcad_kernel_primitives::{make_cube, make_cylinder};

    #[test]
    fn frozen_wall_survives_sequential_ellipse_splits() {
        let mut cyl_solid = make_cylinder(45.0, 13.0, 32);
        crate::freeze::freeze_circle_loops(&mut cyl_solid, 64);
        let mut blade = make_cube(23.5, 0.5, 12.57);
        let combined = Transform::translation(21.5, 0.0, 0.0)
            .then(&Transform::rotation_x(39.29_f64.to_radians()));
        for (_id, v) in &mut blade.topology.vertices {
            v.point = combined.apply_point(&v.point);
        }
        for s in &mut blade.geometry.surfaces {
            *s = s.transform(&combined);
        }
        let wall_idx = cyl_solid
            .geometry
            .surfaces
            .iter()
            .position(|s| s.as_any().downcast_ref::<CylinderSurface>().is_some())
            .unwrap();
        let wall_face = cyl_solid
            .topology
            .faces
            .iter()
            .find(|(_, f)| f.surface_index == wall_idx)
            .map(|(id, _)| id)
            .unwrap();
        let mut current = vec![wall_face];
        for (si, surf) in blade.geometry.surfaces.iter().enumerate() {
            let curve = ssi::intersect_surfaces(
                cyl_solid.geometry.surfaces[wall_idx].as_ref(),
                surf.as_ref(),
            )
            .expect("ssi");
            let ssi::IntersectionCurve::Sampled(pts) = curve else {
                continue;
            };
            let mut next = Vec::new();
            for fid in current {
                if !cyl_solid.topology.faces.contains_key(fid) {
                    continue;
                }
                match split_cylindrical_face_by_sampled(&mut cyl_solid, fid, &pts) {
                    Some(r) => next.extend(r.sub_faces),
                    None => {
                        let nv = cyl_solid
                            .topology
                            .loop_len(cyl_solid.topology.faces[fid].outer_loop);
                        panic!("surface {si}: split returned None on face {fid:?} nv={nv}");
                    }
                }
            }
            current = next;
        }
        assert!(current.len() >= 4, "got {} sub-faces", current.len());
        // Area audit: the sub-bands must tile the wall exactly once.
        let mut total = 0.0;
        let wall_cyl = Wall::of(cyl_solid.geometry.surfaces[wall_idx].as_ref()).unwrap();
        for &fid in &current {
            // Shoelace area of the loop in unwrapped (u, v).
            let uvs: Vec<(f64, f64)> = cyl_solid
                .topology
                .loop_half_edges(cyl_solid.topology.faces[fid].outer_loop)
                .map(|he| {
                    let p =
                        cyl_solid.topology.vertices[cyl_solid.topology.half_edges[he].origin].point;
                    uv_of(&p, &wall_cyl)
                })
                .collect();
            let mut un: Vec<f64> = Vec::with_capacity(uvs.len());
            un.push(uvs[0].0);
            for k in 1..uvs.len() {
                let prev = *un.last().unwrap();
                let mut du = (uvs[k].0 - prev).rem_euclid(2.0 * PI);
                if du > PI {
                    du -= 2.0 * PI;
                }
                un.push(prev + du);
            }
            let mut a2 = 0.0;
            for k in 0..uvs.len() {
                let j = (k + 1) % uvs.len();
                // closing edge: use unwrapped, treating wrap as small step
                let (u1, v1) = (un[k], uvs[k].1);
                let (mut u2, v2) = (un[j], uvs[j].1);
                if j == 0 {
                    let mut du = (uvs[0].0 - un[uvs.len() - 1]).rem_euclid(2.0 * PI);
                    if du > PI {
                        du -= 2.0 * PI;
                    }
                    u2 = un[uvs.len() - 1] + du;
                }
                a2 += u1 * v2 - u2 * v1;
            }
            total += 0.5 * a2.abs();
        }
        let expect = 2.0 * PI * 13.0;
        assert!(
            (total - expect).abs() < expect * 0.002,
            "band areas sum to {total:.4}, wall is {expect:.4}"
        );

        // Now the blade end-plane line splits (TwoLines in the pipeline).
        let u_line = (21.5f64 / 45.0).acos();
        for sgn in [1.0f64, -1.0] {
            let (su, cu) = (sgn * u_line).sin_cos();
            let line = vcad_kernel_geom::Line3d {
                origin: Point3::new(45.0 * cu, 45.0 * su, 0.0),
                direction: vcad_kernel_math::Vec3::new(0.0, 0.0, 1.0),
            };
            let faces: Vec<FaceId> = cyl_solid
                .topology
                .faces
                .iter()
                .filter(|(_, f)| f.surface_index == wall_idx)
                .map(|(id, _)| id)
                .collect();
            for fid in faces {
                if !cyl_solid.topology.faces.contains_key(fid) {
                    continue;
                }
                let _ = crate::split::split_cylindrical_face(
                    &mut cyl_solid,
                    fid,
                    &ssi::IntersectionCurve::Line(line.clone()),
                    64,
                );
            }
        }
        // Mesh open-edge audit at the boolean's native resolution, after
        // the same repair pass the pipeline runs before classification.
        crate::repair::repair_topology(&mut cyl_solid.topology, 1e-6);
        let mesh = vcad_kernel_tessellate::tessellate_brep(&cyl_solid, 64);
        let quantum = 1e-5;
        let vkey = |vi: usize| -> [i64; 3] {
            let mut k = [0i64; 3];
            for c in 0..3 {
                k[c] = (mesh.vertices[vi * 3 + c] as f64 / quantum).round() as i64;
            }
            k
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
        let mut open: Vec<_> = net.iter().filter(|(_, &n)| n != 0).collect();
        open.sort_by_key(|((x, _), _)| *x);
        for ((x, y), _) in open.iter().take(10) {
            eprintln!(
                "open ({:.4},{:.4},{:.4})->({:.4},{:.4},{:.4})",
                x[0] as f64 * quantum,
                x[1] as f64 * quantum,
                x[2] as f64 * quantum,
                y[0] as f64 * quantum,
                y[1] as f64 * quantum,
                y[2] as f64 * quantum
            );
        }
        // Dump unpaired topology edges with owning faces.
        let mut unpaired = 0;
        for (he_id, he) in &cyl_solid.topology.half_edges {
            if he.loop_id.is_none() || he.twin.is_some() {
                continue;
            }
            unpaired += 1;
            if unpaired <= 14 {
                let a = cyl_solid.topology.vertices[he.origin].point;
                let b = cyl_solid.topology.vertices[cyl_solid.topology.half_edge_dest(he_id)].point;
                let f = he.loop_id.and_then(|l| cyl_solid.topology.loops[l].face);
                let (ua, va) = uv_of(&a, &wall_cyl);
                let (ub, vb) = uv_of(&b, &wall_cyl);
                eprintln!("UNPAIRED {f:?} uv ({ua:.4},{va:.4})->({ub:.4},{vb:.4})");
            }
        }
        eprintln!("total unpaired: {unpaired}");
        // Dump loops of faces near the tangency point (u=π, v≈0).
        for (fid, face) in cyl_solid.topology.faces.iter() {
            if face.surface_index != wall_idx {
                continue;
            }
            let uvs: Vec<(f64, f64)> = cyl_solid
                .topology
                .loop_half_edges(face.outer_loop)
                .map(|he| {
                    let p =
                        cyl_solid.topology.vertices[cyl_solid.topology.half_edges[he].origin].point;
                    uv_of(&p, &wall_cyl)
                })
                .collect();
            if uvs
                .iter()
                .any(|&(u, v)| (u - PI).abs() < 0.02 && v.abs() < 0.02)
            {
                let disp: Vec<(f64, f64)> = uvs
                    .iter()
                    .map(|&(u, v)| ((u * 1e4).round() / 1e4, (v * 1e4).round() / 1e4))
                    .collect();
                eprintln!("face {fid:?} nv={} loop: {disp:?}", uvs.len());
            }
        }
        // The caps are deliberately NOT split in this probe, so wall-rim
        // crossing vertices T-junction against the untouched cap rings
        // (the real pipeline splits the caps by the same planes, producing
        // analytically identical points). Only wall-wall conformity is
        // asserted here, via a loose ceiling on the census.
        assert!(
            open.len() < 120,
            "{} open edges after line splits",
            open.len()
        );
    }
}

/// The part of a closed (u, v) loop with `side * (u - at) >= 0`, closed along
/// `u = at` where the loop reaches past it. A loop that stays on its side
/// comes back as it is.
fn clip_loop_at_u(pts: &[(f64, f64)], at: f64, side: f64) -> Chain {
    let past = |p: &(f64, f64)| side * (p.0 - at) < -U_EPS;
    if !pts.iter().any(past) {
        return pts.to_vec();
    }
    let mut out = Chain::with_capacity(pts.len() + 2);
    for (i, p) in pts.iter().enumerate() {
        let q = &pts[(i + 1) % pts.len()];
        if !past(p) {
            out.push(*p);
        }
        // No corner of its own where the loop already has one on the line.
        let on_line = |p: &(f64, f64)| (p.0 - at).abs() <= U_EPS;
        if past(p) != past(q) && !on_line(p) && !on_line(q) {
            let t = (at - p.0) / (q.0 - p.0);
            out.push((at, p.1 + t * (q.1 - p.1)));
        }
    }
    out
}

/// Split a cylindrical band face by a closed loop lying wholly inside it
/// that does NOT wind around the axis — where a smaller perpendicular
/// cylinder enters this one (a radial hole or boss). A loop that reaches over
/// the side of the band is cut off there. Returns `None` when the face is
/// outside the band family or the loop meets its other two boundaries.
///
/// The loop's u-extremes `P_a`, `P_b` cut it into a lower and an upper
/// chain. The face becomes the lens between them (the patch) plus the bands
/// below and above it and the remainder to either side; every face that
/// borders `P_a`/`P_b` carries them as loop vertices, so no T-junction is
/// left where the side bands meet the lens.
pub(crate) fn split_cylindrical_face_by_patch(
    brep: &mut BRepSolid,
    face_id: FaceId,
    points: &[Point3],
) -> Option<SplitResult> {
    split_by_patch(brep, face_id, points, false)
}

/// Whether two of the closed sampled cuts on a cylindrical wall run into each
/// other: two round tools reaching over one another where they pass through
/// it. Cut one after the other, the second would start inside one piece of
/// the first and end inside the next.
pub(crate) fn has_crossing_ovals(
    brep: &BRepSolid,
    face_id: FaceId,
    cuts: &[(crate::ssi::IntersectionCurve, Point3, Point3)],
) -> bool {
    let surface = &brep.geometry.surfaces[brep.topology.faces[face_id].surface_index];
    let Some(cyl) = surface.as_any().downcast_ref::<CylinderSurface>() else {
        return false;
    };
    let Some(cyl) = Wall::of(cyl) else {
        return false;
    };
    let turn = |du: f64| (du + PI).rem_euclid(2.0 * PI) - PI;
    let ovals: Vec<Chain> = cuts
        .iter()
        .filter_map(|(curve, _, _)| {
            let crate::ssi::IntersectionCurve::Sampled(points) = curve else {
                return None;
            };
            let (first, last) = (points.first()?, points.last()?);
            if points.len() < 8 || (*first - *last).norm() > 1e-9 {
                return None;
            }
            let mut oval = vec![uv_of(first, &cyl)];
            for p in &points[1..] {
                let (u, v) = uv_of(p, &cyl);
                let at = oval[oval.len() - 1].0;
                oval.push((at + turn(u - at), v));
            }
            ((oval[oval.len() - 1].0 - oval[0].0).abs() < 1e-6).then_some(oval)
        })
        .collect();
    if !ovals.is_empty() && cuts.len() > ovals.len() {
        return true;
    }
    let holds = |oval: &Chain, p: &(f64, f64)| {
        let at = oval[0].0 + turn(p.0 - oval[0].0);
        oval.windows(2)
            .filter(|w| (w[0].1 > p.1) != (w[1].1 > p.1))
            .filter(|w| {
                let t = (p.1 - w[0].1) / (w[1].1 - w[0].1);
                at < w[0].0 + t * (w[1].0 - w[0].0)
            })
            .count()
            % 2
            == 1
    };
    ovals.iter().enumerate().any(|(i, a)| {
        ovals.iter().skip(i + 1).any(|b| {
            let inside = b.iter().filter(|p| holds(a, p)).count();
            inside > 0 && inside < b.len()
        })
    })
}

/// [`split_cylindrical_face_by_patch`] for a tool's outline read off its
/// edges, which may also run along the band's upper or lower boundary (a
/// window open to the wall's end).
pub(crate) fn split_cylindrical_face_by_outline(
    brep: &mut BRepSolid,
    face_id: FaceId,
    outline: &[Point3],
) -> Option<SplitResult> {
    split_by_patch(brep, face_id, outline, true)
}

/// Half of a loop that runs along the band's boundary for only a part of its
/// length, on its way or from one of its ends: the half
/// with the boundary's own nodes in that stretch, and where the stretch starts
/// and ends in it.
fn meet_rim(half: &Chain, rim: &Chain, wanted: bool) -> Option<(Chain, usize, usize)> {
    let on = |p: &(f64, f64)| (p.1 - chain_interp(rim, p.0)).abs() < 1e-5;
    if !wanted || half.len() < 4 {
        return None;
    }
    let from = half.iter().position(on)?;
    let to = half.iter().rposition(on)?;
    if from == 0 && to + 1 == half.len() || to == from || !half[from..=to].iter().all(on) {
        return None;
    }
    let (start, end) = (half[from], half[to]);
    if end.0 - start.0 < 1e-6 {
        return None;
    }
    let mut out = half[..=from].to_vec();
    out.extend(
        rim.iter()
            .filter(|q| q.0 > start.0 + 1e-7 && q.0 < end.0 - 1e-7),
    );
    let last = out.len();
    out.extend(&half[to..]);
    Some((out, from, last))
}

/// The boundary's last node before `u`.
fn rim_before(rim: &Chain, u: f64) -> usize {
    rim.iter().rposition(|p| p.0 < u - 1e-7).unwrap_or(0)
}

/// The boundary's first node past `u`.
fn rim_after(rim: &Chain, u: f64) -> usize {
    rim.iter()
        .position(|p| p.0 > u + 1e-7)
        .unwrap_or(rim.len() - 1)
}

fn split_by_patch(
    brep: &mut BRepSolid,
    face_id: FaceId,
    points: &[Point3],
    may_end_at_rim: bool,
) -> Option<SplitResult> {
    let (cyl, band) = parse_band(brep, face_id)?;
    if points.len() < 8 {
        {
            return None;
        }
    }
    // Loop points on the surface (a loop from another cylinder sits on this
    // one to SSI accuracy).
    let mut uv: Vec<(f64, f64)> = Vec::with_capacity(points.len());
    for p in points {
        let d = *p - cyl.center;
        let v = d.dot(cyl.axis.as_ref());
        let radius = cyl.radius + cyl.slope * v;
        if ((d - v * *cyl.axis.as_ref()).norm() - radius).abs() > 1e-6 * radius.max(1.0) {
            {
                return None;
            }
        }
        uv.push(uv_of(p, &cyl));
    }
    // Drop a duplicated closing sample.
    if uv.len() > 1 {
        let (f, l) = (uv[0], uv[uv.len() - 1]);
        if (f.0 - l.0).abs() < U_EPS && (f.1 - l.1).abs() < 1e-12 {
            uv.pop();
        }
    }
    // Unwrap u along the loop; a non-winding loop returns to its start.
    let mut us = vec![uv[0].0];
    for w in uv.windows(2) {
        let mut du = (w[1].0 - w[0].0).rem_euclid(2.0 * PI);
        if du > PI {
            du -= 2.0 * PI;
        }
        us.push(us[us.len() - 1] + du);
    }
    let close = {
        let mut du = (uv[0].0 - uv[uv.len() - 1].0).rem_euclid(2.0 * PI);
        if du > PI {
            du -= 2.0 * PI;
        }
        us[us.len() - 1] + du - us[0]
    };
    if close.abs() > 1e-6 {
        {
            return None;
        }
    }
    // Shift the loop's u-range into the band's interval.
    let (u_start, u_end) = (band.u_start(), band.u_end());
    let lo_u = us.iter().copied().fold(f64::MAX, f64::min);
    let shift = u_start + (lo_u - u_start).rem_euclid(2.0 * PI) - lo_u;
    let pts: Vec<(f64, f64)> = us
        .iter()
        .zip(&uv)
        .map(|(&u, &(_, v))| (u + shift, v))
        .collect();
    let margin = 1e-6;
    // A loop wholly outside this face (the far loop of a through-cylinder,
    // or one landing on a sibling face) is a legitimate no-op.
    let u_top = if band.full_wrap {
        u_start + 4.0 * PI
    } else {
        u_end
    };
    let lo_unrolled = {
        let mut out = band.lo.clone();
        if band.full_wrap {
            out.extend(band.lo.iter().skip(1).map(|&(u, v)| (u + 2.0 * PI, v)));
        }
        out
    };
    let hi_unrolled = {
        let mut out = band.hi.clone();
        if band.full_wrap {
            out.extend(band.hi.iter().skip(1).map(|&(u, v)| (u + 2.0 * PI, v)));
        }
        out
    };
    let lo_at = |u: f64| chain_interp(&lo_unrolled, u);
    let hi_at = |u: f64| chain_interp(&hi_unrolled, u);
    let inside = |&(u, v): &(f64, f64)| u > u_start && u < u_top && v > lo_at(u) && v < hi_at(u);
    // The shift above puts the loop's u-minimum at or after the band's
    // start, which is right for a loop the band contains but pushes a loop
    // that straddles the band's start a full turn past it. Try the turn
    // below too before calling the loop a miss: declaring a straddling loop
    // "outside" returned a silent no-op, and the open-loop splitter (which
    // handles exactly that loop) never ran.
    let pts: Vec<(f64, f64)> = if !band.full_wrap
        && !pts.iter().any(inside)
        && pts.iter().any(|&(u, v)| inside(&(u - 2.0 * PI, v)))
    {
        pts.iter().map(|&(u, v)| (u - 2.0 * PI, v)).collect()
    } else {
        pts
    };
    if !pts.iter().any(inside) {
        let turned: Chain = pts.iter().map(|&(u, v)| (u - 2.0 * PI, v)).collect();
        if !band.full_wrap && [&pts, &turned].iter().any(|c| clips_corner(c, &band)) {
            return None;
        }
        return Some(SplitResult {
            sub_faces: vec![face_id],
        });
    }
    // A hole over the line where two walls of the same cylinder meet is cut
    // from each of them: this wall takes the part of the loop on its side,
    // which then ends in an edge along that line.
    let pts = if band.full_wrap {
        pts
    } else {
        clip_loop_at_u(&clip_loop_at_u(&pts, u_start, 1.0), u_end, -1.0)
    };
    // An outline that runs on over a neighbouring wall is cut off where this
    // one ends, if it ends level there.
    let pts = if may_end_at_rim {
        let turned = |c: Chain| -> Chain { c.into_iter().map(|(u, v)| (v, u)).collect() };
        let (from, to) = pts
            .iter()
            .fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
        let level = |rim: &Chain| -> Option<f64> {
            let v = chain_interp(rim, from);
            rim.iter()
                .filter(|p| p.0 > from && p.0 < to)
                .chain(std::iter::once(&(to, chain_interp(rim, to))))
                .all(|p| (p.1 - v).abs() < 1e-9)
                .then_some(v)
        };
        let mut out = turned(pts);
        for (rim, side) in [(&lo_unrolled, 1.0), (&hi_unrolled, -1.0)] {
            if let Some(v) = level(rim) {
                out = clip_loop_at_u(&out, v, side);
            }
        }
        turned(out)
    } else {
        pts
    };
    if pts.len() < 3 {
        return None;
    }
    let n = pts.len();
    let ia = (0..n).min_by(|&i, &j| pts[i].0.total_cmp(&pts[j].0))?;
    let ib = (0..n).max_by(|&i, &j| pts[i].0.total_cmp(&pts[j].0))?;
    let (ua, ub) = (pts[ia].0, pts[ib].0);
    // A strip left between two holes is exactly as wide as a third one in
    // line with them: its loop then touches the strip's sides, and nothing
    // is left beside it there.
    // Another cylinder's loop never reaches past the middle; the outline of a
    // whole tool can go nearly all the way round.
    let widest = if may_end_at_rim { 2.0 * PI - 0.1 } else { PI };
    let touches_start = !band.full_wrap && (ua - u_start).abs() <= U_EPS;
    let touches_end = !band.full_wrap && (ub - u_top).abs() <= U_EPS;
    if (ua < u_start + margin && !touches_start)
        || (ub > u_top - margin && !touches_end)
        || ub - ua < 1e-6
        || ub - ua > widest
    {
        {
            return None;
        }
    }
    // The two halves, each from P_a to P_b.
    let walk = |step: isize| -> Chain {
        let mut out = Vec::new();
        let mut i = ia as isize;
        loop {
            out.push(pts[i as usize]);
            if i as usize == ib {
                break;
            }
            i = (i + step).rem_euclid(n as isize);
        }
        out
    };
    let (h1, h2) = (walk(1), walk(-1));
    let monotone = |c: &Chain| c.windows(2).all(|w| w[1].0 > w[0].0 - U_EPS);
    if !monotone(&h1) || !monotone(&h2) {
        {
            return None;
        }
    }
    let mean = |c: &Chain| c.iter().map(|p| p.1).sum::<f64>() / c.len() as f64;
    let (lower, upper) = if mean(&h1) <= mean(&h2) {
        (h1, h2)
    } else {
        (h2, h1)
    };
    // Ends of the halves where the loop has an edge at its extreme: the
    // outline reaches the band's boundary with the half between them.
    let between = |c: &Chain| -> Chain {
        // Without the stretch along the boundary it may not start at `ua`.
        let first = c.iter().take_while(|p| p.0 - ua <= U_EPS).count().max(1) - 1;
        let last = c
            .iter()
            .rev()
            .take_while(|p| ub - p.0 <= U_EPS)
            .count()
            .max(1);
        c[first..=(c.len() - last).max(first)].to_vec()
    };
    let along = |c: &Chain, rim: &dyn Fn(f64) -> f64| {
        may_end_at_rim && between(c).iter().all(|&(u, v)| (v - rim(u)).abs() < 1e-5)
    };
    let (at_lo, at_hi) = (along(&lower, &lo_at), along(&upper, &hi_at));
    if at_lo && at_hi && touches_start && touches_end {
        {
            return None;
        }
    }
    // There it takes the boundary's own nodes, which the neighbour shares.
    let on_rim = |c: Chain, rim: &Chain| -> Chain {
        let ends = between(&c);
        let (s, e) = (ends[0], ends[ends.len() - 1]);
        let node = |p: (f64, f64)| {
            let near = |q: &&(f64, f64)| (q.0 - p.0).abs() < 1e-7;
            (p.0, rim.iter().find(near).map_or(p.1, |q| q.1))
        };
        let mut out = c[..c.iter().take_while(|p| p.0 - ua <= U_EPS).count() - 1].to_vec();
        out.push(node(s));
        out.extend(rim.iter().filter(|q| q.0 > s.0 + 1e-7 && q.0 < e.0 - 1e-7));
        out.push(node(e));
        let tail = c.iter().rev().take_while(|p| ub - p.0 <= U_EPS).count();
        out.extend(&c[c.len() - tail + 1..]);
        out
    };
    let lower = if at_lo {
        on_rim(lower, &lo_unrolled)
    } else {
        lower
    };
    let upper = if at_hi {
        on_rim(upper, &hi_unrolled)
    } else {
        upper
    };
    // An outline whose widest place is on the wall and that narrows again
    // before the boundary runs along it only between the two.
    let (lower, meets_lo) = match meet_rim(&lower, &lo_unrolled, may_end_at_rim && !at_lo) {
        Some((chain, from, to)) => (chain, Some((from, to))),
        None => (lower, None),
    };
    let (upper, meets_hi) = match meet_rim(&upper, &hi_unrolled, may_end_at_rim && !at_hi) {
        Some((chain, from, to)) => (chain, Some((from, to))),
        None => (upper, None),
    };
    let off_rim = |c: &Chain, meets: Option<(usize, usize)>| -> Chain {
        let on = |i: &usize| meets.is_some_and(|(from, to)| (from..=to).contains(i));
        let keep = c.iter().enumerate().filter(|(i, _)| !on(i));
        keep.map(|(_, p)| *p).collect()
    };
    // Otherwise contained strictly between the band's chains.
    let low = |&(u, v): &(f64, f64)| v <= lo_at(u) + margin;
    let high = |&(u, v): &(f64, f64)| v >= hi_at(u) - margin;
    let inner = |c: &Chain| {
        if may_end_at_rim {
            between(c)
        } else {
            c.clone()
        }
    };
    let (free_lower, free_upper) = (off_rim(&lower, meets_lo), off_rim(&upper, meets_hi));
    // Where one half runs along the boundary, the other may come down to it at
    // the corner they share.
    let corner = |c: &Chain, p: &(f64, f64)| {
        [c[0], c[c.len() - 1]]
            .iter()
            .any(|q| (q.0 - p.0).abs() < 1e-9 && (q.1 - p.1).abs() < 1e-9)
    };
    let crosses = |c: &Chain, other: &Chain, other_on_rim: bool| {
        inner(c)
            .iter()
            .any(|p| (low(p) || high(p)) && !(other_on_rim && corner(other, p)))
    };
    if (!at_lo && crosses(&free_lower, &upper, at_hi))
        || (!at_hi && crosses(&free_upper, &lower, at_lo))
    {
        {
            return None;
        }
    }
    if lower.len() < 2 || upper.len() < 2 {
        {
            return None;
        }
    }
    // A hole's widest place is often an EDGE of its loop, not a corner: two
    // samples straddle it at one and the same u. Which of the two then counts
    // as the extreme is a rounding matter, and the half that ends up with the
    // edge doubles back on itself wherever the wall already has a node at
    // that u (a second hole in line with the first). So neither half takes
    // it: the halves end at the edge's lower and upper corner, and the edge
    // itself goes to the faces beside the patch.
    let lead = |c: &[(f64, f64)]| c.iter().take_while(|p| p.0 - ua <= U_EPS).count() - 1;
    let tail = |c: &[(f64, f64)]| c.iter().rev().take_while(|p| ub - p.0 <= U_EPS).count() - 1;
    let (l0, l1) = (lead(&lower), lower.len() - 1 - tail(&lower));
    let (u0, u1) = (lead(&upper), upper.len() - 1 - tail(&upper));
    if l1 <= l0 || u1 <= u0 {
        {
            return None;
        }
    }
    // The edges at the two extremes, from the lower half's end up to the
    // upper half's: one point each where the extreme is a corner.
    let mut end_a: Chain = lower[..=l0].iter().rev().copied().collect();
    end_a.extend(&upper[1..=u0]);
    let mut end_b: Chain = lower[l1..].to_vec();
    end_b.extend(upper[u1..upper.len() - 1].iter().rev());
    let (lower, upper) = (lower[l0..=l1].to_vec(), upper[u0..=u1].to_vec());

    // Faces as (u, v) polygons, counterclockwise in (u, v) like
    // `realize_bands`. Boundaries between them run from EXISTING chain
    // nodes to the pinch points: interpolating new rim vertices would leave
    // T-junctions against the cap faces sharing those rims.
    let lo_c = &lo_unrolled;
    let hi_c = &hi_unrolled;
    let last_le = |c: &Chain, u: f64| c.iter().rposition(|p| p.0 <= u + U_EPS);
    let first_ge = |c: &Chain, u: f64| c.iter().position(|p| p.0 >= u - U_EPS);
    let (Some(la), Some(ha), Some(lb), Some(hb)) = (
        last_le(lo_c, ua),
        last_le(hi_c, ua),
        first_ge(lo_c, ub),
        first_ge(hi_c, ub),
    ) else {
        {
            return None;
        }
    };
    let rev = |c: &[(f64, f64)]| c.iter().rev().copied().collect::<Chain>();
    let mut polys: Vec<Chain> = Vec::new();
    // Patch.
    let mut patch = lower.clone();
    patch.extend(&end_b[1..]);
    patch.extend(&rev(&upper)[1..]);
    patch.extend(&rev(&end_a)[1..]);
    patch.pop(); // back at the first point
    polys.push(patch);
    // Below the patch.
    if let Some((from, to)) = meets_lo {
        let (p, q) = (lower[from - l0], lower[to - l0]);
        let (a, b) = (rim_before(lo_c, p.0), rim_after(lo_c, q.0));
        polys.push([lo_c[la..=a].to_vec(), rev(&lower[..=from - l0])].concat());
        polys.push([lo_c[b..=lb].to_vec(), rev(&lower[to - l0..])].concat());
    } else if !at_lo {
        polys.push([lo_c[la..=lb].to_vec(), rev(&lower)].concat());
    }
    // Above the patch.
    if let Some((from, to)) = meets_hi {
        let (p, q) = (upper[from - u0], upper[to - u0]);
        let (a, b) = (rim_before(hi_c, p.0), rim_after(hi_c, q.0));
        polys.push([upper[..=from - u0].to_vec(), rev(&hi_c[ha..=a])].concat());
        polys.push([upper[to - u0..].to_vec(), rev(&hi_c[b..=hb])].concat());
    } else if !at_hi {
        polys.push([upper.clone(), rev(&hi_c[ha..=hb])].concat());
    }
    if band.full_wrap {
        // lo/hi nodes from L_b round to L_a one turn on.
        let wrap = |c: &Chain, from: usize, to_u: f64| -> Option<Chain> {
            let to = c.iter().rposition(|p| p.0 <= to_u + U_EPS)?;
            (to >= from).then(|| c[from..=to].to_vec())
        };
        let (Some(lo_side), Some(hi_side)) = (
            wrap(lo_c, lb, lo_c[la].0 + 2.0 * PI),
            wrap(hi_c, hb, hi_c[ha].0 + 2.0 * PI),
        ) else {
            {
                return None;
            }
        };
        let mut side = lo_side;
        side.extend(end_a.iter().map(|&(u, v)| (u + 2.0 * PI, v)));
        side.extend(rev(&hi_side));
        side.extend(rev(&end_b));
        polys.push(side);
    } else {
        if !touches_start {
            let mut left = lo_c[..=la].to_vec();
            left.extend(&end_a);
            left.extend(rev(&hi_c[..=ha]));
            polys.push(left);
        }
        if !touches_end {
            let mut right = lo_c[lb..].to_vec();
            right.extend(rev(&hi_c[hb..]));
            right.extend(rev(&end_b));
            polys.push(right);
        }
    }

    realize_polys(brep, face_id, &cyl, &polys)
}

/// Replace a face by the pieces its (u, v) outline was cut into.
fn realize_polys(
    brep: &mut BRepSolid,
    face_id: FaceId,
    cyl: &Wall,
    polys: &[Chain],
) -> Option<SplitResult> {
    let surface_index = brep.topology.faces[face_id].surface_index;
    let orientation = brep.topology.faces[face_id].orientation;
    let shell = brep.topology.faces[face_id].shell;
    let mut new_faces = Vec::with_capacity(polys.len());
    let mut vertices: Option<crate::split::VertexLookup> = None;
    for poly in polys {
        let mut loop_pts: Vec<Point3> = poly.iter().map(|&(u, v)| point_at(cyl, u, v)).collect();
        loop_pts.dedup_by(|a, b| (*a - *b).norm() < 1e-12);
        if loop_pts.len() > 1 && (loop_pts[0] - loop_pts[loop_pts.len() - 1]).norm() < 1e-12 {
            loop_pts.pop();
        }
        if loop_pts.len() < 3 {
            continue;
        }
        let vertices = vertices.get_or_insert_with(|| {
            // Every poly's loop is drawn from these points.
            let all: Vec<Point3> = polys
                .iter()
                .flatten()
                .map(|&(u, v)| point_at(cyl, u, v))
                .collect();
            crate::split::VertexLookup::near(brep, 1e-9, &all)
        });
        let hes: Vec<_> = loop_pts
            .iter()
            .map(|p| {
                let vid = vertices.find_or_create(brep, p);
                brep.topology.add_half_edge(vid)
            })
            .collect();
        let loop_id = brep.topology.add_loop(&hes);
        new_faces.push(brep.topology.add_face(loop_id, surface_index, orientation));
    }
    band_dbg!("patch split {face_id:?} → {} faces", new_faces.len());
    if new_faces.len() < 2 {
        {
            return None;
        }
    }
    if let Some(shell_id) = shell {
        for &f in &new_faces {
            brep.topology.shells[shell_id].faces.push(f);
            brep.topology.faces[f].shell = Some(shell_id);
        }
        brep.topology.shells[shell_id]
            .faces
            .retain(|&f| f != face_id);
    }
    brep.topology.faces.remove(face_id);
    Some(SplitResult {
        sub_faces: new_faces,
    })
}

/// A closed loop on a wall as (u, v), without its repeated first point, if it
/// lies on the wall and doesn't go round it.
fn loop_on_wall(cyl: &Wall, points: &[Point3]) -> Option<Chain> {
    let turn = |du: f64| (du + PI).rem_euclid(2.0 * PI) - PI;
    let mut out: Chain = Vec::with_capacity(points.len());
    for p in points {
        let d = *p - cyl.center;
        let radial = d - d.dot(cyl.axis.as_ref()) * *cyl.axis.as_ref();
        if (radial.norm() - cyl.radius).abs() > 1e-6 * cyl.radius.max(1.0) {
            return None;
        }
        let (u, v) = uv_of(p, cyl);
        let u = out.last().map_or(u, |q| q.0 + turn(u - q.0));
        out.push((u, v));
    }
    let (first, last) = (*out.first()?, *out.last()?);
    if (first.0 + turn(last.0 - first.0) - last.0).abs() > 1e-6 {
        return None;
    }
    if (first.0 - last.0).abs() < U_EPS && (first.1 - last.1).abs() < 1e-12 {
        out.pop();
    }
    Some(out)
}

/// Where the segments `p q` and `r s` cross, as the fraction along each.
fn crossing(
    (p, q): ((f64, f64), (f64, f64)),
    (r, s): ((f64, f64), (f64, f64)),
) -> Option<(f64, f64)> {
    let (d, e) = ((q.0 - p.0, q.1 - p.1), (s.0 - r.0, s.1 - r.1));
    let cross = d.0 * e.1 - d.1 * e.0;
    if cross.abs() < 1e-15 {
        return None;
    }
    let w = (r.0 - p.0, r.1 - p.1);
    let (t, k) = (
        (w.0 * e.1 - w.1 * e.0) / cross,
        (w.0 * d.1 - w.1 * d.0) / cross,
    );
    let on = |x: f64| (-1e-9..=1.0 + 1e-9).contains(&x);
    (on(t) && on(k)).then_some((t, k))
}

/// Whether a loop with no point of its own in a band still cuts a corner off
/// it, by one straight segment.
fn clips_corner(around: &Chain, band: &CylBand) -> bool {
    let ends = [
        (band.lo[0], band.hi[0]),
        (band.lo[band.lo.len() - 1], band.hi[band.hi.len() - 1]),
    ];
    let sides: Vec<_> = [&band.lo, &band.hi]
        .into_iter()
        .flat_map(|c| c.windows(2).map(|w| (w[0], w[1])))
        .chain(ends)
        .collect();
    let (lowest, highest) = sides.iter().fold((f64::MAX, f64::MIN), |(a, b), (p, q)| {
        (a.min(p.1).min(q.1), b.max(p.1).max(q.1))
    });
    let next = around.iter().cycle().skip(1);
    around.iter().zip(next).any(|(p, q)| {
        if p.0.max(q.0) < band.u_start()
            || p.0.min(q.0) > band.u_end()
            || p.1.max(q.1) < lowest
            || p.1.min(q.1) > highest
        {
            return false;
        }
        let met = sides
            .iter()
            .filter_map(|side| Some(crossing((*p, *q), *side)?.0));
        let (from, to) = met.fold((f64::MAX, f64::MIN), |(a, b), t| (a.min(t), b.max(t)));
        let (u, v) = {
            let t = 0.5 * (from + to);
            (p.0 + t * (q.0 - p.0), p.1 + t * (q.1 - p.1))
        };
        from < to && v > band.lo_at(u) + 1e-6 && v < band.hi_at(u) - 1e-6
    })
}

/// Split a piece of a round wall by a loop that comes in over its edge, turns
/// round within it and leaves again: a hole that ends inside a strip an
/// earlier cut has left.
///
/// The piece within the loop is cut off. Where the loop turns, the rest is cut
/// from there to the nearest corners beyond, so that every piece is a band
/// again.
pub(crate) fn split_cylindrical_face_by_turning_loop(
    brep: &mut BRepSolid,
    face_id: FaceId,
    points: &[Point3],
) -> Option<SplitResult> {
    let (cyl, band) = parse_band(brep, face_id)?;
    if band.full_wrap || points.len() < 8 {
        return None;
    }
    let within = |&(u, v): &(f64, f64)| {
        u > band.u_start() && u < band.u_end() && v > band.lo_at(u) && v < band.hi_at(u)
    };
    let around = loop_on_wall(&cyl, points)?;
    let around = (-2..=2)
        .map(|k| {
            let by = 2.0 * PI * f64::from(k);
            around.iter().map(|p| (p.0 + by, p.1)).collect::<Chain>()
        })
        .max_by_key(|c| {
            (
                c.iter().filter(|p| within(p)).count(),
                clips_corner(c, &band),
            )
        })?;

    // The outline, against the clock, and where the loop crosses it.
    let near = |p: &(f64, f64), q: &(f64, f64)| {
        ((p.0 - q.0) * cyl.radius).abs() < 1e-7 && (p.1 - q.1).abs() < 1e-7
    };
    let mut outline: Chain = band.lo.clone();
    outline.extend(band.hi.iter().rev());
    outline.dedup_by(|a, b| near(a, b));
    if near(&outline[0], &outline[outline.len() - 1]) {
        outline.pop();
    }
    let (n, m) = (around.len(), outline.len());
    let mut met: Vec<(f64, f64, (f64, f64))> = Vec::new();
    for i in 0..n {
        let (p, q) = (around[i], around[(i + 1) % n]);
        for j in 0..m {
            let (r, s) = (outline[j], outline[(j + 1) % m]);
            let Some((t, k)) = crossing((p, q), (r, s)) else {
                continue;
            };
            let at = (r.0 + k * (s.0 - r.0), r.1 + k * (s.1 - r.1));
            let at = [r, s].into_iter().find(|c| near(c, &at)).unwrap_or(at);
            if !met.iter().any(|x| near(&x.2, &at)) {
                met.push((i as f64 + t, j as f64 + k, at));
            }
        }
    }
    let [first, second] = met[..] else {
        return None;
    };
    // The part of the loop from one crossing to the other that lies inside.
    let part = |from: (f64, f64, (f64, f64)), to: (f64, f64, (f64, f64))| -> Chain {
        let end = if to.0 > from.0 { to.0 } else { to.0 + n as f64 };
        let mut out = vec![from.2];
        let mut i = from.0.floor() as usize + 1;
        while (i as f64) < end {
            let p = around[i % n];
            if !near(&p, &from.2) && !near(&p, &to.2) {
                out.push(p);
            }
            i += 1;
        }
        out.push(to.2);
        out
    };
    let inner = |c: &Chain| {
        let middle = |w: &[(f64, f64)]| (0.5 * (w[0].0 + w[1].0), 0.5 * (w[0].1 + w[1].1));
        c[1..c.len() - 1].iter().all(within) && within(&middle(&c[..2]))
    };
    let outer = |c: &Chain| !c[1..c.len() - 1].iter().any(within);
    let (one, two) = (part(first, second), part(second, first));
    let (way, from, to) = if inner(&one) && outer(&two) {
        (one, first, second)
    } else if inner(&two) && outer(&one) {
        (two, second, first)
    } else {
        return None;
    };
    // The outline from one crossing on to the other, both ends included.
    let along = |from: (f64, f64, (f64, f64)), to: (f64, f64, (f64, f64))| -> Chain {
        let end = if to.1 > from.1 { to.1 } else { to.1 + m as f64 };
        let mut out = vec![from.2];
        let mut j = from.1.floor() as usize + 1;
        while (j as f64) < end {
            let p = outline[j % m];
            if !near(&p, &from.2) && !near(&p, &to.2) {
                out.push(p);
            }
            j += 1;
        }
        out.push(to.2);
        out
    };
    let backwards = |c: &Chain| c[1..c.len() - 1].iter().rev().copied().collect::<Chain>();
    let mut left = along(to, from);
    left.extend(&way[1..way.len() - 1]);
    let mut right = along(from, to);
    right.extend(backwards(&way));
    let area = |c: &Chain| -> f64 {
        let next = c.iter().cycle().skip(1);
        0.5 * c
            .iter()
            .zip(next)
            .map(|(p, q)| p.0 * q.1 - q.0 * p.1)
            .sum::<f64>()
    };
    let (whole, pieces) = (area(&outline), [area(&left), area(&right)]);
    if pieces.iter().any(|a| *a < 1e-9) || (pieces[0] + pieces[1] - whole).abs() > 1e-9 {
        return None;
    }
    // Going against the clock along the loop, its inside is on the left.
    let (cut_off, rest) = if area(&around) > 0.0 {
        (left, right)
    } else {
        (right, left)
    };

    let mut polys = vec![rest];
    let by_u = |i: &usize, j: &usize| around[*i].0.total_cmp(&around[*j].0);
    let (start, end) = (around[(0..n).min_by(by_u)?], around[(0..n).max_by(by_u)?]);
    let inside = &way[1..way.len() - 1];
    let mut ties: Vec<[(f64, f64); 2]> = Vec::new();
    for chain in [&band.lo, &band.hi] {
        if inside.contains(&start) {
            ties.push([start, *chain.iter().rfind(|p| p.0 <= start.0 + U_EPS)?]);
        }
        if inside.contains(&end) {
            ties.push([end, *chain.iter().find(|p| p.0 >= end.0 - U_EPS)?]);
        }
    }
    for [from, to] in ties {
        let found = polys.iter().enumerate().find_map(|(k, poly)| {
            let i = poly.iter().position(|p| near(p, &from))?;
            let j = poly.iter().position(|p| near(p, &to))?;
            Some((k, i.min(j), i.max(j)))
        });
        let (k, i, j) = found?;
        let poly = polys.swap_remove(k);
        if j - i < 2 || i + poly.len() - j < 2 {
            // Next to each other already.
            polys.push(poly);
            continue;
        }
        polys.push(poly[i..=j].to_vec());
        polys.push([&poly[j..], &poly[..=i]].concat());
    }
    polys.push(cut_off);
    if polys.iter().any(|p| area(p) < 0.0) {
        return None;
    }
    realize_polys(brep, face_id, &cyl, &polys)
}

/// Split a cylindrical band face by a closed, NON-winding loop that crosses
/// the band's own chains: a perpendicular cylinder entering this wall where
/// an earlier crossing has already cut it into strips (three mutually
/// crossing tubes — a six-way cross, a spherical chamber built from tubes).
/// The loop's u-extremes then sit in material another face owns, or in a
/// hole, so it is contained in no single face and
/// [`split_cylindrical_face_by_patch`] declines it.
///
/// The loop's u-extremes cut it into a lower branch `L(u)` and an upper
/// branch `U(u)` over `[u_a, u_b]`, each single-valued. The face is split by
/// `L` and then by `U`, each extended to a full-turn profile that sits
/// outside the band (above `hi` or below `lo`, whichever side the branch
/// ends on) beyond `[u_a, u_b]`. Every piece is again a band, and the
/// pieces partition the face: below `L`, between the branches (the loop's
/// interior), above `U`.
///
/// Declines (`None`) when a branch end lies strictly inside the band — a
/// contained or half-contained loop, which is the patch splitter's case — or
/// when the two ends would need the extension on opposite sides (the
/// extension would then cut a vertical seam through the band).
pub(crate) fn split_cylindrical_face_by_open_loop(
    brep: &mut BRepSolid,
    face_id: FaceId,
    points: &[Point3],
) -> Option<SplitResult> {
    let (cyl, band) = parse_band(brep, face_id)?;
    if points.len() < 8 {
        return None;
    }
    let tol_r = 1e-6 * cyl.radius.max(1.0);
    let mut uv: Vec<(f64, f64)> = Vec::with_capacity(points.len());
    for p in points {
        let d = *p - cyl.center;
        let radial = d - d.dot(cyl.axis.as_ref()) * *cyl.axis.as_ref();
        if (radial.norm() - cyl.radius).abs() > tol_r {
            return None;
        }
        uv.push(uv_of(p, &cyl));
    }
    if uv.len() > 1 {
        let (f, l) = (uv[0], uv[uv.len() - 1]);
        if (f.0 - l.0).abs() < U_EPS && (f.1 - l.1).abs() < 1e-12 {
            uv.pop();
        }
    }
    // Unwrap along the loop; a non-winding loop returns to its start.
    let mut pts: Vec<(f64, f64)> = vec![uv[0]];
    for w in uv.windows(2) {
        let mut du = (w[1].0 - w[0].0).rem_euclid(2.0 * PI);
        if du > PI {
            du -= 2.0 * PI;
        }
        let u = pts[pts.len() - 1].0 + du;
        pts.push((u, w[1].1));
    }
    {
        let mut du = (uv[0].0 - uv[uv.len() - 1].0).rem_euclid(2.0 * PI);
        if du > PI {
            du -= 2.0 * PI;
        }
        if (pts[pts.len() - 1].0 + du - pts[0].0).abs() > 1e-6 {
            return None;
        }
    }
    let n = pts.len();
    let ia = (0..n).min_by(|&i, &j| pts[i].0.total_cmp(&pts[j].0))?;
    let ib = (0..n).max_by(|&i, &j| pts[i].0.total_cmp(&pts[j].0))?;
    let (ua, ub) = (pts[ia].0, pts[ib].0);
    // A bar as wide as a pocket that enters it off its middle goes more than half
    // round. Beyond the loop the branches need some of the turn to come back.
    if ub - ua < 1e-6 || ub - ua > 2.0 * PI - 0.1 {
        return None;
    }
    let walk = |step: isize| -> Chain {
        let mut out = Vec::new();
        let mut i = ia as isize;
        loop {
            out.push(pts[i as usize]);
            if i as usize == ib {
                break;
            }
            i = (i + step).rem_euclid(n as isize);
        }
        out
    };
    let (h1, h2) = (walk(1), walk(-1));
    // Strictly ascending branches (a repeated u would make the profile
    // multi-valued); exact repeats at the extremes are dropped.
    let strict = |c: Chain| -> Option<Chain> {
        let mut out: Chain = Vec::with_capacity(c.len());
        for p in c {
            match out.last() {
                Some(q) if p.0 <= q.0 + U_EPS => {
                    if p.0 < q.0 - U_EPS {
                        return None;
                    }
                }
                _ => out.push(p),
            }
        }
        (out.len() >= 2).then_some(out)
    };
    let (Some(h1), Some(h2)) = (strict(h1), strict(h2)) else {
        band_dbg!("open-loop {face_id:?}: branch not monotone");
        return None;
    };
    let mean = |c: &Chain| c.iter().map(|p| p.1).sum::<f64>() / c.len() as f64;
    let (lower, upper) = if mean(&h1) <= mean(&h2) {
        (h1, h2)
    } else {
        (h2, h1)
    };

    // Which side of the band each extreme lies on. Both branches share the
    // extremes, so one decision serves both.
    const SIDE_TOL: f64 = 1e-7;
    let (u_start, u_end) = (band.u_start(), band.u_end());
    let side_at = |u: f64, v: f64| -> Option<Option<bool>> {
        // Some(None): outside the band's u-interval (either side will do);
        // Some(Some(true)): at or above hi; Some(Some(false)): at or below lo.
        let x = u_start + (u - u_start).rem_euclid(2.0 * PI);
        let x = if band.full_wrap || x <= u_end + U_EPS {
            x
        } else if (x - 2.0 * PI - u_start).abs() <= U_EPS {
            u_start
        } else {
            return Some(None);
        };
        if v >= band.hi_at(x) - SIDE_TOL {
            Some(Some(true))
        } else if v <= band.lo_at(x) + SIDE_TOL {
            Some(Some(false))
        } else {
            None
        }
    };
    let (Some(sa), Some(sb)) = (side_at(ua, pts[ia].1), side_at(ub, pts[ib].1)) else {
        band_dbg!(
            "open-loop {face_id:?}: extreme inside band: a ({ua:.5},{:.4}) b ({ub:.5},{:.4}) band u [{u_start:.5},{u_end:.5}] wrap {} r {} lo v [{:.3},{:.3}] hi v [{:.3},{:.3}] loop v [{:.3},{:.3}] center {:?} axis {:?}",
            pts[ia].1, pts[ib].1, band.full_wrap, cyl.radius,
            band.lo.iter().map(|p| p.1).fold(f64::MAX, f64::min),
            band.lo.iter().map(|p| p.1).fold(f64::MIN, f64::max),
            band.hi.iter().map(|p| p.1).fold(f64::MAX, f64::min),
            band.hi.iter().map(|p| p.1).fold(f64::MIN, f64::max),
            pts.iter().map(|p| p.1).fold(f64::MAX, f64::min),
            pts.iter().map(|p| p.1).fold(f64::MIN, f64::max),
            cyl.center, cyl.axis
        );
        return None;
    };
    let above = match (sa, sb) {
        (Some(a), Some(b)) if a != b => {
            band_dbg!("open-loop {face_id:?}: extremes on opposite sides");
            return None;
        }
        (Some(a), _) | (None, Some(a)) => a,
        (None, None) => true,
    };
    let v_min = band.lo.iter().map(|p| p.1).fold(f64::MAX, f64::min);
    let v_max = band.hi.iter().map(|p| p.1).fold(f64::MIN, f64::max);
    let pad = (v_max - v_min) + 1.0;
    let v_out = if above { v_max + pad } else { v_min - pad };
    // A tiny ramp to the outside value: the extreme already lies outside the
    // band on that side, so no crossing is localized on it.
    let ramp = 1e-7;
    let profile = |branch: &Chain| -> CylProfile {
        let mut us: Vec<f64> = branch.iter().map(|p| p.0).collect();
        let mut vs: Vec<f64> = branch.iter().map(|p| p.1).collect();
        us.push(ub + ramp);
        vs.push(v_out);
        us.push(ua + 2.0 * PI - ramp);
        vs.push(v_out);
        CylProfile { us, vs }
    };
    let (fl, fu) = (profile(&lower), profile(&upper));

    let mut pieces: Vec<CylBand> = Vec::new();
    let mut changed = false;
    let first: Vec<CylBand> = match split_band_by_profile(&band, &fl) {
        Some((below, above)) => {
            changed = true;
            below.into_iter().chain(above).collect()
        }
        None => vec![band.clone()],
    };
    for b in first {
        match split_band_by_profile(&b, &fu) {
            Some((below, above)) => {
                changed = true;
                pieces.extend(below);
                pieces.extend(above);
            }
            None => pieces.push(b),
        }
    }
    if !changed {
        let by = |turns: f64| pts.iter().map(|p| (p.0 + turns * 2.0 * PI, p.1)).collect();
        if !band.full_wrap && (-2..=2).any(|k| clips_corner(&by(f64::from(k)), &band)) {
            return None;
        }
        // The loop misses this face's interior.
        return Some(SplitResult {
            sub_faces: vec![face_id],
        });
    }
    // The pieces must partition the face; anything else is a region bug
    // about to become phantom (or missing) geometry. `band_area` reads a
    // vertical-step column (the saddle extremes these strips carry) from
    // one side only, so the parent and the pieces legitimately disagree by
    // ~1e-5; a region bug is a whole sliver of the face.
    let parent_area = band_area(&band);
    let sum: f64 = pieces.iter().map(band_area).sum();
    if (sum - parent_area).abs() > 1e-3 * parent_area.max(1e-9) {
        band_dbg!("open-loop split {face_id:?}: area {sum} vs parent {parent_area}");
        return None;
    }
    let sub_faces = realize_bands(brep, face_id, &cyl, &pieces);
    if sub_faces.len() < 2 {
        return None;
    }
    band_dbg!("open-loop split {face_id:?} → {} faces", sub_faces.len());
    Some(SplitResult { sub_faces })
}

#[cfg(test)]
mod wide_loop_tests {
    use super::*;
    use vcad_kernel_primitives::make_cylinder;

    /// A bar of radius 3 enters a pocket of radius 3.8 off its middle: its loop
    /// goes 200 degrees round. An earlier cut has left only a strip of the
    /// pocket's wall there, and the loop runs right across it.
    #[test]
    fn a_loop_more_than_half_round_cuts_a_strip() {
        let mut pocket = make_cylinder(3.8, 6.01, 96);
        crate::freeze::freeze_circle_loops(&mut pocket, 96);
        let wall = pocket
            .topology
            .faces
            .keys()
            .find(|&f| parse_band(&pocket, f).is_some())
            .expect("a round wall");
        let (cyl, band) = parse_band(&pocket, wall).unwrap();
        let (_, rest) = split_band_at_u(&band, 2.3).unwrap();
        let (strip, end) = split_band_at_u(&rest, 4.5).unwrap();
        let faces = realize_bands(&mut pocket, wall, &cyl, &[strip.clone(), end]);
        // The bar runs along y, 2.34 beside the pocket's middle.
        let widest = (0.66f64 / 3.8).acos();
        let half = |up: f64| {
            (0..=120).map(move |k| {
                let u = widest + (2.0 * PI - 2.0 * widest) * k as f64 / 120.0;
                let x = 3.8 * u.cos() + 2.34;
                (u, 3.01 + up * (9.0 - x * x).max(0.0).sqrt())
            })
        };
        let mut around: Vec<Point3> = half(-1.0).map(|(u, v)| point_at(&cyl, u, v)).collect();
        around.extend(half(1.0).rev().skip(1).map(|(u, v)| point_at(&cyl, u, v)));
        let cut = split_cylindrical_face_by_open_loop(&mut pocket, faces[0], &around)
            .expect("the loop crosses the strip");
        assert_eq!(cut.sub_faces.len(), 3);
        let area: f64 = (cut.sub_faces.iter())
            .map(|&f| band_area(&parse_band(&pocket, f).unwrap().1))
            .sum();
        assert!((area - band_area(&strip)).abs() < 1e-6, "{area}");
    }
}
