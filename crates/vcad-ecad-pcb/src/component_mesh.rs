//! Parametric 3D component body mesh generation.
//!
//! Generates triangle-mesh models for common SMD and THT component packages
//! (QFN/WQFN/WSON, TQFP/QFP, SOIC, TDSON-8, SOT-23/223, DIP, 0402–2512 chips
//! and current shunts, SMB/SOD diodes, 3225 crystals, SRN/SRP/XAL shielded
//! inductors, NANO2/SFH/0805 fuses, JST-GH/SH horizontal shrouds, XT30(2+2),
//! pin headers, tactile switches, weld tabs, glowing LEDs) plus the small
//! details that make a populated board read as *real*: bright-tin solder
//! joints on every SMD pad, gull-wing and perimeter leads, matte-black epoxy
//! IC bodies with laser-etched markings and pin-1 dots, and exposed gold pins.
//!
//! Materials are authored as **linear** RGB `[0,1]` tuned for an ACES-filmic
//! tonemapped, studio-IBL lit scene. On `B.Cu` (`fp.front == false`), local Y
//! is mirrored (`ly -> -ly`) alongside `z_dir = -1`, matching a physical 180°
//! flip around local X so asymmetric horizontal connectors (JST-GH/SH, XT30,
//! TDSON-8, SOT-23) align with their flipped KiCad pads.

use std::f32::consts::TAU;

use serde::{Deserialize, Serialize};
use vcad_ir::ecad::{Footprint, PadShape, PadType, Pcb};

use crate::geometry::footprint_bounds;

/// A generated 3D component mesh.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentMesh {
    /// Footprint reference designator.
    pub footprint_ref: String,
    /// Flat vertex positions `[x,y,z, ...]`.
    pub positions: Vec<f32>,
    /// Triangle indices.
    pub indices: Vec<u32>,
    /// Vertex normals `[nx,ny,nz, ...]`.
    pub normals: Vec<f32>,
    /// RGB color `[r, g, b]` in 0..1 range (linear).
    pub color: [f32; 3],
    /// Metalness (0.0 = dielectric, 1.0 = metal).
    pub metalness: f32,
    /// Roughness (0..1). Defaults preserved for older deserialized payloads.
    #[serde(default = "default_roughness")]
    pub roughness: f32,
    /// Emissive color `[r, g, b]` in 0..1 (linear); `[0,0,0]` = not emissive.
    #[serde(default)]
    pub emissive: [f32; 3],
}

fn default_roughness() -> f32 {
    0.5
}

/// Generate component body meshes for all footprints on a PCB.
pub fn generate_component_meshes(pcb: &Pcb) -> Vec<ComponentMesh> {
    let board_z = pcb.outline.thickness;
    let mut meshes = Vec::new();

    for fp in &pcb.footprints {
        let z_base = if fp.front { board_z } else { 0.0 };
        let z_dir: f32 = if fp.front { 1.0 } else { -1.0 };

        let name = &fp.footprint_name;
        meshes.extend(generate_for_footprint(fp, name, z_base, z_dir));

        // Bright-tin solder joints on every SMD pad — the single biggest cue
        // that separates a "render" from a real, reflowed board.
        add_pad_solder(fp, z_base as f32, z_dir, &mut meshes);
    }

    meshes
}

// ============================================================================
// Footprint-local frame (handles rotation + B.Cu local-Y mirror)
// ============================================================================

/// Local-to-world frame for a placed footprint.
///
/// Local `+Z` points away from the board (`+Z` on `F.Cu`, `-Z` on `B.Cu`).
/// On `B.Cu`, local `+Y` is mirrored (`y_sign = -1.0`) so asymmetric packages
/// (horizontal JST shrouds, TDSON-8 tabs, SOT-23 pins, pin-1 markers) match
/// their flipped KiCad pads.
struct FpFrame<'a> {
    fp: &'a Footprint,
    cx: f32,
    cy: f32,
    zb: f32,
    z_dir: f32,
    y_sign: f32,
    cos_r: f32,
    sin_r: f32,
}

impl<'a> FpFrame<'a> {
    fn new(fp: &'a Footprint, zb: f32, z_dir: f32) -> Self {
        let rot = (fp.rotation as f32).to_radians();
        Self {
            fp,
            cx: fp.position.x as f32,
            cy: fp.position.y as f32,
            zb,
            z_dir,
            y_sign: if fp.front { 1.0 } else { -1.0 },
            cos_r: rot.cos(),
            sin_r: rot.sin(),
        }
    }

    /// Map a footprint-local `(lx, ly)` to world `(wx, wy)`, applying `B.Cu`
    /// local-Y mirroring and footprint rotation.
    fn world_xy(&self, lx: f32, ly: f32) -> (f32, f32) {
        let my = ly * self.y_sign;
        (
            self.cx + lx * self.cos_r - my * self.sin_r,
            self.cy + lx * self.sin_r + my * self.cos_r,
        )
    }

    /// Push a box centered at local `(lx, ly, lz_center)` with full dimensions
    /// `(sx, sy, sz)`.
    #[allow(clippy::too_many_arguments)]
    fn add_box(
        &self,
        out: &mut Vec<ComponentMesh>,
        lx: f32,
        ly: f32,
        lz_center: f32,
        sx: f32,
        sy: f32,
        sz: f32,
        mat: Mat,
    ) {
        let (wx, wy) = self.world_xy(lx, ly);
        let z_bottom = self.zb + (lz_center - sz * 0.5) * self.z_dir;
        out.push(make_box(
            wx,
            wy,
            z_bottom,
            sx * 0.5,
            sy * 0.5,
            sz,
            self.z_dir,
            self.cos_r,
            self.sin_r,
            mat,
            &self.fp.reference,
        ));
    }

    /// Push an upright cylinder at local `(lx, ly)` spanning local Z `[lz0, lz1]`.
    #[allow(clippy::too_many_arguments)]
    fn add_cyl(
        &self,
        out: &mut Vec<ComponentMesh>,
        lx: f32,
        ly: f32,
        lz0: f32,
        lz1: f32,
        radius: f32,
        mat: Mat,
    ) {
        let (wx, wy) = self.world_xy(lx, ly);
        let z0 = self.zb + lz0 * self.z_dir;
        let z1 = self.zb + lz1 * self.z_dir;
        out.push(make_cyl(
            wx,
            wy,
            z0,
            z1,
            radius,
            16,
            mat,
            &self.fp.reference,
        ));
    }

    /// Push a 3-segment gull-wing lead extending outward from `(px, py)` along
    /// `(dir_x, dir_y)` (unit axis vector in footprint-local XY).
    #[allow(clippy::too_many_arguments)]
    fn add_gull_wing_lead(
        &self,
        out: &mut Vec<ComponentMesh>,
        px: f32,
        py: f32,
        dir_x: f32,
        dir_y: f32,
        lead_w: f32,
        body_z: f32,
        reach: f32,
    ) {
        let x_axis = dir_x.abs() > 0.5;
        // Foot on pad
        let fx = px + dir_x * (reach * 0.72);
        let fy = py + dir_y * (reach * 0.72);
        let (sx, sy) = if x_axis {
            (reach * 0.55, lead_w)
        } else {
            (lead_w, reach * 0.55)
        };
        self.add_box(out, fx, fy, 0.08, sx, sy, 0.14, TIN_LEAD);
        // Shoulder out of package
        let shx = px + dir_x * (reach * 0.18);
        let shy = py + dir_y * (reach * 0.18);
        let (ssx, ssy) = if x_axis {
            (reach * 0.36, lead_w)
        } else {
            (lead_w, reach * 0.36)
        };
        self.add_box(out, shx, shy, body_z, ssx, ssy, 0.14, TIN_LEAD);
        // Sloped leg connecting shoulder to foot
        let leg_x = px + dir_x * (reach * 0.42);
        let leg_y = py + dir_y * (reach * 0.42);
        let (lsx, lsy) = if x_axis {
            (0.15, lead_w)
        } else {
            (lead_w, 0.15)
        };
        self.add_box(out, leg_x, leg_y, body_z * 0.52, lsx, lsy, body_z, TIN_LEAD);
    }
}

// ============================================================================
// Package dispatch
// ============================================================================

fn generate_for_footprint(
    fp: &Footprint,
    name: &str,
    z_base: f64,
    z_dir: f32,
) -> Vec<ComponentMesh> {
    let xf = FpFrame::new(fp, z_base as f32, z_dir);

    // Pad-only footprints (pogo pads, test points, fiducials, mounting holes):
    // leave bare so their ENIG copper pads show without a synthetic block.
    if is_pad_only(name) {
        return Vec::new();
    }

    // Connectors
    if name.contains("AMASS_XT30") || name.contains("XT30") {
        return xt30_model(&xf);
    }
    if name.contains("JST_GH") {
        let pins = parse_jst_pins(name).unwrap_or(6);
        return jst_gh_model(&xf, pins);
    }
    if name.contains("JST_SH") {
        let pins = parse_jst_pins(name).unwrap_or(6);
        return jst_sh_model(&xf, pins);
    }
    if name.contains("PinHeader") {
        return pin_header_model(&xf, name);
    }

    // Power inductors & fuses & current shunts (match before generic chip sizes)
    if name.contains("SRN6045") || name.contains("SRP") {
        return shielded_inductor_model(&xf, 6.0, 6.0, 4.5, true);
    }
    if name.contains("XAL5020") || name.contains("XAL") || name.contains("XFL") {
        return shielded_inductor_model(&xf, 5.3, 5.5, 2.0, false);
    }
    if name.contains("NANO2") {
        return nano2_fuse_model(&xf);
    }
    if name.contains("SFH_1212") || name.contains("SFH1212") {
        return sfh_fuse_model(&xf);
    }
    if name.contains("Fuse_0805") {
        return smd_chip_model(&xf, 2.0, 1.25, 0.75, FUSE_GREEN, false);
    }
    if name.contains("2512") {
        return shunt_2512_model(&xf);
    }

    // Switches, crystals, weld tabs
    if name.contains("TL3342") {
        return tact_switch_model(&xf, 5.2, 5.2, 1.65);
    }
    if name.contains("B3U") || name.contains("SW_SPST") {
        return tact_switch_model(&xf, 3.0, 2.5, 1.60);
    }
    if name.contains("Crystal_SMD_3225") || name.contains("3225") && name.contains("Crystal") {
        return crystal_3225_model(&xf);
    }
    if name.contains("WeldTab") {
        let mut out = Vec::new();
        xf.add_box(&mut out, 0.0, 0.0, 0.09, 3.0, 1.5, 0.18, NICKEL);
        return out;
    }

    // Diodes
    if name.contains("D_SMB") || name.contains("DO-214AA") {
        return diode_smb_model(&xf);
    }
    if name.contains("D_SOD-323") || name.contains("SOD-323") {
        return diode_sod323_model(&xf);
    }
    if name.contains("D_SOD-882") || name.contains("SOD-882") {
        return diode_sod882_model(&xf);
    }

    // LEDs — route before generic chip matcher because "LED_0603" has "0603".
    if is_led(name) {
        return led_model(&xf, name);
    }

    // Power MOSFETs & small transistors
    if name.contains("TDSON-8") || name.contains("PowerPAK") {
        return tdson8_model(&xf);
    }
    if name.contains("SOT-23") || name.contains("SOT23") {
        return sot23_model(&xf);
    }
    if name.contains("SOT-223") || name.contains("SOT223") {
        return ic_with_marker(&xf, 6.5, 3.5, 1.6);
    }

    // ICs: QFP/TQFP, QFN/WQFN, WSON/DFN, SOIC, DIP
    if let Some((pins, pitch, body)) = parse_qfp(name) {
        return qfp_model(&xf, pins, pitch, body);
    }
    if let Some((pins, pitch, body)) = parse_qfn(name) {
        let body = if let Ok(d) =
            vcad_ecad_package::derive(&vcad_ecad_package::presets::qfn(pins, pitch, body, 0.0))
        {
            let bb = d.body.aabb();
            (bb.max.x - bb.min.x) as f32
        } else {
            body as f32
        };
        return qfn_model(&xf, pins, pitch as f32, body);
    }
    if let Some((pins, pitch, body)) = parse_wson(name) {
        return wson_model(&xf, pins, pitch as f32, body as f32);
    }
    if let Some(pins) = parse_soic(name) {
        return soic_model(&xf, pins, name);
    }
    if let Some(pins) = parse_dip(name) {
        return ic_with_marker(&xf, 7.62, dip_length(pins), 4.0);
    }

    // Generic passive chips (0402, 0603, 0805, 1206)
    if let Some(chip) = parse_chip_size(name) {
        return chip_model(&xf, chip);
    }

    // Fallback: box from pad extents
    fallback_model(&xf)
}

fn is_pad_only(name: &str) -> bool {
    name.contains("SWD_Pogo")
        || name.contains("PowerPad")
        || name.contains("TestPoint")
        || name.contains("Fiducial")
        || name.contains("MountingHole")
}

// ============================================================================
// Materials (linear RGB, tuned for ACES + studio IBL)
// ============================================================================

/// A PBR material: linear base color, metalness, roughness, emissive.
#[derive(Clone, Copy)]
struct Mat {
    color: [f32; 3],
    metal: f32,
    rough: f32,
    emissive: [f32; 3],
}

impl Mat {
    const fn new(color: [f32; 3], metal: f32, rough: f32) -> Self {
        Mat {
            color,
            metal,
            rough,
            emissive: [0.0, 0.0, 0.0],
        }
    }
    const fn emissive(color: [f32; 3], rough: f32, emissive: [f32; 3]) -> Self {
        Mat {
            color,
            metal: 0.0,
            rough,
            emissive,
        }
    }
}

// Matte-black epoxy IC body (neutral so it never blooms purple under studio IBL).
const IC_BODY: Mat = Mat::new([0.032, 0.034, 0.038], 0.0, 0.42);
// Laser-etched IC marking & pin-1 dot.
const IC_MARK: Mat = Mat::new([0.22, 0.23, 0.24], 0.0, 0.58);
// Thick-film resistor glaze.
const RESISTOR_BODY: Mat = Mat::new([0.030, 0.030, 0.033], 0.0, 0.35);
// Sintered ceramic MLCC bodies (tan for 0402/0603, darker brown for 0805+).
const MLCC_TAN: Mat = Mat::new([0.54, 0.36, 0.19], 0.0, 0.36);
const MLCC_DARK: Mat = Mat::new([0.40, 0.24, 0.12], 0.0, 0.34);
// Molded ferrite / shielded inductor body.
const FERRITE: Mat = Mat::new([0.09, 0.095, 0.105], 0.12, 0.50);
// Matte white alumina ceramic (NANO2/SFH fuse bodies, LED bases, tact plungers).
const CERAMIC_WHITE: Mat = Mat::new([0.88, 0.86, 0.82], 0.0, 0.30);
// Bright tin / SAC solder leads and chip end-caps.
const TIN_LEAD: Mat = Mat::new([0.82, 0.83, 0.85], 0.96, 0.22);
// Fresh reflowed solder joint on SMD pads.
const SOLDER: Mat = Mat::new([0.66, 0.68, 0.70], 1.0, 0.30);
// Machined / ENIG gold (XT30 bullets, JST/header pins, NANO2 fuse endcaps).
const GOLD: Mat = Mat::new([0.94, 0.74, 0.30], 0.98, 0.18);
// Brushed nickel (battery weld tabs).
const NICKEL: Mat = Mat::new([0.78, 0.76, 0.72], 0.94, 0.26);
// Brushed manganin alloy (2512 current shunt).
const SHUNT_ALLOY: Mat = Mat::new([0.72, 0.54, 0.42], 0.92, 0.28);
// Stainless steel (JST hold-down tabs, tact switch bezels).
const STEEL: Mat = Mat::new([0.76, 0.78, 0.80], 0.94, 0.25);
// Champagne/gold SMD crystal lid.
const XTAL_LID: Mat = Mat::new([0.84, 0.76, 0.56], 0.95, 0.22);
// Amass XT30 yellow PA66 housing.
const XT30_YELLOW: Mat = Mat::new([0.95, 0.68, 0.04], 0.0, 0.32);
// JST-GH/SH cream PA66 housing.
const JST_CREAM: Mat = Mat::new([0.90, 0.86, 0.76], 0.0, 0.36);
// Black plastic connector / header / switch housing.
const HOUSING_BLACK: Mat = Mat::new([0.04, 0.042, 0.046], 0.0, 0.45);
// Green 0805 fuse body.
const FUSE_GREEN: Mat = Mat::new([0.08, 0.38, 0.18], 0.0, 0.32);
// Glowing emerald-green LED lens (and dim unlit lens).
const LED_ON_GREEN: Mat = Mat::emissive([0.15, 0.95, 0.45], 0.14, [0.45, 3.6, 1.30]);
const LED_OFF: Mat = Mat::new([0.65, 0.72, 0.68], 0.0, 0.20);

// ============================================================================
// Footprint name parsers
// ============================================================================

struct ChipDims {
    body_w: f32,
    body_h: f32,
    height: f32,
    cap_w: f32,
}

fn parse_chip_size(name: &str) -> Option<ChipDims> {
    if name.contains("0402") {
        Some(ChipDims {
            body_w: 1.0,
            body_h: 0.5,
            height: 0.36,
            cap_w: 0.25,
        })
    } else if name.contains("0603") {
        Some(ChipDims {
            body_w: 1.6,
            body_h: 0.82,
            height: 0.45,
            cap_w: 0.3,
        })
    } else if name.contains("0805") {
        Some(ChipDims {
            body_w: 2.0,
            body_h: 1.25,
            height: 0.55,
            cap_w: 0.4,
        })
    } else if name.contains("1206") {
        Some(ChipDims {
            body_w: 3.2,
            body_h: 1.6,
            height: 0.60,
            cap_w: 0.5,
        })
    } else {
        None
    }
}

fn parse_soic(name: &str) -> Option<u32> {
    if name.contains("SOIC-8") || name.contains("SOIC8") {
        Some(8)
    } else if name.contains("SOIC-14") || name.contains("SOIC14") {
        Some(14)
    } else if name.contains("SOIC-16") || name.contains("SOIC16") {
        Some(16)
    } else {
        None
    }
}

fn parse_qfp(name: &str) -> Option<(u32, f32, f32)> {
    let pins = ["TQFP-", "LQFP-", "QFP-", "QFP"]
        .iter()
        .find_map(|m| uint_after(name, m))?;
    if pins < 16 {
        return None;
    }
    let pitch = float_after(name, "_P").unwrap_or(0.5) as f32;
    let body = name
        .split(['_', ':'])
        .find_map(parse_size_token)
        .map(|v| v as f32)
        .unwrap_or_else(|| match pins {
            32 => 7.0,
            48 => 7.0,
            64 => 10.0,
            _ => 12.0,
        });
    Some((pins, pitch, body))
}

/// Parse `(pins, pitch_mm, body_mm)` from a QFN/no-lead footprint id such as
/// `"QFN-40_5x5mm_P0.4mm"`. Pitch and body fall back to sane defaults when the
/// id omits them.
fn parse_qfn(name: &str) -> Option<(u32, f64, f64)> {
    let markers = ["QFN-", "VQFN-", "UQFN-", "WQFN-", "TQFN-", "DHVQFN-"];
    let pins = markers.iter().find_map(|m| uint_after(name, m))?;
    if pins < 4 {
        return None;
    }
    let pitch = float_after(name, "_P").unwrap_or(0.5);
    let body = name
        .split(['_', ':'])
        .find_map(parse_size_token)
        .unwrap_or((pins as f64 / 4.0) * pitch + 1.0);
    Some((pins, pitch, body))
}

fn parse_wson(name: &str) -> Option<(u32, f64, f64)> {
    let markers = ["WSON-", "DFN-", "SON-"];
    let pins = markers.iter().find_map(|m| uint_after(name, m))?;
    if pins < 4 {
        return None;
    }
    let pitch = float_after(name, "_P").unwrap_or(0.5);
    let body = name
        .split(['_', ':'])
        .find_map(parse_size_token)
        .unwrap_or(2.0);
    Some((pins, pitch, body))
}

fn parse_jst_pins(name: &str) -> Option<u32> {
    uint_after(name, "SM")
        .or_else(|| uint_after(name, "BM"))
        .or_else(|| uint_after(name, "1x"))
        .filter(|&n| (2..=20).contains(&n))
}

/// First unsigned integer immediately following `marker` in `s`.
fn uint_after(s: &str, marker: &str) -> Option<u32> {
    let rest = &s[s.find(marker)? + marker.len()..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// First float immediately following `marker` in `s`.
fn float_after(s: &str, marker: &str) -> Option<f64> {
    let rest = &s[s.find(marker)? + marker.len()..];
    let num: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    num.parse().ok()
}

/// Parse the leading width from a `"5x5mm"` / `"3.5x3.5mm"` token.
fn parse_size_token(tok: &str) -> Option<f64> {
    let t = tok.strip_suffix("mm").unwrap_or(tok);
    let (w, h) = t.split_once('x')?;
    let w: f64 = w.parse().ok()?;
    let _h: f64 = h.parse().ok()?;
    Some(w)
}

fn parse_dip(name: &str) -> Option<u32> {
    for n in &[40u32, 28, 16, 14, 8] {
        if name.contains(&format!("DIP-{n}")) || name.contains(&format!("DIP{n}")) {
            return Some(*n);
        }
    }
    None
}

fn soic_length(pins: u32) -> f32 {
    let half = pins / 2;
    half as f32 * 1.27
}

fn dip_length(pins: u32) -> f32 {
    let half = pins / 2;
    half as f32 * 2.54
}

/// Is this footprint a light-emitting diode? Matches a delimited `LED` token.
fn is_led(name: &str) -> bool {
    let up = name.to_ascii_uppercase();
    up.starts_with("LED") || up.contains("LED_") || up.contains("_LED") || up.contains(":LED")
}

// ============================================================================
// Package-specific models
// ============================================================================

/// Amass XT30(2+2) vertical/horizontal power+signal connector: yellow PA66
/// open-cavity shroud, internal divider, 2x Ø2 mm gold bullet pins, 2x gold
/// signal pins, and bottom solder fillets.
fn xt30_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    let cx = 4.35;
    // Solid base
    xf.add_box(&mut out, cx, 0.0, 1.3, 14.0, 5.2, 2.6, XT30_YELLOW);
    // Open-cavity shroud walls so the gold bullet pins gleam inside
    xf.add_box(&mut out, cx, -2.15, 5.6, 14.0, 0.9, 6.2, XT30_YELLOW);
    xf.add_box(&mut out, cx, 2.15, 5.6, 14.0, 0.9, 6.2, XT30_YELLOW);
    xf.add_box(&mut out, -2.15, 0.0, 5.6, 1.0, 5.2, 6.2, XT30_YELLOW);
    xf.add_box(&mut out, 10.85, 0.0, 5.6, 1.0, 5.2, 6.2, XT30_YELLOW);
    // Internal divider between power bullets and signal pins
    xf.add_box(&mut out, 6.95, 0.0, 5.2, 0.85, 3.8, 5.4, XT30_YELLOW);
    // 2x 2.0 mm machined gold bullet pins at (0, 0) and (5, 0)
    xf.add_cyl(&mut out, 0.0, 0.0, -2.4, 7.6, 0.98, GOLD);
    xf.add_cyl(&mut out, 5.0, 0.0, -2.4, 7.6, 0.98, GOLD);
    // 2x gold signal pins at (8.75, -1) and (8.75, 1)
    xf.add_cyl(&mut out, 8.75, -1.0, -2.2, 7.0, 0.42, GOLD);
    xf.add_cyl(&mut out, 8.75, 1.0, -2.2, 7.0, 0.42, GOLD);
    // Bottom solder fillets
    xf.add_cyl(&mut out, 0.0, 0.0, -1.65, -2.25, 1.25, TIN_LEAD);
    xf.add_cyl(&mut out, 5.0, 0.0, -1.65, -2.25, 1.25, TIN_LEAD);
    out
}

/// Horizontal shrouded JST-GH (1.25 mm pitch) cream PA66 connector.
fn jst_gh_model(xf: &FpFrame, pins: u32) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    let w = (pins as f32 - 1.0) * 1.25 + 3.5;
    xf.add_box(&mut out, 0.0, 0.0, 0.45, w, 4.2, 0.9, JST_CREAM);
    xf.add_box(&mut out, 0.0, -1.65, 2.15, w, 0.9, 4.2, JST_CREAM);
    xf.add_box(
        &mut out,
        -w * 0.5 + 0.45,
        0.0,
        2.15,
        0.9,
        4.2,
        4.2,
        JST_CREAM,
    );
    xf.add_box(
        &mut out,
        w * 0.5 - 0.45,
        0.0,
        2.15,
        0.9,
        4.2,
        4.2,
        JST_CREAM,
    );
    xf.add_box(&mut out, 0.0, 0.0, 3.9, w, 4.2, 0.7, JST_CREAM);
    // Steel side hold-down tabs
    xf.add_box(&mut out, -w * 0.5 - 0.35, 0.0, 0.45, 0.7, 1.8, 0.85, STEEL);
    xf.add_box(&mut out, w * 0.5 + 0.35, 0.0, 0.45, 0.7, 1.8, 0.85, STEEL);
    let mid = (pins as f32 - 1.0) * 0.5;
    for k in 0..pins {
        let px = (k as f32 - mid) * 1.25;
        xf.add_box(&mut out, px, 0.2, 1.9, 0.32, 2.8, 0.32, GOLD);
        xf.add_box(&mut out, px, -2.3, 0.14, 0.35, 0.7, 0.24, TIN_LEAD);
    }
    out
}

/// Horizontal shrouded JST-SH (1.0 mm pitch) cream PA66 connector.
fn jst_sh_model(xf: &FpFrame, pins: u32) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    let w = (pins as f32 - 1.0) * 1.0 + 3.0;
    xf.add_box(&mut out, 0.0, 0.0, 0.35, w, 3.8, 0.7, JST_CREAM);
    xf.add_box(&mut out, 0.0, -1.5, 1.45, w, 0.8, 2.9, JST_CREAM);
    xf.add_box(
        &mut out,
        -w * 0.5 + 0.4,
        0.0,
        1.45,
        0.8,
        3.8,
        2.9,
        JST_CREAM,
    );
    xf.add_box(&mut out, w * 0.5 - 0.4, 0.0, 1.45, 0.8, 3.8, 2.9, JST_CREAM);
    xf.add_box(&mut out, 0.0, 0.0, 2.65, w, 3.8, 0.55, JST_CREAM);
    xf.add_box(&mut out, -w * 0.5 - 0.3, 0.0, 0.35, 0.6, 1.5, 0.65, STEEL);
    xf.add_box(&mut out, w * 0.5 + 0.3, 0.0, 0.35, 0.6, 1.5, 0.65, STEEL);
    let mid = (pins as f32 - 1.0) * 0.5;
    for k in 0..pins {
        let px = (k as f32 - mid) * 1.0;
        xf.add_box(&mut out, px, 0.2, 1.35, 0.26, 2.4, 0.26, GOLD);
    }
    out
}

/// Pin header: black plastic insulator + gold square pins.
fn pin_header_model(xf: &FpFrame, name: &str) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    let pitch = if name.contains("1.27") { 1.27 } else { 2.54 };
    if name.contains("1x02") {
        let base_h = pitch;
        let pin_h = pitch * 3.2;
        let pin_w = if pitch < 2.0 { 0.40 } else { 0.64 };
        xf.add_box(
            &mut out,
            0.0,
            pitch * 0.5,
            base_h * 0.5,
            pitch,
            pitch * 2.0,
            base_h,
            HOUSING_BLACK,
        );
        xf.add_box(&mut out, 0.0, 0.0, pin_h * 0.5, pin_w, pin_w, pin_h, GOLD);
        xf.add_box(&mut out, 0.0, pitch, pin_h * 0.5, pin_w, pin_w, pin_h, GOLD);
        return out;
    }
    let (min, max) = footprint_bounds(xf.fp);
    let w = (max.x - min.x) as f32 + 1.0;
    let l = (max.y - min.y) as f32 + 1.0;
    xf.add_box(&mut out, 0.0, 0.0, 1.27, w, l, 2.54, HOUSING_BLACK);
    for pad in &xf.fp.pads {
        xf.add_box(
            &mut out,
            pad.position.x as f32,
            pad.position.y as f32 * xf.y_sign,
            4.25,
            0.64,
            0.64,
            8.5,
            GOLD,
        );
    }
    out
}

/// TQFP / QFP package with stepped epoxy body, markings, and gull-wing leads.
fn qfp_model(xf: &FpFrame, pins: u32, pitch: f32, body: f32) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 0.56, body, body, 0.92, IC_BODY);
    xf.add_box(
        &mut out,
        0.0,
        0.0,
        1.05,
        body * 0.94,
        body * 0.94,
        0.10,
        IC_BODY,
    );
    let inset = body * 0.36;
    xf.add_cyl(&mut out, -inset, -inset, 1.09, 1.12, 0.30, IC_MARK);
    xf.add_box(&mut out, 0.0, -0.6, 1.105, body * 0.54, 0.42, 0.02, IC_MARK);
    xf.add_box(&mut out, 0.0, 0.6, 1.105, body * 0.42, 0.32, 0.02, IC_MARK);
    let per_side = (pins / 4).max(1);
    let half = body * 0.5;
    let lead_w = (pitch * 0.44).clamp(0.16, 0.36);
    let mid = (per_side as f32 - 1.0) * 0.5;
    for k in 0..per_side {
        let p = (k as f32 - mid) * pitch;
        xf.add_gull_wing_lead(&mut out, -half, p, -1.0, 0.0, lead_w, 0.50, 0.95);
        xf.add_gull_wing_lead(&mut out, half, p, 1.0, 0.0, lead_w, 0.50, 0.95);
        xf.add_gull_wing_lead(&mut out, p, -half, 0.0, -1.0, lead_w, 0.50, 0.95);
        xf.add_gull_wing_lead(&mut out, p, half, 0.0, 1.0, lead_w, 0.50, 0.95);
    }
    out
}

/// QFN / WQFN package with stepped epoxy body, pin-1 dot, markings, and tin perimeter leads.
fn qfn_model(xf: &FpFrame, pins: u32, pitch: f32, body: f32) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    let h = if body >= 6.0 { 0.85 } else { 0.75 };
    xf.add_box(&mut out, 0.0, 0.0, h * 0.47, body, body, h * 0.92, IC_BODY);
    xf.add_box(
        &mut out,
        0.0,
        0.0,
        h * 0.96,
        body * 0.96,
        body * 0.96,
        h * 0.09,
        IC_BODY,
    );
    let inset = body * 0.36;
    let dot_r = (body * 0.045).clamp(0.16, 0.32);
    xf.add_cyl(&mut out, -inset, -inset, h, h + 0.03, dot_r, IC_MARK);
    xf.add_box(
        &mut out,
        0.0,
        -body * 0.10,
        h + 0.015,
        body * 0.52,
        0.38,
        0.02,
        IC_MARK,
    );
    xf.add_box(
        &mut out,
        0.0,
        body * 0.08,
        h + 0.015,
        body * 0.38,
        0.28,
        0.02,
        IC_MARK,
    );
    let per_side = (pins / 4).max(1);
    let edge = body * 0.5 + 0.02;
    let lead_w = (pitch * 0.50).clamp(0.16, 0.26);
    let mid = (per_side as f32 - 1.0) * 0.5;
    for k in 0..per_side {
        let p = (k as f32 - mid) * pitch;
        xf.add_box(&mut out, -edge, p, 0.13, 0.22, lead_w, 0.22, TIN_LEAD);
        xf.add_box(&mut out, edge, p, 0.13, 0.22, lead_w, 0.22, TIN_LEAD);
        xf.add_box(&mut out, p, -edge, 0.13, lead_w, 0.22, 0.22, TIN_LEAD);
        xf.add_box(&mut out, p, edge, 0.13, lead_w, 0.22, 0.22, TIN_LEAD);
    }
    out
}

/// WSON / DFN two-sided no-lead package.
fn wson_model(xf: &FpFrame, pins: u32, pitch: f32, body: f32) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 0.36, body, body, 0.72, IC_BODY);
    let inset = body * 0.33;
    xf.add_cyl(&mut out, -inset, -inset, 0.71, 0.74, 0.15, IC_MARK);
    let per_side = (pins / 2).max(1);
    let edge = body * 0.5 + 0.02;
    let mid = (per_side as f32 - 1.0) * 0.5;
    for k in 0..per_side {
        let p = (k as f32 - mid) * pitch;
        xf.add_box(&mut out, -edge, p, 0.12, 0.18, 0.24, 0.22, TIN_LEAD);
        xf.add_box(&mut out, edge, p, 0.12, 0.18, 0.24, 0.22, TIN_LEAD);
    }
    out
}

/// SOIC package with gull-wing leads.
fn soic_model(xf: &FpFrame, pins: u32, name: &str) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    let body_w = name
        .split(['_', ':'])
        .find_map(parse_size_token)
        .map(|v| v as f32)
        .unwrap_or(3.9);
    let body_l = soic_length(pins).max(body_w);
    xf.add_box(&mut out, 0.0, 0.0, 0.90, body_w, body_l, 1.55, IC_BODY);
    xf.add_cyl(
        &mut out,
        -body_w * 0.33,
        -body_l * 0.33,
        1.67,
        1.70,
        0.26,
        IC_MARK,
    );
    xf.add_box(&mut out, 0.0, 0.2, 1.68, body_w * 0.58, 0.38, 0.02, IC_MARK);
    let per_side = pins / 2;
    let half_w = body_w * 0.5;
    let mid = (per_side as f32 - 1.0) * 0.5;
    for k in 0..per_side {
        let p = (k as f32 - mid) * 1.27;
        xf.add_gull_wing_lead(&mut out, -half_w, p, -1.0, 0.0, 0.42, 0.78, 1.10);
        xf.add_gull_wing_lead(&mut out, half_w, p, 1.0, 0.0, 0.42, 0.78, 1.10);
    }
    out
}

/// 5x6 mm PowerPAK / TDSON-8 MOSFET with exposed drain tab on +X and 4 leads on -X.
fn tdson8_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 0.50, 5.1, 5.8, 0.96, IC_BODY);
    xf.add_box(&mut out, 0.0, 0.0, 0.99, 2.6, 0.38, 0.02, IC_MARK);
    // Exposed drain tab on +X side
    xf.add_box(&mut out, 2.75, 0.0, 0.18, 0.60, 4.4, 0.32, TIN_LEAD);
    // 4 source/gate leads on -X side
    for k in 0..4 {
        let p = (k as f32 - 1.5) * 1.27;
        xf.add_box(&mut out, -2.75, p, 0.16, 0.55, 0.52, 0.28, TIN_LEAD);
    }
    out
}

/// SOT-23 3-lead transistor with gull-wing leads.
fn sot23_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 0.52, 1.3, 2.9, 0.95, IC_BODY);
    xf.add_gull_wing_lead(&mut out, -0.65, -0.95, -1.0, 0.0, 0.40, 0.38, 0.65);
    xf.add_gull_wing_lead(&mut out, -0.65, 0.95, -1.0, 0.0, 0.40, 0.38, 0.65);
    xf.add_gull_wing_lead(&mut out, 0.65, 0.0, 1.0, 0.0, 0.40, 0.38, 0.65);
    out
}

/// Shielded ferrite power inductor (Bourns SRN6045/SRP or Coilcraft XAL5020).
fn shielded_inductor_model(
    xf: &FpFrame,
    w: f32,
    l: f32,
    h: f32,
    drum_cap: bool,
) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    if drum_cap {
        xf.add_box(&mut out, 0.0, 0.0, h * 0.46, w, l, h * 0.89, FERRITE);
        xf.add_box(
            &mut out,
            0.0,
            0.0,
            h * 0.94,
            w * 0.92,
            l * 0.92,
            h * 0.08,
            FERRITE,
        );
        xf.add_cyl(&mut out, 0.0, 0.0, h * 0.96, h, w * 0.35, FERRITE);
    } else {
        xf.add_box(&mut out, 0.0, 0.0, h * 0.48, w, l, h * 0.94, FERRITE);
        xf.add_box(
            &mut out,
            0.0,
            0.0,
            h * 0.97,
            w * 0.94,
            l * 0.94,
            h * 0.06,
            FERRITE,
        );
    }
    xf.add_box(&mut out, 0.0, 0.0, h + 0.02, w * 0.46, 0.42, 0.03, IC_MARK);
    // Silver wrap-around terminals
    let tx = w * 0.46;
    xf.add_box(&mut out, -tx, 0.0, 0.35, 0.70, l * 0.75, 0.65, TIN_LEAD);
    xf.add_box(&mut out, tx, 0.0, 0.35, 0.70, l * 0.75, 0.65, TIN_LEAD);
    out
}

/// Littelfuse NANO2 6.1 x 2.7 x 2.7 mm white ceramic fuse with bright gold endcaps.
fn nano2_fuse_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 1.35, 3.6, 2.68, 2.68, CERAMIC_WHITE);
    xf.add_box(&mut out, -2.45, 0.0, 1.36, 1.35, 2.74, 2.72, GOLD);
    xf.add_box(&mut out, 2.45, 0.0, 1.36, 1.35, 2.74, 2.72, GOLD);
    xf.add_box(&mut out, 0.0, 0.0, 2.70, 2.0, 0.45, 0.02, IC_MARK);
    out
}

/// SFH-1212A 3-terminal chemical protector fuse.
fn sfh_fuse_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 0.72, 4.2, 3.1, 1.40, CERAMIC_WHITE);
    xf.add_box(&mut out, -2.45, 0.0, 0.72, 0.90, 3.16, 1.44, GOLD);
    xf.add_box(&mut out, 2.45, 0.0, 0.72, 0.90, 3.16, 1.44, GOLD);
    xf.add_box(&mut out, 0.0, -1.62, 0.30, 1.20, 0.25, 0.56, TIN_LEAD);
    xf.add_box(&mut out, 0.0, 1.62, 0.30, 1.20, 0.25, 0.56, TIN_LEAD);
    out
}

/// 2512 brushed manganin metal-strip current shunt.
fn shunt_2512_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 0.34, 4.0, 3.15, 0.62, SHUNT_ALLOY);
    xf.add_box(&mut out, -2.6, 0.0, 0.34, 1.25, 3.20, 0.66, TIN_LEAD);
    xf.add_box(&mut out, 2.6, 0.0, 0.34, 1.25, 3.20, 0.66, TIN_LEAD);
    out
}

/// Low-profile SMD tactile switch (TL3342 or B3U-1000P).
fn tact_switch_model(xf: &FpFrame, w: f32, l: f32, h: f32) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    let base_h = h * 0.60;
    xf.add_box(
        &mut out,
        0.0,
        0.0,
        base_h * 0.5,
        w,
        l,
        base_h,
        HOUSING_BLACK,
    );
    xf.add_box(
        &mut out,
        0.0,
        0.0,
        base_h + 0.08,
        w * 0.96,
        l * 0.96,
        0.16,
        STEEL,
    );
    xf.add_cyl(
        &mut out,
        0.0,
        0.0,
        base_h + 0.14,
        h,
        w.min(l) * 0.26,
        CERAMIC_WHITE,
    );
    let lx = w * 0.54;
    let ly = l * 0.35;
    for &(sx, sy) in &[(-lx, -ly), (lx, -ly), (-lx, ly), (lx, ly)] {
        xf.add_box(&mut out, sx, sy, 0.14, 0.55, 0.55, 0.26, TIN_LEAD);
    }
    out
}

/// 3225 SMD crystal: black ceramic base + metallic gold/champagne lid.
fn crystal_3225_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 0.22, 3.2, 2.5, 0.44, HOUSING_BLACK);
    xf.add_box(&mut out, 0.0, 0.0, 0.58, 3.05, 2.35, 0.30, XTAL_LID);
    out
}

/// SMB (DO-214AA) diode with cathode band and folded tin leads.
fn diode_smb_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 1.10, 4.3, 3.6, 2.15, IC_BODY);
    xf.add_box(&mut out, -1.45, 0.0, 2.18, 0.55, 3.4, 0.03, IC_MARK);
    xf.add_box(&mut out, -2.35, 0.0, 0.45, 0.85, 2.0, 0.85, TIN_LEAD);
    xf.add_box(&mut out, 2.35, 0.0, 0.45, 0.85, 2.0, 0.85, TIN_LEAD);
    out
}

/// SOD-323 diode with cathode band and tin leads.
fn diode_sod323_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 0.50, 1.7, 1.25, 0.92, IC_BODY);
    xf.add_box(&mut out, -0.55, 0.0, 0.97, 0.25, 1.18, 0.02, IC_MARK);
    xf.add_box(&mut out, -1.05, 0.0, 0.14, 0.50, 0.35, 0.24, TIN_LEAD);
    xf.add_box(&mut out, 1.05, 0.0, 0.14, 0.50, 0.35, 0.24, TIN_LEAD);
    out
}

/// SOD-882 leadless diode.
fn diode_sod882_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 0.25, 1.0, 0.6, 0.48, IC_BODY);
    xf.add_box(&mut out, -0.35, 0.0, 0.12, 0.25, 0.55, 0.22, TIN_LEAD);
    xf.add_box(&mut out, 0.35, 0.0, 0.12, 0.25, 0.55, 0.22, TIN_LEAD);
    out
}

/// Generic SMD chip (resistor/capacitor/inductor/fuse) with metallic endcaps.
fn smd_chip_model(
    xf: &FpFrame,
    l: f32,
    w: f32,
    h: f32,
    body_mat: Mat,
    _is_res: bool,
) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    let cap_l = (l * 0.24).clamp(0.22, 0.65);
    let mid_l = (l - 1.6 * cap_l).max(l * 0.35);
    // Keep body as mesh[0] so callers/tests inspecting meshes[0] see the body.
    xf.add_box(
        &mut out,
        0.0,
        0.0,
        h * 0.50,
        mid_l,
        w * 0.96,
        h * 0.96,
        body_mat,
    );
    let ex = (l - cap_l) * 0.5;
    xf.add_box(
        &mut out,
        -ex,
        0.0,
        h * 0.50,
        cap_l,
        w * 1.02,
        h * 1.02,
        TIN_LEAD,
    );
    xf.add_box(
        &mut out,
        ex,
        0.0,
        h * 0.50,
        cap_l,
        w * 1.02,
        h * 1.02,
        TIN_LEAD,
    );
    out
}

/// Pick the chip body material from the reference designator and size.
fn chip_body_mat(reference: &str, body_w: f32) -> Mat {
    match reference.chars().next().map(|c| c.to_ascii_uppercase()) {
        Some('C') if body_w >= 1.9 => MLCC_DARK,
        Some('C') => MLCC_TAN,
        Some('L') => FERRITE,
        _ => RESISTOR_BODY,
    }
}

/// Chip resistor/capacitor/inductor: type-colored body + metallic end caps.
fn chip_model(xf: &FpFrame, dims: ChipDims) -> Vec<ComponentMesh> {
    let body_mat = chip_body_mat(&xf.fp.reference, dims.body_w);
    let is_res = matches!(
        xf.fp
            .reference
            .chars()
            .next()
            .map(|c| c.to_ascii_uppercase()),
        Some('R')
    );
    smd_chip_model(xf, dims.body_w, dims.body_h, dims.height, body_mat, is_res)
}

/// IC body (DIP/SOT-223) plus a pin-1 marker dot on the top face.
fn ic_with_marker(xf: &FpFrame, w: f32, l: f32, h: f32) -> Vec<ComponentMesh> {
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, h * 0.5, w, l, h, IC_BODY);
    let dot_r = (w.min(l) * 0.09).clamp(0.12, 0.4);
    let inset = dot_r + 0.18;
    xf.add_cyl(
        &mut out,
        -(w * 0.5 - inset),
        -(l * 0.5 - inset),
        h,
        h + 0.03,
        dot_r,
        IC_MARK,
    );
    out
}

/// LED: ceramic base + tin endcaps + glowing emissive lens.
fn led_model(xf: &FpFrame, name: &str) -> Vec<ComponentMesh> {
    let dims = parse_chip_size(name).unwrap_or(ChipDims {
        body_w: 1.6,
        body_h: 0.85,
        height: 0.70,
        cap_w: 0.30,
    });
    let mut out = Vec::new();
    let lit = !xf.fp.reference.ends_with("LED4");
    xf.add_box(
        &mut out,
        0.0,
        0.0,
        0.15,
        dims.body_w,
        dims.body_h,
        0.30,
        CERAMIC_WHITE,
    );
    let ex = dims.body_w * 0.42;
    xf.add_box(
        &mut out,
        -ex,
        0.0,
        0.18,
        dims.cap_w,
        dims.body_h * 1.02,
        0.36,
        TIN_LEAD,
    );
    xf.add_box(
        &mut out,
        ex,
        0.0,
        0.18,
        dims.cap_w,
        dims.body_h * 1.02,
        0.36,
        TIN_LEAD,
    );
    xf.add_box(
        &mut out,
        0.0,
        0.0,
        0.50,
        dims.body_w * 0.66,
        dims.body_h * 0.85,
        0.44,
        if lit { LED_ON_GREEN } else { LED_OFF },
    );
    out
}

/// Fallback: box from pad extents (dark IC-ish body).
fn fallback_model(xf: &FpFrame) -> Vec<ComponentMesh> {
    let (min, max) = footprint_bounds(xf.fp);
    let w = (max.x - min.x) as f32;
    let l = (max.y - min.y) as f32;
    if w < 0.1 || l < 0.1 {
        return vec![];
    }
    let mut out = Vec::new();
    xf.add_box(&mut out, 0.0, 0.0, 0.5, w, l, 1.0, IC_BODY);
    out
}

// ============================================================================
// Solder joints
// ============================================================================

/// Full extents `(width, height)` in mm of a pad's bounding box plus its center
/// `(cx, cy)` in pad-local coordinates.
fn pad_extent(shape: &PadShape) -> (f64, f64, f64, f64) {
    match shape {
        PadShape::Circle { diameter } => (*diameter, *diameter, 0.0, 0.0),
        PadShape::Rect { width, height }
        | PadShape::Oval { width, height }
        | PadShape::RoundRect { width, height, .. } => (*width, *height, 0.0, 0.0),
        PadShape::Custom { vertices } => {
            let mut min_x = f64::MAX;
            let mut min_y = f64::MAX;
            let mut max_x = f64::MIN;
            let mut max_y = f64::MIN;
            for v in vertices {
                min_x = min_x.min(v.x);
                max_x = max_x.max(v.x);
                min_y = min_y.min(v.y);
                max_y = max_y.max(v.y);
            }
            if !min_x.is_finite() {
                return (0.2, 0.2, 0.0, 0.0);
            }
            (
                (max_x - min_x).max(0.2),
                (max_y - min_y).max(0.2),
                (min_x + max_x) / 2.0,
                (min_y + max_y) / 2.0,
            )
        }
    }
}

/// Append a bright-tin solder joint over every SMD pad of `fp`.
fn add_pad_solder(fp: &Footprint, zb: f32, z_dir: f32, out: &mut Vec<ComponentMesh>) {
    for pad in &fp.pads {
        if pad.pad_type != PadType::SMD {
            continue;
        }
        let (pw, ph, lcx, lcy) = pad_extent(&pad.shape);
        if pw < 1e-3 || ph < 1e-3 {
            continue;
        }
        let world = crate::geometry::pad_world_position(fp, pad);
        let (px, py) = (world.x, world.y);
        let pad_rot = ((fp.rotation + pad.rotation) as f32).to_radians();
        let (cr, sr) = (pad_rot.cos() as f64, pad_rot.sin() as f64);
        let cx = px + lcx * cr - lcy * sr;
        let cy = py + lcx * sr + lcy * cr;

        out.push(make_box(
            cx as f32,
            cy as f32,
            zb,
            (pw as f32 / 2.0) * 0.92,
            (ph as f32 / 2.0) * 0.92,
            0.14,
            z_dir,
            pad_rot.cos(),
            pad_rot.sin(),
            SOLDER,
            &fp.reference,
        ));
    }
}

// ============================================================================
// Box & cylinder mesh primitives
// ============================================================================

/// Create a rotated box mesh centered at `(cx, cy)` with given half-extents.
#[allow(clippy::too_many_arguments)]
fn make_box(
    cx: f32,
    cy: f32,
    z_base: f32,
    hw: f32,
    hh: f32,
    height: f32,
    z_dir: f32,
    cos_r: f32,
    sin_r: f32,
    mat: Mat,
    fp_ref: &str,
) -> ComponentMesh {
    let z0 = z_base;
    let z1 = z_base + height * z_dir;
    let (z_lo, z_hi) = if z0 < z1 { (z0, z1) } else { (z1, z0) };

    let corners: [(f32, f32); 4] = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)];

    let mut positions = Vec::with_capacity(24 * 3);
    let mut normals = Vec::with_capacity(24 * 3);
    let mut indices = Vec::with_capacity(36);

    let t = |lx: f32, ly: f32| -> (f32, f32) {
        (cx + lx * cos_r - ly * sin_r, cy + lx * sin_r + ly * cos_r)
    };

    let mut add_face = |v: [(f32, f32, f32); 4], nx: f32, ny: f32, nz: f32| {
        let base = (positions.len() / 3) as u32;
        for (vx, vy, vz) in &v {
            positions.extend_from_slice(&[*vx, *vy, *vz]);
            normals.extend_from_slice(&[nx, ny, nz]);
        }
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    };

    let c = corners.map(|(lx, ly)| t(lx, ly));

    // Top face (+Z)
    add_face(
        [
            (c[0].0, c[0].1, z_hi),
            (c[1].0, c[1].1, z_hi),
            (c[2].0, c[2].1, z_hi),
            (c[3].0, c[3].1, z_hi),
        ],
        0.0,
        0.0,
        1.0,
    );
    // Bottom face (-Z)
    add_face(
        [
            (c[3].0, c[3].1, z_lo),
            (c[2].0, c[2].1, z_lo),
            (c[1].0, c[1].1, z_lo),
            (c[0].0, c[0].1, z_lo),
        ],
        0.0,
        0.0,
        -1.0,
    );
    // Front face (edge 0-1)
    add_face(
        [
            (c[0].0, c[0].1, z_lo),
            (c[1].0, c[1].1, z_lo),
            (c[1].0, c[1].1, z_hi),
            (c[0].0, c[0].1, z_hi),
        ],
        sin_r,
        -cos_r,
        0.0,
    );
    // Back face (edge 2-3)
    add_face(
        [
            (c[2].0, c[2].1, z_lo),
            (c[3].0, c[3].1, z_lo),
            (c[3].0, c[3].1, z_hi),
            (c[2].0, c[2].1, z_hi),
        ],
        -sin_r,
        cos_r,
        0.0,
    );
    // Right face (edge 1-2)
    add_face(
        [
            (c[1].0, c[1].1, z_lo),
            (c[2].0, c[2].1, z_lo),
            (c[2].0, c[2].1, z_hi),
            (c[1].0, c[1].1, z_hi),
        ],
        cos_r,
        sin_r,
        0.0,
    );
    // Left face (edge 3-0)
    add_face(
        [
            (c[3].0, c[3].1, z_lo),
            (c[0].0, c[0].1, z_lo),
            (c[0].0, c[0].1, z_hi),
            (c[3].0, c[3].1, z_hi),
        ],
        -cos_r,
        -sin_r,
        0.0,
    );

    ComponentMesh {
        footprint_ref: fp_ref.to_string(),
        positions,
        indices,
        normals,
        color: mat.color,
        metalness: mat.metal,
        roughness: mat.rough,
        emissive: mat.emissive,
    }
}

/// Create an upright Z-aligned cylinder from `z0` to `z1` centered at `(cx, cy)`.
#[allow(clippy::too_many_arguments)]
fn make_cyl(
    cx: f32,
    cy: f32,
    z0: f32,
    z1: f32,
    radius: f32,
    segments: usize,
    mat: Mat,
    fp_ref: &str,
) -> ComponentMesh {
    let (z_lo, z_hi) = if z0 < z1 { (z0, z1) } else { (z1, z0) };
    let mut positions = Vec::with_capacity((segments * 4 + 2) * 3);
    let mut normals = Vec::with_capacity((segments * 4 + 2) * 3);
    let mut indices = Vec::with_capacity(segments * 12);

    // Side wall
    let side_base = 0u32;
    for i in 0..segments {
        let a = (i as f32 / segments as f32) * TAU;
        let (sa, ca) = a.sin_cos();
        let x = cx + radius * ca;
        let y = cy + radius * sa;
        positions.extend_from_slice(&[x, y, z_lo, x, y, z_hi]);
        normals.extend_from_slice(&[ca, sa, 0.0, ca, sa, 0.0]);
    }
    for i in 0..segments {
        let next = (i + 1) % segments;
        let i0 = side_base + (i * 2) as u32;
        let i1 = side_base + (next * 2) as u32;
        indices.extend_from_slice(&[i0, i1, i1 + 1, i0, i1 + 1, i0 + 1]);
    }

    // Top cap (+Z)
    let top_center = (positions.len() / 3) as u32;
    positions.extend_from_slice(&[cx, cy, z_hi]);
    normals.extend_from_slice(&[0.0, 0.0, 1.0]);
    for i in 0..segments {
        let a = (i as f32 / segments as f32) * TAU;
        let (sa, ca) = a.sin_cos();
        positions.extend_from_slice(&[cx + radius * ca, cy + radius * sa, z_hi]);
        normals.extend_from_slice(&[0.0, 0.0, 1.0]);
    }
    for i in 0..segments {
        let next = (i + 1) % segments;
        indices.extend_from_slice(&[
            top_center,
            top_center + 1 + i as u32,
            top_center + 1 + next as u32,
        ]);
    }

    // Bottom cap (-Z)
    let bot_center = (positions.len() / 3) as u32;
    positions.extend_from_slice(&[cx, cy, z_lo]);
    normals.extend_from_slice(&[0.0, 0.0, -1.0]);
    for i in 0..segments {
        let a = (i as f32 / segments as f32) * TAU;
        let (sa, ca) = a.sin_cos();
        positions.extend_from_slice(&[cx + radius * ca, cy + radius * sa, z_lo]);
        normals.extend_from_slice(&[0.0, 0.0, -1.0]);
    }
    for i in 0..segments {
        let next = (i + 1) % segments;
        indices.extend_from_slice(&[
            bot_center,
            bot_center + 1 + next as u32,
            bot_center + 1 + i as u32,
        ]);
    }

    ComponentMesh {
        footprint_ref: fp_ref.to_string(),
        positions,
        indices,
        normals,
        color: mat.color,
        metalness: mat.metal,
        roughness: mat.rough,
        emissive: mat.emissive,
    }
}

/// Get the expected component height for a footprint name.
/// Used by the evaluator to set accurate bounding boxes.
pub fn package_height(footprint_name: &str) -> f64 {
    if footprint_name.contains("AMASS_XT30") || footprint_name.contains("XT30") {
        return 9.2;
    }
    if footprint_name.contains("JST_GH") {
        return 4.25;
    }
    if footprint_name.contains("JST_SH") {
        return 2.95;
    }
    if footprint_name.contains("SRN6045") || footprint_name.contains("SRP") {
        return 4.5;
    }
    if footprint_name.contains("XAL5020") {
        return 2.0;
    }
    if footprint_name.contains("NANO2") {
        return 2.7;
    }
    if footprint_name.contains("SFH_1212") {
        return 1.44;
    }
    if footprint_name.contains("0402") {
        return 0.35;
    }
    if footprint_name.contains("0603") {
        return 0.45;
    }
    if footprint_name.contains("0805") {
        return 0.5;
    }
    if footprint_name.contains("1206") {
        return 0.55;
    }
    if footprint_name.contains("2512") {
        return 0.66;
    }
    if footprint_name.contains("SOIC") {
        return 1.75;
    }
    if footprint_name.contains("QFP") {
        return 1.6;
    }
    if footprint_name.contains("DIP") {
        return 4.0;
    }
    if footprint_name.contains("SOT-23") || footprint_name.contains("SOT23") {
        return 1.1;
    }
    if footprint_name.contains("SOT-223") || footprint_name.contains("SOT223") {
        return 1.6;
    }
    if footprint_name.contains("PinHeader") {
        return 8.5;
    }
    1.0 // default fallback
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_ir::ecad::*;
    use vcad_ir::Vec2;

    fn test_pcb() -> Pcb {
        Pcb {
            outline: BoardOutline {
                vertices: vec![
                    Vec2::new(0.0, 0.0),
                    Vec2::new(50.0, 0.0),
                    Vec2::new(50.0, 50.0),
                    Vec2::new(0.0, 50.0),
                ],
                cutouts: vec![],
                thickness: 1.6,
            },
            stackup: LayerStackup {
                layers: vec![
                    StackupLayer {
                        role: None,
                        role_inferred: false,
                        layer: PcbLayer::FCu,
                        copper_thickness: Some(0.035),
                        dielectric_thickness: Some(1.5),
                        dielectric_er: Some(4.5),
                        material: Some("FR4".into()),
                    },
                    StackupLayer {
                        role: None,
                        role_inferred: false,
                        layer: PcbLayer::BCu,
                        copper_thickness: Some(0.035),
                        dielectric_thickness: None,
                        dielectric_er: None,
                        material: None,
                    },
                ],
            },
            nets: vec![],
            rules: DesignRules {
                allow_stacked_microvias: false,
                inferred_floors: Vec::new(),
                rule_areas: Vec::new(),
                min_microvia_drill: 0.1,
                min_microvia_diameter: 0.2,
                default_rules: NetClassRules {
                    neck_width: None,
                    neck_length: None,
                    name: "Default".into(),
                    trace_width: 0.25,
                    clearance: 0.2,
                    via_diameter: 0.8,
                    via_drill: 0.4,
                    diff_pair_gap: None,
                    diff_pair_width: None,
                    target_impedance: None,
                    target_diff_impedance: None,
                },
                class_rules: vec![],
                net_class_assignments: Default::default(),
                edge_clearance: 0.5,
                hole_to_hole: 0.5,
                min_annular_ring: 0.15,
                min_drill: 0.2,
            },
            footprints: vec![Footprint {
                reference: "R1".into(),
                value: "10k".into(),
                footprint_name: "0805".into(),
                position: Vec2::new(25.0, 25.0),
                rotation: 0.0,
                front: true,
                pads: vec![
                    Pad {
                        number: "1".into(),
                        pad_type: PadType::SMD,
                        shape: PadShape::Rect {
                            width: 1.0,
                            height: 1.2,
                        },
                        position: Vec2::new(-1.0, 0.0),
                        rotation: 0.0,
                        drill: None,
                        net: None,
                        layers: vec![PcbLayer::FCu],
                    },
                    Pad {
                        number: "2".into(),
                        pad_type: PadType::SMD,
                        shape: PadShape::Rect {
                            width: 1.0,
                            height: 1.2,
                        },
                        position: Vec2::new(1.0, 0.0),
                        rotation: 0.0,
                        drill: None,
                        net: None,
                        layers: vec![PcbLayer::FCu],
                    },
                ],
                graphics: vec![],
                model_3d: None,
                properties: Default::default(),
            }],
            traces: vec![],
            trace_arcs: vec![],
            vias: vec![],
            zones: vec![],
            keepouts: vec![],
            net_ties: vec![],
        }
    }

    #[test]
    fn generates_chip_meshes() {
        let pcb = test_pcb();
        let meshes = generate_component_meshes(&pcb);
        // Chip model: body + 2 end caps; plus 1 solder joint per SMD pad (2).
        assert_eq!(meshes.len(), 5);
        for m in &meshes {
            assert_eq!(m.footprint_ref, "R1");
            assert!(!m.positions.is_empty());
            assert!(!m.indices.is_empty());
            assert_eq!(m.normals.len(), m.positions.len());
        }
        // A resistor body is the dark thick-film material (never the old
        // blue-tinted box that bloomed purple under IBL).
        let body = &meshes[0];
        assert!(
            body.color[2] <= body.color[0] + 0.01,
            "body must not be blue-biased"
        );
        assert!(
            body.color.iter().all(|&c| c < 0.1),
            "resistor body must be dark"
        );
        // Solder joints are metallic tin.
        assert!(
            meshes
                .iter()
                .any(|m| m.metalness > 0.9 && m.roughness < 0.4),
            "expected metallic solder joints"
        );
    }

    #[test]
    fn mlcc_capacitor_is_tan() {
        let mut pcb = test_pcb();
        pcb.footprints[0].reference = "C3".into();
        let meshes = generate_component_meshes(&pcb);
        let body = &meshes[0];
        // Ceramic tan: red channel clearly above blue.
        assert!(
            body.color[0] > body.color[2] + 0.1,
            "MLCC body should be warm/tan"
        );
    }

    #[test]
    fn led_is_emissive() {
        let mut pcb = test_pcb();
        pcb.footprints[0].reference = "D1".into();
        pcb.footprints[0].footprint_name = "LED_0805".into();
        let meshes = generate_component_meshes(&pcb);
        assert!(
            meshes.iter().any(|m| m.emissive.iter().any(|&e| e > 0.1)),
            "LED lens should be emissive"
        );
    }

    #[test]
    fn qfn_parses_and_body_from_generator() {
        let (pins, pitch, body) = parse_qfn("Package_DFN_QFN:QFN-40_5x5mm_P0.4mm").unwrap();
        assert_eq!(pins, 40);
        assert!((pitch - 0.4).abs() < 1e-9);
        assert!((body - 5.0).abs() < 1e-9);
        let d = vcad_ecad_package::derive(&vcad_ecad_package::presets::qfn(pins, pitch, body, 0.0))
            .unwrap();
        let bb = d.body.aabb();
        assert!((bb.max.x - bb.min.x - 5.0).abs() < 1e-6);
        assert!((bb.height() - 0.9).abs() < 1e-6);
    }

    #[test]
    fn back_side_horizontal_connector_mirrors_local_y() {
        let mut pcb = test_pcb();
        pcb.footprints[0].reference = "J2".into();
        pcb.footprints[0].footprint_name =
            "Connector_JST:JST_GH_SM06B-GHS-TB_1x06-1MP_P1.25mm_Horizontal".into();
        pcb.footprints[0].position = Vec2::new(20.0, 20.0);
        pcb.footprints[0].rotation = 0.0;
        pcb.footprints[0].pads.clear();

        pcb.footprints[0].front = true;
        let front_meshes = generate_component_meshes(&pcb);
        // Mesh[1] is the rear shroud wall at local y = -1.65 -> world y = 18.35
        let front_y: f32 = front_meshes[1]
            .positions
            .chunks_exact(3)
            .map(|p| p[1])
            .sum::<f32>()
            / (front_meshes[1].positions.len() / 3) as f32;
        assert!(
            (front_y - 18.35).abs() < 0.05,
            "front rear wall y={front_y}"
        );

        pcb.footprints[0].front = false;
        let back_meshes = generate_component_meshes(&pcb);
        // On B.Cu, local Y mirrors -> rear shroud wall at world y = 21.65
        let back_y: f32 = back_meshes[1]
            .positions
            .chunks_exact(3)
            .map(|p| p[1])
            .sum::<f32>()
            / (back_meshes[1].positions.len() / 3) as f32;
        assert!((back_y - 21.65).abs() < 0.05, "back rear wall y={back_y}");
    }

    #[test]
    fn package_families_produce_distinct_geometry() {
        let mut pcb = test_pcb();
        pcb.footprints[0].pads.clear();
        for (fp_name, min_parts) in [
            ("hart_bms:AMASS_XT30PW_2+2_M", 10),
            ("Package_QFP:TQFP-48_7x7mm_P0.5mm", 50),
            ("Package_DFN_QFN:QFN-60-1EP_7x7mm_P0.4mm", 60),
            ("Package_TO_SOT_SMD:TDSON-8-1", 6),
            ("Fuse:Fuse_Littelfuse-NANO2-451_453", 4),
            ("Inductor_SMD:L_Bourns_SRN6045TA", 5),
            ("Button_Switch_SMD:SW_SPST_TL3342", 6),
            ("Crystal:Crystal_SMD_3225-4Pin_3.2x2.5mm", 2),
        ] {
            pcb.footprints[0].footprint_name = fp_name.into();
            let meshes = generate_component_meshes(&pcb);
            assert!(
                meshes.len() >= min_parts,
                "{fp_name}: expected >= {min_parts} meshes, got {}",
                meshes.len()
            );
        }
    }

    #[test]
    fn package_heights() {
        assert!((package_height("0805") - 0.5).abs() < 0.01);
        assert!((package_height("SOIC-8") - 1.75).abs() < 0.01);
        assert!((package_height("DIP-14") - 4.0).abs() < 0.01);
        assert!((package_height("SOT-23") - 1.1).abs() < 0.01);
        assert!((package_height("unknown") - 1.0).abs() < 0.01);
    }
}
