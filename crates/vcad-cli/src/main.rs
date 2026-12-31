//! vcad CLI - Full-featured parametric CAD in the terminal
//!
//! Provides both an interactive TUI editor and headless commands for
//! creating and manipulating 3D CAD models.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use std::path::{Path, PathBuf};

mod app;
mod chat_session;
mod fabprep;
mod input;
mod keybinding_adapter;
mod kit;
mod log_capture;
mod photoreal;
#[cfg(feature = "printer")]
mod print_job;
#[cfg(feature = "print-server")]
mod print_server;
#[cfg(feature = "printer")]
mod printer_cmd;
mod raycast;
mod render;
mod repl;
mod sheet_dxf;
mod telemetry;
mod tui;
mod ui;

#[derive(Parser)]
#[command(name = "vcad")]
#[command(about = "Full-featured parametric CAD in the terminal", long_about = None)]
#[command(version = vcad_build_info::BUILD)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    /// Do not read or write the on-disk cache of evaluated root meshes
    /// (`$VCAD_CACHE_DIR`, else `$XDG_CACHE_HOME/vcad`, else
    /// `~/.cache/vcad`; `VCAD_CACHE=0` has the same effect). `export` (STL,
    /// GLB) and `info` use the cache; it is keyed on each root's resolved
    /// expression plus the kernel build, so it never serves geometry from a
    /// different kernel or an edited root. STEP export needs the BRep and
    /// bypasses it regardless.
    #[arg(long, global = true)]
    no_cache: bool,

    /// Print a wall-time breakdown to stderr at exit (loon evaluation,
    /// geometry evaluation with its boolean / mesh-fallback / tessellation
    /// split, writing, slowest roots). `VCAD_TIMINGS=1` does the same.
    #[arg(long, global = true)]
    timings: bool,

    /// Print every boolean fallback as it happens instead of one summary
    /// line at the end (same as `VCAD_BOOLEAN_VERBOSE=1`).
    #[arg(long, short = 'v', global = true)]
    verbose: bool,

    /// Override a top-level `[let NAME …]` or `[defparam NAME …]` in a
    /// `.loon` input before it is evaluated, e.g. `--set j2=90.0 --set
    /// lim=WIDE_LIM`. VALUE is loon source (one expression). Repeatable;
    /// a later `--set` of the same name wins. An unknown or twice-bound
    /// name is an error, as is `--set` on a non-`.loon` input.
    #[arg(long = "set", global = true, value_name = "NAME=VALUE")]
    set: Vec<String>,
}

#[derive(Subcommand)]
#[allow(clippy::large_enum_variant)] // parsed once at startup; boxing buys nothing
enum Commands {
    /// Open the interactive TUI editor
    Tui {
        /// Path to a .vcad file to open
        file: Option<PathBuf>,
    },

    /// Lay parts out on print plates and write a Bambu/Prusa 3MF kit
    ///
    /// The spec is JSON: a list of parts (mesh path, plate index, XY centre),
    /// optional bed size and per-plate names. Parts are dropped to the plate
    /// in Z; overlaps and off-bed placements are errors, not warnings.
    Kit {
        /// Path to the kit spec JSON
        spec: PathBuf,
        /// Output .3mf (defaults to the spec path with a .3mf extension)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Write a 3MF even if the surface of a part isn't closed
        #[arg(long)]
        allow_open: bool,
    },

    /// Interactive REPL for building geometry
    Repl {
        /// Optional file to load
        file: Option<PathBuf>,
    },

    /// Create a new vcad document
    New {
        /// Output file path
        file: PathBuf,
        /// Template: empty, cube, assembly
        #[arg(long, default_value = "empty")]
        template: String,
    },

    /// Export a .vcad (or .loon source) file to another format
    Export {
        /// Input .vcad or .loon file
        input: PathBuf,
        /// Output file (format determined by extension: .stl, .glb, .step, .stp, .urdf, .kicad_sch,
        /// .vcad — the evaluated document, assemblies included — or .dxf, the flat pattern of a
        /// bent sheet-metal part with its bend table beside it)
        output: PathBuf,
        /// Pose a jointed assembly first: `name=deg[,name=deg...]` (joint id
        /// or name; degrees, mm for sliders). Out-of-limit states are clamped
        /// with a warning; an unknown joint is an error. Repeatable.
        #[arg(long, value_name = "NAME=DEG,...")]
        pose: Vec<String>,
        /// Pose from JSON: `{"joint": deg, ...}` or a keyframe file (first
        /// key per track). Applied before `--pose`.
        #[arg(long, value_name = "POSE.json")]
        pose_file: Option<PathBuf>,
        /// Refuse to write a STEP that contains tessellated (triangle-soup)
        /// faces. Without this flag such a fallback is a stderr warning
        /// naming the node and the reason; with it, it is an error. Also
        /// refuses a closed shell that is not watertight (an edge not used
        /// by exactly two faces), which otherwise is a stderr warning.
        #[arg(long)]
        strict_brep: bool,
        /// Write an STL or STEP even if the surface of a part isn't closed.
        /// Without this flag that is an error naming the part, the number of
        /// open edges and the place of the longest one
        #[arg(long)]
        allow_open: bool,
        /// Flat pattern: which part, if the file has several
        #[arg(long, value_name = "NAME")]
        part: Option<String>,
        /// Flat pattern of an ordinary solid: K-factor of its bends. Parts
        /// drawn as sheet metal set it per bend
        #[arg(long, value_name = "K")]
        k_factor: Option<f64>,
        /// Flat pattern: warn when a hole's edge is nearer than this to the
        /// start of a bend. Default: the part's shop profile, else 2.5 x
        /// thickness + inside radius
        #[arg(long, value_name = "MM")]
        hole_to_bend: Option<f64>,
        /// Flat pattern of a plate without bends: the side it is drawn from,
        /// +x, -x, +y, -y, +z or -z of the part. Default +z (+y or +x if the
        /// plate stands upright)
        #[arg(long, value_name = "SIDE", allow_hyphen_values = true)]
        from: Option<String>,
    },

    /// Autoroute a board (a .loon with EcadBoard / EcadPlace) and write .kicad_pcb
    Route {
        /// Input .vcad or .loon file with a board
        input: PathBuf,
        /// Output .kicad_pcb
        output: PathBuf,
        /// Trace width (mm); default: the board's default rule
        #[arg(long)]
        width: Option<f64>,
        /// Continuous current a net carries, NET=AMPS (repeatable). Nets whose
        /// IPC-2221 width outgrows a trace are poured instead of traced.
        #[arg(long = "current", value_name = "NET=AMPS")]
        currents: Vec<String>,
        /// Allow blind and buried vias (default: through vias only - most fabs
        /// charge extra for the others on a 4-layer board)
        #[arg(long)]
        blind_vias: bool,
        /// Microvia size "DIAMETER,DRILL" (mm) for vias one dielectric deep from
        /// an outer layer - an HDI board's via-in-pad (implies --blind-vias)
        #[arg(long)]
        microvia: Option<String>,
        /// One greedy pass, no rip-up / negotiation / repair / second pass:
        /// minutes, for iterating on placement and stackup
        #[arg(long)]
        fast: bool,
        /// Router effort multiplier: scales negotiation and rip-up budgets
        #[arg(long, default_value = "1.0")]
        effort: f64,
        /// Route these nets first, before the rest (repeatable)
        #[arg(long = "priority", value_name = "NET")]
        priority: Vec<String>,
        /// Route only these nets (repeatable); the rest stay unrouted - e.g. to
        /// route a DDR bus alone and pin it before the full route. Also limits
        /// `--escape` to these nets, so other nets' stubs don't fill the channels
        #[arg(long = "only", value_name = "NET")]
        only: Vec<String>,
        /// Multi-layer BGA escape before routing, over these signal layers in
        /// order (comma list, e.g. "F.Cu,In3.Cu,In6.Cu,B.Cu"): each fine-pitch
        /// field's signal balls escape on the first layer with room, the rest
        /// drop by microvia to the next. Laid as fixed copper.
        #[arg(long)]
        escape: Option<String>,
        /// BGA fanout before routing, from a JSON spec (see `vcad fanout`):
        /// via-in-pad ball vias, ball-field webbing and power-rail regions
        #[arg(long, value_name = "SPEC.json")]
        fanout: Option<PathBuf>,
        /// Print which nets would get a synthesized copper pour, on which layer,
        /// and why - then stop without routing
        #[arg(long)]
        explain_pours: bool,
    },

    /// BGA fanout: via-in-pad ball vias (GND to its plane, plane rails to
    /// their region layer, signals to a signal layer or left to `route
    /// --escape`), ball-field webbing and Voronoi power-rail regions. Prints
    /// a summary, or with --loon the copper as a loon block.
    Fanout {
        /// Input .vcad or .loon file with a board
        input: PathBuf,
        /// Fanout spec (JSON): components, via, gnd_layer, signal_layer,
        /// plane_rails, power_layer, rail_layers, board_rails, ...
        spec: PathBuf,
        /// Print the copper as EcadViaSpan / EcadTrace / EcadPourRect lines
        #[arg(long)]
        loon: bool,
    },

    /// Import a STEP file to .vcad format
    Import {
        /// Input STEP file (.step or .stp)
        input: PathBuf,
        /// Output .vcad file
        output: PathBuf,
        /// Name for the imported part (default: derived from filename)
        #[arg(short, long)]
        name: Option<String>,
    },

    /// Import a URDF robot description file to .vcad format
    ImportUrdf {
        /// Input URDF file (.urdf or .xml)
        input: PathBuf,
        /// Output .vcad file
        output: PathBuf,
        /// Synthesize a floating (6-DOF) base when the URDF has none.
        ///
        /// Most humanoid/quadruped URDFs ship the world link and its
        /// `type="floating"` joint commented out, leaving the robot welded
        /// to the world on import. This injects them.
        #[arg(long)]
        floating_base: bool,
        /// Link to attach the floating base to (default: the tree's root).
        #[arg(long, value_name = "LINK", requires = "floating_base")]
        floating_base_link: Option<String>,
        /// Initial base height in mm for the synthesized floating base.
        /// Spawn just above the settled standing height (Booster K1: 620).
        #[arg(long, value_name = "MM")]
        spawn_height_mm: Option<f64>,
        /// Write mesh paths relative to the OUTPUT document instead of
        /// absolute — required for a document you intend to commit.
        ///
        /// The default absolute path resolves only on the machine that ran the
        /// import. Relative paths are resolved against the document's own
        /// directory when it is loaded from disk.
        #[arg(long)]
        relative_meshes: bool,
    },

    /// Recognise holes and bolt patterns in a STEP file
    ///
    /// Reads a vendor STEP, places the assembly, and reports each component's
    /// hole patterns — bolt-circle diameter, count, hole diameter, and the
    /// angle of every hole *relative to its pattern* — plus the body envelope
    /// measured from the largest coaxial cylinder rather than the bounding box.
    Features {
        /// Input STEP file (.step or .stp)
        input: PathBuf,
        /// Emit the full report as JSON instead of a text summary
        #[arg(long)]
        json: bool,
        /// Hide patterns with fewer than this many members (text output only)
        #[arg(long, default_value = "2", value_name = "N")]
        min_count: usize,
    },

    /// Render document to image
    Render {
        /// Input .vcad or .loon file (`[use]` imports resolve relative to it)
        input: PathBuf,
        /// Output image (PNG, JPEG). Same as `--out`.
        output: Option<PathBuf>,
        /// Output image (PNG, JPEG)
        #[arg(long = "out", short = 'o', conflicts_with = "output")]
        out: Option<PathBuf>,
        /// Path-trace with the app's photoreal renderer (materials, studio
        /// lights, environment, ACES tonemap) on a headless GPU device
        #[arg(long)]
        photoreal: bool,
        /// Camera preset for `--photoreal`: iso|front|side|top
        #[arg(long, requires = "photoreal")]
        preset: Option<String>,
        /// Camera for `--photoreal` as `<azimuth>,<elevation>` degrees
        #[arg(long, requires = "photoreal", conflicts_with = "preset")]
        camera: Option<String>,
        /// Image size `WxH` for `--photoreal` (default 1600x1000)
        #[arg(long, requires = "photoreal")]
        size: Option<String>,
        /// Samples per pixel for `--photoreal`
        #[arg(long, default_value_t = 128, requires = "photoreal")]
        samples: u32,
        /// Maximum light bounces for `--photoreal`
        #[arg(long, default_value_t = 6, requires = "photoreal")]
        max_depth: u32,
        /// Exposure multiplier before the tonemap (`--photoreal`)
        #[arg(long, default_value_t = 1.0, requires = "photoreal")]
        exposure: f64,
        /// Environment for `--photoreal`: `gradient` or an equirect `.hdr`
        #[arg(long, default_value = "gradient", requires = "photoreal")]
        env: String,
        /// Sampling seed for `--photoreal`
        #[arg(long, default_value_t = 0x5eed_1234, requires = "photoreal")]
        seed: u64,
        /// Trace `--photoreal` on the CPU reference integrator instead of the
        /// GPU (same BSDF; adds the denoiser)
        #[arg(long, requires = "photoreal")]
        cpu: bool,
        /// Thin-lens aperture for `--photoreal`, as a fraction of the scene
        /// radius (0 = pinhole; 0.02-0.05 is a product-shot depth of field)
        #[arg(long, default_value_t = 0.0, requires = "photoreal")]
        aperture: f64,
        /// Plane-of-focus distance in mm for `--photoreal --aperture`
        /// (default: the framed subject)
        #[arg(long, requires = "photoreal")]
        focus_dist: Option<f64>,
        /// Frame and focus `--photoreal` on this part (name or id)
        #[arg(long, requires = "photoreal")]
        focus_part: Option<String>,
        /// Light rig for `--photoreal`: studio, warm-studio or dark (no rig,
        /// faint ambient — emissive parts and glowing media light the shot)
        #[arg(long, default_value = "studio", requires = "photoreal")]
        lighting: vcad_render::photoreal::Lighting,
        /// HDR bloom for `--photoreal`: an energy-conserving glare PSF moving
        /// STRENGTH (0..1, default 0.04) of each pixel's energy into a halo
        #[arg(long, requires = "photoreal", value_name = "STRENGTH",
              num_args = 0..=1, default_missing_value = "0.04")]
        bloom: Option<f32>,
        /// Widest bloom sigma as a fraction of image height (default 0.035)
        #[arg(long, requires = "photoreal")]
        bloom_radius: Option<f32>,
        /// Tone curve for `--photoreal`: aces (default) or exp (1 - e^-x)
        #[arg(long, requires = "photoreal")]
        tonemap: Option<String>,
        /// Seamless cyclorama backdrop (floor curving into a back wall)
        #[arg(long, requires = "photoreal")]
        cyclorama: bool,
        /// Material overrides for `--photoreal`: a JSON look file keyed by
        /// material name / part label (colours, roughness, emission, oak,
        /// fabric and image textures)
        #[arg(long, requires = "photoreal", value_name = "LOOK.json")]
        look: Option<PathBuf>,
        /// Fraction of the frame the framed subject (or `--focus-part`)
        /// fills, 0..1 (default 0.6)
        #[arg(long, requires = "photoreal")]
        fill: Option<f64>,
        /// Image width in pixels
        #[arg(long, default_value = "1920")]
        width: u32,
        /// Image height in pixels
        #[arg(long, default_value = "1080")]
        height: u32,
        /// Camera azimuth angle (degrees)
        #[arg(long, default_value = "45")]
        azimuth: f64,
        /// Camera elevation angle (degrees)
        #[arg(long, default_value = "30")]
        elevation: f64,
        /// Camera distance (auto if not specified)
        #[arg(long)]
        distance: Option<f64>,
        /// Background color (hex, e.g. "1a1a2e" or "transparent")
        #[arg(long, default_value = "1a1a2e")]
        background: String,
        /// World up axis: z (kernel/CAD convention, default) or y
        #[arg(long, value_enum, default_value = "z")]
        up: UpAxisArg,
        /// Pose a jointed assembly first: `name=deg[,name=deg...]` (joint id
        /// or name; degrees, mm for sliders). Out-of-limit states are clamped
        /// with a warning; an unknown joint is an error. Repeatable.
        #[arg(long, value_name = "NAME=DEG,...")]
        pose: Vec<String>,
        /// Pose from JSON: `{"joint": deg, ...}` or a keyframe file (first
        /// key per track). Applied before `--pose`.
        #[arg(long, value_name = "POSE.json")]
        pose_file: Option<PathBuf>,
    },

    /// Apply boolean operation
    Boolean {
        /// Input .vcad or .loon file (loon requires --output)
        file: PathBuf,
        /// Operation: union, difference, intersection
        #[arg(value_enum)]
        op: BooleanOp,
        /// First part ID or name
        part_a: String,
        /// Second part ID or name
        part_b: String,
        /// Output file (default: modify in place)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Name for result part
        #[arg(long)]
        result_name: Option<String>,
    },

    /// Apply transform to part
    Transform {
        /// Input .vcad or .loon file (loon requires --output)
        file: PathBuf,
        /// Part ID or name
        part: String,
        /// Translation "x,y,z"
        #[arg(long)]
        translate: Option<String>,
        /// Rotation "rx,ry,rz" in degrees
        #[arg(long)]
        rotate: Option<String>,
        /// Scale "sx,sy,sz" or uniform "s"
        #[arg(long)]
        scale: Option<String>,
        /// Output file
        #[arg(short, long)]
        output: Option<PathBuf>,
    },

    /// Semantic diff between two .vcad files (feature-level, id-matched)
    Diff {
        /// Old .vcad file
        a: PathBuf,
        /// New .vcad file
        b: PathBuf,
        /// Emit the structured diff as JSON instead of human-readable text
        #[arg(long)]
        json: bool,
        /// Exit with code 1 when the documents differ (like `git diff --exit-code`)
        #[arg(long)]
        exit_code: bool,
    },

    /// Three-way semantic merge of .vcad files (fail-closed on conflicts)
    Merge {
        /// Common-ancestor .vcad file
        base: PathBuf,
        /// Our side
        ours: PathBuf,
        /// Their side
        theirs: PathBuf,
        /// Output path for the merged document (default: overwrite `ours`,
        /// matching git merge-driver conventions)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Emit the conflict report as JSON
        #[arg(long)]
        json: bool,
    },

    /// Display information about a .vcad (or .loon source) file
    Info {
        /// Path to the .vcad or .loon file
        file: PathBuf,
    },

    /// Evaluate a .vcad or .loon file without rendering and print a per-part
    /// JSON report: name, ok/failed + reason, posed bbox, volume, triangle
    /// count, eval time. Exits non-zero when any part failed.
    EvalJson {
        /// Path to the .vcad or .loon file
        file: PathBuf,
    },

    /// Resolve and compare variant parameter tables
    ///
    /// A design family — a full-size part and its scaled print mules — is one
    /// base table plus per-variant overlays, declared in a `.params.loon`
    /// file with `[deftable ...]` and `[defvariant ... :from ... :scale ...]`.
    /// `resolve` flattens one variant to concrete values, each carrying the
    /// source it came from; `diff` shows what two variants disagree on and
    /// whether the disagreement is an own override, an inherited value, or
    /// the envelope scale.
    Params {
        #[command(subcommand)]
        command: ParamsCommands,
    },

    /// Take a routed .pcb.json to a complete fab package plus a DRC-delta receipt
    ///
    /// Runs the whole fab-prep pipeline in one command: (optionally) calibrate
    /// the board's design rules from its own declared via classes, route or
    /// certify the remaining connections, then loop — census the violations the
    /// routing is answerable for, strip their nets, re-route through the
    /// session-probed ladder — until that number reaches zero. Prunes dangling
    /// copper, then exports Gerbers, drill, KiCad board, BOM and pick-and-place.
    ///
    /// The receipt reports route-attributable violations against the SAME board
    /// stripped of all routing, because absolute zero is not achievable on an
    /// imported fixture. If the loop does not converge, the offenders are
    /// reported, no fabrication files are written, and the exit code is 1.
    ///
    /// Unlike `vcad route`, fab-prep doesn't protect hand-laid copper yet: it
    /// can still remove or re-route it.
    FabPrep {
        /// Routed board (.pcb.json)
        input: PathBuf,
        /// Output directory (default: <input>-fab next to the input)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Derive and apply design-rule calibration from the board's own
        /// declared via classes and pre-existing holes. OFF by default:
        /// silently relaxing DRC rules to make a board pass is a footgun.
        /// Every change is logged with its derivation in the receipt.
        #[arg(long)]
        calibrate_rules: bool,
        /// Skip the opening verdict pass (take the board as fully routed)
        #[arg(long)]
        skip_routing: bool,
        /// Keep copper that reaches no pad or pour of its net
        #[arg(long)]
        skip_prune: bool,
        /// Skip the board SVG (the slowest optional artifact on a dense board)
        #[arg(long)]
        skip_svg: bool,
        /// Maximum strip-and-re-route rounds
        #[arg(long, default_value = "8")]
        max_rounds: usize,
        /// Per-cluster search budget (node expansions) for the complete router
        #[arg(long, default_value = "5000000")]
        budget: usize,
        /// Maximum connections coalesced into one joint search window
        #[arg(long, default_value = "6")]
        max_cluster: usize,
        /// Write the receipt and board only — never fabrication files
        #[arg(long)]
        report_only: bool,
        /// Accept a DRC rule's route-attributable violations instead of fixing
        /// them (repeatable, e.g. --accept MinTraceWidth). The violations are
        /// still counted and listed in the receipt and the waiver is named in
        /// FAB_NOTES.md — it stops blocking the verdict, it does not hide
        /// anything. An unrecognised rule name refuses the run.
        #[arg(long = "accept", value_name = "RULE")]
        accept: Vec<String>,
        /// Ship a board that is geometrically clean but NOT fully connected
        /// (nets still unconnected/islanded). OFF by default: such a run fails
        /// closed. The opt-in is logged in the receipt and FAB_NOTES.md is
        /// headed "NOT FULLY ROUTED".
        #[arg(long)]
        allow_incomplete: bool,
        /// Let the router emit blind/buried (layer-pair) vias. OFF by default:
        /// standard 2/4-layer processes drill through vias only. A board that
        /// already carries blind/buried/micro vias keeps that process anyway.
        #[arg(long)]
        allow_blind_vias: bool,
    },

    /// Run a physics simulation on a robot assembly (.vcad or .urdf)
    Simulate {
        /// Input file (.vcad, .loon, or .urdf). URDFs are imported in-memory.
        input: PathBuf,
        /// Number of simulation steps to run
        #[arg(long, default_value = "240")]
        steps: u32,
        /// Simulation timestep in seconds. Default is 1/240 s — the
        /// standard 240 Hz timestep used by phyz / Rapier / Bullet for
        /// stable rigid-body integration.
        #[arg(long, default_value_t = 1.0 / 240.0)]
        dt: f64,
        /// Print joint states every N steps (0 = only summary)
        #[arg(long, default_value = "60")]
        log_every: u32,
        /// Search root for `package://NAME/...` URI resolution. Repeat for
        /// multiple roots. Each root is expected to contain `NAME/`
        /// subdirectories (the standard ROS package layout).
        #[arg(long = "package-root", value_name = "DIR")]
        package_roots: Vec<PathBuf>,
        /// Synthesize a floating (6-DOF) base when a .urdf input has none.
        /// Without it the root link is grounded and the robot is welded to
        /// the world — it can neither walk nor fall.
        #[arg(long)]
        floating_base: bool,
        /// Link to attach the floating base to (default: the tree's root).
        #[arg(long, value_name = "LINK", requires = "floating_base")]
        floating_base_link: Option<String>,
        /// Initial base height in mm for `--floating-base`.
        #[arg(long, value_name = "MM")]
        spawn_height_mm: Option<f64>,
    },

    /// Slice a .vcad file for 3D printing
    Slice {
        /// Input .vcad or .loon file
        input: PathBuf,
        /// Output file (.gcode or .3mf)
        #[arg(short, long)]
        output: PathBuf,
        /// Printer profile
        #[arg(long, default_value = "generic")]
        profile: String,
        /// Layer height (mm)
        #[arg(long)]
        layer_height: Option<f64>,
        /// Wall count
        #[arg(long)]
        wall_count: Option<u32>,
        /// Infill density (0-100)
        #[arg(long)]
        infill: Option<u32>,
        /// Enable support
        #[arg(long)]
        support: bool,
        /// Print temperature (°C)
        #[arg(long)]
        print_temp: Option<u32>,
        /// Bed temperature (°C)
        #[arg(long)]
        bed_temp: Option<u32>,
        /// Use smart defaults from BRep analysis
        #[arg(long)]
        smart: bool,
        /// Print reasoning for smart defaults
        #[arg(long)]
        explain: bool,
        /// Write the file even if the surface of a part isn't closed
        #[arg(long)]
        allow_open: bool,
    },

    /// Lint an EXPORTED mesh for FDM printability, in a chosen orientation
    ///
    /// Printability is a property of the shipped file, not of the model that
    /// produced it: a shell can pass its author's analytic profile check while
    /// the discretised STL carries 0.05 mm cracks. So this reads triangles and
    /// casts rays at them, reporting floating regions and mid-air islands,
    /// interior cracks, the overhang census, bridge spans with lengths, min
    /// wall against the nozzle, and a manifold + closed-sections summary.
    ///
    /// Exit code is 0 when clean and 1 when anything failed, so it gates CI.
    /// Run a named DFM ruleset over an STL (e.g. the hobby 3-axis mill rules)
    Dfm {
        /// Mesh to check (.stl, binary or ASCII)
        input: PathBuf,
        /// Ruleset / process name: hobby-3axis-mill, cnc_3axis, fdm, …
        #[arg(long, default_value = "hobby-3axis-mill")]
        ruleset: String,
        /// TOML rule pack overriding the bundled one (same schema as vcad-kernel-dfm's rules/*.toml)
        #[arg(long)]
        pack: Option<PathBuf>,
        /// Emit the full report as JSON instead of the summary
        #[arg(long)]
        json: bool,
    },
    Check {
        /// Mesh to check (.stl, binary or ASCII)
        input: PathBuf,
        /// Which model axis points up on the plate: z, -z, x, -x, y, -y
        #[arg(long, default_value = "z")]
        orientation: String,
        /// Nozzle width in mm — nothing thinner can be extruded
        #[arg(long, default_value = "0.4")]
        nozzle: f64,
        /// Longest unsupported span accepted without support material, mm
        #[arg(long, default_value = "4")]
        max_bridge: f64,
        /// Material gaps below this are cracks, not channels. Never waived.
        #[arg(long, default_value = "0.15")]
        crack_threshold: f64,
        /// Self-support limit in degrees from vertical
        #[arg(long, default_value = "45")]
        max_overhang: f64,
        /// Fail on the overhang census instead of warning
        #[arg(long)]
        strict_overhangs: bool,
        /// Distance between raycast columns, mm (default: the nozzle width)
        #[arg(long)]
        pitch: Option<f64>,
        /// Section sampling pitch in mm
        #[arg(long, default_value = "0.4")]
        section_step: f64,
        /// Accept unsupported spans in a height range, e.g. `--allow-bridge
        /// 1.75:2.65`. Repeatable. Documented bridges only — a crack is never
        /// waived by this.
        #[arg(long = "allow-bridge", value_name = "Z0:Z1")]
        allow_bridge: Vec<String>,
        /// Emit the report as JSON
        #[arg(long)]
        json: bool,
    },

    /// Talk to a Bambu printer on the LAN (LAN Only + Developer Mode):
    /// discover, status, camera-snapshot, upload-test. `print` refuses
    /// without --confirm-print and a passing printcheck + file/printer match.
    /// Part → P1S: centre on the plate, slice with vcad-slicer, safe
    /// start/end, lint, printcheck, write .gcode.3mf, then DRY-RUN the
    /// print gates against the printer. Sends only with --confirm-print.
    #[cfg(feature = "printer")]
    Print {
        /// Part: .stl, .vcad or .loon
        input: PathBuf,
        /// Printer name from printers.toml (optional with one printer)
        #[arg(long)]
        printer: Option<String>,
        /// Filament preset: pla or petg
        #[arg(long, default_value = "pla")]
        profile: String,
        /// Output .gcode.3mf (default: next to the input)
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Write a 3MF even if the surface of a part isn't closed
        #[arg(long)]
        allow_open: bool,
        /// Don't contact the printer; file checks only
        #[arg(long)]
        offline: bool,
        /// Actually upload and START the print. Without it this is a dry run.
        #[arg(long)]
        confirm_print: bool,
    },

    #[cfg(feature = "printer")]
    Printer {
        #[command(subcommand)]
        command: printer_cmd::PrinterCommands,
    },

    /// Run vcad's MCP server for AI agents (stdio by default)
    ///
    /// Attaches to a running vcad.app (`~/.vcad/vcad.sock`) when one is
    /// listening, otherwise runs the same core headless. Register it with an
    /// agent as `{"command": "vcad", "args": ["mcp"]}`.
    Mcp {
        /// Never attach to a running app; run the headless core
        #[arg(long)]
        headless: bool,
        /// App socket to attach to (default ~/.vcad/vcad.sock, or $VCAD_MCP_SOCKET)
        #[arg(long)]
        socket: Option<PathBuf>,
        /// Serve HTTP on a loopback address instead of stdio, e.g. 127.0.0.1:7979
        #[arg(long)]
        http: Option<std::net::SocketAddr>,
        /// Serve on this unix socket instead of stdio
        #[arg(long)]
        serve_socket: Option<PathBuf>,
        /// Native tools only: don't proxy unported tools to the node server
        #[arg(long)]
        no_proxy: bool,
        /// Session directory (default ~/.vcad/mcp-sessions)
        #[arg(long)]
        session_dir: Option<PathBuf>,
    },

    /// Start the print relay server for web app → printer communication
    #[cfg(feature = "print-server")]
    PrintServer {
        /// Port to listen on
        #[arg(long, default_value = "7878")]
        port: u16,
    },

    /// Run a probe suite: material/void and clearance assertions against a
    /// posed assembly, with a nonzero exit code on any failure.
    ///
    /// The suite is a JSON file listing named parts (mesh + pose) and the
    /// assertions made against them; mesh paths resolve relative to it. See
    /// `vcad_kernel_tessellate::probe` for the schema.
    Probe {
        /// Path to the probe suite JSON.
        file: PathBuf,

        /// Print only the failures and the tally.
        #[arg(long)]
        quiet: bool,
    },

    /// Sweep each revolute joint over its limits (others at zero) and report
    /// the first angle each way where the moving subtree's overlap with the
    /// rest of the assembly grows past its zero-pose overlap, plus which
    /// part pairs collide. Exits 1 when any swept side collides before its
    /// limit.
    CheckJointRange {
        /// Input .vcad or .loon assembly
        input: PathBuf,
        /// Joints to sweep (id or name, comma-separated); default: every
        /// revolute joint
        #[arg(long, value_delimiter = ',')]
        joints: Vec<String>,
        /// Sweep increment, degrees
        #[arg(long, default_value = "5")]
        step: f64,
        /// New overlap past the zero pose that counts as a collision, mm³
        #[arg(long, default_value = "200")]
        threshold: f64,
        /// Overlap-measurement column pitch, mm
        #[arg(long, default_value = "1")]
        resolution: f64,
        /// Check only against the joint's own kinematic chain (geometry
        /// moved by no joint or only by this joint's ancestors), ignoring
        /// other limbs
        #[arg(long)]
        chain: bool,
        /// Emit the report as JSON
        #[arg(long)]
        json: bool,
    },
}

#[derive(Subcommand)]
enum ParamsCommands {
    /// Flatten one variant to a resolved table (JSON on stdout)
    Resolve {
        /// Variant (or base table) name
        variant: String,
        /// Parameter-table file (default: `params.loon` in the working
        /// directory, or $VCAD_PARAMS)
        #[arg(short, long)]
        file: Option<PathBuf>,
        /// Print an aligned table instead of JSON
        #[arg(long)]
        table: bool,
    },

    /// Show what differs between two variants, and why
    Diff {
        /// Left variant
        a: String,
        /// Right variant
        b: String,
        /// Parameter-table file (default: `params.loon` in the working
        /// directory, or $VCAD_PARAMS)
        #[arg(short, long)]
        file: Option<PathBuf>,
        /// Emit JSON instead of the human-readable rendering
        #[arg(long)]
        json: bool,
        /// Exit 1 when the variants differ (for CI gates)
        #[arg(long)]
        exit_code: bool,
    },

    /// List the tables and variants a parameter-table file declares
    List {
        /// Parameter-table file (default: `params.loon` in the working
        /// directory, or $VCAD_PARAMS)
        #[arg(short, long)]
        file: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum BooleanOp {
    Union,
    Difference,
    Intersection,
}

/// World up axis for `vcad render`.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum UpAxisArg {
    /// +Z up — matches the kernel, loon semantics and the docs.
    Z,
    /// +Y up — for meshes authored in a Y-up (graphics) frame.
    Y,
}

impl From<UpAxisArg> for crate::render::UpAxis {
    fn from(a: UpAxisArg) -> Self {
        match a {
            UpAxisArg::Z => crate::render::UpAxis::Z,
            UpAxisArg::Y => crate::render::UpAxis::Y,
        }
    }
}

fn main() -> Result<()> {
    rustls::crypto::ring::default_provider()
        .install_default()
        .expect("rustls CryptoProvider already installed");
    let _otel = telemetry::init();
    vcad_i18n::init(&vcad_i18n::Locale::from_env());
    let cli = Cli::parse();
    if cli.no_cache {
        // One switch for every evaluation below, however deep; the cache
        // reads this at construction (`DiskMeshCache::from_env`).
        std::env::set_var("VCAD_CACHE", "0");
    }

    vcad_kernel::vcad_kernel_booleans::recut_log::set_verbose(cli.verbose);
    if cli.timings {
        vcad_eval::timings::set_enabled(true);
    }
    let set = cli
        .set
        .iter()
        .map(|s| vcad_loon::overrides::parse_override(s).map_err(|e| anyhow::anyhow!(e)))
        .collect::<Result<Vec<_>>>()?;
    let set_given = !set.is_empty();
    let _ = LOON_SET.set(set);
    let mut result = run_command(cli);
    if result.is_ok() && set_given && !LOON_SET_USED.load(std::sync::atomic::Ordering::Relaxed) {
        result = Err(anyhow::anyhow!(
            "--set was given but this command evaluated no .loon input to apply it to"
        ));
    }
    if let Some(line) = vcad_kernel::vcad_kernel_booleans::recut_log::take_summary() {
        eprintln!("{line}");
    }
    if let Some(report) = vcad_eval::timings::report(15) {
        eprintln!("{report}");
    }
    result
}

fn run_command(cli: Cli) -> Result<()> {
    match cli.command {
        Some(Commands::Tui { file }) => {
            app::run_tui(file)?;
        }
        Some(Commands::Repl { file }) => {
            repl::run_repl(file)?;
        }
        Some(Commands::New { file, template }) => {
            create_new(&file, &template)?;
        }
        Some(Commands::Export {
            input,
            output,
            strict_brep,
            allow_open,
            pose,
            pose_file,
            part,
            k_factor,
            hole_to_bend,
            from,
        }) => {
            let pose = cli_pose(&pose, pose_file.as_deref())?;
            let flat = sheet_dxf::FlatOptions {
                part,
                k_factor,
                hole_to_bend,
                from,
            };
            let rules = ExportRules {
                strict_brep,
                allow_open,
            };
            export_file(&input, &output, rules, &pose, &flat)?;
        }
        Some(Commands::Route {
            input,
            output,
            width,
            currents,
            explain_pours,
            blind_vias,
            microvia,
            fast,
            effort,
            priority,
            only,
            escape,
            fanout,
        }) => {
            route_file(
                &input,
                &output,
                width,
                &currents,
                explain_pours,
                blind_vias,
                microvia.as_deref(),
                fast,
                effort,
                priority,
                only,
                escape.as_deref(),
                fanout.as_deref(),
            )?;
        }
        Some(Commands::Fanout { input, spec, loon }) => {
            fanout_file(&input, &spec, loon)?;
        }
        Some(Commands::Import {
            input,
            output,
            name,
        }) => {
            import_step(&input, &output, name)?;
        }
        Some(Commands::ImportUrdf {
            input,
            output,
            floating_base,
            floating_base_link,
            spawn_height_mm,
            relative_meshes,
        }) => {
            import_urdf(
                &input,
                &output,
                FloatingBase {
                    enabled: floating_base,
                    link: floating_base_link,
                    spawn_height_mm,
                },
                relative_meshes,
            )?;
        }
        Some(Commands::Features {
            input,
            json,
            min_count,
        }) => {
            recognize_features(&input, json, min_count)?;
        }
        Some(Commands::Render {
            input,
            output,
            out,
            photoreal,
            preset,
            camera,
            size,
            samples,
            max_depth,
            exposure,
            env,
            seed,
            cpu,
            aperture,
            focus_dist,
            focus_part,
            lighting,
            bloom,
            bloom_radius,
            tonemap,
            cyclorama,
            look,
            fill,
            width,
            height,
            azimuth,
            elevation,
            distance,
            background,
            up,
            pose,
            pose_file,
        }) => {
            let pose = cli_pose(&pose, pose_file.as_deref())?;
            let output = output
                .or(out)
                .ok_or_else(|| anyhow::anyhow!("render: give an output path (or --out)"))?;
            if photoreal {
                let (width, height) = match size.as_deref() {
                    Some(s) => photoreal::parse_size(s)?,
                    None => (1600, 1000),
                };
                let req = photoreal::PhotorealRequest {
                    width,
                    height,
                    view: photoreal::resolve_view(preset.as_deref(), camera.as_deref())?,
                    samples,
                    max_depth,
                    exposure,
                    env,
                    seed,
                    cpu,
                    aperture,
                    focus_dist,
                    focus_part,
                    lighting,
                    cyclorama,
                    fill,
                    look: look
                        .as_deref()
                        .map(vcad_render::look::Look::load)
                        .transpose()
                        .map_err(|e| anyhow::anyhow!(e))?
                        .map(std::sync::Arc::new),
                    glow: vcad_render::glow::Glow::from_args(
                        bloom,
                        bloom_radius,
                        tonemap.as_deref(),
                    )
                    .map_err(|e| anyhow::anyhow!(e))?,
                };
                let doc = load_posed_document(&input, &pose)?;
                return photoreal::render_document(&doc, &output, &req);
            }
            render_to_image(
                &input,
                &output,
                width,
                height,
                azimuth,
                elevation,
                distance,
                &background,
                up.into(),
                &pose,
            )?;
        }
        Some(Commands::Boolean {
            file,
            op,
            part_a,
            part_b,
            output,
            result_name,
        }) => {
            apply_boolean(&file, op, &part_a, &part_b, output.as_ref(), result_name)?;
        }
        Some(Commands::Transform {
            file,
            part,
            translate,
            rotate,
            scale,
            output,
        }) => {
            apply_transform(&file, &part, translate, rotate, scale, output.as_ref())?;
        }
        Some(Commands::Diff {
            a,
            b,
            json,
            exit_code,
        }) => {
            run_diff(&a, &b, json, exit_code)?;
        }
        Some(Commands::Merge {
            base,
            ours,
            theirs,
            output,
            json,
        }) => {
            run_merge(&base, &ours, &theirs, output.as_deref(), json)?;
        }
        Some(Commands::Info { file }) => {
            show_info(&file)?;
        }
        Some(Commands::EvalJson { file }) => {
            run_eval_json(&file)?;
        }
        Some(Commands::Kit {
            spec,
            output,
            allow_open,
        }) => {
            kit::run(&kit::KitArgs {
                spec,
                output,
                allow_open,
            })?;
        }
        Some(Commands::Params { command }) => {
            run_params(command)?;
        }
        Some(Commands::FabPrep {
            input,
            output,
            calibrate_rules,
            skip_routing,
            skip_prune,
            skip_svg,
            max_rounds,
            budget,
            max_cluster,
            report_only,
            accept,
            allow_incomplete,
            allow_blind_vias,
        }) => {
            let output = output.unwrap_or_else(|| fabprep::default_output_dir(&input));
            let converged = fabprep::run(&fabprep::FabPrepArgs {
                input,
                output,
                calibrate_rules,
                skip_routing,
                skip_prune,
                skip_svg,
                max_rounds,
                budget,
                max_cluster,
                report_only,
                accept,
                allow_incomplete,
                allow_blind_vias,
            })?;
            // Fail closed: a board that did not converge must not look like a
            // successful run to a script or a CI step.
            if !converged {
                std::process::exit(1);
            }
        }
        Some(Commands::Simulate {
            input,
            steps,
            dt,
            log_every,
            package_roots,
            floating_base,
            floating_base_link,
            spawn_height_mm,
        }) => {
            simulate_file(
                &input,
                steps,
                dt,
                log_every,
                &package_roots,
                FloatingBase {
                    enabled: floating_base,
                    link: floating_base_link,
                    spawn_height_mm,
                },
            )?;
        }
        Some(Commands::Slice {
            input,
            output,
            profile,
            layer_height,
            wall_count,
            infill,
            support,
            print_temp,
            bed_temp,
            smart,
            explain,
            allow_open,
        }) => {
            slice_file(
                &input,
                &output,
                &profile,
                layer_height,
                wall_count,
                infill,
                support,
                print_temp,
                bed_temp,
                smart,
                explain,
                ExportRules {
                    allow_open,
                    ..Default::default()
                },
            )?;
        }
        Some(Commands::Dfm {
            input,
            ruleset,
            pack,
            json,
        }) => {
            run_dfm_ruleset(&input, &ruleset, pack.as_deref(), json)?;
        }
        Some(Commands::CheckJointRange {
            input,
            joints,
            step,
            threshold,
            resolution,
            chain,
            json,
        }) => {
            let doc = load_doc(&input)?;
            let opts = vcad_kernel_assembly::JointRangeOptions {
                step_deg: step,
                threshold_mm3: threshold,
                resolution_mm: resolution,
                joints,
                scope: if chain {
                    vcad_kernel_assembly::RangeScope::Chain
                } else {
                    vcad_kernel_assembly::RangeScope::All
                },
                ..Default::default()
            };
            let ranges = vcad_kernel_assembly::check_joint_range(&doc, &opts)
                .map_err(|e| anyhow::anyhow!("{e}"))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&ranges)?);
            } else {
                for r in &ranges {
                    println!("{}", r.summary());
                }
            }
            if ranges
                .iter()
                .any(|r| !r.negative.is_free() || !r.positive.is_free())
            {
                std::process::exit(1);
            }
        }
        Some(Commands::Check {
            input,
            orientation,
            nozzle,
            max_bridge,
            crack_threshold,
            max_overhang,
            strict_overhangs,
            pitch,
            section_step,
            allow_bridge,
            json,
        }) => {
            run_check(
                &input,
                &orientation,
                nozzle,
                max_bridge,
                crack_threshold,
                max_overhang,
                strict_overhangs,
                pitch,
                section_step,
                &allow_bridge,
                json,
            )?;
        }
        #[cfg(feature = "printer")]
        Some(Commands::Print {
            input,
            printer,
            profile,
            output,
            offline,
            confirm_print,
            allow_open,
        }) => {
            run_print_command(
                &input,
                printer.as_deref(),
                &profile,
                output,
                offline,
                confirm_print,
                ExportRules {
                    allow_open,
                    ..Default::default()
                },
            )?;
        }
        #[cfg(feature = "printer")]
        Some(Commands::Printer { command }) => {
            printer_cmd::run(command)?;
        }
        #[cfg(feature = "print-server")]
        Some(Commands::PrintServer { port }) => {
            let rt = tokio::runtime::Runtime::new()?;
            rt.block_on(print_server::start_server(port))?;
        }
        Some(Commands::Mcp {
            headless,
            socket,
            http,
            serve_socket,
            no_proxy,
            session_dir,
        }) => {
            vcad_mcp::cli::run(vcad_mcp::cli::McpOptions {
                http,
                serve_socket,
                headless,
                socket,
                no_proxy,
                session_dir,
            })?;
        }
        Some(Commands::Probe { file, quiet }) => {
            run_probe(&file, quiet)?;
        }
        None => {
            // Default to TUI with no file
            app::run_tui(None)?;
        }
    }

    Ok(())
}

/// `vcad probe` — run a probe suite and gate CI on the result.
///
/// Exits with status 1 when any assertion fails, so a suite can sit in a
/// build pipeline the way rana ran `probe-60c.py` by hand.
fn run_probe(file: &std::path::Path, quiet: bool) -> Result<()> {
    let report =
        vcad_kernel_tessellate::run_probe_file(file).map_err(|e| anyhow::anyhow!("{e}"))?;
    for outcome in &report.outcomes {
        if quiet && outcome.passed {
            continue;
        }
        println!(
            "  {} {}: {}",
            if outcome.passed { "PASS" } else { "FAIL" },
            outcome.name,
            outcome.detail
        );
    }
    println!(
        "{} passed, {} failed, {} total",
        report.passed(),
        report.failed(),
        report.outcomes.len()
    );
    if !report.ok() {
        std::process::exit(1);
    }
    Ok(())
}

/// Does this path name loon source rather than `.vcad` IR? Loon inputs are
/// evaluated on the way in, so the CLI works on source, not build artifacts.
fn is_loon(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()) == Some("loon")
}

/// `--set NAME=VALUE` overrides, parsed once in `main`.
static LOON_SET: std::sync::OnceLock<Vec<(String, String)>> = std::sync::OnceLock::new();
/// Whether any `.loon` input consumed [`LOON_SET`] — `--set` with nothing to
/// apply to is an error, never a silent no-op.
static LOON_SET_USED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn loon_set() -> &'static [(String, String)] {
    LOON_SET.get().map_or(&[], Vec::as_slice)
}

/// Refuse `--set` for an input that is not `.loon` source.
fn reject_set_for(path: &std::path::Path) -> Result<()> {
    if loon_set().is_empty() {
        return Ok(());
    }
    anyhow::bail!(
        "--set applies to .loon inputs only; {} is not loon source",
        path.display()
    )
}

/// Evaluate a `.loon` file to a document, resolving `[use ...]` module
/// imports against the file's own directory and applying `--set`.
fn eval_loon(path: &std::path::Path) -> Result<vcad_ir::Document> {
    LOON_SET_USED.store(true, std::sync::atomic::Ordering::Relaxed);
    vcad_loon::eval_vcad_file_with(path, loon_set()).map_err(|e| anyhow::anyhow!("{e}"))
}

/// `vcad eval-json`: the same report as `vcad-render --eval-json`, with
/// `.loon` source evaluated first.
fn run_eval_json(path: &std::path::Path) -> Result<()> {
    let doc = load_doc(path)?;
    let raw = serde_json::to_string(&doc)?;
    let report = vcad_render::report::eval_report(&raw).map_err(|e| anyhow::anyhow!("{e}"))?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    vcad_render::report::warn_wrong_geometry(&report.parts);
    if report.parts_failed > 0 {
        anyhow::bail!(
            "{} of {} part(s) failed to evaluate or came out empty",
            report.parts_failed,
            report.parts_total
        );
    }
    Ok(())
}

fn load_doc(path: &std::path::Path) -> Result<vcad_ir::Document> {
    if is_loon(path) {
        return eval_loon(path);
    }
    reject_set_for(path)?;
    let json = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("cannot read {}: {e}", path.display()))?;
    let mut doc = vcad_ir::Document::from_json(&json)
        .map_err(|e| anyhow::anyhow!("cannot parse {}: {e}", path.display()))?;
    // Mesh references are opened verbatim during evaluation, so a document
    // written with `import-urdf --relative-meshes` — the mode that makes a
    // document committable — resolves only when the CLI happens to be run
    // from the right directory, and otherwise silently evaluates to nothing.
    // Anchor them to the document's own location now that it is known.
    if let Some(dir) = path.parent() {
        vcad_eval::resolve_mesh_paths(&mut doc, dir);
    }
    Ok(doc)
}

fn run_diff(a: &std::path::Path, b: &std::path::Path, json: bool, exit_code: bool) -> Result<()> {
    let doc_a = load_doc(a)?;
    let doc_b = load_doc(b)?;
    let d = vcad_diff::diff(&doc_a, &doc_b)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&d)?);
    } else {
        print!("{}", vcad_diff::render_human(&d));
    }
    if exit_code && !d.is_empty() {
        std::process::exit(1);
    }
    Ok(())
}

fn run_merge(
    base: &std::path::Path,
    ours: &std::path::Path,
    theirs: &std::path::Path,
    output: Option<&std::path::Path>,
    json: bool,
) -> Result<()> {
    let doc_base = load_doc(base)?;
    let doc_ours = load_doc(ours)?;
    let doc_theirs = load_doc(theirs)?;
    match vcad_diff::merge(&doc_base, &doc_ours, &doc_theirs)? {
        vcad_diff::MergeResult::Merged(merged) => {
            let out = output.unwrap_or(ours);
            std::fs::write(out, merged.to_json()?)?;
            println!("merged cleanly \u{2192} {}", out.display());
            Ok(())
        }
        vcad_diff::MergeResult::Conflicts(conflicts) => {
            if json {
                eprintln!("{}", serde_json::to_string_pretty(&conflicts)?);
            } else {
                eprint!("{}", vcad_diff::render_conflicts(&conflicts));
            }
            std::process::exit(1);
        }
    }
}

/// `--pose-file` then `--pose`, in order — later entries win. Same parsing
/// as vcad-render's flags of the same names.
fn cli_pose(specs: &[String], file: Option<&std::path::Path>) -> Result<Vec<(String, f64)>> {
    let mut pose = Vec::new();
    if let Some(path) = file {
        let json = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("read {}: {e}", path.display()))?;
        pose.extend(
            vcad_render::pose::parse_pose_json(&json)
                .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?,
        );
    }
    for spec in specs {
        pose.extend(vcad_render::pose::parse_pose_spec(spec).map_err(|e| anyhow::anyhow!(e))?);
    }
    Ok(pose)
}

/// Load a document and apply a pose to its joints (no-op for an empty pose).
fn load_posed_document(input: &PathBuf, pose: &[(String, f64)]) -> Result<vcad_ir::Document> {
    let mut doc = load_vcad_document(input)?;
    if !pose.is_empty() {
        for w in vcad_render::pose::pose_document(&mut doc, pose).map_err(|e| anyhow::anyhow!(e))? {
            eprintln!("warning: {w}");
        }
    }
    Ok(doc)
}

/// What an export refuses.
#[derive(Debug, Clone, Copy, Default)]
struct ExportRules {
    /// Refuse a STEP with facets or an open shell (`--strict-brep`).
    strict_brep: bool,
    /// Write a part whose surface isn't closed (`--allow-open`).
    allow_open: bool,
}

impl ExportRules {
    /// Stop on open parts, or name them on stderr when they are allowed.
    fn check_open(self, open: &[vcad_eval::closed::OpenPart]) -> Result<()> {
        if self.allow_open {
            for part in open {
                eprintln!("warning: the surface isn't closed: {part}");
            }
            return Ok(());
        }
        vcad_eval::closed::refuse_open(open)
            .map_err(|e| anyhow::anyhow!("{e}\n--allow-open writes the file anyway"))
    }
}

/// Every mesh of a document, for a format that needs closed parts.
fn checked_meshes(
    doc: &vcad_ir::Document,
    rules: ExportRules,
) -> Result<Vec<crate::app::EvaluatedMesh>> {
    let scene = crate::app::evaluate_scene(doc)?;
    vcad_eval::checked::refuse_uneven_scale(doc, &scene).map_err(anyhow::Error::msg)?;
    rules.check_open(&vcad_eval::closed::open_scene_parts(doc, &scene))?;
    for film in vcad_eval::film::scene_films(doc, &scene) {
        eprintln!("warning: {film}");
    }
    Ok(crate::app::scene_meshes(doc, scene))
}

fn export_file(
    input: &PathBuf,
    output: &PathBuf,
    rules: ExportRules,
    pose: &[(String, f64)],
    flat: &sheet_dxf::FlatOptions,
) -> Result<()> {
    use std::fs;

    let ext = output.extension().and_then(|e| e.to_str()).unwrap_or("");
    let dxf = ext.eq_ignore_ascii_case("dxf");
    if !dxf {
        flat.refuse_for(ext)?;
    }
    let doc = load_posed_document(input, pose)?;
    if dxf {
        return sheet_dxf::export_dxf(&doc, output, flat);
    }

    // The evaluated document itself: what `vcad-render` (which does not read
    // `.loon`) and the app consume. Assemblies, joints and a `--pose` survive.
    if ext.eq_ignore_ascii_case("vcad") {
        let json = vcad_eval::timings::stage("serialize document", || doc.to_json())?;
        vcad_eval::timings::stage("write output", || fs::write(output, json))?;
        println!("Exported document to {}", output.display());
        return Ok(());
    }
    if ext.eq_ignore_ascii_case("loon") {
        return export_loon(&doc, output);
    }
    // Board: footprints, nets, pours (unrouted). `vcad route` routes it.
    if ext.eq_ignore_ascii_case("kicad_pcb") {
        let pcb = doc
            .pcb
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("{} has no board (EcadBoard)", input.display()))?;
        refuse_mcp_board(input, pcb)?;
        fs::write(
            output,
            stamp_board(&vcad_ecad_symbols::write_kicad_pcb_for_project(pcb)),
        )?;
        for c in empty_net_classes(pcb) {
            eprintln!("warning: net class {c} has no nets");
        }
        write_board_project(output, input, pcb)?;
        println!(
            "Exported board ({} footprints, {} nets) to {}",
            pcb.footprints.len(),
            pcb.nets.len(),
            output.display()
        );
        return Ok(());
    }
    // Schematic: no mesh evaluation - a circuit-only loon file has no geometry.
    if ext.eq_ignore_ascii_case("kicad_sch") {
        let sheet = doc
            .schematic
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("{} has no schematic", input.display()))?;
        // Count the flattened design (hierarchical sheets elaborated).
        let flat = vcad_ecad_symbols::flatten_schematic(sheet);
        fs::write(output, vcad_ecad_symbols::write_kicad_sch(sheet))?;
        let nets = flat.nets.as_ref().map_or(0, |n| n.len());
        println!(
            "Exported schematic ({} parts, {} nets) to {}",
            flat.components.len(),
            nets,
            output.display()
        );
        return Ok(());
    }

    // Evaluate document to get meshes (not needed for loon)
    let meshes = if ext.eq_ignore_ascii_case("stl") {
        checked_meshes(&doc, rules)?
    } else {
        crate::app::evaluate_document(&doc)?
    };
    // Fail closed: every root failing (warned above) must not leave an empty
    // file and exit 0 — that reads as a successful export of nothing.
    if meshes.iter().all(|m| m.indices.is_empty()) {
        anyhow::bail!("{} produced no geometry; nothing exported", input.display());
    }

    match ext.to_lowercase().as_str() {
        "stl" => {
            // Combine all meshes and export as STL
            let mut combined_verts = Vec::new();
            let mut combined_idxs = Vec::new();
            for mesh in &meshes {
                let base_idx = (combined_verts.len() / 3) as u32;
                combined_verts.extend_from_slice(&mesh.vertices);
                for idx in &mesh.indices {
                    combined_idxs.push(idx + base_idx);
                }
            }
            warn_floating_floors(&combined_verts, &combined_idxs);
            let stl_bytes = export_stl_bytes(&combined_verts, &combined_idxs)?;
            fs::write(output, stl_bytes)?;
            println!("Exported STL to {}", output.display());
        }
        "glb" => {
            let count = write_glb(&doc, output)?;
            println!(
                "Exported GLB ({count} mesh{}) to {}",
                if count == 1 { "" } else { "es" },
                output.display()
            );
        }
        "step" | "stp" => {
            export_step(&doc, output, rules)?;
        }
        "urdf" => {
            export_urdf(&doc, output)?;
        }
        _ => {
            anyhow::bail!("Unknown output format: {}", ext);
        }
    }

    Ok(())
}

/// Route every net of a document's board with vcad's autorouter and write KiCad.
/// Multi-layer escape for every dense pin field (see `--escape`): signal balls
/// of nets that have somewhere to go and no hand-laid via yet. Adds the escape
/// copper to `pcb` as Manual (never ripped) and returns (traces, vias) added.
fn plan_bga_escapes(
    pcb: &mut vcad_ir::ecad::Pcb,
    layers: &[vcad_ir::ecad::PcbLayer],
    via: Option<(f64, f64)>,
    width: f64,
    only: &[String],
) -> (usize, usize) {
    use vcad_ecad_pcb::router::escape;
    use vcad_ir::ecad::{CopperSource, Trace, Via};
    let copper: Vec<vcad_ir::ecad::PcbLayer> = pcb
        .stackup
        .layers
        .iter()
        .map(|l| l.layer)
        .filter(|l| l.is_copper())
        .collect();
    let idx = |l: vcad_ir::ecad::PcbLayer| copper.iter().position(|&c| c == l).unwrap_or(0);
    let planes: std::collections::BTreeSet<String> =
        pcb.zones.iter().map(|z| z.net.clone()).collect();
    let mut pads_of: std::collections::HashMap<String, usize> = Default::default();
    for f in &pcb.footprints {
        for p in &f.pads {
            if let Some(n) = &p.net {
                *pads_of.entry(n.clone()).or_default() += 1;
            }
        }
    }
    let (n0t, n0v) = (pcb.traces.len(), pcb.vias.len());
    // Paired escape: a net escaping two fields (SoC <-> DRAM) should leave
    // both on the same layer, or every connection needs a layer change in the
    // congested gap between them. Smaller fields go first and pick freely;
    // later fields offer each net its partner's layer first.
    let mut fields = escape::detect_pin_fields(pcb);
    fields.sort_by(|a, b| {
        let area = |f: &escape::PinField| {
            let (lo, hi) = f.bbox();
            (hi.x - lo.x) * (hi.y - lo.y)
        };
        area(a)
            .partial_cmp(&area(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut net_layer: std::collections::HashMap<String, usize> = Default::default();
    for field in fields {
        let (lo, hi) = field.bbox();
        let inside = |p: vcad_ir::Vec2| {
            p.x >= lo.x - 1e-6 && p.x <= hi.x + 1e-6 && p.y >= lo.y - 1e-6 && p.y <= hi.y + 1e-6
        };
        let has_via = |p: vcad_ir::Vec2, n: &str| {
            pcb.vias.iter().any(|v| {
                v.net == n && (v.position.x - p.x).abs() < 1e-3 && (v.position.y - p.y).abs() < 1e-3
            })
        };
        let mut endpoints = Vec::new();
        for f in &pcb.footprints {
            for p in &f.pads {
                let Some(n) = &p.net else { continue };
                let at = vcad_ecad_pcb::geometry::pad_world_position(f, p);
                if n.is_empty()
                    || (!only.is_empty() && !only.contains(n))
                    || n.starts_with("~nc~")
                    || planes.contains(n)
                    || pads_of[n] < 2
                    || !inside(at)
                    || has_via(at, n)
                {
                    continue;
                }
                // where the net goes: the centroid of its pads outside this field
                let outside: Vec<vcad_ir::Vec2> = pcb
                    .footprints
                    .iter()
                    .flat_map(|g| g.pads.iter().map(move |q| (g, q)))
                    .filter(|(_, q)| q.net.as_deref() == Some(n.as_str()))
                    .map(|(g, q)| vcad_ecad_pcb::geometry::pad_world_position(g, q))
                    .filter(|q| !inside(*q))
                    .collect();
                if outside.is_empty() {
                    continue;
                }
                let k = outside.len() as f64;
                let target = vcad_ir::Vec2::new(
                    outside.iter().map(|q| q.x).sum::<f64>() / k,
                    outside.iter().map(|q| q.y).sum::<f64>() / k,
                );
                endpoints.push((n.clone(), at, target));
            }
        }
        if endpoints.is_empty() {
            continue;
        }
        let fixed: Vec<(vcad_ir::Vec2, f64, Vec<vcad_ir::ecad::PcbLayer>)> = pcb
            .vias
            .iter()
            .map(|v| {
                let (a, b) = (
                    idx(v.start_layer).min(idx(v.end_layer)),
                    idx(v.start_layer).max(idx(v.end_layer)),
                );
                (v.position, v.diameter / 2.0, copper[a..=b].to_vec())
            })
            .collect();
        let session = vcad_ecad_pcb::RouteSession::from_pcb(pcb);
        // An explicit via size wins; else each drop gets its span's size
        // (microvia for one dielectric, drilled deeper — `via_sizing`).
        let size_to = |net: &str, l: vcad_ir::ecad::PcbLayer| {
            via.unwrap_or_else(|| {
                let s = session.via_spec(net, copper[0], l);
                (s.diameter, s.drill)
            })
        };
        // Paired nets first, each group restricted to its partner's layer;
        // the rest (and paired nets that found no room) get every layer.
        let mut plans: Vec<Option<(usize, escape::EscapePlan)>> = vec![None; endpoints.len()];
        let mut placed_fixed = fixed.clone();
        for li in 0..layers.len() {
            let group: Vec<usize> = (0..endpoints.len())
                .filter(|&k| net_layer.get(&endpoints[k].0) == Some(&li))
                .collect();
            if group.is_empty() {
                continue;
            }
            let sub: Vec<_> = group.iter().map(|&k| endpoints[k].clone()).collect();
            let got = escape::plan_multilayer_escapes(
                &session,
                pcb,
                &field,
                &sub,
                &layers[li..=li],
                &placed_fixed,
                &|l| size_to("", l).0 / 2.0,
                width,
            );
            for (&k, g) in group.iter().zip(got) {
                if let Some((_, plan)) = g {
                    // later groups must see this stub's drop via
                    if plan.layer != copper[0] {
                        let r = size_to("", plan.layer).0 / 2.0;
                        placed_fixed.push((endpoints[k].1, r, copper[..=idx(plan.layer)].to_vec()));
                    }
                    // ...and its stub copper, as discs along each segment
                    for (a, b) in &plan.segments {
                        let n = ((b.x - a.x).hypot(b.y - a.y) / (width / 2.0))
                            .ceil()
                            .max(1.0) as usize;
                        for i in 0..=n {
                            let t = i as f64 / n as f64;
                            placed_fixed.push((
                                vcad_ir::Vec2::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t),
                                width / 2.0,
                                vec![plan.layer],
                            ));
                        }
                    }
                    plans[k] = Some((li, plan));
                }
            }
        }
        let rest: Vec<usize> = (0..endpoints.len())
            .filter(|&k| plans[k].is_none())
            .collect();
        if !rest.is_empty() {
            let sub: Vec<_> = rest.iter().map(|&k| endpoints[k].clone()).collect();
            let got = escape::plan_multilayer_escapes(
                &session,
                pcb,
                &field,
                &sub,
                layers,
                &placed_fixed,
                &|l| size_to("", l).0 / 2.0,
                width,
            );
            for (&k, g) in rest.iter().zip(got) {
                plans[k] = g;
            }
        }
        for ((net, _, _), plan) in endpoints.iter().zip(&plans) {
            if let Some((li, _)) = plan {
                net_layer.entry(net.clone()).or_insert(*li);
            }
        }
        let mut per_layer = vec![0usize; layers.len()];
        for ((net, at, _), plan) in endpoints.iter().zip(plans) {
            let Some((li, plan)) = plan else { continue };
            per_layer[li] += 1;
            if plan.layer != copper[0] {
                let (via_d, via_drill) = size_to(net, plan.layer);
                pcb.vias.push(Via {
                    via_type: None,
                    position: *at,
                    diameter: via_d,
                    drill: via_drill,
                    start_layer: copper[0],
                    end_layer: plan.layer,
                    net: net.clone(),
                    source: Some(CopperSource::Manual),
                });
            }
            pcb.traces.extend(plan.segments.iter().map(|(a, b)| Trace {
                start: *a,
                end: *b,
                width,
                layer: plan.layer,
                net: net.clone(),
                source: Some(CopperSource::Manual),
            }));
        }
        progress(format!(
            "escape: field ({:.1},{:.1})-({:.1},{:.1}): {} signal balls, per layer {:?}, {} left",
            lo.x,
            lo.y,
            hi.x,
            hi.y,
            endpoints.len(),
            layers
                .iter()
                .zip(&per_layer)
                .map(|(l, n)| format!("{l:?} {n}"))
                .collect::<Vec<_>>(),
            endpoints.len() - per_layer.iter().sum::<usize>()
        ));
    }
    (pcb.traces.len() - n0t, pcb.vias.len() - n0v)
}

fn load_fanout_spec(path: &std::path::Path) -> Result<vcad_ecad_pcb::router::fanout::FanoutSpec> {
    let txt = std::fs::read_to_string(path)
        .map_err(|e| anyhow::anyhow!("fanout spec {}: {e}", path.display()))?;
    serde_json::from_str(&txt).map_err(|e| anyhow::anyhow!("fanout spec {}: {e}", path.display()))
}

fn report_fanout(p: &vcad_ecad_pcb::router::fanout::FanoutPlan) {
    if !p.missing.is_empty() {
        eprintln!("warning: fanout: not on the board: {:?}", p.missing);
    }
    if p.existing > 0 {
        eprintln!(
            "warning: fanout: {} balls already had a via (an old fanout block in the board?) - not duplicated",
            p.existing
        );
    }
    for (layer, r) in &p.layers {
        progress(format!(
            "fanout: {layer:?}: {} rails, joined {} stray patches; still split: {:?}",
            r.rails, r.joined, r.still_split
        ));
    }
    progress(format!(
        "fanout: {} signal microvias ({} left to escape), {} GND, {} power, {} ball-field links, {} region rects",
        p.signal,
        p.signal_left,
        p.gnd,
        p.power,
        p.traces.len(),
        p.zones.len()
    ));
}

fn fanout_file(input: &PathBuf, spec: &std::path::Path, loon: bool) -> Result<()> {
    let doc = load_vcad_document(input)?;
    let pcb = doc
        .pcb
        .clone()
        .ok_or_else(|| anyhow::anyhow!("{} has no board (EcadBoard)", input.display()))?;
    let plan = vcad_ecad_pcb::router::fanout::plan(&pcb, &load_fanout_spec(spec)?);
    report_fanout(&plan);
    if loon {
        print!("{}", plan.to_loon());
    }
    Ok(())
}

/// Route checkpoints: each finished phase saved next to the output
/// (`<out>.ckpt/<phase>.json`) under a hash of the routing input (board,
/// options, width). A rerun with the same input resumes after the last phase
/// it finds: iterating on the repairs reuses a multi-minute first pass.
/// `VCAD_ROUTE_REDO=first|second` recomputes that phase and the ones after it
/// (after a router change); `VCAD_ROUTE_CHECKPOINT=0` turns them off.
mod checkpoint {
    use std::path::{Path, PathBuf};

    const PHASES: [&str; 2] = ["first", "second"];

    #[derive(serde::Serialize, serde::Deserialize)]
    struct Saved<T> {
        key: String,
        value: T,
    }

    fn on() -> bool {
        std::env::var("VCAD_ROUTE_CHECKPOINT").map_or(true, |v| v != "0")
    }

    fn path(out: &Path, phase: &str) -> PathBuf {
        let mut d = out.as_os_str().to_owned();
        d.push(".ckpt");
        PathBuf::from(d).join(format!("{phase}.json"))
    }

    /// FNV-1a: stable across runs and toolchains, unlike `DefaultHasher`.
    pub fn key(parts: &[&[u8]]) -> String {
        let mut h: u64 = 0xcbf29ce484222325;
        for p in parts {
            for b in p.iter().chain(b"\0") {
                h ^= *b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
        }
        format!("{h:016x}")
    }

    pub fn load<T: serde::de::DeserializeOwned>(out: &Path, phase: &str, key: &str) -> Option<T> {
        if !on() {
            return None;
        }
        if let Ok(redo) = std::env::var("VCAD_ROUTE_REDO") {
            let r = PHASES.iter().position(|p| *p == redo).unwrap_or(0);
            let me = PHASES.iter().position(|p| *p == phase).unwrap_or(0);
            if me >= r {
                return None;
            }
        }
        let s: Saved<T> = serde_json::from_slice(&std::fs::read(path(out, phase)).ok()?).ok()?;
        (s.key == key).then_some(s.value)
    }

    pub fn save<T: serde::Serialize>(out: &Path, phase: &str, key: &str, value: &T) {
        if !on() {
            return;
        }
        let p = path(out, phase);
        let r = std::fs::create_dir_all(p.parent().unwrap())
            .map_err(|e| e.to_string())
            .and_then(|_| {
                serde_json::to_vec(&Saved {
                    key: key.to_string(),
                    value,
                })
                .map_err(|e| e.to_string())
            })
            .and_then(|b| std::fs::write(&p, b).map_err(|e| e.to_string()));
        if let Err(e) = r {
            eprintln!("warning: checkpoint {}: {e}", p.display());
        }
    }
}

#[allow(clippy::too_many_arguments)] // one per CLI flag
fn route_file(
    input: &PathBuf,
    output: &PathBuf,
    width: Option<f64>,
    currents: &[String],
    explain_pours: bool,
    blind_vias: bool,
    microvia: Option<&str>,
    fast: bool,
    effort: f64,
    priority: Vec<String>,
    only: Vec<String>,
    escape: Option<&str>,
    fanout: Option<&std::path::Path>,
) -> Result<()> {
    use vcad_ir::ecad::{CopperSource, Trace};
    // RUST_LOG=info shows the router's own account (legalization, pruning)
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .try_init();
    let doc = load_vcad_document(input)?;
    let mut pcb = doc
        .pcb
        .clone()
        .ok_or_else(|| anyhow::anyhow!("{} has no board (EcadBoard)", input.display()))?;
    refuse_mcp_board(input, &pcb)?;
    // the copper the source itself lays is never deleted, moved, shortened or
    // resized below: the clean-up reports what it objects to instead
    vcad_ecad_pcb::input_copper::mark_input(&mut pcb);
    let mut input_notes = vcad_ecad_pcb::drc::input_copper_in_keepouts(&pcb);
    if let Some(spec) = fanout {
        // before everything else: the via-in-pad pad growth, the pour
        // bookkeeping, the escape's skips and the written board all see it
        let plan = vcad_ecad_pcb::router::fanout::plan(&pcb, &load_fanout_spec(spec)?);
        report_fanout(&plan);
        plan.apply(&mut pcb);
    }
    // every pour the input declares must reach the written board (checked
    // just before the write)
    let declared_pours = pcb.zones.clone();
    let w = width.unwrap_or(pcb.rules.default_rules.trace_width);
    let t0 = std::time::Instant::now();
    let microvia: Option<(f64, f64)> = match microvia {
        Some(m) => {
            let (d, dr) = m
                .split_once(',')
                .ok_or_else(|| anyhow::anyhow!("--microvia {m}: expected DIAMETER,DRILL"))?;
            Some((d.trim().parse()?, dr.trim().parse()?))
        }
        None => None,
    };
    let mut opts = vcad_ecad_pcb::router::auto::RouteOptions {
        through_vias_only: !blind_vias && microvia.is_none(),
        microvia,
        fast,
        ..Default::default()
    };
    // Inner layers carrying a whole-board plane stay solid: no traces there.
    let board_area = {
        let o = &pcb.outline.vertices;
        let n = o.len();
        (0..n)
            .map(|i| o[i].x * o[(i + 1) % n].y - o[(i + 1) % n].x * o[i].y)
            .sum::<f64>()
            .abs()
            / 2.0
    };
    opts.no_route_layers = pcb
        .zones
        .iter()
        .filter(|z| {
            !matches!(
                z.layer,
                vcad_ir::ecad::PcbLayer::FCu | vcad_ir::ecad::PcbLayer::BCu
            )
        })
        .filter(|z| {
            let n = z.outline.len();
            let a = (0..n)
                .map(|i| {
                    z.outline[i].x * z.outline[(i + 1) % n].y
                        - z.outline[(i + 1) % n].x * z.outline[i].y
                })
                .sum::<f64>()
                .abs()
                / 2.0;
            board_area > 0.0 && a >= 0.8 * board_area
        })
        .map(|z| z.layer)
        .collect();
    if !opts.no_route_layers.is_empty() {
        println!("plane layers kept trace-free: {:?}", opts.no_route_layers);
    }
    opts.effort = effort;
    opts.prune_dangling_copper = std::env::var_os("VCAD_ROUTER_PRUNE").is_some();
    opts.priority_nets = priority;
    for c in currents {
        let (net, amps) = c
            .split_once('=')
            .ok_or_else(|| anyhow::anyhow!("--current {c}: expected NET=AMPS"))?;
        let amps: f64 = amps
            .parse()
            .map_err(|_| anyhow::anyhow!("--current {c}: bad amps"))?;
        opts.pour_policy.net_current_a.insert(net.to_string(), amps);
    }
    // Declared currents are the design intent: don't also guess pours from
    // rail-looking net names.
    if !currents.is_empty() {
        opts.pour_policy.pour_power_rails = false;
    }
    if explain_pours {
        let c = vcad_ecad_pcb::decide_pours(&pcb, &opts.pour_policy, &[]);
        if c.is_empty() {
            println!("pours: none synthesized");
        }
        for c in &c {
            println!(
                "pour {} on {:?}: {} of {} pads on that layer - {:?}",
                c.net, c.layer, c.pads_on_layer, c.demand_pads, c.reason
            );
        }
        let zones = vcad_ecad_pcb::synthesize_pours(&pcb, &opts.pour_policy, &[]);
        for z in &zones {
            println!(
                "  outline: {} on {:?}, {} vertices",
                z.net,
                z.layer,
                z.outline.len()
            );
        }
        if zones.len() < c.len() {
            println!("  {} of {} candidates got an outline", zones.len(), c.len());
        }
        return Ok(());
    }
    // What the router sees differs from the board in two ways:
    // - copper with no net (a connector's unplated holes, a package's
    //   unnumbered thermal pads) gets a private net each, so the router keeps
    //   clearance from it instead of treating it as nothing;
    // - pour regions on the outer layers are reinforcement: the router traces
    //   those nets (a plane on a signal layer gets cut into islands by other
    //   nets' traces, stranding pads), and KiCad fills the pour around the
    //   traces afterwards.
    let mut route_pcb = pcb.clone();
    for f in &mut route_pcb.footprints {
        for (k, p) in f.pads.iter_mut().enumerate() {
            if p.net.is_none() && p.layers.iter().any(|l| l.is_copper()) {
                p.net = Some(format!("~nc~{}~{}", f.reference, k));
            }
        }
    }
    // Via-in-pad: a hand-laid via (a BGA's microvia fanout) inside a pad of
    // its own net makes that pad reachable on every layer the via spans, so the
    // router leaves the ball on the inner layer instead of drilling its own via
    // between balls.
    {
        let manual: Vec<&vcad_ir::ecad::Via> = route_pcb
            .vias
            .iter()
            .filter(|v| CopperSource::is_fixed(v.source))
            .collect::<Vec<_>>()
            .into_iter()
            .collect();
        let stack: Vec<vcad_ir::ecad::PcbLayer> = route_pcb
            .stackup
            .layers
            .iter()
            .map(|l| l.layer)
            .filter(|l| l.is_copper())
            .collect();
        let mut grow: Vec<(usize, usize, Vec<vcad_ir::ecad::PcbLayer>)> = Vec::new();
        for (fi, f) in route_pcb.footprints.iter().enumerate() {
            for (pi, p) in f.pads.iter().enumerate() {
                let Some(net) = &p.net else { continue };
                let c = vcad_ecad_pcb::geometry::pad_world_position(f, p);
                for v in manual.iter().filter(|v| &v.net == net) {
                    if (v.position.x - c.x).hypot(v.position.y - c.y) < 0.05 {
                        let span: Vec<_> = stack
                            .iter()
                            .copied()
                            .filter(|l| l.spanned_by(v.start_layer, v.end_layer))
                            .collect();
                        grow.push((fi, pi, span));
                    }
                }
            }
        }
        for (fi, pi, span) in grow {
            let ls = &mut route_pcb.footprints[fi].pads[pi].layers;
            for l in span {
                if !ls.contains(&l) {
                    ls.push(l);
                }
            }
        }
    }
    // Unplated holes keep copper on every layer a hole clearance away; the
    // router sees each as a no-tracks, no-vias keepout.
    let copper_layers: Vec<_> = route_pcb
        .stackup
        .layers
        .iter()
        .map(|l| l.layer)
        .filter(|l| l.is_copper())
        .collect();
    let hole_gap = pcb.rules.default_rules.clearance + 0.05;
    let mut npth = Vec::new();
    for f in &route_pcb.footprints {
        for p in f
            .pads
            .iter()
            .filter(|p| p.pad_type == vcad_ir::ecad::PadType::NPTH)
        {
            let Some(d) = &p.drill else { continue };
            let c = vcad_ecad_pcb::geometry::pad_world_position(f, p);
            let r = d.diameter.max(d.oval_height.unwrap_or(0.0)) / 2.0 + hole_gap;
            let outline = (0..24)
                .map(|k| {
                    let a = k as f64 * std::f64::consts::TAU / 24.0;
                    // circumscribe the circle so chords never cut inside it
                    let rr = r / (std::f64::consts::PI / 24.0).cos();
                    vcad_ir::Vec2::new(c.x + rr * a.cos(), c.y + rr * a.sin())
                })
                .collect();
            npth.push(vcad_ir::ecad::Keepout {
                outline,
                layers: copper_layers.clone(),
                no_tracks: true,
                no_vias: true,
                no_pour: false,
                no_components: false,
                part: None,
            });
        }
    }
    route_pcb.keepouts.extend(npth);
    // footprint art (a copper logo, a mask-opening badge) has no net and no
    // pads: without these the router lays copper and vias straight through it
    route_pcb
        .keepouts
        .extend(vcad_ecad_pcb::geometry::footprint_art_keepouts(
            &route_pcb,
            pcb.rules.default_rules.clearance,
        ));
    for z in &route_pcb.zones {
        opts.pour_policy
            .net_current_a
            .entry(z.net.clone())
            .or_insert(0.0);
    }
    route_pcb.zones.retain(|z| {
        !matches!(
            z.layer,
            vcad_ir::ecad::PcbLayer::FCu | vcad_ir::ecad::PcbLayer::BCu
        )
    });
    progress(format!("routing {} nets", route_pcb.nets.len()));
    let _route_span = tracing::info_span!("route", nets = route_pcb.nets.len()).entered();
    if let Some(layers) = escape {
        let layers: Vec<vcad_ir::ecad::PcbLayer> = layers
            .split(',')
            .map(|l| serde_json::from_str(&format!("\"{}\"", l.trim().replace('.', ""))))
            .collect::<std::result::Result<_, _>>()
            .map_err(|e| anyhow::anyhow!("--escape: bad layer list: {e}"))?;
        let (t, v) = plan_bga_escapes(&mut route_pcb, &layers, microvia, w, &only);
        progress(format!("escape: laid {t} escape traces, {v} microvias"));
        // the board copy written out carries them too
        pcb.traces.extend(
            route_pcb.traces[route_pcb.traces.len() - t..]
                .iter()
                .cloned(),
        );
        pcb.vias
            .extend(route_pcb.vias[route_pcb.vias.len() - v..].iter().cloned());
    }
    let ckpt_key = checkpoint::key(&[
        &serde_json::to_vec(&serde_json::to_value(&route_pcb).unwrap_or_default())
            .unwrap_or_default(),
        format!("{opts:?} {w} {only:?}").as_bytes(),
    ]);
    let r = match checkpoint::load::<vcad_ecad_pcb::router::auto::RouteAllResult>(
        output, "first", &ckpt_key,
    ) {
        Some(r) => {
            progress("first pass: from checkpoint");
            r
        }
        None => {
            let r = vcad_ecad_pcb::router::auto::route_all_with_opts(&route_pcb, w, &only, &opts);
            checkpoint::save(output, "first", &ckpt_key, &r);
            r
        }
    };
    progress(format!(
        "first pass done: {} traces, {} vias",
        r.traces.len(),
        r.vias.len()
    ));
    pcb.traces.extend(r.traces.iter().map(|t| Trace {
        start: t.start,
        end: t.end,
        width: t.width,
        layer: t.layer,
        net: t.net.clone(),
        source: Some(CopperSource::Autoroute),
    }));
    let sized = pcb.clone();
    pcb.vias.extend(
        r.vias
            .iter()
            .map(|v| v.to_board_via(&sized, Some(CopperSource::Autoroute))),
    );
    pcb.zones.extend(r.zones.iter().cloned());
    if let Some(raw) = std::env::var_os("VCAD_ROUTE_RAW") {
        std::fs::write(
            &raw,
            stamp_board(&vcad_ecad_symbols::write_kicad_pcb_for_project(&pcb)),
        )?;
    }
    // the router's own leftovers: copper islands reaching no pad (spur
    // pruning is left out: it cut live links in multi-hop routes). Judged
    // with every pour in place: a via joining two pours of its net is not
    // dead copper, even when the pours are outer ones (below).
    let (dt, dv, kept) = vcad_ecad_pcb::drc::prune_dangling_copper_noting_input(&mut pcb);
    if dt + dv > 0 {
        println!("pruned dead copper: {dt} traces, {dv} vias");
    }
    input_notes.extend(kept);
    // Outer-layer pours are reinforcement the router ignored; KiCad's fill
    // carves overlapping ones and drops islands, so they can't be counted on
    // to connect anything. Judge whether nets are connected without them.
    let outer_zones: Vec<_> = pcb
        .zones
        .iter()
        .filter(|z| {
            matches!(
                z.layer,
                vcad_ir::ecad::PcbLayer::FCu | vcad_ir::ecad::PcbLayer::BCu
            )
        })
        .cloned()
        .collect();
    pcb.zones.retain(|z| {
        !matches!(
            z.layer,
            vcad_ir::ecad::PcbLayer::FCu | vcad_ir::ecad::PcbLayer::BCu
        )
    });
    let anchored = anchor_track_ends(&mut pcb);
    if anchored > 0 {
        println!("anchored {anchored} track ends into their pads");
    }
    let restored = restore_layer_change_vias(&route_pcb, &mut pcb);
    if restored > 0 {
        println!("restored {restored} layer-change vias");
    }
    // whatever is still split - unrouted, or opened by the clean-up above
    let all_nets: Vec<String> = pcb.nets.iter().map(|n| n.name.clone()).collect();
    let islands0 = vcad_ecad_pcb::drc::net_islands(&pcb, &all_nets);
    let mut split: Vec<String> = all_nets
        .iter()
        .filter(|n| islands0.get(*n).copied().unwrap_or(0) > 1)
        .cloned()
        .collect();
    if !only.is_empty() {
        split.retain(|n| only.contains(n));
    }
    split.sort();
    if !split.is_empty() {
        println!("split after clean-up: {}", split.join(", "));
    }
    // Second pass for split nets: rip a signal net's copper and route it
    // again against the finished board (plane nets keep theirs - the pass
    // only adds the missing joins).
    let second = checkpoint::load::<(vcad_ir::ecad::Pcb, Vec<String>)>(output, "second", &ckpt_key)
        .filter(|_| !fast);
    if let Some((p, sp)) = second {
        progress("second pass: from checkpoint");
        pcb = p;
        split = sp;
    } else {
        for _round in 0..(if fast { 0 } else { 3 }) {
            if split.is_empty() {
                break;
            }
            let planes: std::collections::BTreeSet<&str> =
                route_pcb.zones.iter().map(|z| z.net.as_str()).collect();
            let ripped: Vec<&String> = split
                .iter()
                .filter(|n| !planes.contains(n.as_str()))
                .collect();
            let mut again = route_pcb.clone();
            let keep = |n: &str| !ripped.iter().any(|r| r.as_str() == n);
            // copper laid by hand (EcadVia / EcadTrace: a BGA's microvia fanout) is
            // never ripped - the second pass routes to it like the first
            let manual = |s: &Option<CopperSource>| CopperSource::is_fixed(*s);
            again.traces = pcb
                .traces
                .iter()
                .filter(|t| keep(&t.net) || manual(&t.source))
                .cloned()
                .collect();
            again.vias = pcb
                .vias
                .iter()
                .filter(|v| keep(&v.net) || manual(&v.source))
                .cloned()
                .collect();
            progress(format!("second pass on {} split nets", split.len()));
            let _pass_span = tracing::info_span!("second_pass", split = split.len()).entered();
            // the second pass only joins what the first left split: one greedy
            // round, no negotiation / rip-up / joint repair - those re-run the
            // whole first pass's search budget on ~all nets (548 s on the brain)
            let mut opts2 = opts.clone();
            opts2.fast = true;
            let r2 = vcad_ecad_pcb::router::auto::route_all_with_opts(&again, w, &only, &opts2);
            let before: usize = vcad_ecad_pcb::drc::net_islands(&pcb, &split).values().sum();
            let mut trial = pcb.clone();
            trial.traces.retain(|t| keep(&t.net) || manual(&t.source));
            trial.vias.retain(|v| keep(&v.net) || manual(&v.source));
            let in_split = |n: &str| split.iter().any(|s| s == n);
            trial.traces.extend(
                r2.traces
                    .iter()
                    .filter(|t| in_split(&t.net))
                    .map(|t| Trace {
                        start: t.start,
                        end: t.end,
                        width: t.width,
                        layer: t.layer,
                        net: t.net.clone(),
                        source: Some(CopperSource::Autoroute),
                    }),
            );
            trial.vias.extend(
                r2.vias
                    .iter()
                    .filter(|v| in_split(&v.net))
                    .map(|v| v.to_board_via(&again, Some(CopperSource::Autoroute))),
            );
            anchor_track_ends(&mut trial);
            let after: usize = vcad_ecad_pcb::drc::net_islands(&trial, &split)
                .values()
                .sum();
            println!(
                "second pass on {}: islands {before} -> {after}",
                split.join(", ")
            );
            if after < before {
                pcb = trial;
                let isl = vcad_ecad_pcb::drc::net_islands(&pcb, &split);
                split.retain(|n| isl[n] > 1);
            } else {
                break;
            }
        }
        if !fast {
            checkpoint::save(output, "second", &ckpt_key, &(&pcb, &split));
        }
    }
    // --fast: the repair helpers below rebuild the session or the connectivity
    // per candidate, which on a dense board costs more than the route itself
    // VCAD_ROUTE_SKIP=links,stitch: leave a repair out (to measure what each adds)
    let skip = |what: &str| {
        std::env::var("VCAD_ROUTE_SKIP").is_ok_and(|v| v.split(',').any(|s| s == what))
    };
    let links = if fast || skip("links") {
        Vec::new()
    } else {
        progress(format!("direct links on {} split nets", split.len()));
        direct_links(&route_pcb, &pcb, &split, w)
    };
    if !links.is_empty() {
        println!("direct-linked {} leftover pad pairs", links.len());
    }
    pcb.traces.extend(links);
    let (st, sv) = if fast || skip("stitch") {
        (Vec::new(), Vec::new())
    } else {
        progress(format!("stitching {} split nets to planes", split.len()));
        stitch_to_planes(&route_pcb, &pcb, &split, w)
    };
    progress("repairs done");
    if !sv.is_empty() {
        println!("stitched {} pads to their planes", sv.len());
    }
    pcb.traces.extend(st);
    pcb.vias.extend(sv);
    input_notes.extend(dedupe_copper(&mut pcb));
    // KiCad joins a track only where its end lies on copper; land the ends
    // whose copper merely grazes their target (a tangent T, a custom pad's
    // bounding box) before the leaf trim judges them.
    let land = vcad_ecad_pcb::router::land::land_trace_ends(&mut pcb, &route_pcb);
    if land.landed > 0 {
        println!("landed {} track ends on their copper", land.landed);
    }
    for (q, net, layer) in &land.stranded {
        eprintln!(
            "warning: {net} track end at ({:.3}, {:.3}) on {layer:?} touches its copper \
             without landing on it, and no clearance-legal stub fits",
            q.x, q.y
        );
    }
    input_notes.extend(land.kept_input);
    // the leaf trim judges with every pour back in place: an end or a via on a
    // pour of its net is not a leaf
    pcb.zones.extend(outer_zones);
    let (lt, lv, kept) = trim_leaf_copper(&mut pcb);
    if lt + lv > 0 {
        println!("trimmed leaf copper: {lt} traces, {lv} vias");
    }
    input_notes.extend(kept);
    // Router vias one dielectric deep from an outer layer are microvias: the
    // maze cleared them at the microvia size, so write them at it.
    if let Some((md, mdrill)) = microvia {
        let copper: Vec<vcad_ir::ecad::PcbLayer> = pcb
            .stackup
            .layers
            .iter()
            .map(|l| l.layer)
            .filter(|l| l.is_copper())
            .collect();
        let idx = |l: vcad_ir::ecad::PcbLayer| copper.iter().position(|&c| c == l);
        for v in pcb.vias.iter_mut() {
            if let (Some(a), Some(b)) = (idx(v.start_layer), idx(v.end_layer)) {
                if vcad_ecad_pcb::router::maze::is_microvia_span(&copper, a, b) {
                    if vcad_ecad_pcb::input_copper::is_input(v.source) {
                        if (v.diameter - md).abs() > 1e-9 || (v.drill - mdrill).abs() > 1e-9 {
                            input_notes.push(vcad_ecad_pcb::input_copper::InputNote::via(
                                "microvia resize",
                                v,
                                format!("would resize it to {md} mm / {mdrill} mm drill"),
                            ));
                        }
                        continue;
                    }
                    v.diameter = md;
                    v.drill = mdrill;
                }
            }
        }
    }
    for w in &r.withdrawn_pours {
        eprintln!("warning: {w}");
    }
    for m in missing_declared_pours(&declared_pours, &pcb.zones) {
        eprintln!("warning: declared {m} is missing from the routed board");
    }
    for n in &input_notes {
        eprintln!("warning: {n}");
    }
    if let Some(s) = vcad_ecad_pcb::input_copper::summary(&input_notes) {
        eprintln!("warning: {s}");
    }
    std::fs::write(
        output,
        stamp_board(&vcad_ecad_symbols::write_kicad_pcb_for_project(&pcb)),
    )?;
    write_board_project(output, input, &pcb)?;
    println!("vcad {}", vcad_build_info::BUILD);
    println!(
        "Routed {:.1}% of connections in {:.1} s: {} traces, {} vias, {} synthesized pours -> {}",
        r.routability * 100.0,
        t0.elapsed().as_secs_f64(),
        r.traces.len(),
        r.vias.len(),
        r.zones.len(),
        output.display()
    );
    if !r.unrouted_nets.is_empty() {
        println!(
            "unrouted nets ({}): {}",
            r.unrouted_nets.len(),
            r.unrouted_nets.join(", ")
        );
        for d in &r.diagnostics {
            println!(
                "  {} ({:.2},{:.2}) -> ({:.2},{:.2}): blocked by {}",
                d.net,
                d.from.x,
                d.from.y,
                d.to.x,
                d.to.y,
                if d.blocking_nets.is_empty() {
                    "-".to_string()
                } else {
                    d.blocking_nets.join(", ")
                }
            );
        }
    }
    Ok(())
}

/// Record the build that wrote a `.kicad_pcb` in the file itself, as a KiCad
/// board property, so a board can be traced after its log is gone. Done here and
/// not in the writer because the writer is linked into the WASM.
fn stamp_board(board: &str) -> String {
    board.replacen(
        "\n\t(net 0 ",
        &format!(
            "\n\t(property \"VCAD_BUILD\" \"{}\")\n\t(net 0 ",
            vcad_build_info::BUILD
        ),
        1,
    )
}

/// The same stamp as a project text variable. KiCad 10 rewrites the board's
/// properties from the project's text variables when it saves, so a stamp in
/// the board alone is lost.
fn stamp_project(project: &str) -> String {
    project.replacen(
        "\"text_variables\": {}",
        &format!(
            "\"text_variables\": {{\n    \"VCAD_BUILD\": \"{}\"\n  }}",
            vcad_build_info::BUILD
        ),
        1,
    )
}

/// Declared pours (`EcadPour` / `EcadPourRect`) absent from `written`, one
/// line each naming the net and layer. A pour counts as present when a zone
/// on the same net and layer has the same outline.
fn missing_declared_pours(
    declared: &[vcad_ir::ecad::Zone],
    written: &[vcad_ir::ecad::Zone],
) -> Vec<String> {
    declared
        .iter()
        .filter(|d| {
            !written
                .iter()
                .any(|z| z.net == d.net && z.layer == d.layer && z.outline == d.outline)
        })
        .map(|d| format!("pour {} on {:?}", d.net, d.layer))
        .collect()
}

/// The text variable holding a digest of the project vcad wrote, so a later
/// run can tell its own untouched file from one edited since.
const PROJECT_DIGEST_VAR: &str = "VCAD_PROJECT_DIGEST";

/// FNV-1a, 64 bit: a stable digest with no extra dependency.
fn fnv64(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// `project` (already stamped) with its digest filled in: the digest is of
/// the text with the digest's own value left empty.
fn seal_project(project: &str) -> String {
    let blank = format!("\"{PROJECT_DIGEST_VAR}\": \"\"");
    let unsealed = project.replacen(
        "\"text_variables\": {",
        &format!("\"text_variables\": {{\n    {blank},"),
        1,
    );
    let digest = format!("{:016x}", fnv64(&unsealed));
    unsealed.replacen(
        &blank,
        &format!("\"{PROJECT_DIGEST_VAR}\": \"{digest}\""),
        1,
    )
}

/// Who wrote an existing project file.
#[derive(Debug, PartialEq)]
enum ProjectOrigin {
    /// vcad, and it is byte for byte what vcad wrote.
    VcadUnchanged,
    /// vcad, but changed since.
    VcadEdited,
    /// An earlier vcad build that left no digest: edits can't be ruled out.
    VcadUnsealed,
    /// Not vcad.
    Other,
}

fn project_origin(text: &str) -> ProjectOrigin {
    let key = format!("\"{PROJECT_DIGEST_VAR}\": \"");
    let Some(at) = text.find(&key) else {
        return if text.contains("\"VCAD_BUILD\"") {
            ProjectOrigin::VcadUnsealed
        } else {
            ProjectOrigin::Other
        };
    };
    let start = at + key.len();
    let Some(len) = text[start..].find('"') else {
        return ProjectOrigin::VcadEdited;
    };
    let digest = &text[start..start + len];
    let unsealed = format!("{}{}", &text[..start], &text[start + len..]);
    if format!("{:016x}", fnv64(&unsealed)) == digest {
        ProjectOrigin::VcadUnchanged
    } else {
        ProjectOrigin::VcadEdited
    }
}

/// Where the rules in an existing project file differ from the ones vcad
/// worked with: the board rules and each net class, one entry per value.
fn project_rule_differences(existing: &str, vcad: &str, nets: &[String]) -> Vec<String> {
    let (Ok(have), Ok(ours)) = (
        serde_json::from_str::<serde_json::Value>(existing),
        serde_json::from_str::<serde_json::Value>(vcad),
    ) else {
        return vec!["it isn't JSON vcad can read".into()];
    };
    let num = |v: &serde_json::Value| v.as_f64();
    let mut out = Vec::new();
    let rules = |p: &serde_json::Value| p["board"]["design_settings"]["rules"].clone();
    let (hr, or) = (rules(&have), rules(&ours));
    if let Some(o) = or.as_object() {
        for (k, ov) in o {
            match (num(&hr[k]), num(ov)) {
                (Some(h), Some(v)) if (h - v).abs() > 1e-9 => {
                    out.push(format!("{k} {h} (vcad {v})"))
                }
                (None, Some(v)) => out.push(format!("{k} not set (vcad {v})")),
                _ => {}
            }
        }
    }
    let classes = |p: &serde_json::Value| -> Vec<serde_json::Value> {
        p["net_settings"]["classes"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    };
    let (hc, oc) = (classes(&have), classes(&ours));
    let named = |cs: &[serde_json::Value], n: &str| {
        cs.iter().find(|c| c["name"].as_str() == Some(n)).cloned()
    };
    for c in &hc {
        let n = c["name"].as_str().unwrap_or("");
        let Some(o) = named(&oc, n) else {
            out.push(format!("net class {n} (vcad has none)"));
            continue;
        };
        for k in [
            "clearance",
            "track_width",
            "via_diameter",
            "via_drill",
            "diff_pair_width",
            "diff_pair_gap",
        ] {
            if let (Some(h), Some(v)) = (num(&c[k]), num(&o[k])) {
                if (h - v).abs() > 1e-9 {
                    out.push(format!("net class {n} {k} {h} (vcad {v})"));
                }
            }
        }
    }
    for c in &oc {
        let n = c["name"].as_str().unwrap_or("");
        if named(&hc, n).is_none() {
            out.push(format!("net class {n} missing (vcad has it)"));
        }
    }
    for line in net_class_differences(&have, &ours, nets) {
        out.push(line);
    }
    out
}

/// Whether `name` matches a KiCad wildcard pattern (`*` any run, `?` one
/// character), the whole name.
fn wildcard_match(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    // classic two-pointer glob with backtracking on the last `*`
    let (mut i, mut j, mut star, mut mark) = (0, 0, None, 0);
    while j < n.len() {
        if i < p.len() && (p[i] == '?' || p[i] == n[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == '*' {
            star = Some(i);
            mark = j;
            i += 1;
        } else if let Some(s) = star {
            i = s + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// Whether a KiCad net-class pattern matches `net`, as KiCad 10.0.9 does:
/// the whole name as a wildcard (`*`, `?`, all else literal) or the whole
/// name as a regular expression, case-sensitive. A pattern whose regular
/// expression vcad can't evaluate (lookaround, back-references) and that
/// doesn't match as a wildcard gives `None`; one that isn't a valid
/// expression at all (`+5V`) is a wildcard only, as in KiCad.
fn kicad_pattern_match(pattern: &str, net: &str) -> Option<bool> {
    if wildcard_match(pattern, net) {
        return Some(true);
    }
    match regex::Regex::new(&format!("^(?:{pattern})$")) {
        Ok(re) => Some(re.is_match(net)),
        Err(_) => {
            let beyond = ["(?=", "(?!", "(?<=", "(?<!"]
                .iter()
                .any(|t| pattern.contains(t))
                || (1..=9).any(|d| pattern.contains(&format!("\\{d}")));
            (!beyond).then_some(false)
        }
    }
}

/// The classes a project file puts `net` in: its explicit
/// `netclass_assignments`, then every `netclass_patterns` entry that matches,
/// in file order. `Err` names a pattern vcad can't evaluate.
fn project_classes_of(project: &serde_json::Value, net: &str) -> Result<Vec<String>, String> {
    let ns = &project["net_settings"];
    let mut classes: Vec<String> = Vec::new();
    let mut add = |c: &str| {
        if !classes.iter().any(|x| x == c) {
            classes.push(c.to_string());
        }
    };
    match &ns["netclass_assignments"][net] {
        serde_json::Value::String(c) => add(c),
        serde_json::Value::Array(cs) => cs.iter().filter_map(|c| c.as_str()).for_each(&mut add),
        _ => {}
    }
    for p in ns["netclass_patterns"].as_array().into_iter().flatten() {
        let (Some(pat), Some(class)) = (p["pattern"].as_str(), p["netclass"].as_str()) else {
            continue;
        };
        match kicad_pattern_match(pat, net) {
            Some(true) => add(class),
            Some(false) => {}
            None => return Err(pat.to_string()),
        }
    }
    Ok(classes)
}

/// Net by net, where the kept project's class membership differs from the
/// one vcad worked with: a net in another class, in no class (so the
/// default), or matched by several classes, which vcad doesn't compare.
fn net_class_differences(
    have: &serde_json::Value,
    ours: &serde_json::Value,
    nets: &[String],
) -> Vec<String> {
    const SHOWN: usize = 12;
    let class_of = |cs: Vec<String>| cs.into_iter().next().unwrap_or_else(|| "Default".into());
    let mut moved = Vec::new();
    let mut classless = Vec::new();
    let mut several = Vec::new();
    let mut unreadable: Option<String> = None;
    for net in nets.iter().filter(|n| !n.is_empty()) {
        let theirs = match project_classes_of(have, net) {
            Ok(cs) => cs,
            Err(pat) => {
                unreadable.get_or_insert(pat);
                continue;
            }
        };
        let vcad = class_of(project_classes_of(ours, net).unwrap_or_default());
        if theirs.len() > 1 {
            several.push(format!("{net} ({})", theirs.join(", ")));
            continue;
        }
        let theirs = class_of(theirs);
        if theirs == "Default" && vcad != "Default" {
            classless.push(net.clone());
        } else if theirs != vcad {
            moved.push(format!("{net} in {theirs} (vcad {vcad})"));
        }
    }
    let list = |v: &[String]| {
        let mut s = v.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", ");
        if v.len() > SHOWN {
            s += &format!(" and {} more", v.len() - SHOWN);
        }
        s
    };
    let mut out = Vec::new();
    if !classless.is_empty() {
        out.push(format!("these nets have no class: {}", list(&classless)));
    }
    if !moved.is_empty() {
        out.push(format!(
            "net classes of {} nets: {}",
            moved.len(),
            list(&moved)
        ));
    }
    if !several.is_empty() {
        out.push(format!(
            "{} nets match several classes, not compared: {}",
            several.len(),
            list(&several)
        ));
    }
    if let Some(p) = unreadable {
        out.push(format!(
            "net classes not compared: vcad can't evaluate the pattern {p:?}"
        ));
    }
    out
}

/// The checks vcad writes as "error" in a fresh project that an existing
/// one leaves at "warning" or "ignore", with that setting. A check the file
/// doesn't set gets KiCad's own default. The old key `hole_near_hole` counts
/// for `hole_to_hole`, as in KiCad: the new key wins when both are there.
fn weaker_severities(project: &str) -> Vec<String> {
    // KiCad's defaults for these checks (KiCad 10)
    const DEFAULTS: [(&str, &str); 5] = [
        ("hole_to_hole", "warning"),
        ("holes_co_located", "warning"),
        ("connection_width", "warning"),
        ("hole_clearance", "error"),
        ("copper_edge_clearance", "error"),
    ];
    let Ok(p) = serde_json::from_str::<serde_json::Value>(project) else {
        return Vec::new();
    };
    let sev = &p["board"]["design_settings"]["rule_severities"];
    vcad_ecad_symbols::kicad_write::ERROR_SEVERITY_RULES
        .iter()
        .filter_map(|key| {
            let set = sev[*key].as_str().or_else(|| {
                (*key == "hole_to_hole")
                    .then(|| sev["hole_near_hole"].as_str())
                    .flatten()
            });
            let (level, how) = match set {
                Some(s) => (s.to_string(), "set"),
                None => (
                    DEFAULTS
                        .iter()
                        .find(|(k, _)| k == key)
                        .map_or("error", |(_, d)| *d)
                        .to_string(),
                    "KiCad's default",
                ),
            };
            (level != "error").then(|| format!("{key} is {level} ({how})"))
        })
        .collect()
}

/// Write `<board>.kicad_pro` next to a standalone `.kicad_pcb`, so KiCad (and
/// `kicad-cli pcb drc`) checks the board against the rules vcad worked with —
/// unless a project file is already there. One vcad wrote and nobody has
/// changed since is replaced; any other is kept byte for byte, with a line
/// naming where its rules differ. A fresh file says its rules are vcad's,
/// and names a project file nearby (the input's, or another in the output
/// folder) that may hold the design's own.
fn write_board_project(
    board: &std::path::Path,
    input: &std::path::Path,
    pcb: &vcad_ir::ecad::Pcb,
) -> Result<()> {
    if board.as_os_str() == "/dev/null" {
        return Ok(());
    }
    let name = board
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("board");
    let path = board.with_extension("kicad_pro");
    let ours = seal_project(&stamp_project(
        &vcad_ecad_symbols::write_kicad_pro_for_board(name, pcb),
    ));
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let why = match project_origin(&existing) {
            ProjectOrigin::VcadUnchanged => None,
            ProjectOrigin::VcadEdited => Some("vcad wrote it, but it has been changed since"),
            ProjectOrigin::VcadUnsealed => Some(
                "an earlier vcad build wrote it and changes to it can't be ruled out \
                 (delete it to have vcad write its rules again)",
            ),
            ProjectOrigin::Other => Some("vcad didn't write it"),
        };
        if let Some(why) = why {
            let nets: Vec<String> = pcb.nets.iter().map(|n| n.name.clone()).collect();
            let diffs = project_rule_differences(&existing, &ours, &nets);
            if diffs.is_empty() {
                eprintln!(
                    "warning: kept {} ({why}); its rules match the ones vcad worked with",
                    path.display()
                );
            } else {
                eprintln!(
                    "warning: kept {} ({why}), but it doesn't match: {}",
                    path.display(),
                    diffs.join("; ")
                );
            }
            eprintln!(
                "warning: {} contains vcad's net classes; KiCad uses them before the project's",
                board.display()
            );
            let weak = weaker_severities(&existing);
            if !weak.is_empty() {
                eprintln!(
                    "warning: {} doesn't treat these checks as errors: {}",
                    path.display(),
                    weak.join(", ")
                );
            }
            return Ok(());
        }
    } else if path.exists() {
        // there, but not readable as text: leave it be
        eprintln!("warning: kept {}: vcad couldn't read it", path.display());
        return Ok(());
    }
    std::fs::write(&path, &ours)?;
    let mut note = format!(
        "warning: wrote {} with vcad's rules, not the design's: check them before relying on them",
        path.display()
    );
    if pcb.rules.class_rules.is_empty() {
        note += "; the board names no net classes, so every net is in the default class";
    }
    eprintln!("{note}");
    for other in nearby_projects(board, input) {
        eprintln!(
            "warning: {} exists: if it holds the design's rules, copy it to {}",
            other.display(),
            path.display()
        );
    }
    Ok(())
}

/// Project files that may hold the design's rules for a board written to
/// `board` from `input`: the input's own `.kicad_pro`, and any other
/// `.kicad_pro` in the output folder that vcad didn't write.
fn nearby_projects(board: &std::path::Path, input: &std::path::Path) -> Vec<std::path::PathBuf> {
    let own = board.with_extension("kicad_pro");
    let not_vcad = |p: &std::path::Path| {
        std::fs::read_to_string(p).is_ok_and(|t| project_origin(&t) == ProjectOrigin::Other)
    };
    let mut found = Vec::new();
    let from_input = input.with_extension("kicad_pro");
    if from_input != own && from_input.is_file() && not_vcad(&from_input) {
        found.push(from_input);
    }
    let dir = board
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    if let Ok(entries) = std::fs::read_dir(dir) {
        let canon = |p: &std::path::Path| std::fs::canonicalize(p).ok();
        let mut more: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "kicad_pro"))
            .filter(|p| canon(p) != canon(&own) && !found.iter().any(|f| canon(f) == canon(p)))
            .filter(|p| not_vcad(p))
            .collect();
        more.sort();
        found.extend(more);
    }
    found
}

/// Net classes the board declares that no net is in, one name each.
fn empty_net_classes(pcb: &vcad_ir::ecad::Pcb) -> Vec<String> {
    pcb.rules
        .class_rules
        .iter()
        .filter(|c| {
            pcb.rules
                .net_class_assignments
                .get(&c.name)
                .is_none_or(|nets| nets.iter().all(|n| n.is_empty()))
        })
        .map(|c| c.name.clone())
        .collect()
}

fn export_loon(doc: &vcad_ir::Document, output: &PathBuf) -> Result<()> {
    use std::fs;

    let (source, unsupported) = vcad_ir::to_loon::document_to_loon_checked(doc);
    fs::write(output, &source)?;

    if unsupported.is_empty() {
        println!("Exported loon to {}", output.display());
    } else {
        eprintln!(
            "warning: loon export of '{}' dropped unsupported variants: {}",
            output.display(),
            unsupported.join(", ")
        );
        eprintln!(
            "         These nodes were replaced with comment placeholders and will not round-trip."
        );
        anyhow::bail!(
            "loon export incomplete — {} unsupported variant(s): {}",
            unsupported.len(),
            unsupported.join(", ")
        );
    }

    Ok(())
}

/// `vcad dfm <stl> --ruleset <name>`: run a named DFM ruleset over a mesh
/// and print pass/fail per rule with located examples and affordances.
/// Exit status is non-zero when any rule fails.
fn run_dfm_ruleset(
    input: &Path,
    ruleset: &str,
    pack_path: Option<&Path>,
    json: bool,
) -> Result<()> {
    use vcad_kernel::vcad_kernel_dfm::{run_dfm_mesh, DfmSeverity, RulePack};
    use vcad_printcheck::mesh::{Mesh, Orientation};

    let pack = match pack_path {
        Some(p) => RulePack::from_toml(&std::fs::read_to_string(p)?)
            .with_context(|| format!("parse rule pack {}", p.display()))?,
        None => RulePack::named(ruleset)
            .with_context(|| format!("unknown ruleset '{ruleset}' (try hobby-3axis-mill)"))?,
    };
    let mesh = Mesh::load_stl(input, Orientation::ZUp)?;
    let report = run_dfm_mesh(&mesh.tris, &pack);

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "{} — {} ({} triangles)",
            report.rule_pack_name,
            input.display(),
            mesh.tris.len()
        );
        for v in &report.rule_results {
            println!(
                "  {} {:<28} {}",
                if v.passed { "PASS" } else { "FAIL" },
                v.label,
                v.summary
            );
            for a in &v.affordances {
                println!("       -> {a}");
            }
            for issue in report.issues.iter().filter(|i| i.rule == v.rule).take(6) {
                let tag = match issue.severity {
                    DfmSeverity::Error => "error",
                    DfmSeverity::Warning => "warn",
                    DfmSeverity::Info => "info",
                };
                println!("       [{tag}] {}", issue.message);
            }
        }
        if report.rule_results.is_empty() {
            println!("  (ruleset '{ruleset}' has no mesh-domain rules; nothing checked)");
        }
        let failed = report.rule_results.iter().filter(|v| !v.passed).count();
        println!(
            "  {} of {} rules pass, score {}",
            report.rule_results.len() - failed,
            report.rule_results.len(),
            report.score()
        );
    }
    if report.rule_results.iter().any(|v| !v.passed) {
        std::process::exit(1);
    }
    Ok(())
}

/// The `floating_floor` DFM check (vcad.dfm/1, FDM pack): a flat
/// downward-facing triangle above first-layer height with NO geometry
/// below its footprint starts printing in mid-air — the slicer's
/// "floating cantilever", caught at export instead of in someone else's
/// tool.
///
/// Print orientation is the user's choice, not the model frame's, so the
/// check runs in all six axis-down candidates and reports which ones are
/// support-free. It only warns; supports are sometimes the plan.
fn warn_floating_floors(vertices: &[f32], indices: &[u32]) {
    if let Some(message) = floating_floor_message(vertices, indices) {
        eprintln!("{message}");
    }
}

/// What [`warn_floating_floors`] prints, or `None` for a part that is
/// support-free every way up.
fn floating_floor_message(vertices: &[f32], indices: &[u32]) -> Option<String> {
    // The support scan below is O(floors × triangles) per orientation. On a
    // big mesh it costs minutes (a 108-plate sheet-metal robot: ~780k
    // triangles, ~10 min) for a 3D-printing hint that rarely applies to a
    // mesh that large. Say so and skip, rather than stall the export.
    const MAX_TRIANGLES: usize = 200_000;
    // The triangle count alone does not bound the wait: 75k triangles, many
    // of them flat, took half a minute. So count the pairs to compare first.
    // The count is quick, and the order of the triangles does not change it.
    const MAX_PAIRS: usize = 2_000_000_000;
    let tri_count = indices.len() / 3;
    if tri_count > MAX_TRIANGLES {
        return Some(format!(
            "note[floating_floor]: print-orientation check skipped ({tri_count} triangles > \
             {MAX_TRIANGLES}); check the part you intend to print on its own"
        ));
    }
    // (label, index of the "up" coordinate, sign) — "down" = -sign axis.
    const ORIENTS: [(&str, usize, f64); 6] = [
        ("+Z up", 2, 1.0),
        ("-Z up", 2, -1.0),
        ("+Y up", 1, 1.0),
        ("-Y up", 1, -1.0),
        ("+X up", 0, 1.0),
        ("-X up", 0, -1.0),
    ];
    // Below this, hanging floors are bridge-scale slivers, not shelves.
    const MIN_AREA_MM2: f64 = 3.0;
    let scans = ORIENTS.map(|(_, up, sign)| floor_candidates(vertices, indices, up, sign));
    let pairs: usize = scans.iter().map(|(t, floors)| t.len() * floors.len()).sum();
    if pairs > MAX_PAIRS {
        return Some(format!(
            "note[floating_floor]: print-orientation check skipped (it would take too long: \
             {tri_count} triangles, many of them flat); if you intend to print this part, \
             check in your slicer where it needs supports"
        ));
    }
    let mut clean: Vec<&str> = Vec::new();
    let mut counts: Vec<(&str, f64)> = Vec::new();
    for ((label, ..), (tris, floors)) in ORIENTS.into_iter().zip(&scans) {
        let a = floating_floor_area(tris, floors);
        if a < MIN_AREA_MM2 {
            clean.push(label);
        }
        counts.push((label, a));
    }
    if clean.len() == ORIENTS.len() {
        return None; // clean every way up: nothing to say
    }
    Some(if clean.is_empty() {
        format!(
            "warning[floating_floor]: no support-free print orientation — \
             every axis-down choice leaves downward faces starting in \
             mid-air ({}). Re-orient a feature to a face, or plan supports.",
            counts
                .iter()
                .map(|(l, a)| format!("{l}: {a:.0} mm2"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    } else {
        format!(
            "note[floating_floor]: support-free print orientation(s): {}. \
             Other orientations have floating floors ({}).",
            clean.join(", "),
            counts
                .iter()
                .filter(|(_, a)| *a >= MIN_AREA_MM2)
                .map(|(l, a)| format!("{l}: {a:.0} mm2"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// One triangle, its corners turned so that world up is +Z.
type TurnedTriangle = ([f64; 3], [f64; 3], [f64; 3]);

/// The mesh with `axes[up]`·`sign` as world up, and the centre and area (mm²)
/// of each near-horizontal face above first-layer height.
fn floor_candidates(
    vertices: &[f32],
    indices: &[u32],
    up: usize,
    sign: f64,
) -> (Vec<TurnedTriangle>, Vec<([f64; 3], f64)>) {
    let v = |k: u32| {
        let i = (k as usize) * 3;
        let p = [
            vertices[i] as f64,
            vertices[i + 1] as f64,
            vertices[i + 2] as f64,
        ];
        // Rotate the chosen axis into +Z: z' = sign * p[up], and keep the
        // other two as the build-plane coordinates.
        let (a, b) = match up {
            0 => (p[1], p[2]),
            1 => (p[0], p[2]),
            _ => (p[0], p[1]),
        };
        [a, b, sign * p[up]]
    };
    let mut zmin = f64::INFINITY;
    let mut tris: Vec<TurnedTriangle> = Vec::new();
    let mut floors: Vec<([f64; 3], f64)> = Vec::new();
    for t in indices.as_chunks::<3>().0 {
        let (a, b, c) = (v(t[0]), v(t[1]), v(t[2]));
        for p in [&a, &b, &c] {
            zmin = zmin.min(p[2]);
        }
        tris.push((a, b, c));
    }
    for (a, b, c) in &tris {
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let w = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        let n = [
            u[1] * w[2] - u[2] * w[1],
            u[2] * w[0] - u[0] * w[2],
            u[0] * w[1] - u[1] * w[0],
        ];
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        if l < 1e-12 {
            continue;
        }
        // Winding orientation is not trusted here (export accepts meshes
        // from several producers): treat near-horizontal faces as floors
        // by |nz|, then let the support scan below decide.
        if (n[2] / l).abs() < 0.985 {
            continue;
        }
        let mid = [
            (a[0] + b[0] + c[0]) / 3.0,
            (a[1] + b[1] + c[1]) / 3.0,
            (a[2] + b[2] + c[2]) / 3.0,
        ];
        if mid[2] > zmin + 0.5 {
            floors.push((mid, l * 0.5));
        }
    }
    (tris, floors)
}

/// Total mid-air floor AREA (mm²) among the `floors` of [`floor_candidates`].
///
/// Area, not count: seam tessellation leaves sub-nozzle sliver ledges
/// (measured: a 0.18 mm annulus where a sphere hands off to a bore — 21
/// facets, bridges trivially). A latch shelf that actually fails is
/// hundreds of mm². The rule's threshold separates them.
fn floating_floor_area(tris: &[TurnedTriangle], floors: &[([f64; 3], f64)]) -> f64 {
    let mut hanging = 0.0f64;
    for (mid, area) in floors {
        let mut support_below = false;
        let mut solid_below = false;
        for (a, b, c) in tris {
            let xmin = a[0].min(b[0]).min(c[0]) - 1e-6;
            let xmax = a[0].max(b[0]).max(c[0]) + 1e-6;
            let ymin = a[1].min(b[1]).min(c[1]) - 1e-6;
            let ymax = a[1].max(b[1]).max(c[1]) + 1e-6;
            if mid[0] < xmin || mid[0] > xmax || mid[1] < ymin || mid[1] > ymax {
                continue;
            }
            let ztop = a[2].max(b[2]).max(c[2]);
            if ztop < mid[2] - 1e-4 {
                support_below = true;
                break;
            }
            let zbot = a[2].min(b[2]).min(c[2]);
            if zbot < mid[2] - 1e-4 {
                solid_below = true;
            }
        }
        // A "floor" with same-solid geometry continuing beneath it is a
        // ceiling seen from inside a cavity — not a floor at all.
        if !support_below && !solid_below {
            hanging += area;
        }
    }
    hanging
}

fn export_stl_bytes(vertices: &[f32], indices: &[u32]) -> Result<Vec<u8>> {
    let num_triangles = indices.len() / 3;
    let mut data = Vec::with_capacity(84 + num_triangles * 50);

    // 80-byte header
    data.extend_from_slice(
        b"vcad-cli STL export                                                             ",
    );
    // Number of triangles
    data.extend_from_slice(&(num_triangles as u32).to_le_bytes());

    for tri in indices.chunks(3) {
        let i0 = tri[0] as usize * 3;
        let i1 = tri[1] as usize * 3;
        let i2 = tri[2] as usize * 3;

        let v0 = [vertices[i0], vertices[i0 + 1], vertices[i0 + 2]];
        let v1 = [vertices[i1], vertices[i1 + 1], vertices[i1 + 2]];
        let v2 = [vertices[i2], vertices[i2 + 1], vertices[i2 + 2]];

        // Compute normal
        let e1 = [v1[0] - v0[0], v1[1] - v0[1], v1[2] - v0[2]];
        let e2 = [v2[0] - v0[0], v2[1] - v0[1], v2[2] - v0[2]];
        let nx = e1[1] * e2[2] - e1[2] * e2[1];
        let ny = e1[2] * e2[0] - e1[0] * e2[2];
        let nz = e1[0] * e2[1] - e1[1] * e2[0];
        let len = (nx * nx + ny * ny + nz * nz).sqrt();
        let (nx, ny, nz) = if len > 1e-10 {
            (nx / len, ny / len, nz / len)
        } else {
            (0.0, 0.0, 1.0)
        };

        // Normal
        data.extend_from_slice(&nx.to_le_bytes());
        data.extend_from_slice(&ny.to_le_bytes());
        data.extend_from_slice(&nz.to_le_bytes());
        // Vertices
        for v in [v0, v1, v2] {
            data.extend_from_slice(&v[0].to_le_bytes());
            data.extend_from_slice(&v[1].to_le_bytes());
            data.extend_from_slice(&v[2].to_le_bytes());
        }
        // Attribute byte count
        data.extend_from_slice(&0u16.to_le_bytes());
    }

    Ok(data)
}

/// Write the evaluated document to a binary GLB at `output`. Returns the
/// number of meshes written. Print-free so the TUI can surface the result
/// in its status line.
fn write_glb(doc: &vcad_ir::Document, output: &PathBuf) -> Result<usize> {
    use vcad_kernel_export::{build_glb, GlbMeshSpec, GlbSpec};

    let scene = crate::app::evaluate_scene(doc)?;
    vcad_eval::checked::refuse_uneven_scale(doc, &scene).map_err(anyhow::Error::msg)?;

    let mut f32_data: Vec<f32> = Vec::new();
    let mut u32_data: Vec<u32> = Vec::new();
    let mut meshes = Vec::new();
    for (i, part) in scene.parts.iter().enumerate() {
        if part.mesh.positions.is_empty() || part.mesh.indices.is_empty() {
            continue;
        }
        let pos_off = f32_data.len();
        f32_data.extend_from_slice(&part.mesh.positions);
        let normals = part.mesh.normals.as_ref().map(|n| {
            let off = f32_data.len();
            f32_data.extend_from_slice(n);
            [off, n.len()]
        });
        let idx_off = u32_data.len();
        u32_data.extend_from_slice(&part.mesh.indices);
        let name = doc
            .roots
            .get(i)
            .and_then(|r| doc.nodes.get(&r.root))
            .and_then(|n| n.name.clone())
            .unwrap_or_else(|| format!("part_{}", i + 1));
        meshes.push(GlbMeshSpec {
            name,
            positions: [pos_off, part.mesh.positions.len()],
            indices: [idx_off, part.mesh.indices.len()],
            normals,
            color: [0.71, 0.71, 0.75],
            metallic: 0.1,
            roughness: 0.7,
            emissive: None,
            emissive_strength: None,
            clearcoat: None,
            clearcoat_roughness: None,
            alpha: None,
            transform: None,
            mesh_key: None,
        });
    }
    // Assembly instances, placed in world space at the document's pose.
    for (name, mesh) in crate::app::placed_instance_meshes(doc, &scene) {
        let pos_off = f32_data.len();
        f32_data.extend_from_slice(&mesh.positions);
        let normals = mesh.normals.as_ref().map(|n| {
            let off = f32_data.len();
            f32_data.extend_from_slice(n);
            [off, n.len()]
        });
        let idx_off = u32_data.len();
        u32_data.extend_from_slice(&mesh.indices);
        meshes.push(GlbMeshSpec {
            name,
            positions: [pos_off, mesh.positions.len()],
            indices: [idx_off, mesh.indices.len()],
            normals,
            color: [0.71, 0.71, 0.75],
            metallic: 0.1,
            roughness: 0.7,
            emissive: None,
            emissive_strength: None,
            clearcoat: None,
            clearcoat_roughness: None,
            alpha: None,
            transform: None,
            mesh_key: None,
        });
    }
    if meshes.is_empty() {
        anyhow::bail!("Document has no geometry to export");
    }

    let count = meshes.len();
    let scene_name = output
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("vcad")
        .to_string();
    let glb = build_glb(
        &GlbSpec {
            name: scene_name,
            meshes,
            animation: None,
            scene_extras: None,
        },
        &f32_data,
        &u32_data,
    )
    .map_err(|e| anyhow::anyhow!("GLB build failed: {e}"))?;
    std::fs::write(output, glb)?;
    Ok(count)
}

fn export_step(doc: &vcad_ir::Document, output: &PathBuf, rules: ExportRules) -> Result<()> {
    let count = write_step_checked(doc, output, rules)?;
    println!(
        "Exported STEP ({} solid{}) to {}",
        count,
        if count == 1 { "" } else { "s" },
        output.display()
    );
    Ok(())
}

/// Write the evaluated document to AP214 STEP at `output`. Returns the number
/// of solids written. Mesh-only roots are refused by name (existing policy);
/// print-free so the TUI can surface the error in its status line.
fn write_step(doc: &vcad_ir::Document, output: &PathBuf) -> Result<usize> {
    write_step_checked(doc, output, ExportRules::default())
}

/// [`write_step`], with the options to refuse a tessellated result and to
/// write an open one.
///
/// Every root whose solid is not a clean analytic B-rep is reported on
/// stderr, naming the document node and the reason the writer fell back to
/// facets. With `strict_brep` the same finding is an error instead: a CAM
/// deliverable that silently arrives as 200 000 triangles is worse than one
/// that fails to build.
fn write_step_checked(
    doc: &vcad_ir::Document,
    output: &PathBuf,
    rules: ExportRules,
) -> Result<usize> {
    use vcad_kernel::Solid;

    // Evaluate the document through the kernel: booleans, transforms,
    // fillets, sweeps etc. all preserve BRep, so the result serializes to
    // AP214 with true analytic faces.
    let roots = vcad_eval::checked::evaluate_root_solids_with_sheet_metal(doc)
        .map_err(|e| anyhow::anyhow!("failed to evaluate document: {e}"))?;

    if roots.is_empty() {
        anyhow::bail!("Document has no geometry to export");
    }

    vcad_eval::empty_root::refuse_empty_roots(&roots).map_err(anyhow::Error::msg)?;

    // Refuse per-root, naming the offenders, instead of a blanket refusal.
    let mesh_only: Vec<String> = roots
        .iter()
        .filter(|r| !r.solid.as_ref().is_some_and(Solid::can_export_step))
        .map(|r| {
            let op = doc
                .nodes
                .get(&r.node_id)
                .and_then(|n| serde_json::to_value(&n.op).ok())
                .and_then(|v| v.get("type").and_then(|t| t.as_str().map(String::from)))
                .unwrap_or_else(|| "unknown op".to_string());
            match &r.name {
                Some(name) => format!("'{}' (node {}, {})", name, r.node_id, op),
                None => format!("node {} ({})", r.node_id, op),
            }
        })
        .collect();
    if !mesh_only.is_empty() {
        anyhow::bail!(
            "STEP export requires BRep geometry, but {} of {} root(s) evaluated to \
             mesh-only or empty solids: {}. These ops (e.g. mesh imports, degraded \
             booleans) have no analytic faces to serialize — export those parts as \
             STL, or fix the failing feature.",
            mesh_only.len(),
            roots.len(),
            mesh_only.join(", ")
        );
    }

    // Loud fallback: name every root that will serialize as facets, the
    // node that lost the representation, and why. This used to be
    // completely silent — a 265 MB "STEP" of one-triangle planes looked
    // exactly like a successful export.
    let mut degraded_roots: Vec<String> = Vec::new();
    for (i, root) in roots.iter().enumerate() {
        let Some(solid) = root.solid.as_ref() else {
            continue;
        };
        let label = match &root.name {
            Some(name) => format!("'{name}' (node {})", root.node_id),
            None => format!("node {} (part_{})", root.node_id, i + 1),
        };
        if solid.fidelity() != vcad_kernel::SolidFidelity::Analytic {
            let why = solid
                .why_not_brep()
                .unwrap_or_else(|| "no analytic surfaces".to_string());
            eprintln!("warning: STEP export of {label} is tessellated, not B-rep: {why}");
            for event in solid.degradations() {
                eprintln!("  - {event}");
            }
            degraded_roots.push(match solid.degradations().first() {
                Some(cause) => format!("{label}, from {cause}"),
                None => label,
            });
        } else {
            // Wrong-geometry events do not degrade the *representation*,
            // but they mean a cut was skipped: still worth saying.
            for event in solid.wrong_geometry_events() {
                eprintln!("warning: {label}: {event}");
            }
        }
    }
    if rules.strict_brep && !degraded_roots.is_empty() {
        anyhow::bail!(
            "--strict-brep: {} of {} root(s) would be written as tessellated facets: {}",
            degraded_roots.len(),
            roots.len(),
            degraded_roots.join("; ")
        );
    }

    let named: Vec<(&Solid, String)> = roots
        .iter()
        .enumerate()
        .filter_map(|(i, r)| {
            let name = r.name.clone().unwrap_or_else(|| format!("part_{}", i + 1));
            r.solid.as_ref().map(|s| (s, name))
        })
        .collect();
    let refs: Vec<(&Solid, &str)> = named.iter().map(|(s, n)| (*s, n.as_str())).collect();
    let buffer = Solid::solids_to_step_buffer(&refs)?;

    // Topology audit of what is about to be written: a CLOSED_SHELL whose
    // edges are not each used exactly twice is an open shell, and importers
    // (vcad's own included) build loose sheets or an empty solid from it
    // (#880). Fidelity alone can't see this — every face is analytic.
    let edge_use = vcad_kernel::vcad_kernel_step::closed_shell_edge_use(&buffer)
        .map_err(|e| anyhow::anyhow!("failed to audit STEP edge use: {e}"))?;
    if !edge_use.is_watertight() {
        let open: Vec<String> = edge_use.open_shells().map(|s| s.to_string()).collect();
        if rules.strict_brep {
            anyhow::bail!(
                "--strict-brep: {} of {} closed shell(s) are not watertight \
                 (every edge must be used by exactly two faces): {}",
                open.len(),
                edge_use.shells.len(),
                open.join("; ")
            );
        }
        rules.check_open(
            &vcad_eval::closed::open_step_parts(&buffer).map_err(anyhow::Error::msg)?,
        )?;
    }
    // An outline that runs into itself can have all its edges used twice and
    // still leave a face no reader can fill.
    let crossed: Vec<String> = edge_use
        .crossed_shells()
        .map(|s| {
            let name = s.solid_name.as_deref().unwrap_or("<unnamed>");
            let [x, y, z] = s.crossed_corners[0];
            let n = s.crossed_corners.len();
            format!("'{name}': {n} time(s), first at ({x:.3}, {y:.3}, {z:.3})")
        })
        .collect();
    if rules.strict_brep && !crossed.is_empty() {
        anyhow::bail!(
            "--strict-brep: the outline of a face runs into itself: {}",
            crossed.join("; ")
        );
    }

    // Last, read the file the way an import does. The checks above are about
    // the file, so a part that comes back open may still be right in it.
    if degraded_roots.is_empty() && edge_use.is_watertight() && crossed.is_empty() {
        for part in vcad_eval::closed::parts_read_back_open(&buffer).map_err(anyhow::Error::msg)? {
            eprintln!(
                "warning: vcad reads this STEP file back with an open surface: {part}. \
                 Check it in another CAD program before you use it."
            );
        }
    }

    std::fs::write(output, buffer)?;
    // Count what was actually serialized rather than what was evaluated, so
    // the caller's message can't drift from the file if the guard above ever
    // stops rejecting every solid-less root.
    Ok(named.len())
}

/// Recognise holes and bolt patterns in a STEP file and print them.
///
/// The text form is written for someone about to design a mating part: what
/// the pattern is, how big, and where each hole sits *relative to the pattern*
/// — absolute angles depend on how the vendor happened to place the model and
/// make the same part look different in two files.
fn recognize_features(input: &PathBuf, json: bool, min_count: usize) -> Result<()> {
    use vcad_kernel_features::{PatternKind, PatternMember};

    let report = vcad_kernel_features::step::recognize_step_file(input)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    let env = report.envelope();
    let axis = env.dominant_axis;
    println!("{}", input.display());
    println!(
        "  axis            ({:.3}, {:.3}, {:.3})",
        axis.x, axis.y, axis.z
    );
    match env.body_od_mm {
        Some(od) => println!(
            "  body OD         {od:.3} mm  (largest coaxial cylinder; bbox across the axis reads {:.3})",
            env.bbox_across_axis_mm
        ),
        None => println!("  body OD         n/a (no coaxial cylinder)"),
    }
    println!("  axial length    {:.3} mm", env.axial_length_mm);
    println!("  components      {}", report.components.len());

    for component in &report.components {
        let patterns: Vec<_> = component
            .report
            .patterns
            .iter()
            .filter(|p| p.count >= min_count)
            .collect();
        if patterns.is_empty() {
            continue;
        }
        println!("\n{} ({} faces)", component.name, component.face_count);
        for (idx, p) in component.report.patterns.iter().enumerate() {
            if p.count < min_count {
                continue;
            }
            println!("  [{idx}] {}", p.describe());
            if let PatternKind::BoltCircle { .. } = p.kind {
                let angles: Vec<String> = p
                    .members
                    .iter()
                    .map(|m: &PatternMember| format!("{:.3}", m.angle_deg))
                    .collect();
                println!("       angles rel. to pattern: {}", angles.join(", "));
                if let Some(abs) = p.first_member_absolute_deg {
                    println!("       first hole at {abs:.3} deg absolute (placement-dependent)");
                }
            }
            let axial = p
                .members
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |a, m| {
                    (a.0.min(m.axial_start), a.1.max(m.axial_end))
                });
            println!(
                "       axial extent along the pattern axis: [{:.3}, {:.3}]",
                axial.0, axial.1
            );
        }
        for rel in &component.report.relations {
            if !rel.bisects_adjacent {
                continue;
            }
            println!(
                "  [{}] bisects adjacent holes of [{}] (phase {:.3} deg)",
                rel.subject, rel.reference, rel.phase_deg
            );
        }
    }
    Ok(())
}

fn import_step(input: &PathBuf, output: &PathBuf, name: Option<String>) -> Result<()> {
    use std::fs;

    // Derive name from filename if not provided
    let part_name = name.unwrap_or_else(|| {
        input
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("imported")
            .to_string()
    });

    // The same document the Mac app builds: one root per placed assembly
    // occurrence, named after it, coloured from the file's STYLED_ITEMs.
    let read = vcad_kernel::vcad_kernel_step::read_step_with_report(input)?;
    if let Some(summary) = read.report.summary() {
        let skipped = read.report.total_skipped_faces();
        if skipped > 0 {
            eprintln!(
                "warning: STEP import skipped {skipped} face(s) with unsupported surface types:"
            );
        } else {
            eprintln!("warning: this STEP file can't be read completely:");
        }
        eprintln!("{summary}");
    }
    let open = read.report.open_shell_count();
    if open > 0 {
        eprintln!(
            "note: {open} of {} bod{} imported as open shells (surface model, not closed \
             solids): they mesh and export, but have no volume",
            read.solids.len(),
            if read.solids.len() == 1 { "y" } else { "ies" }
        );
    }
    if read.solids.is_empty() {
        anyhow::bail!("No solids found in STEP file");
    }
    let doc =
        vcad_eval::step_doc::step_assembly_document(&read, &input.to_string_lossy(), &part_name);

    // Write the document
    let json = doc.to_json()?;
    fs::write(output, json)?;

    println!(
        "Imported {} solid(s), {} placed part(s) from {} to {}",
        read.solids.len(),
        doc.roots.len(),
        input.display(),
        output.display()
    );
    Ok(())
}

/// Read a .vcad file and return the materialized IR document.
/// Auto-detects CRDT (v0.4) vs legacy v1 JSON shapes. A `.loon` input is
/// evaluated to a document first.
#[allow(clippy::ptr_arg)] // callers all hold PathBufs
fn load_vcad_document(file: &PathBuf) -> Result<vcad_ir::Document> {
    // Work from the absolute path. `.loon` evaluation already anchors
    // `import-mesh` paths to the file's directory; with a relative input that
    // anchor is itself relative, and re-anchoring it below doubled the
    // directory (`a/b/a/b/m.stl`), silently dropping every mesh part.
    let abs = file.canonicalize().unwrap_or_else(|_| file.clone());
    let file = &abs;
    let mut doc = load_vcad_document_raw(file)?;
    // Anchor relative mesh references to the document's own directory — see
    // the note in `load_doc`. Without this, a committed URDF import evaluates
    // to nothing unless the CLI happens to be run from the right place.
    if let Some(dir) = file.parent() {
        vcad_eval::resolve_mesh_paths(&mut doc, dir);
    }
    Ok(doc)
}

/// Every KiCad file the CLI writes is y down; a board from the MCP server isn't.
fn refuse_mcp_board(input: &std::path::Path, pcb: &vcad_ir::ecad::Pcb) -> Result<()> {
    let file: Option<serde_json::Value> = std::fs::read(input)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    let stored = file.as_ref().and_then(|f| f.pointer("/pcb"));
    vcad_ir::board_frame::refuse_for_kicad(pcb, stored)
        .map_err(|e| anyhow::anyhow!("{}: {e}", input.display()))
}

fn load_vcad_document_raw(file: &PathBuf) -> Result<vcad_ir::Document> {
    use std::fs;

    if is_loon(file) {
        return vcad_eval::timings::stage("loon parse + eval", || eval_loon(file));
    }
    reject_set_for(file)?;
    use vcad_app::materializer::materialize;
    use vcad_app::migrate::{detect_format, FileFormat};
    use vcad_crdt::CrdtDocument;

    let bytes = fs::read(file)?;
    match detect_format(&bytes) {
        FileFormat::V2Crdt => {
            let crdt = CrdtDocument::load(&bytes)
                .map_err(|e| anyhow::anyhow!("CRDT load failed: {}", e))?;
            Ok(materialize(&crdt).document)
        }
        FileFormat::V1Json => {
            let json = std::str::from_utf8(&bytes)
                .map_err(|e| anyhow::anyhow!("invalid utf-8 in v1 JSON: {}", e))?;
            Ok(vcad_ir::Document::from_json(json)?)
        }
        FileFormat::Unknown => {
            // Not CRDT and not JSON — try v0.2 VCode (token-efficient text
            // format) before giving up, so `vcad info` / `vcad export` can
            // read VCode documents directly.
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| anyhow::anyhow!("unrecognized .vcad file format"))?;
            vcad_ir::vcode::from_vcode(text.trim())
                .map_err(|e| anyhow::anyhow!("unrecognized .vcad file format (VCode parse: {e})"))
        }
    }
}

/// Locate the parameter-table file: the `--file` argument, else `$VCAD_PARAMS`,
/// else `params.loon` in the working directory.
fn params_file(explicit: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    if let Ok(p) = std::env::var("VCAD_PARAMS") {
        return Ok(PathBuf::from(p));
    }
    let default = PathBuf::from("params.loon");
    if default.exists() {
        return Ok(default);
    }
    anyhow::bail!(
        "no parameter-table file — pass --file <path>, set VCAD_PARAMS, or put a \
         params.loon in the working directory"
    )
}

fn load_variant_set(file: Option<PathBuf>) -> Result<(PathBuf, vcad_loon::variants::VariantSet)> {
    let path = params_file(file)?;
    let source =
        std::fs::read_to_string(&path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    let set = vcad_loon::variants::parse(&source)
        .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    Ok((path, set))
}

fn run_params(command: ParamsCommands) -> Result<()> {
    match command {
        ParamsCommands::Resolve {
            variant,
            file,
            table,
        } => {
            let (path, set) = load_variant_set(file)?;
            let resolved = set
                .resolve(&variant)
                .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
            if table {
                println!(
                    "{} ({}), effective scale {}",
                    resolved.name,
                    resolved.chain.join(" → "),
                    resolved.effective_scale
                );
                let w = resolved
                    .params
                    .iter()
                    .map(|p| p.name.len())
                    .max()
                    .unwrap_or(0);
                for p in &resolved.params {
                    let value = format!("{}{}", p.value, p.unit.as_deref().unwrap_or(""));
                    println!(
                        "  {:<w$}  {:>10}  {}",
                        p.name,
                        value,
                        p.source.explain(),
                        w = w
                    );
                }
            } else {
                println!("{}", serde_json::to_string_pretty(&resolved)?);
            }
        }
        ParamsCommands::Diff {
            a,
            b,
            file,
            json,
            exit_code,
        } => {
            let (path, set) = load_variant_set(file)?;
            let diff = set
                .diff(&a, &b)
                .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
            if json {
                println!("{}", serde_json::to_string_pretty(&diff)?);
            } else {
                print!("{}", diff.render());
            }
            if exit_code && !diff.entries.is_empty() {
                std::process::exit(1);
            }
        }
        ParamsCommands::List { file } => {
            let (path, set) = load_variant_set(file)?;
            println!("{}", path.display());
            let mut tables: Vec<_> = set.tables.values().collect();
            tables.sort_by(|a, b| a.name.cmp(&b.name));
            for t in tables {
                println!("  table {} ({} parameters)", t.name, t.order.len());
            }
            let mut variants: Vec<_> = set.variants.values().collect();
            variants.sort_by(|a, b| a.name.cmp(&b.name));
            for v in variants {
                let scale = match v.scale {
                    Some(s) => format!(", scale {s}"),
                    None => String::new(),
                };
                println!(
                    "  variant {} (from {}{}, {} overlays)",
                    v.name,
                    v.parent,
                    scale,
                    v.overlays.len()
                );
            }
        }
    }
    Ok(())
}

fn show_info(file: &PathBuf) -> Result<()> {
    let doc = load_vcad_document(file)?;

    println!("vcad document: {}", file.display());
    println!("  Version: {}", doc.version);
    println!("  Nodes: {}", doc.nodes.len());
    println!("  Materials: {}", doc.materials.len());
    println!("  Scene entries: {}", doc.roots.len());

    if !doc.roots.is_empty() {
        println!("\nScene:");
        for (i, entry) in doc.roots.iter().enumerate() {
            let node = doc.nodes.get(&entry.root);
            let name = node
                .and_then(|n| n.name.as_ref())
                .map(|s| s.as_str())
                .unwrap_or("unnamed");
            println!("  {}: {} (material: {})", i + 1, name, entry.material);
        }
    }

    // Evaluate with timing and show mesh stats + breakdown.
    match crate::app::evaluate_document_timed(&doc, false) {
        Ok((meshes, timing)) => {
            let total_tris: usize = meshes.iter().map(|m| m.indices.len() / 3).sum();
            let total_verts: usize = meshes.iter().map(|m| m.vertices.len() / 3).sum();
            println!("\nMesh stats:");
            println!("  Total triangles: {}", total_tris);
            println!("  Total vertices: {}", total_verts);
            print_timing(&timing);
        }
        Err(e) => {
            println!("\nFailed to evaluate: {}", e);
        }
    }

    Ok(())
}

/// Print an `EvalTiming` breakdown that mirrors the JS `Engine.logTiming`
/// formatter ([packages/engine/src/index.ts:221]). Phase summary line
/// followed by a per-node line sorted by `eval_ms` desc, filtered to
/// `eval_ms > 1ms`.
fn print_timing(timing: &vcad_eval::EvalTiming) {
    println!("\nTiming:");
    let mut summary = vec![format!("total:{:.0}ms", timing.total_ms)];
    if let Some(p) = timing.parse_ms {
        summary.push(format!("parse:{:.0}ms", p));
    }
    summary.push(format!("tess:{:.0}ms", timing.tessellate_ms));
    if let Some(s) = timing.serialize_ms {
        summary.push(format!("ser:{:.0}ms", s));
    }
    if timing.clash_ms > 0.5 {
        summary.push(format!("clash:{:.0}ms", timing.clash_ms));
    }
    if timing.assembly_ms > 0.5 {
        summary.push(format!("asm:{:.0}ms", timing.assembly_ms));
    }
    println!("  [TIMING] {}", summary.join(" "));

    let mut nodes: Vec<(&String, &vcad_eval::NodeTiming)> = timing.nodes.iter().collect();
    nodes.sort_by(|a, b| {
        b.1.eval_ms
            .partial_cmp(&a.1.eval_ms)
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let hot: Vec<String> = nodes
        .iter()
        .filter(|(_, n)| n.eval_ms > 1.0)
        .map(|(id, n)| {
            if n.mesh_ms > 0.5 {
                format!("{}#{}:{:.0}ms(mesh:{:.0})", n.op, id, n.eval_ms, n.mesh_ms)
            } else {
                format!("{}#{}:{:.0}ms", n.op, id, n.eval_ms)
            }
        })
        .collect();
    if !hot.is_empty() {
        println!("           {}", hot.join(" > "));
    }
}

/// The `--floating-base` family of flags, shared by `import-urdf` and
/// `simulate`.
struct FloatingBase {
    /// Synthesize a world link + 6-DOF joint when the URDF declares none.
    enabled: bool,
    /// Link to attach it to (default: the tree's root link).
    link: Option<String>,
    /// Initial base height in mm, written as the joint's `parentAnchor.z`.
    spawn_height_mm: Option<f64>,
}

fn import_urdf(
    input: &PathBuf,
    output: &PathBuf,
    floating: FloatingBase,
    relative_meshes: bool,
) -> Result<()> {
    use std::fs;
    use vcad_kernel_urdf::UrdfReadOptions;

    // Import the URDF file
    // Relative to the OUTPUT's directory: that is what the loader resolves
    // against, and it is usually not the URDF's directory.
    let rel_base = if relative_meshes {
        let dir = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_path_buf())
            .unwrap_or_else(|| PathBuf::from("."));
        fs::create_dir_all(&dir)?;
        Some(dir)
    } else {
        None
    };
    let opts = UrdfReadOptions {
        urdf_dir: input.parent().map(|p| p.to_path_buf()),
        floating_base: floating.enabled,
        floating_base_link: floating.link,
        spawn_height_mm: floating.spawn_height_mm,
        mesh_paths_relative_to: rel_base,
        ..UrdfReadOptions::default()
    };
    let doc = vcad_kernel_urdf::read_urdf_with_options(input, &opts)?;
    // Report what the document actually says, not what was requested — the
    // flag is a no-op on a URDF that already declares a floating joint unless
    // a spawn height was given, and a message that claims otherwise is how a
    // robot ends up silently spawning at the world origin.
    match doc
        .joints
        .iter()
        .flat_map(|js| js.iter())
        .find(|j| matches!(j.kind, vcad_ir::JointKind::Free))
    {
        Some(j) => println!(
            "Floating base: 6-DOF root joint '{}' at z = {} mm",
            j.id, j.parent_anchor.z
        ),
        None if floating.enabled => {
            println!("Floating base: requested but NOT created — the robot is welded to the world")
        }
        None => {}
    }

    // Write the document
    let json = doc.to_json()?;
    fs::write(output, json)?;

    // Count parts and joints
    let num_parts = doc.part_defs.as_ref().map(|p| p.len()).unwrap_or(0);
    let num_joints = doc.joints.as_ref().map(|j| j.len()).unwrap_or(0);

    println!(
        "Imported URDF {} parts, {} joints from {} to {}",
        num_parts,
        num_joints,
        input.display(),
        output.display()
    );
    Ok(())
}

fn simulate_file(
    input: &PathBuf,
    steps: u32,
    dt: f64,
    log_every: u32,
    package_roots: &[PathBuf],
    floating: FloatingBase,
) -> Result<()> {
    use vcad_kernel_physics::PhysicsWorld;
    use vcad_kernel_urdf::UrdfReadOptions;

    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    let doc = match ext.as_str() {
        "urdf" | "xml" => {
            let opts = UrdfReadOptions {
                package_roots: package_roots.to_vec(),
                urdf_dir: input.parent().map(|p| p.to_path_buf()),
                floating_base: floating.enabled,
                floating_base_link: floating.link,
                spawn_height_mm: floating.spawn_height_mm,
                // This path simulates in place from a URDF; absolute paths are
                // right here, nothing is being written out to commit.
                mesh_paths_relative_to: None,
            };
            vcad_kernel_urdf::read_urdf_with_options(input, &opts)?
        }
        // `load_vcad_document` evaluates `.loon` source, auto-detects CRDT vs
        // v1 JSON, and anchors mesh references to the document's directory.
        "vcad" | "json" | "loon" => load_vcad_document(input)?,
        other => anyhow::bail!(
            "simulate: unsupported input extension '{}' (expected .vcad, .loon, or .urdf)",
            other
        ),
    };

    let robot_name = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("robot");
    let num_parts = doc.part_defs.as_ref().map(|p| p.len()).unwrap_or(0);
    let num_joints_doc = doc.joints.as_ref().map(|j| j.len()).unwrap_or(0);

    let mut world = PhysicsWorld::from_document(&doc)?;
    let joint_ids = world.joint_ids();

    println!(
        "robot '{}': {} parts, {} joints (URDF) -> {} actuated DOF",
        robot_name,
        num_parts,
        num_joints_doc,
        joint_ids.len()
    );
    println!(
        "stepping {} times at dt={:.6}s ({:.2} Hz, total {:.3}s sim time)",
        steps,
        dt,
        1.0 / dt,
        steps as f64 * dt,
    );

    let dt_f32 = dt as f32;
    for s in 1..=steps {
        world.try_step(dt_f32)?;
        if log_every > 0 && (s % log_every == 0 || s == steps) {
            let states = world.get_joint_states();
            let max_speed = states
                .values()
                .map(|js| js.velocity.abs())
                .fold(0.0_f64, f64::max);
            let max_pos = states
                .values()
                .map(|js| js.position.abs())
                .fold(0.0_f64, f64::max);
            println!(
                "  step {:>5} / {}  t={:.3}s  |q|_max={:.3}  |qdot|_max={:.3}",
                s,
                steps,
                s as f64 * dt,
                max_pos,
                max_speed,
            );
        }
    }

    println!("done. final joint states:");
    let states = world.get_joint_states();
    for jid in &joint_ids {
        if let Some(js) = states.get(jid) {
            println!(
                "  {:<32}  q={:>8.3}  qdot={:>8.3}",
                jid, js.position, js.velocity
            );
        }
    }

    Ok(())
}

fn export_urdf(doc: &vcad_ir::Document, output: &PathBuf) -> Result<()> {
    vcad_kernel_urdf::write_urdf(doc, output)?;

    // Count parts and joints
    let num_parts = doc
        .part_defs
        .as_ref()
        .map(|p| p.len())
        .unwrap_or(doc.roots.len());
    let num_joints = doc.joints.as_ref().map(|j| j.len()).unwrap_or(0);

    println!(
        "Exported URDF with {} links, {} joints to {}",
        num_parts,
        num_joints,
        output.display()
    );
    Ok(())
}

/// Export from a document (for REPL use).
pub fn export_file_from_doc(doc: &vcad_ir::Document, output: &PathBuf) -> Result<()> {
    let ext = output.extension().and_then(|e| e.to_str()).unwrap_or("");
    match ext.to_lowercase().as_str() {
        "stl" => {
            let mut combined_verts = Vec::new();
            let mut combined_idxs = Vec::new();
            for mesh in &crate::app::closed_meshes(doc)? {
                let base_idx = (combined_verts.len() / 3) as u32;
                combined_verts.extend_from_slice(&mesh.vertices);
                for idx in &mesh.indices {
                    combined_idxs.push(idx + base_idx);
                }
            }
            let stl_bytes = export_stl_bytes(&combined_verts, &combined_idxs)?;
            std::fs::write(output, stl_bytes)?;
        }
        "step" | "stp" => {
            export_step(doc, output, ExportRules::default())?;
        }
        "urdf" => {
            export_urdf(doc, output)?;
        }
        _ => {
            anyhow::bail!("Unknown output format: {}", ext);
        }
    }
    Ok(())
}

/// `vcad check` — printability lint on an exported mesh.
///
/// Exits the process with 1 on a dirty verdict rather than returning an error,
/// so CI sees a lint failure (findings already printed) and not a crash.
#[allow(clippy::too_many_arguments)]
fn run_check(
    input: &std::path::Path,
    orientation: &str,
    nozzle: f64,
    max_bridge: f64,
    crack_threshold: f64,
    max_overhang: f64,
    strict_overhangs: bool,
    pitch: Option<f64>,
    section_step: f64,
    allow_bridge: &[String],
    json: bool,
) -> Result<()> {
    use vcad_printcheck::{check_file, render_text, Options, Orientation};

    let orientation = Orientation::parse(orientation).ok_or_else(|| {
        anyhow::anyhow!("unknown orientation `{orientation}` (expected one of z, -z, x, -x, y, -y)")
    })?;
    let mut allow_bridges = Vec::new();
    for spec in allow_bridge {
        let (a, b) = spec
            .split_once(':')
            .ok_or_else(|| anyhow::anyhow!("--allow-bridge wants Z0:Z1, got `{spec}`"))?;
        let lo: f64 = a
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("--allow-bridge: `{a}` is not a number"))?;
        let hi: f64 = b
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("--allow-bridge: `{b}` is not a number"))?;
        if hi < lo {
            anyhow::bail!("--allow-bridge {spec}: the range runs backwards");
        }
        allow_bridges.push((lo, hi));
    }

    let opts = Options {
        orientation,
        nozzle,
        max_bridge,
        crack_threshold,
        max_overhang,
        strict_overhangs,
        pitch: pitch.unwrap_or(nozzle),
        section_step,
        allow_bridges,
        ..Default::default()
    };
    let report = check_file(input, &opts)?;

    if json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        print!("{}", render_text(&report));
    }
    if !report.ok {
        std::process::exit(1);
    }
    Ok(())
}

#[cfg(feature = "printer")]
fn run_print_command(
    input: &PathBuf,
    printer: Option<&str>,
    profile: &str,
    output: Option<PathBuf>,
    offline: bool,
    confirm: bool,
    rules: ExportRules,
) -> Result<()> {
    let ext = input
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let stem = input
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("part")
        .to_string();
    let (vertices, indices) = if ext == "stl" {
        let (v, i) = printer_cmd::load_stl(input)?;
        rules.check_open(vcad_eval::closed::open_part(&stem, &v, &i).as_slice())?;
        (v, i)
    } else {
        let meshes = checked_meshes(&load_vcad_document(input)?, rules)?;
        let mut v = Vec::new();
        let mut i = Vec::new();
        for m in &meshes {
            let base = (v.len() / 3) as u32;
            v.extend_from_slice(&m.vertices);
            i.extend(m.indices.iter().map(|x| x + base));
        }
        (v, i)
    };
    let fil = print_job::filament(profile)?;
    let job = print_job::prepare(&stem, vertices, indices, fil.clone())?;
    let out = output.unwrap_or_else(|| input.with_file_name(format!("{stem}.gcode.3mf")));
    std::fs::write(&out, &job.archive)?;
    println!(
        "{}: {} layers, ~{} min moving, {} {}°C/{}°C, lint clean, printcheck {}",
        out.display(),
        job.layers,
        (job.lint.total_s / 60.0).ceil(),
        fil.kind,
        fil.nozzle,
        fil.bed,
        if job.printcheck.ok { "ok" } else { "FAILED" }
    );
    let name = out
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("part.gcode.3mf")
        .to_string();
    let outcome = if offline {
        printer_cmd::run_print_job::<vcad_slicer_bambu::link::FakePrinter>(
            None, &job, &name, confirm, None,
        )?
    } else {
        let entry = printer_cmd::load_entry(printer)?;
        let model_id = entry.model_id();
        let mut lan = vcad_slicer_bambu::link::LanPrinter::new(entry)?;
        printer_cmd::run_print_job(Some(&mut lan), &job, &name, confirm, model_id)?
    };
    match outcome {
        printer_cmd::PrintOutcome::DryRunOffline => {
            println!("dry run (offline): file checks pass; printer not contacted")
        }
        printer_cmd::PrintOutcome::DryRunGatesPass => println!(
            "dry run: every print gate passes; nothing uploaded. Re-run with --confirm-print to print."
        ),
        printer_cmd::PrintOutcome::Sent => {
            println!("print started. Stop is on the printer touchscreen.")
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn slice_file(
    input: &PathBuf,
    output: &PathBuf,
    profile: &str,
    layer_height: Option<f64>,
    wall_count: Option<u32>,
    infill: Option<u32>,
    support: bool,
    print_temp: Option<u32>,
    bed_temp: Option<u32>,
    smart: bool,
    explain: bool,
    rules: ExportRules,
) -> Result<()> {
    use vcad_slicer::{SliceResult, SliceSettings};
    use vcad_slicer_gcode::{GcodeSettings, PrinterProfile};

    let doc = load_vcad_document(input)?;
    let meshes = checked_meshes(&doc, rules)?;

    if meshes.is_empty() {
        anyhow::bail!("No geometry to slice");
    }

    // Combine all meshes
    let mut combined_verts = Vec::new();
    let mut combined_idxs = Vec::new();
    for mesh in &meshes {
        let base_idx = (combined_verts.len() / 3) as u32;
        combined_verts.extend_from_slice(&mesh.vertices);
        for idx in &mesh.indices {
            combined_idxs.push(idx + base_idx);
        }
    }

    let mesh = vcad_kernel_tessellate::TriangleMesh {
        vertices: combined_verts,
        indices: combined_idxs,
        normals: Vec::new(),
        face_kinds: Vec::new(),
        face_ids: Vec::new(),
    };

    // Resolve printer profile
    let printer_profile = match profile {
        "bambu_x1c" => PrinterProfile::bambu_x1c(),
        "bambu_p1s" => PrinterProfile::bambu_p1s(),
        "bambu_a1" => PrinterProfile::bambu_a1(),
        "bambu_a1_mini" => PrinterProfile::bambu_a1_mini(),
        "ender3" => PrinterProfile::ender3(),
        "prusa_mk4" => PrinterProfile::prusa_mk4(),
        "voron_24" => PrinterProfile::voron_24(),
        _ => PrinterProfile::generic(),
    };

    // Build settings — use smart defaults from BRep analysis if requested
    let settings = if smart {
        // Try to get BRep data for analysis
        let solid = try_build_solid(&doc);
        if let Some(solid) = solid {
            if let Some(brep) = solid.brep() {
                let volume = solid.volume();
                let surface_area = solid.surface_area();
                let analysis =
                    vcad_slicer::analyze::analyze_for_printing(brep, volume, surface_area);
                let params = vcad_slicer::smart_defaults::PrinterParams {
                    nozzle_diameter: printer_profile.nozzle_diameter,
                    bed_x: printer_profile.bed_x,
                    bed_y: printer_profile.bed_y,
                    bed_z: printer_profile.bed_z,
                };
                let smart_defaults =
                    vcad_slicer::smart_defaults::recommend_settings(&analysis, &params);

                if explain {
                    println!("\nBRep Analysis:");
                    for note in &analysis.notes {
                        println!("  - {}", note);
                    }
                    println!("\nSmart Defaults:");
                    for rec in &smart_defaults.recommendations {
                        println!("  {} = {} — {}", rec.setting, rec.value, rec.reason);
                    }
                    println!();
                }

                // Allow CLI overrides on top of smart defaults
                let mut s = smart_defaults.settings;
                if let Some(lh) = layer_height {
                    s.layer_height = lh;
                }
                if let Some(wc) = wall_count {
                    s.wall_count = wc;
                }
                if let Some(inf) = infill {
                    s.infill_density = inf as f64 / 100.0;
                }
                if support {
                    s.support_enabled = true;
                }
                s
            } else {
                if explain {
                    println!("  Note: No BRep data available, using manual defaults");
                }
                SliceSettings {
                    layer_height: layer_height.unwrap_or(0.2),
                    wall_count: wall_count.unwrap_or(3),
                    infill_density: infill.map(|i| i as f64 / 100.0).unwrap_or(0.15),
                    support_enabled: support,
                    ..Default::default()
                }
            }
        } else {
            if explain {
                println!("  Note: Could not build solid for analysis, using manual defaults");
            }
            SliceSettings {
                layer_height: layer_height.unwrap_or(0.2),
                wall_count: wall_count.unwrap_or(3),
                infill_density: infill.map(|i| i as f64 / 100.0).unwrap_or(0.15),
                support_enabled: support,
                ..Default::default()
            }
        }
    } else {
        SliceSettings {
            layer_height: layer_height.unwrap_or(0.2),
            wall_count: wall_count.unwrap_or(3),
            infill_density: infill.map(|i| i as f64 / 100.0).unwrap_or(0.15),
            support_enabled: support,
            ..Default::default()
        }
    };

    println!("Slicing with profile: {}", printer_profile.name);
    println!(
        "  Layer height: {:.2}mm, Walls: {}, Infill: {}%, Support: {}",
        settings.layer_height,
        settings.wall_count,
        (settings.infill_density * 100.0) as u32,
        if settings.support_enabled {
            "on"
        } else {
            "off"
        }
    );

    let result: SliceResult = vcad_slicer::slice(&mesh, &settings)?;
    println!(
        "  {} layers, {:.1}g filament, ~{}",
        result.stats.layer_count,
        result.stats.filament_grams,
        format_duration(result.stats.print_time_seconds),
    );

    let ext = output.extension().and_then(|e| e.to_str()).unwrap_or("");
    match ext.to_lowercase().as_str() {
        "gcode" => {
            let pt = print_temp.unwrap_or(printer_profile.default_print_temp);
            let bt = bed_temp.unwrap_or(printer_profile.default_bed_temp);
            let gcode_settings = GcodeSettings {
                printer: printer_profile,
                print_temp: pt,
                bed_temp: bt,
                ..Default::default()
            };
            let gcode = vcad_slicer_gcode::generate_gcode(&result, gcode_settings);
            std::fs::write(output, gcode)?;
            println!("Exported G-code to {}", output.display());
        }
        "3mf" => {
            use vcad_slicer_bambu::{PrintSettings, ThreeMfModel};

            let pt = print_temp.unwrap_or(printer_profile.default_print_temp);
            let bt = bed_temp.unwrap_or(printer_profile.default_bed_temp);

            let mut model = ThreeMfModel::new(
                input
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("model")
                    .to_string(),
                mesh.vertices,
                mesh.indices,
            );
            model.settings = PrintSettings {
                layer_height: settings.layer_height,
                first_layer_height: settings.first_layer_height,
                wall_count: settings.wall_count,
                infill_density: settings.infill_density,
                print_temp: pt,
                bed_temp: bt,
                ..Default::default()
            };
            let bytes = model.to_bytes()?;
            std::fs::write(output, bytes)?;
            println!("Exported 3MF to {}", output.display());
        }
        _ => {
            anyhow::bail!("Unknown output format '{}'. Use .gcode or .3mf", ext);
        }
    }

    Ok(())
}

/// Try to build a Solid from the first root of a document for BRep analysis.
fn try_build_solid(doc: &vcad_ir::Document) -> Option<vcad_kernel::Solid> {
    use vcad_kernel::Solid;

    if doc.roots.is_empty() {
        return None;
    }

    let root_id = doc.roots[0].root;
    let root_node = doc.nodes.get(&root_id)?;

    match &root_node.op {
        vcad_ir::CsgOp::Cube { size } => Some(Solid::cube(size.x, size.y, size.z)),
        vcad_ir::CsgOp::Cylinder {
            radius,
            height,
            segments,
        } => Some(Solid::cylinder(
            *radius,
            *height,
            if *segments == 0 { 32 } else { *segments },
        )),
        vcad_ir::CsgOp::Sphere { radius, segments } => Some(Solid::sphere(
            *radius,
            if *segments == 0 { 32 } else { *segments },
        )),
        vcad_ir::CsgOp::Cone {
            radius_bottom,
            radius_top,
            height,
            segments,
        } => Some(Solid::cone(
            *radius_bottom,
            *radius_top,
            *height,
            if *segments == 0 { 32 } else { *segments },
        )),
        vcad_ir::CsgOp::Torus {
            major_radius,
            minor_radius,
            segments,
        } => Some(Solid::torus(
            *major_radius,
            *minor_radius,
            if *segments == 0 { 32 } else { *segments },
        )),
        vcad_ir::CsgOp::Wedge { size } => Some(Solid::wedge(size.x, size.y, size.z)),
        vcad_ir::CsgOp::Prism {
            sides,
            radius,
            height,
        } => Some(Solid::prism(*sides, *radius, *height)),
        _ => None,
    }
}

fn format_duration(seconds: f64) -> String {
    let hours = (seconds / 3600.0) as u32;
    let minutes = ((seconds % 3600.0) / 60.0) as u32;
    if hours > 0 {
        format!("{}h {}m", hours, minutes)
    } else {
        format!("{}m", minutes)
    }
}

fn create_new(file: &PathBuf, template: &str) -> Result<()> {
    use vcad_ir::{CsgOp, Document, Node, SceneEntry, Vec3};

    let mut doc = Document::new();

    match template {
        "empty" => {
            // Empty document - nothing to add
        }
        "cube" => {
            doc.nodes.insert(
                1,
                Node {
                    id: 1,
                    name: Some("Cube".to_string()),
                    op: CsgOp::Cube {
                        size: Vec3::new(20.0, 20.0, 20.0),
                    },
                },
            );
            doc.roots.push(SceneEntry {
                root: 1,
                material: "default".to_string(),
                visible: None,
            });
        }
        "assembly" => {
            // Create a simple two-part assembly
            doc.nodes.insert(
                1,
                Node {
                    id: 1,
                    name: Some("Base".to_string()),
                    op: CsgOp::Cube {
                        size: Vec3::new(40.0, 40.0, 10.0),
                    },
                },
            );
            doc.nodes.insert(
                2,
                Node {
                    id: 2,
                    name: Some("Pillar".to_string()),
                    op: CsgOp::Cylinder {
                        radius: 5.0,
                        height: 30.0,
                        segments: 32,
                    },
                },
            );
            doc.nodes.insert(
                3,
                Node {
                    id: 3,
                    name: Some("Pillar Translated".to_string()),
                    op: CsgOp::Translate {
                        child: 2,
                        offset: Vec3::new(0.0, 0.0, 10.0),
                    },
                },
            );
            doc.roots.push(SceneEntry {
                root: 1,
                material: "default".to_string(),
                visible: None,
            });
            doc.roots.push(SceneEntry {
                root: 3,
                material: "default".to_string(),
                visible: None,
            });
        }
        _ => {
            anyhow::bail!("Unknown template: {}. Use: empty, cube, assembly", template);
        }
    }

    let json = doc.to_json()?;
    std::fs::write(file, json)?;
    println!("Created {} with template '{}'", file.display(), template);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn render_to_image(
    input: &PathBuf,
    output: &std::path::Path,
    width: u32,
    height: u32,
    azimuth: f64,
    elevation: f64,
    distance: Option<f64>,
    background: &str,
    up_axis: crate::render::UpAxis,
    pose: &[(String, f64)],
) -> Result<()> {
    use crate::render::{Camera, GraphicsOutput, RenderBuffer};

    // Load and evaluate document (`.loon` source is evaluated on the way in)
    let doc = load_posed_document(input, pose)?;
    let meshes = crate::app::evaluate_document(&doc)?;

    if meshes.is_empty() {
        anyhow::bail!("No geometry to render");
    }

    // Build triangle list
    let mut triangles = Vec::new();
    let color = [180u8, 180, 190];

    for mesh in &meshes {
        for tri in mesh.indices.chunks(3) {
            if tri.len() < 3 {
                continue;
            }
            let i0 = tri[0] as usize * 3;
            let i1 = tri[1] as usize * 3;
            let i2 = tri[2] as usize * 3;

            if i0 + 2 >= mesh.vertices.len()
                || i1 + 2 >= mesh.vertices.len()
                || i2 + 2 >= mesh.vertices.len()
            {
                continue;
            }

            triangles.push(crate::render::Triangle {
                v0: [
                    mesh.vertices[i0],
                    mesh.vertices[i0 + 1],
                    mesh.vertices[i0 + 2],
                ],
                v1: [
                    mesh.vertices[i1],
                    mesh.vertices[i1 + 1],
                    mesh.vertices[i1 + 2],
                ],
                v2: [
                    mesh.vertices[i2],
                    mesh.vertices[i2 + 1],
                    mesh.vertices[i2 + 2],
                ],
                color,
                pick_id: 0,
            });
        }
    }

    // Calculate bounding box for auto-distance
    let mut min = [f32::MAX; 3];
    let mut max = [f32::MIN; 3];
    for tri in &triangles {
        for v in [&tri.v0, &tri.v1, &tri.v2] {
            for i in 0..3 {
                min[i] = min[i].min(v[i]);
                max[i] = max[i].max(v[i]);
            }
        }
    }

    let center = [
        (min[0] + max[0]) / 2.0,
        (min[1] + max[1]) / 2.0,
        (min[2] + max[2]) / 2.0,
    ];
    let size = [max[0] - min[0], max[1] - min[1], max[2] - min[2]];
    let max_dim = size[0].max(size[1]).max(size[2]);

    // Setup camera
    let mut camera = Camera::with_up_axis(up_axis);
    let target = crate::render::Vec3::new(center[0], center[1], center[2]);
    let dist = distance.map(|d| d as f32).unwrap_or(max_dim * 2.5);
    camera.set_orbit(azimuth as f32, elevation as f32, dist, target);

    // Create render buffer
    let mut buffer = RenderBuffer::new(width, height);

    // Parse background color
    let (bg_r, bg_g, bg_b) = if background == "transparent" {
        (0, 0, 0) // Will be transparent in PNG
    } else {
        parse_hex_color(background).unwrap_or((26, 26, 46))
    };
    buffer.clear(bg_r, bg_g, bg_b);

    // Render
    crate::render::render_scene(&mut buffer, &triangles, &camera);

    // Save to file
    let gfx = GraphicsOutput::new();
    gfx.save_png(&buffer, output)?;

    println!(
        "Rendered {}x{} image to {}",
        width,
        height,
        output.display()
    );
    Ok(())
}

fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let s = s.trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let r = u8::from_str_radix(&s[0..2], 16).ok()?;
    let g = u8::from_str_radix(&s[2..4], 16).ok()?;
    let b = u8::from_str_radix(&s[4..6], 16).ok()?;
    Some((r, g, b))
}

fn apply_boolean(
    file: &PathBuf,
    op: BooleanOp,
    part_a: &str,
    part_b: &str,
    output: Option<&PathBuf>,
    result_name: Option<String>,
) -> Result<()> {
    use vcad_ir::{CsgOp, Node, SceneEntry};

    // `.loon` is source, not a build artifact: read it, but never write the
    // mutated JSON back over it — require an explicit destination.
    if is_loon(file) && output.is_none() {
        anyhow::bail!(
            "{} is loon source; pass --output <file.vcad> to write the result",
            file.display()
        );
    }
    let mut doc = load_vcad_document(file)?;

    // Find part IDs (by ID or name)
    let id_a = find_part_id(&doc, part_a)?;
    let id_b = find_part_id(&doc, part_b)?;

    // Create boolean operation node
    let next_id = doc.nodes.keys().copied().max().unwrap_or(0) + 1;
    let op_node = match op {
        BooleanOp::Union => CsgOp::Union {
            left: id_a,
            right: id_b,
        },
        BooleanOp::Difference => CsgOp::Difference {
            left: id_a,
            right: id_b,
        },
        BooleanOp::Intersection => CsgOp::Intersection {
            left: id_a,
            right: id_b,
        },
    };

    let op_name = match op {
        BooleanOp::Union => "Union",
        BooleanOp::Difference => "Difference",
        BooleanOp::Intersection => "Intersection",
    };

    doc.nodes.insert(
        next_id,
        Node {
            id: next_id,
            name: result_name.or_else(|| Some(format!("{} Result", op_name))),
            op: op_node,
        },
    );

    // Remove operands from scene, add result
    doc.roots.retain(|e| e.root != id_a && e.root != id_b);
    doc.roots.push(SceneEntry {
        root: next_id,
        material: "default".to_string(),
        visible: None,
    });

    // Save
    let output_path = output.unwrap_or(file);
    let json = doc.to_json()?;
    std::fs::write(output_path, json)?;

    println!(
        "Applied {} of {} and {} -> node {}",
        op_name, part_a, part_b, next_id
    );
    println!("Saved to {}", output_path.display());
    Ok(())
}

fn apply_transform(
    file: &PathBuf,
    part: &str,
    translate: Option<String>,
    rotate: Option<String>,
    scale: Option<String>,
    output: Option<&PathBuf>,
) -> Result<()> {
    use vcad_ir::{CsgOp, Node};

    // `.loon` is source, not a build artifact: read it, but never write the
    // mutated JSON back over it — require an explicit destination.
    if is_loon(file) && output.is_none() {
        anyhow::bail!(
            "{} is loon source; pass --output <file.vcad> to write the result",
            file.display()
        );
    }
    let mut doc = load_vcad_document(file)?;

    let part_id = find_part_id(&doc, part)?;
    let mut current_id = part_id;
    let mut next_id = doc.nodes.keys().copied().max().unwrap_or(0) + 1;

    // Apply transforms in order: scale -> rotate -> translate
    if let Some(ref s) = scale {
        let factors = parse_vec3(s)?;
        doc.nodes.insert(
            next_id,
            Node {
                id: next_id,
                name: None,
                op: CsgOp::Scale {
                    child: current_id,
                    factor: factors,
                },
            },
        );
        current_id = next_id;
        next_id += 1;
    }

    if let Some(ref r) = rotate {
        let angles = parse_vec3(r)?;
        doc.nodes.insert(
            next_id,
            Node {
                id: next_id,
                name: None,
                op: CsgOp::Rotate {
                    child: current_id,
                    angles,
                },
            },
        );
        current_id = next_id;
        next_id += 1;
    }

    if let Some(ref t) = translate {
        let offset = parse_vec3(t)?;
        doc.nodes.insert(
            next_id,
            Node {
                id: next_id,
                name: None,
                op: CsgOp::Translate {
                    child: current_id,
                    offset,
                },
            },
        );
        current_id = next_id;
    }

    // Update scene root
    for entry in &mut doc.roots {
        if entry.root == part_id {
            entry.root = current_id;
        }
    }

    // Save
    let output_path = output.unwrap_or(file);
    let json = doc.to_json()?;
    std::fs::write(output_path, json)?;

    println!("Transformed part {} -> node {}", part, current_id);
    println!("Saved to {}", output_path.display());
    Ok(())
}

fn find_part_id(doc: &vcad_ir::Document, part: &str) -> Result<u64> {
    // Try parsing as ID first
    if let Ok(id) = part.parse::<u64>() {
        if doc.nodes.contains_key(&id) {
            return Ok(id);
        }
    }

    // Search by name
    for (id, node) in &doc.nodes {
        if let Some(ref name) = node.name {
            if name == part || name.to_lowercase() == part.to_lowercase() {
                return Ok(*id);
            }
        }
    }

    anyhow::bail!("Part '{}' not found (specify ID or name)", part)
}

fn parse_vec3(s: &str) -> Result<vcad_ir::Vec3> {
    let parts: Vec<&str> = s.split(',').collect();
    match parts.len() {
        1 => {
            let v: f64 = parts[0].trim().parse()?;
            Ok(vcad_ir::Vec3::new(v, v, v))
        }
        3 => {
            let x: f64 = parts[0].trim().parse()?;
            let y: f64 = parts[1].trim().parse()?;
            let z: f64 = parts[2].trim().parse()?;
            Ok(vcad_ir::Vec3::new(x, y, z))
        }
        _ => anyhow::bail!("Expected 'x,y,z' or single value, got '{}'", s),
    }
}

#[cfg(test)]
mod route_pour_tests {
    use super::*;
    use std::collections::HashMap;
    use vcad_ir::ecad::*;
    use vcad_ir::Vec2;

    fn smd(r: &str, x: f64, y: f64, net: &str, back: bool) -> Footprint {
        let layer = if back { PcbLayer::BCu } else { PcbLayer::FCu };
        Footprint {
            reference: r.into(),
            value: String::new(),
            footprint_name: String::new(),
            position: Vec2::new(x, y),
            rotation: 0.0,
            front: !back,
            pads: vec![Pad {
                number: "1".into(),
                pad_type: PadType::SMD,
                shape: PadShape::Rect {
                    width: 0.8,
                    height: 0.8,
                },
                position: Vec2::new(0.0, 0.0),
                rotation: 0.0,
                drill: None,
                net: Some(net.into()),
                layers: vec![layer],
            }],
            graphics: vec![],
            model_3d: None,
            properties: HashMap::new(),
        }
    }

    fn zone(net: &str, layer: PcbLayer, x0: f64, y0: f64, x1: f64, y1: f64) -> Zone {
        Zone {
            outline: vec![
                Vec2::new(x0, y0),
                Vec2::new(x1, y0),
                Vec2::new(x1, y1),
                Vec2::new(x0, y1),
            ],
            holes: vec![],
            net: net.into(),
            layer,
            clearance: 0.2,
            min_area: 0.5,
            fill_type: ZoneFillType::Solid,
            thermal_relief: ThermalReliefStyle::Relief,
            thermal_gap: None,
            thermal_spoke_width: None,
            priority: 0,
        }
    }

    /// nerv's shape on a small 4-layer board: a full inner GND plane, a full
    /// B.Cu GND pour, and two `EcadPourRect` islands side by side on In2.
    fn board() -> Pcb {
        let layers = [
            PcbLayer::FCu,
            PcbLayer::In1Cu,
            PcbLayer::In2Cu,
            PcbLayer::BCu,
        ];
        let nets = ["GND", "VA", "VB", "SIG"];
        Pcb {
            outline: BoardOutline {
                vertices: vec![
                    Vec2::new(0.0, 0.0),
                    Vec2::new(40.0, 0.0),
                    Vec2::new(40.0, 20.0),
                    Vec2::new(0.0, 20.0),
                ],
                cutouts: vec![],
                thickness: 1.6,
            },
            stackup: LayerStackup {
                layers: layers
                    .iter()
                    .map(|l| StackupLayer {
                        role: None,
                        role_inferred: false,
                        layer: *l,
                        copper_thickness: Some(0.035),
                        dielectric_thickness: Some(0.4),
                        dielectric_er: Some(4.4),
                        material: None,
                    })
                    .collect(),
            },
            nets: nets
                .iter()
                .map(|n| Net {
                    id: n.to_string(),
                    name: n.to_string(),
                })
                .collect(),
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
                    trace_width: 0.2,
                    clearance: 0.2,
                    via_diameter: 0.6,
                    via_drill: 0.3,
                    diff_pair_gap: None,
                    diff_pair_width: None,
                    target_impedance: None,
                    target_diff_impedance: None,
                },
                class_rules: vec![],
                net_class_assignments: HashMap::new(),
                edge_clearance: 0.3,
                hole_to_hole: 0.25,
                min_annular_ring: 0.1,
                min_drill: 0.2,
            },
            footprints: vec![
                smd("G1", 6.0, 5.0, "GND", false),
                smd("G2", 30.0, 15.0, "GND", true),
                smd("A1", 5.0, 15.0, "VA", false),
                smd("A2", 15.0, 5.0, "VA", true),
                smd("B1", 25.0, 5.0, "VB", false),
                smd("B2", 35.0, 15.0, "VB", true),
                smd("S1", 10.0, 10.0, "SIG", false),
                smd("S2", 30.0, 10.0, "SIG", false),
            ],
            traces: vec![],
            trace_arcs: vec![],
            vias: vec![],
            zones: vec![
                zone("GND", PcbLayer::In1Cu, 0.4, 0.4, 39.6, 19.6),
                zone("GND", PcbLayer::BCu, 0.4, 0.4, 39.6, 19.6),
                zone("VA", PcbLayer::In2Cu, 0.4, 0.4, 19.6, 19.6),
                zone("VB", PcbLayer::In2Cu, 20.4, 0.4, 39.6, 19.6),
            ],
            keepouts: vec![],
            net_ties: vec![],
        }
    }

    /// Every pour the input declares reaches the routed `.kicad_pcb`, inner
    /// planes, outer pours and side-by-side rects on one layer alike.
    #[test]
    fn route_writes_every_declared_pour() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("b.vcad");
        let output = dir.path().join("b.kicad_pcb");
        let mut doc = vcad_ir::Document::new();
        doc.pcb = Some(board());
        std::fs::write(&input, serde_json::to_string(&doc).unwrap()).unwrap();
        for fast in [true, false] {
            route_file(
                &input,
                &output,
                None,
                &[],
                false,
                false,
                None,
                fast,
                0.1,
                vec![],
                vec![],
                None,
                None,
            )
            .unwrap();
            let routed =
                vcad_ecad_symbols::parse_kicad_pcb(&std::fs::read_to_string(&output).unwrap())
                    .unwrap();
            let missing = missing_declared_pours(&board().zones, &routed.zones);
            assert!(missing.is_empty(), "fast={fast}: {missing:?}");
        }
    }

    #[test]
    fn boards_from_the_mcp_server_are_not_written_as_kicad_files() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("b.vcad");
        let output = dir.path().join("b.kicad_pcb");
        let mut doc = vcad_ir::Document::new();
        doc.pcb = Some(board());
        let plain = serde_json::to_value(&doc).unwrap();
        let mut recorded = plain.clone();
        recorded["pcb"]["record"] = serde_json::json!({ "origin": "vcad", "y": "up" });

        std::fs::write(&input, recorded.to_string()).unwrap();
        let export = export_file(
            &input,
            &output,
            Default::default(),
            &[],
            &Default::default(),
        )
        .unwrap_err();
        let route = route_file(
            &input,
            &output,
            None,
            &[],
            false,
            false,
            None,
            true,
            0.1,
            vec![],
            vec![],
            None,
            None,
        )
        .unwrap_err();
        for e in [export, route] {
            assert!(e.to_string().contains("export_kicad"), "{e}");
        }
        let fab = crate::fabprep::run(&crate::fabprep::FabPrepArgs {
            input: {
                let board = dir.path().join("b.pcb.json");
                std::fs::write(&board, recorded["pcb"].to_string()).unwrap();
                board
            },
            output: dir.path().join("fab"),
            calibrate_rules: false,
            skip_routing: true,
            skip_prune: true,
            max_rounds: 0,
            budget: 1,
            max_cluster: 1,
            report_only: false,
            skip_svg: true,
            accept: vec![],
            allow_incomplete: true,
            allow_blind_vias: false,
        });
        assert!(fab.unwrap_err().to_string().contains("export_kicad"));
        assert!(!output.exists() && !dir.path().join("fab").exists());

        std::fs::write(&input, plain.to_string()).unwrap();
        export_file(
            &input,
            &output,
            Default::default(),
            &[],
            &Default::default(),
        )
        .unwrap();
        assert!(output.exists());
    }

    /// The build stamp is one KiCad board property, and changes nothing else
    /// about the board.
    #[test]
    fn written_board_names_the_build_that_wrote_it() {
        let plain = vcad_ecad_symbols::write_kicad_pcb(&board());
        let stamped = stamp_board(&plain);
        let line = format!(
            "\t(property \"VCAD_BUILD\" \"{}\")\n",
            vcad_build_info::BUILD
        );
        assert_eq!(stamped.matches(&line).count(), 1);
        assert_eq!(stamped.replacen(&line, "", 1), plain);
        assert_eq!(
            serde_json::to_value(vcad_ecad_symbols::parse_kicad_pcb(&stamped).unwrap()).unwrap(),
            serde_json::to_value(vcad_ecad_symbols::parse_kicad_pcb(&plain).unwrap()).unwrap(),
        );
    }

    /// KiCad 10 drops a board property its project does not have, so the project
    /// must carry the stamp too.
    #[test]
    fn written_project_names_the_build_that_wrote_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.kicad_pcb");
        write_board_project(&path, &dir.path().join("b.vcad"), &board()).unwrap();
        let project: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(path.with_extension("kicad_pro")).unwrap(),
        )
        .unwrap();
        assert_eq!(
            project["text_variables"]["VCAD_BUILD"],
            serde_json::json!(vcad_build_info::BUILD)
        );
    }

    /// A user's project file, with a net class of its own: what a KiCad
    /// designer would have beside the board.
    const USER_PROJECT: &str = r#"{
  "board": { "design_settings": { "rules": { "min_clearance": 0.2, "min_copper_edge_clearance": 0.5 } } },
  "net_settings": {
    "classes": [
      { "name": "Default", "clearance": 0.2, "track_width": 0.25, "via_diameter": 0.6, "via_drill": 0.3 },
      { "name": "HV", "clearance": 1.5, "track_width": 1.0, "via_diameter": 0.8, "via_drill": 0.4 }
    ],
    "netclass_patterns": [ { "netclass": "HV", "pattern": "VA" } ]
  },
  "text_variables": {}
}
"#;

    /// The files a KiCad project keeps beside its board, as a user left them.
    fn user_files(dir: &std::path::Path, stem: &str) -> Vec<(std::path::PathBuf, Vec<u8>)> {
        let files = [
            ("kicad_pro", USER_PROJECT.as_bytes().to_vec()),
            (
                "kicad_dru",
                b"(version 1)\n(rule hv (constraint clearance (min 1.5mm)))\n".to_vec(),
            ),
            (
                "kicad_prl",
                b"{ \"board\": { \"active_layer\": 0 } }\n".to_vec(),
            ),
        ];
        files
            .into_iter()
            .map(|(ext, bytes)| {
                let p = dir.join(format!("{stem}.{ext}"));
                std::fs::write(&p, &bytes).unwrap();
                (p, bytes)
            })
            .collect()
    }

    fn unchanged(files: &[(std::path::PathBuf, Vec<u8>)]) {
        for (p, bytes) in files {
            assert_eq!(&std::fs::read(p).unwrap(), bytes, "{} changed", p.display());
        }
    }

    fn board_doc(dir: &std::path::Path) -> PathBuf {
        let mut doc = vcad_ir::Document::new();
        doc.pcb = Some(board());
        let input = dir.join("in.vcad");
        std::fs::write(&input, doc.to_json().unwrap()).unwrap();
        input
    }

    #[test]
    fn export_keeps_the_project_files_beside_the_board() {
        let dir = tempfile::tempdir().unwrap();
        let input = board_doc(dir.path());
        let files = user_files(dir.path(), "b");
        export_file(
            &input,
            &dir.path().join("b.kicad_pcb"),
            ExportRules::default(),
            &[],
            &Default::default(),
        )
        .unwrap();
        unchanged(&files);
    }

    #[test]
    fn route_keeps_the_project_files_beside_the_board() {
        let dir = tempfile::tempdir().unwrap();
        let input = board_doc(dir.path());
        let files = user_files(dir.path(), "b");
        route_file(
            &input,
            &dir.path().join("b.kicad_pcb"),
            None,
            &[],
            false,
            false,
            None,
            true,
            0.1,
            vec![],
            vec![],
            None,
            None,
        )
        .unwrap();
        unchanged(&files);
    }

    #[test]
    fn a_missing_project_is_written_as_vcads_own() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.kicad_pcb");
        write_board_project(&path, &dir.path().join("b.vcad"), &board()).unwrap();
        let text = std::fs::read_to_string(path.with_extension("kicad_pro")).unwrap();
        assert_eq!(project_origin(&text), ProjectOrigin::VcadUnchanged);
        serde_json::from_str::<serde_json::Value>(&text).unwrap();
    }

    #[test]
    fn an_unchanged_project_vcad_wrote_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.kicad_pcb");
        let pro = path.with_extension("kicad_pro");
        let input = dir.path().join("b.vcad");
        write_board_project(&path, &input, &board()).unwrap();
        let first = std::fs::read_to_string(&pro).unwrap();
        let mut wider = board();
        wider.rules.default_rules.clearance += 0.1;
        write_board_project(&path, &input, &wider).unwrap();
        let second = std::fs::read_to_string(&pro).unwrap();
        assert_ne!(first, second, "vcad's own untouched file follows the board");
        assert_eq!(project_origin(&second), ProjectOrigin::VcadUnchanged);
    }

    #[test]
    fn a_project_vcad_wrote_and_someone_edited_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.kicad_pcb");
        let pro = path.with_extension("kicad_pro");
        let input = dir.path().join("b.vcad");
        write_board_project(&path, &input, &board()).unwrap();
        let edited = std::fs::read_to_string(&pro).unwrap().replacen(
            "\"min_clearance\": ",
            "\"min_clearance\": 1",
            1,
        );
        std::fs::write(&pro, &edited).unwrap();
        assert_eq!(project_origin(&edited), ProjectOrigin::VcadEdited);
        let mut other = board();
        other.rules.default_rules.clearance += 0.1;
        write_board_project(&path, &input, &other).unwrap();
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), edited);
    }

    #[test]
    fn a_project_from_a_build_without_a_digest_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("b.kicad_pcb");
        let pro = path.with_extension("kicad_pro");
        let old = stamp_project(&vcad_ecad_symbols::write_kicad_pro_for_board("b", &board()));
        std::fs::write(&pro, &old).unwrap();
        assert_eq!(project_origin(&old), ProjectOrigin::VcadUnsealed);
        write_board_project(&path, &dir.path().join("b.vcad"), &board()).unwrap();
        assert_eq!(std::fs::read_to_string(&pro).unwrap(), old);
    }

    #[test]
    fn rule_differences_name_the_values() {
        let ours = seal_project(&stamp_project(
            &vcad_ecad_symbols::write_kicad_pro_for_board("b", &board()),
        ));
        let nets: Vec<String> = board().nets.iter().map(|n| n.name.clone()).collect();
        let d = project_rule_differences(USER_PROJECT, &ours, &nets).join("; ");
        assert!(d.contains("net class HV (vcad has none)"), "{d}");
        assert!(d.contains("VA in HV (vcad Default)"), "{d}");
        assert!(project_rule_differences(&ours, &ours, &nets).is_empty());
    }

    #[test]
    fn a_fresh_project_raises_the_hole_and_width_checks_to_error() {
        let pro: serde_json::Value =
            serde_json::from_str(&vcad_ecad_symbols::write_kicad_pro_for_board("b", &board()))
                .unwrap();
        let ds = &pro["board"]["design_settings"];
        for k in [
            "hole_to_hole",
            "holes_co_located",
            "connection_width",
            "hole_clearance",
            "copper_edge_clearance",
        ] {
            assert_eq!(ds["rule_severities"][k], "error", "{k}");
        }
        assert_eq!(
            ds["rules"]["min_connection"],
            serde_json::json!(board().rules.default_rules.trace_width)
        );
        assert!(weaker_severities(&pro.to_string()).is_empty());
    }

    #[test]
    fn a_kept_projects_weaker_checks_are_named_old_key_included() {
        // nothing set: KiCad's defaults leave the first three at warning
        let none = weaker_severities(USER_PROJECT).join(", ");
        assert_eq!(
            none,
            "hole_to_hole is warning (KiCad's default), holes_co_located is warning \
             (KiCad's default), connection_width is warning (KiCad's default)"
        );
        let old_key = serde_json::json!({ "board": { "design_settings": { "rule_severities": {
            "hole_near_hole": "error", "holes_co_located": "error",
            "connection_width": "error", "hole_clearance": "ignore"
        }}}});
        assert_eq!(
            weaker_severities(&old_key.to_string()),
            ["hole_clearance is ignore (set)"]
        );
        // the new key wins over the old one
        let both = serde_json::json!({ "board": { "design_settings": { "rule_severities": {
            "hole_near_hole": "error", "hole_to_hole": "warning", "holes_co_located": "error",
            "connection_width": "error"
        }}}});
        assert_eq!(
            weaker_severities(&both.to_string()),
            ["hole_to_hole is warning (set)"]
        );
    }

    /// What KiCad 10.0.9 itself put in a class for each pattern, on a
    /// made-up board (`kicad-cli pcb drc`, one pattern per run).
    #[test]
    fn patterns_match_as_kicad_10_0_9_matched_them() {
        let nets = [
            "+5V",
            "/sheet/SIG",
            "D[0]",
            "A*B",
            "AxB",
            "VBUS",
            "VBUS2",
            "X.Y",
            "XzY",
            "CLK_P",
            "clk_p2",
            "GND",
        ];
        let cases: [(&str, &[&str]); 17] = [
            ("+5V", &["+5V"]),
            ("/sheet/SIG", &["/sheet/SIG"]),
            ("D[0]", &["D[0]"]),
            ("A*B", &["A*B", "AxB"]),
            ("VBUS", &["VBUS"]),
            ("V*", &["VBUS", "VBUS2"]),
            ("X.Y", &["X.Y", "XzY"]),
            ("^CLK", &[]),
            ("clk_p", &[]),
            ("CLK_P", &["CLK_P"]),
            ("CLK.*", &["CLK_P"]),
            ("(VBUS|GND)", &["VBUS", "GND"]),
            ("VB.S2?", &["VBUS", "VBUS2"]),
            ("vbus", &[]),
            ("D\\[0\\]", &["D[0]"]),
            ("A\\*B", &["A*B"]),
            ("[XA].[YB]", &["A*B", "AxB", "X.Y", "XzY"]),
        ];
        for (pat, want) in cases {
            let got: Vec<&str> = nets
                .iter()
                .copied()
                .filter(|n| kicad_pattern_match(pat, n) == Some(true))
                .collect();
            assert_eq!(got, want, "pattern {pat:?}");
        }
        assert_eq!(kicad_pattern_match("(?=V)V.", "VA"), None);
    }

    #[test]
    fn class_membership_follows_kicads_patterns() {
        assert!(wildcard_match("V*", "VA"));
        assert!(wildcard_match("?A", "VA"));
        assert!(wildcard_match("*", ""));
        assert!(!wildcard_match("V?", "VAB"));
        assert!(wildcard_match("PACK_*_SENSE", "PACK_P1_SENSE"));
        let project = serde_json::json!({ "net_settings": {
            "netclass_assignments": { "SIG": "Fast" },
            "netclass_patterns": [
                { "netclass": "Power", "pattern": "V*" },
                { "netclass": "Ground", "pattern": "GND" },
                { "netclass": "Power", "pattern": "VA" }
            ]
        }});
        assert_eq!(project_classes_of(&project, "VB").unwrap(), ["Power"]);
        assert_eq!(project_classes_of(&project, "SIG").unwrap(), ["Fast"]);
        assert!(project_classes_of(&project, "OTHER").unwrap().is_empty());
        let regex = serde_json::json!({ "net_settings": {
            "netclass_patterns": [ { "netclass": "P", "pattern": "(?=V)V." } ]
        }});
        assert!(project_classes_of(&regex, "VA").is_err());
        // a net in vcad's class but missing from the kept file's, one in two
        // classes, and a pattern vcad can't read are each named
        let ours = serde_json::json!({ "net_settings": {
            "netclass_patterns": [
                { "netclass": "Power", "pattern": "VA" },
                { "netclass": "Power", "pattern": "VB" }
            ]
        }});
        let have = serde_json::json!({ "net_settings": {
            "netclass_patterns": [
                { "netclass": "Power", "pattern": "VA" },
                { "netclass": "Power", "pattern": "G*" },
                { "netclass": "Ground", "pattern": "GND" }
            ]
        }});
        let nets: Vec<String> = ["VA", "VB", "GND"].map(String::from).to_vec();
        let d = net_class_differences(&have, &ours, &nets).join("; ");
        assert!(d.contains("these nets have no class: VB"), "{d}");
        assert!(d.contains("GND (Power, Ground)"), "{d}");
        assert!(!d.contains("VA in"), "{d}");
        let d = net_class_differences(&regex, &ours, &nets).join("; ");
        assert!(d.contains("can't evaluate the pattern"), "{d}");
    }

    /// A made-up Loon board with a net class, end to end: `vcad export` and
    /// `vcad route` each write a fresh project carrying every class with its
    /// values and its nets.
    #[test]
    fn loon_net_classes_reach_the_written_project() {
        let dir = tempfile::tempdir().unwrap();
        let lib = dir.path().join("Test.pretty");
        std::fs::create_dir_all(&lib).unwrap();
        std::fs::write(
            lib.join("Two.kicad_mod"),
            "(footprint \"Two\" (layer \"F.Cu\")\n\
             \t(pad \"1\" smd rect (at -1 0) (size 1 1) (layers \"F.Cu\" \"F.Mask\"))\n\
             \t(pad \"2\" smd rect (at 1 0) (size 1 1) (layers \"F.Cu\" \"F.Mask\"))\n)\n",
        )
        .unwrap();
        // footprint lookup reads this once per process; only this test sets it
        std::env::set_var("VCAD_KICAD_FOOTPRINTS", dir.path());
        let src = dir.path().join("cls.loon");
        std::fs::write(
            &src,
            "[EcadComponent \"R1\" \"1k\" \"Test:Two\" 10 10 0]\n\
             [EcadComponent \"R2\" \"1k\" \"Test:Two\" 20 10 0]\n\
             [EcadConn \"HV\" \"R1.1\"]\n[EcadConn \"HV\" \"R2.1\"]\n\
             [EcadConn \"SIG\" \"R1.2\"]\n[EcadConn \"SIG\" \"R2.2\"]\n\
             [EcadClass \"Power\" 1.0 1.5 0.8 0.4]\n\
             [EcadInClass \"HV\" \"Power\"]\n\
             [EcadBoard 0 0 30 20 0 1.6 2]\n\
             [EcadPlace \"R1\" 10 10 0]\n[EcadPlace \"R2\" 20 10 0]\n",
        )
        .unwrap();
        let check = |pro: &std::path::Path| {
            let p: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(pro).unwrap()).unwrap();
            let classes = p["net_settings"]["classes"].as_array().unwrap();
            let power = classes
                .iter()
                .find(|c| c["name"] == "Power")
                .unwrap_or_else(|| panic!("no Power class in {}: {classes:?}", pro.display()));
            assert_eq!(power["track_width"], 1.0);
            assert_eq!(power["clearance"], 1.5);
            assert_eq!(power["via_diameter"], 0.8);
            assert_eq!(power["via_drill"], 0.4);
            assert_eq!(project_classes_of(&p, "HV").unwrap(), ["Power"]);
            assert!(project_classes_of(&p, "SIG").unwrap().is_empty());
        };
        let exported = dir.path().join("exp").join("cls.kicad_pcb");
        std::fs::create_dir_all(exported.parent().unwrap()).unwrap();
        export_file(
            &src,
            &exported,
            Default::default(),
            &[],
            &Default::default(),
        )
        .unwrap();
        check(&exported.with_extension("kicad_pro"));
        let routed = dir.path().join("rt").join("cls.kicad_pcb");
        std::fs::create_dir_all(routed.parent().unwrap()).unwrap();
        route_file(
            &src,
            &routed,
            None,
            &[],
            false,
            false,
            None,
            true,
            0.1,
            vec![],
            vec![],
            None,
            None,
        )
        .unwrap();
        check(&routed.with_extension("kicad_pro"));
    }

    #[test]
    fn a_project_under_another_name_is_named() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("out")).unwrap();
        let input = dir.path().join("src").join("a.vcad");
        std::fs::write(input.with_extension("kicad_pro"), USER_PROJECT).unwrap();
        let board_path = dir.path().join("out").join("b.kicad_pcb");
        std::fs::write(dir.path().join("out").join("c.kicad_pro"), USER_PROJECT).unwrap();
        let names: Vec<String> = nearby_projects(&board_path, &input)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.kicad_pro", "c.kicad_pro"]);
        // a project vcad wrote for another board is not the design's
        write_board_project(
            &dir.path().join("out").join("d.kicad_pcb"),
            &input,
            &board(),
        )
        .unwrap();
        assert_eq!(nearby_projects(&board_path, &input).len(), 2);
    }

    #[test]
    fn net_classes_without_nets_are_named() {
        let mut pcb = board();
        let mut hv = pcb.rules.default_rules.clone();
        hv.name = "HV".into();
        pcb.rules.class_rules.push(hv);
        assert_eq!(empty_net_classes(&pcb), ["HV"]);
        pcb.rules
            .net_class_assignments
            .insert("HV".into(), vec!["VA".into()]);
        assert!(empty_net_classes(&pcb).is_empty());
    }

    /// Not a check of its own: one route for the thread-count test below.
    #[test]
    #[ignore = "run by a_route_does_not_depend_on_the_thread_count"]
    fn thread_count_child() {
        let path = |name: &str| PathBuf::from(std::env::var(name).unwrap());
        route_file(
            &path("VCAD_TEST_BOARD_IN"),
            &path("VCAD_TEST_BOARD_OUT"),
            None,
            &[],
            false,
            false,
            None,
            false,
            0.1,
            vec![],
            vec![],
            None,
            None,
        )
        .unwrap();
    }

    /// The same board, byte for byte, on any number of threads: more
    /// connections than one batch holds, scrambled so that they conflict.
    #[test]
    fn a_route_does_not_depend_on_the_thread_count() {
        let mut pcb = board();
        pcb.stackup
            .layers
            .retain(|l| matches!(l.layer, PcbLayer::FCu | PcbLayer::BCu));
        pcb.zones.clear();
        pcb.footprints.clear();
        pcb.nets.clear();
        let (cols, rows) = (18, 3);
        for i in 0..cols * rows {
            let net = format!("N{i}");
            pcb.nets.push(Net {
                id: net.clone(),
                name: net.clone(),
            });
            let at = |k: usize| (3.0 + 2.0 * (k % cols) as f64, 1.8 * (k / cols) as f64);
            let ((x, y), (u, v)) = (at(i), at(i * 7 % (cols * rows)));
            pcb.footprints
                .push(smd(&format!("A{i}"), x, 2.0 + y, &net, false));
            pcb.footprints
                .push(smd(&format!("B{i}"), u, 14.0 + v, &net, false));
        }
        let mut doc = vcad_ir::Document::new();
        doc.pcb = Some(pcb);
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("p.vcad");
        std::fs::write(&input, serde_json::to_string(&doc).unwrap()).unwrap();
        // each in a process of its own: the search count is one per process, and
        // the tests beside this one add to it
        let routes: Vec<_> = [1, 3, 24]
            .into_iter()
            .map(|n| {
                let output = dir.path().join(format!("p{n}.kicad_pcb"));
                let child = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--ignored",
                        "--exact",
                        "route_pour_tests::thread_count_child",
                    ])
                    .env("VCAD_ROUTE_NO_DEADLINES", "1")
                    .env("RAYON_NUM_THREADS", n.to_string())
                    .env("VCAD_TEST_BOARD_IN", &input)
                    .env("VCAD_TEST_BOARD_OUT", &output)
                    .stdout(std::process::Stdio::piped())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .unwrap();
                (output, child)
            })
            .collect();
        let boards: Vec<String> = routes
            .into_iter()
            .map(|(output, child)| {
                let run = child.wait_with_output().unwrap();
                let log = String::from_utf8_lossy(&run.stdout);
                assert!(run.status.success() && log.contains("1 passed"), "{log}");
                std::fs::read_to_string(&output).unwrap()
            })
            .collect();
        assert!(boards[0].matches("(segment").count() > 54);
        assert!(boards[0] == boards[1], "1 and 3 threads differ");
        assert!(boards[0] == boards[2], "1 and 24 threads differ");
    }

    #[test]
    fn missing_declared_pours_names_each_absent_pour() {
        let declared = board().zones;
        let written = vec![declared[0].clone(), declared[2].clone()];
        assert_eq!(
            missing_declared_pours(&declared, &written),
            vec!["pour GND on BCu", "pour VB on In2Cu"]
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vcad_ir::{CsgOp, Document, Node, SceneEntry, Vec3};

    /// A `.loon` given by a *relative* path keeps its `import-mesh` paths
    /// valid: resolved once against the file's directory, never twice.
    #[test]
    fn relative_loon_mesh_paths_resolve_once() {
        let dir = tempfile::tempdir_in(".").unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(sub.join("stl")).unwrap();
        std::fs::write(
            sub.join("stl/m.stl"),
            "solid m\nfacet normal 0 0 1\nouter loop\nvertex 0 0 0\nvertex 1 0 0\nvertex 0 1 0\nendloop\nendfacet\nendsolid m\n",
        )
        .unwrap();
        std::fs::write(sub.join("part.loon"), r#"[import-mesh "stl/m.stl"]"#).unwrap();
        let rel = PathBuf::from(".")
            .join(dir.path().file_name().unwrap())
            .join("sub/part.loon");
        let doc = load_vcad_document(&rel).unwrap();
        let paths: Vec<String> = doc
            .nodes
            .values()
            .filter_map(|n| match &n.op {
                CsgOp::MeshImport { path, .. } => Some(path.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(paths.len(), 1);
        assert!(
            std::path::Path::new(&paths[0]).exists(),
            "mesh path does not exist: {}",
            paths[0]
        );
    }

    const ARM_LOON: &str = r#"
[assembly
  #[[part "base" [cube 10.0 10.0 10.0] "steel"]
    [part "arm" [cube 80.0 10.0 10.0] "aluminum"]]
  #[[instance "base-inst" "base" 0.0 0.0 0.0]
    [instance "arm-inst" "arm" 0.0 0.0 10.0]]
  #[[revolute-joint "shoulder" 0.0 1.0 0.0 -90.0 90.0
      "base-inst" 0.0 0.0 10.0
      "arm-inst" 0.0 0.0 0.0]]
  "base-inst"]
"#;

    fn z_extent(m: &crate::app::EvaluatedMesh) -> f32 {
        let zs = m.vertices.chunks_exact(3).map(|v| v[2]);
        let (lo, hi) = zs.fold((f32::MAX, f32::MIN), |(lo, hi), z| (lo.min(z), hi.max(z)));
        hi - lo
    }

    /// A `.loon` assembly has no roots; render/STL must still see its
    /// instances, placed by FK, and `--pose` must move them.
    #[test]
    fn loon_assembly_evaluates_and_poses() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("arm.loon");
        std::fs::write(&src, ARM_LOON).unwrap();

        let rest = crate::app::evaluate_document(&load_posed_document(&src, &[]).unwrap()).unwrap();
        assert_eq!(rest.len(), 2, "both instances become meshes");
        assert!(
            (z_extent(&rest[1]) - 10.0).abs() < 1e-3,
            "arm lies flat at rest"
        );

        let pose = cli_pose(&["shoulder=90".into()], None).unwrap();
        let posed =
            crate::app::evaluate_document(&load_posed_document(&src, &pose).unwrap()).unwrap();
        assert!(
            (z_extent(&posed[1]) - 80.0).abs() < 1e-3,
            "arm stands up at 90°"
        );

        assert!(cli_pose(&["shoulder".into()], None).is_err());
        assert!(load_posed_document(&src, &[("elbow".into(), 1.0)]).is_err());
    }

    /// `export x.loon x.vcad` writes the evaluated document, assembly and
    /// pose included, so vcad-render can take it from there.
    #[test]
    fn loon_assembly_exports_vcad() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("arm.loon");
        let out = dir.path().join("arm.vcad");
        std::fs::write(&src, ARM_LOON).unwrap();
        export_file(
            &src,
            &out,
            ExportRules::default(),
            &[("shoulder".into(), 45.0)],
            &Default::default(),
        )
        .unwrap();
        let doc = Document::from_json(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert_eq!(doc.instances.as_ref().map(Vec::len), Some(2));
        let joint = &doc.joints.as_ref().unwrap()[0];
        assert_eq!(joint.state, 45.0);
    }

    /// Hand-laid copper the board source carries comes out of `vcad route`
    /// exactly as drawn: no via joining only two outer pours is pruned, no
    /// stub with a free end is trimmed, no source via is resized under
    /// `--microvia`, no duplicate is dropped, and no stub is added on top of
    /// an end that already lies on its pad.
    #[test]
    fn route_keeps_every_piece_of_source_copper() {
        let src = vcad_ecad_symbols::kicad_pcb::parse_kicad_pcb(include_str!(
            "../testdata/hand_copper.kicad_pcb"
        ))
        .unwrap();
        // a keepout over the two vias that join only the outer pours: the
        // source asks for them there, so they stay (and are reported)
        let mut src = src;
        src.keepouts.push(vcad_ir::ecad::Keepout {
            outline: vec![
                vcad_ir::Vec2::new(9.0, 6.0),
                vcad_ir::Vec2::new(15.0, 6.0),
                vcad_ir::Vec2::new(15.0, 8.0),
                vcad_ir::Vec2::new(9.0, 8.0),
            ],
            layers: vec![vcad_ir::ecad::PcbLayer::FCu, vcad_ir::ecad::PcbLayer::BCu],
            no_tracks: false,
            no_vias: true,
            no_pour: false,
            no_components: false,
            part: None,
        });
        let mut doc = Document::new();
        doc.pcb = Some(src.clone());
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("hand.vcad");
        let output = dir.path().join("hand.kicad_pcb");
        std::fs::write(&input, doc.to_json().unwrap()).unwrap();
        route_file(
            &input,
            &output,
            None,
            &[],
            false,
            false,
            Some("0.25,0.10"),
            true,
            1.0,
            vec![],
            vec![],
            None,
            None,
        )
        .unwrap();
        let routed = vcad_ecad_symbols::kicad_pcb::parse_kicad_pcb(
            &std::fs::read_to_string(&output).unwrap(),
        )
        .unwrap();
        let report = vcad_ecad_pcb::input_copper::compare_hand_copper(&src, &routed);
        assert!(
            report.source_intact(),
            "source copper changed: traces {:?}, vias {:?}",
            report.changed_traces,
            report.changed_vias
        );
        assert!(
            report.added_traces.is_empty() && report.added_vias.is_empty(),
            "copper added on nets the source already connects: traces {:?}, vias {:?}",
            report.added_traces,
            report.added_vias
        );
    }

    fn cube_doc() -> Document {
        let mut doc = Document::new();
        doc.nodes.insert(
            1,
            Node {
                id: 1,
                name: Some("Cube 1".to_string()),
                op: CsgOp::Cube {
                    size: Vec3::new(10.0, 10.0, 10.0),
                },
            },
        );
        doc.roots.push(SceneEntry {
            root: 1,
            material: "default".to_string(),
            visible: None,
        });
        doc
    }

    #[test]
    fn write_glb_produces_valid_glb() {
        let doc = cube_doc();
        let out = std::env::temp_dir().join("vcad_cli_test_export.glb");
        let count = write_glb(&doc, &out).expect("GLB export failed");
        assert_eq!(count, 1);
        let bytes = std::fs::read(&out).unwrap();
        std::fs::remove_file(&out).ok();
        // GLB header: magic "glTF", version 2, total length == file length.
        assert!(bytes.len() > 12);
        assert_eq!(&bytes[0..4], b"glTF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), 2);
        assert_eq!(
            u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize,
            bytes.len()
        );
    }

    /// Every file the CLI writes stops on an unevenly scaled ball, even next
    /// to a good part, and leaves nothing behind.
    #[test]
    fn exports_refuse_an_unevenly_scaled_ball() {
        let dir = std::env::temp_dir().join(format!("vcad-cli-uneven-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (scale, ok) in [("1 1 2", false), ("2 2 2", true)] {
            let input = dir.join("in.loon");
            let src = format!(
                "[root [cube 5 5 5] \"steel\"]\n[root [scale {scale} [sphere 10]] \"steel\"]"
            );
            std::fs::write(&input, src).unwrap();
            for ext in ["stl", "glb", "step"] {
                let out = dir.join(format!("out.{ext}"));
                let r =
                    super::export_file(&input, &out, Default::default(), &[], &Default::default());
                assert_eq!(r.is_ok(), ok, "{ext} {scale}: {r:?}");
                assert_eq!(out.exists(), ok, "{ext} {scale}");
                if let Err(e) = r {
                    let e = format!("{e:#}");
                    assert!(e.contains("can't be scaled like this"), "{ext}: {e}");
                }
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn write_step_produces_ap214_file() {
        let doc = cube_doc();
        let out = std::env::temp_dir().join("vcad_cli_test_export.step");
        let count = write_step(&doc, &out).expect("STEP export failed");
        assert_eq!(count, 1);
        let text = std::fs::read_to_string(&out).unwrap();
        std::fs::remove_file(&out).ok();
        assert!(text.starts_with("ISO-10303-21"));
    }
}

/// Extend each trace end that touches a same-net pad without landing inside
/// it, so the end sits on the pad centre. The router counts copper overlap as
/// a connection; KiCad wants the track's end point inside the pad.
fn anchor_track_ends(pcb: &mut vcad_ir::ecad::Pcb) -> usize {
    use vcad_ir::ecad::PadShape;
    let mut pads = Vec::new();
    for f in &pcb.footprints {
        for p in &f.pads {
            let Some(net) = &p.net else { continue };
            let (w, h) = match &p.shape {
                PadShape::Circle { diameter } => (*diameter, *diameter),
                PadShape::Rect { width, height }
                | PadShape::Oval { width, height }
                | PadShape::RoundRect { width, height, .. } => (*width, *height),
                _ => continue,
            };
            let c = vcad_ecad_pcb::geometry::pad_world_position(f, p);
            let a = (f.rotation + p.rotation).to_radians();
            pads.push((net.clone(), p.layers.clone(), c, a, w / 2.0, h / 2.0));
        }
    }
    // (inside, touching) for point q against a pad, `grow` added for touch
    let test = |q: vcad_ir::Vec2, c: vcad_ir::Vec2, a: f64, hw: f64, hh: f64, grow: f64| {
        let (dx, dy) = (q.x - c.x, q.y - c.y);
        let (u, v) = (dx * a.cos() + dy * a.sin(), -dx * a.sin() + dy * a.cos());
        let inside = u.abs() <= hw - 1e-3 && v.abs() <= hh - 1e-3;
        let touch = u.abs() <= hw + grow && v.abs() <= hh + grow;
        (inside, touch)
    };
    let mut extra = Vec::new();
    for t in &pcb.traces {
        for q in [t.start, t.end] {
            let mut hits = pads
                .iter()
                .filter(|p| p.0 == t.net && p.1.contains(&t.layer))
                .map(|p| (test(q, p.2, p.3, p.4, p.5, t.width / 2.0), p.2));
            if hits.clone().any(|((inside, _), _)| inside) {
                continue;
            }
            // a source end that lies on its pad (edge included) is joined as
            // the source drew it: no stub on top
            if vcad_ecad_pcb::input_copper::is_input(t.source)
                && pads
                    .iter()
                    .filter(|p| p.0 == t.net && p.1.contains(&t.layer))
                    .any(|p| test(q, p.2, p.3, p.4, p.5, 1e-6).1)
            {
                continue;
            }
            if let Some((_, c)) = hits.find(|((_, touch), _)| *touch) {
                let mut seg = t.clone();
                seg.start = q;
                seg.end = c;
                seg.source = Some(vcad_ir::ecad::CopperSource::Autoroute);
                extra.push(seg);
            }
        }
    }
    // a via that touches a same-net SMD pad it does not sit inside: the
    // router counts the overlap, KiCad needs copper on the pad's layer
    let tw = pcb.rules.default_rules.trace_width;
    for v in &pcb.vias {
        for p in pads.iter().filter(|p| p.0 == v.net) {
            let ((inside, touch), _) = (test(v.position, p.2, p.3, p.4, p.5, v.diameter / 2.0), ());
            if inside || !touch {
                continue;
            }
            let Some(&layer) = p.1.iter().find(|l| l.is_copper()) else {
                continue;
            };
            let joined = pcb.traces.iter().chain(extra.iter()).any(|t| {
                t.net == v.net
                    && t.layer == layer
                    && [t.start, t.end]
                        .iter()
                        .any(|e| (e.x - v.position.x).hypot(e.y - v.position.y) < 1e-3)
            });
            if joined || !p.1.iter().all(|l| *l == layer || !l.is_copper()) {
                continue;
            }
            extra.push(vcad_ir::ecad::Trace {
                start: v.position,
                end: p.2,
                width: tw,
                layer,
                net: v.net.clone(),
                source: Some(vcad_ir::ecad::CopperSource::Autoroute),
            });
        }
    }
    let n = extra.len();
    pcb.traces.extend(extra);
    n
}

/// Last resort for connections the router left open: join near pairs of
/// same-net pads with a straight or L-shaped trace on a layer they share,
/// accepted only where the router's own legality oracle says it is clear.
/// Route progress on stderr (unbuffered, unlike a redirected stdout), with
/// the time since the route started: `[  95.2s] stitch 12/40 VDD_CPU_LIT_S0`.
fn progress(msg: impl std::fmt::Display) {
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let t = T0
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_secs_f64();
    eprintln!("[{t:7.1}s] {msg}");
}

/// Wall-clock cap for each leftover repair (direct links, plane stitching):
/// they try candidate vias / stubs per pad and re-check the net's continuity
/// after each, which on a dense board ran for many hours.
const REPAIR_BUDGET: std::time::Duration = std::time::Duration::from_secs(600);

#[tracing::instrument(skip_all, fields(nets = nets.len()))]
fn direct_links(
    route_pcb: &vcad_ir::ecad::Pcb,
    pcb: &vcad_ir::ecad::Pcb,
    nets: &[String],
    width: f64,
) -> Vec<vcad_ir::ecad::Trace> {
    use vcad_ecad_pcb::spatial::CopperGeom;
    use vcad_ir::ecad::{CopperSource, Trace};
    let mut work = route_pcb.clone();
    work.traces = pcb.traces.clone();
    work.vias = pcb.vias.clone();
    let mut out = Vec::new();
    // plane nets join through their plane: stitch_to_planes does those, and
    // pairing a GND's ~800 pads here was O(pads^2) whole-board sessions
    let planes: std::collections::BTreeSet<String> =
        route_pcb.zones.iter().map(|z| z.net.clone()).collect();
    let fills = vcad_ecad_pcb::copper_pour::fill_zones(&work);
    vcad_ecad_pcb::drc::with_frozen_fills(fills, || {
        let t0 = std::time::Instant::now();
        for (ni, net) in nets.iter().enumerate() {
            if vcad_ecad_pcb::router::auto::past_deadline(t0, REPAIR_BUDGET) {
                progress(format!(
                    "link: {:?} budget spent, {} nets left as they are",
                    REPAIR_BUDGET,
                    nets.len() - ni
                ));
                break;
            }
            if planes.contains(net) {
                continue;
            }
            progress(format!("link {}/{} {net}", ni + 1, nets.len()));
            let _net_span = tracing::info_span!("link_net", net = %net).entered();
            let pads: Vec<_> = work
                .footprints
                .iter()
                .flat_map(|f| {
                    f.pads
                        .iter()
                        .filter(|p| p.net.as_deref() == Some(net.as_str()))
                        .map(move |p| {
                            (
                                vcad_ecad_pcb::geometry::pad_world_position(f, p),
                                p.layers.clone(),
                            )
                        })
                })
                .collect();
            let mut pads = pads;
            pads.extend(
                dangling_ends(&work)
                    .into_iter()
                    .filter(|e| &e.1 == net)
                    .map(|e| (e.0, vec![e.2])),
            );
            // one session and island count per net, rebuilt only after a link
            // is kept (a rejected link leaves the board as it was)
            let mut session = vcad_ecad_pcb::RouteSession::from_pcb(&work);
            let mut before = vcad_ecad_pcb::drc::analyze_net_continuity(&work, net).islands;
            'pairs: for i in 0..pads.len() {
                for j in i + 1..pads.len() {
                    if before <= 1 || vcad_ecad_pcb::router::auto::past_deadline(t0, REPAIR_BUDGET)
                    {
                        break 'pairs;
                    }
                    let (a, b) = (pads[i].0, pads[j].0);
                    if (a.x - b.x).hypot(a.y - b.y) > 6.0 {
                        continue;
                    }
                    let Some(&layer) = pads[i]
                        .1
                        .iter()
                        .find(|l| l.is_copper() && pads[j].1.contains(l))
                    else {
                        continue;
                    };
                    let w = session.width_for(net, width);
                    let clearance = session.clearance_for(net);
                    let corners = [
                        vec![a, b],
                        vec![a, vcad_ir::Vec2::new(a.x, b.y), b],
                        vec![a, vcad_ir::Vec2::new(b.x, a.y), b],
                    ];
                    let legal = corners.into_iter().find(|path| {
                        path.windows(2).all(|s| {
                            let g = CopperGeom::Segment {
                                a: s[0],
                                b: s[1],
                                half_w: w / 2.0,
                            };
                            let pr = session.probe(&g, layer, net, clearance);
                            if !pr.legal && std::env::var_os("VCAD_LINK_DEBUG").is_some() {
                                let who: Vec<_> = pr
                                    .blockers
                                    .iter()
                                    .map(|b| {
                                        format!(
                                            "{}@{:.3}{:?}",
                                            b.net,
                                            b.distance,
                                            session.span_bounds(b.span)
                                        )
                                    })
                                    .collect();
                                eprintln!("link {net} {:?}->{:?}: {:?}", s[0], s[1], who);
                            }
                            pr.legal
                        })
                    });
                    let Some(path) = legal else { continue };
                    // keep the link only if it joins two islands of the net
                    let n0 = work.traces.len();
                    work.traces.extend(path.windows(2).map(|s| Trace {
                        start: s[0],
                        end: s[1],
                        width: w,
                        layer,
                        net: net.clone(),
                        source: Some(CopperSource::Autoroute),
                    }));
                    let after = vcad_ecad_pcb::drc::analyze_net_continuity(&work, net).islands;
                    if after < before {
                        out.extend(work.traces[n0..].iter().cloned());
                        before = after;
                        session = vcad_ecad_pcb::RouteSession::from_pcb(&work);
                    } else {
                        work.traces.truncate(n0);
                    }
                }
            }
        }
    });
    out
}

/// Pads of a plane net that the router left without a via to the plane: drop
/// one nearby with a short stub, where the legality oracle allows it, and keep
/// it only if it joins two islands of the net.
#[tracing::instrument(skip_all, fields(nets = nets.len()))]
fn stitch_to_planes(
    route_pcb: &vcad_ir::ecad::Pcb,
    pcb: &vcad_ir::ecad::Pcb,
    nets: &[String],
    width: f64,
) -> (Vec<vcad_ir::ecad::Trace>, Vec<vcad_ir::ecad::Via>) {
    use vcad_ecad_pcb::spatial::CopperGeom;
    use vcad_ir::ecad::{CopperSource, PcbLayer, Trace, Via};
    let mut work = route_pcb.clone();
    work.traces = pcb.traces.clone();
    work.vias = pcb.vias.clone();
    let copper: Vec<PcbLayer> = work
        .stackup
        .layers
        .iter()
        .map(|l| l.layer)
        .filter(|l| l.is_copper())
        .collect();
    let (front, back) = (copper[0], copper[copper.len() - 1]);
    let (mut ts, mut vs) = (Vec::new(), Vec::new());
    let fills = vcad_ecad_pcb::copper_pour::fill_zones(&work);
    vcad_ecad_pcb::drc::with_frozen_fills(fills, || {
        let t0 = std::time::Instant::now();
        for (ni, net) in nets.iter().enumerate() {
            if vcad_ecad_pcb::router::auto::past_deadline(t0, REPAIR_BUDGET) {
                progress(format!(
                    "stitch: {:?} budget spent, {} nets left as they are",
                    REPAIR_BUDGET,
                    nets.len() - ni
                ));
                break;
            }
            progress(format!("stitch {}/{} {net}", ni + 1, nets.len()));
            let _net_span = tracing::info_span!("stitch_net", net = %net).entered();
            if !route_pcb.zones.iter().any(|z| &z.net == net) {
                continue;
            }
            let pads: Vec<_> = work
                .footprints
                .iter()
                .flat_map(|f| {
                    f.pads
                        .iter()
                        .filter(|p| p.net.as_deref() == Some(net.as_str()) && p.drill.is_none())
                        .map(move |p| {
                            let (hw, hh) = match &p.shape {
                                vcad_ir::ecad::PadShape::Circle { diameter } => {
                                    (diameter / 2.0, diameter / 2.0)
                                }
                                vcad_ir::ecad::PadShape::Rect { width, height }
                                | vcad_ir::ecad::PadShape::Oval { width, height }
                                | vcad_ir::ecad::PadShape::RoundRect { width, height, .. } => {
                                    (width / 2.0, height / 2.0)
                                }
                                _ => (0.5, 0.5),
                            };
                            (
                                vcad_ecad_pcb::geometry::pad_world_position(f, p),
                                p.layers.clone(),
                                hw.max(hh),
                            )
                        })
                })
                .collect();
            // only pads off the net's main island need a stitch: trying all
            // ~800 GND pads x 169 via spots each was hours on the brain
            let stranded = vcad_ecad_pcb::drc::stranded_pads(&work, net);
            let pads: Vec<_> = pads
                .into_iter()
                .filter(|(c, _, _)| {
                    stranded
                        .iter()
                        .any(|s| (s.x - c.x).abs() < 1e-6 && (s.y - c.y).abs() < 1e-6)
                })
                .collect();
            progress(format!("  {net}: {} stranded pads", pads.len()));
            let ends: Vec<_> = dangling_ends(&work)
                .into_iter()
                .filter(|e| &e.1 == net)
                .map(|e| (e.0, vec![e.2], 0.0))
                .collect();
            let mut session = vcad_ecad_pcb::RouteSession::from_pcb(&work);
            let mut before = vcad_ecad_pcb::drc::analyze_net_continuity(&work, net).islands;
            for (c, layers, r) in ends.into_iter().chain(pads) {
                let Some(&layer) = layers.iter().find(|l| l.is_copper()) else {
                    continue;
                };
                if vcad_ecad_pcb::router::auto::past_deadline(t0, REPAIR_BUDGET) {
                    break;
                }
                if before <= 1 {
                    break;
                }
                let w = session.width_for(net, width);
                let clearance = session.clearance_for(net);
                // A through stitch, at the through size for this net.
                let (vd, vdrill) = {
                    let s = session.via_spec(net, front, back);
                    (s.diameter, s.drill)
                };
                'found: for ring in [-1.0, 0.5, 0.8, 1.1, 1.5, 2.0, 2.6] {
                    for k in 0..if ring < 0.0 { 1 } else { 24 } {
                        let a = k as f64 * std::f64::consts::TAU / 24.0;
                        // ring < 0: via in the pad itself
                        let d = if ring < 0.0 {
                            0.0
                        } else {
                            r + vd / 2.0 + ring - 0.4
                        };
                        let v = vcad_ir::Vec2::new(c.x + d * a.cos(), c.y + d * a.sin());
                        if !session.probe_via_span(v, net, front, back).legal {
                            continue;
                        }
                        let disc = CopperGeom::Disc {
                            center: v,
                            r: vd / 2.0,
                        };
                        if !copper
                            .iter()
                            .all(|l| session.probe(&disc, *l, net, clearance).legal)
                        {
                            continue;
                        }
                        let stub = CopperGeom::Segment {
                            a: c,
                            b: v,
                            half_w: w / 2.0,
                        };
                        if !session.probe(&stub, layer, net, clearance).legal {
                            continue;
                        }
                        let n0 = (work.traces.len(), work.vias.len());
                        work.vias.push(Via {
                            via_type: None,
                            position: v,
                            diameter: vd,
                            drill: vdrill,
                            start_layer: front,
                            end_layer: back,
                            net: net.clone(),
                            source: Some(CopperSource::Autoroute),
                        });
                        if d > 0.0 {
                            work.traces.push(Trace {
                                start: c,
                                end: v,
                                width: w,
                                layer,
                                net: net.clone(),
                                source: Some(CopperSource::Autoroute),
                            });
                        }
                        let after = vcad_ecad_pcb::drc::analyze_net_continuity(&work, net).islands;
                        if std::env::var_os("VCAD_LINK_DEBUG").is_some() {
                            eprintln!("stitch {net} pad ({:.2},{:.2}) via ({:.2},{:.2}): islands {before} -> {after}", c.x, c.y, v.x, v.y);
                        }
                        if after < before {
                            before = after;
                            session = vcad_ecad_pcb::RouteSession::from_pcb(&work);
                            vs.push(work.vias[n0.1].clone());
                            ts.extend(work.traces[n0.0..].iter().cloned());
                            break 'found;
                        }
                        work.traces.truncate(n0.0);
                        work.vias.truncate(n0.1);
                    }
                }
            }
        }
    });
    (ts, vs)
}

/// A trace end that meets same-net copper only on another layer (a pad on the
/// front, a trace on an inner layer) needs a via there; put back any the
/// router's output is missing.
fn restore_layer_change_vias(
    route_pcb: &vcad_ir::ecad::Pcb,
    pcb: &mut vcad_ir::ecad::Pcb,
) -> usize {
    use vcad_ir::ecad::{CopperSource, PcbLayer, Via};
    let near = |a: vcad_ir::Vec2, b: vcad_ir::Vec2| (a.x - b.x).hypot(a.y - b.y) < 1e-3;
    let copper: Vec<PcbLayer> = pcb
        .stackup
        .layers
        .iter()
        .map(|l| l.layer)
        .filter(|l| l.is_copper())
        .collect();
    let (front, back) = (copper[0], copper[copper.len() - 1]);
    // (point, net, layer) of every pad centre and trace end
    let mut ends: Vec<(vcad_ir::Vec2, String, PcbLayer)> = Vec::new();
    for f in &pcb.footprints {
        for p in &f.pads {
            let Some(net) = &p.net else { continue };
            let c = vcad_ecad_pcb::geometry::pad_world_position(f, p);
            for l in p.layers.iter().filter(|l| l.is_copper()) {
                ends.push((c, net.clone(), *l));
            }
        }
    }
    for t in &pcb.traces {
        ends.push((t.start, t.net.clone(), t.layer));
        ends.push((t.end, t.net.clone(), t.layer));
    }
    let mut work = route_pcb.clone();
    work.traces = pcb.traces.clone();
    work.vias = pcb.vias.clone();
    let session = vcad_ecad_pcb::RouteSession::from_pcb(&work);
    let vr = pcb.rules.default_rules.via_diameter / 2.0;
    let via_fits = |q: vcad_ir::Vec2, net: &str| {
        let disc = vcad_ecad_pcb::spatial::CopperGeom::Disc { center: q, r: vr };
        session.probe_via_drill(q, net).legal
            && copper.iter().all(|l| {
                session
                    .probe(&disc, *l, net, session.clearance_for(net))
                    .legal
            })
    };
    let mut added: Vec<Via> = Vec::new();
    for t in &pcb.traces {
        for q in [t.start, t.end] {
            let covered = pcb
                .vias
                .iter()
                .chain(added.iter())
                .any(|v| v.net == t.net && near(v.position, q));
            if covered {
                continue;
            }
            let other_layer = ends
                .iter()
                .any(|e| e.1 == t.net && e.2 != t.layer && near(e.0, q));
            if other_layer && via_fits(q, &t.net) {
                added.push(Via {
                    via_type: None,
                    position: q,
                    diameter: pcb.rules.default_rules.via_diameter,
                    drill: pcb.rules.default_rules.via_drill,
                    start_layer: front,
                    end_layer: back,
                    net: t.net.clone(),
                    source: Some(CopperSource::Autoroute),
                });
            }
        }
    }
    let n = added.len();
    pcb.vias.extend(added);
    n
}

/// Trace ends that touch nothing of their net: no other trace end, via or pad.
fn dangling_ends(
    pcb: &vcad_ir::ecad::Pcb,
) -> Vec<(vcad_ir::Vec2, String, vcad_ir::ecad::PcbLayer)> {
    let near = |a: vcad_ir::Vec2, b: vcad_ir::Vec2, r: f64| (a.x - b.x).hypot(a.y - b.y) < r;
    let mut out = Vec::new();
    for (i, t) in pcb.traces.iter().enumerate() {
        for q in [t.start, t.end] {
            // another trace of the net whose copper the end sits on (end to
            // end, or a T onto its middle - KiCad joins both)
            let other_trace = pcb.traces.iter().enumerate().any(|(j, u)| {
                j != i
                    && u.net == t.net
                    && u.layer == t.layer
                    && seg_dist(q, u.start, u.end) <= u.width / 2.0 + 1e-3
            });
            let via = pcb
                .vias
                .iter()
                .any(|v| v.net == t.net && near(v.position, q, v.diameter / 2.0));
            let pad = pcb.footprints.iter().any(|f| {
                f.pads.iter().any(|p| {
                    p.net.as_deref() == Some(t.net.as_str())
                        && p.layers.contains(&t.layer)
                        && vcad_ecad_pcb::router::land::point_on_pad(f, p, q)
                })
            });
            if !other_trace && !via && !pad {
                out.push((q, t.net.clone(), t.layer));
            }
        }
    }
    out
}

/// Trim leaf copper KiCad would call dangling: traces with a free end and vias
/// that reach copper of their net on fewer than two layers, repeatedly. A
/// trace on a layer its net pours is never free (the pour picks it up). A net
/// whose continuity would get worse keeps its copper.
fn trim_leaf_copper(
    pcb: &mut vcad_ir::ecad::Pcb,
) -> (usize, usize, Vec<vcad_ecad_pcb::input_copper::InputNote>) {
    use vcad_ecad_pcb::input_copper::{is_input, InputNote};
    let mut notes: Vec<InputNote> = Vec::new();
    let near = |a: vcad_ir::Vec2, b: vcad_ir::Vec2, r: f64| (a.x - b.x).hypot(a.y - b.y) < r;
    let poured: std::collections::BTreeSet<(String, vcad_ir::ecad::PcbLayer)> =
        pcb.zones.iter().map(|z| (z.net.clone(), z.layer)).collect();
    let orig = pcb.clone();
    let (mut nt, mut nv) = (0, 0);
    loop {
        let zones = pcb.zones.clone();
        let free: Vec<(vcad_ir::Vec2, String, vcad_ir::ecad::PcbLayer)> = dangling_ends(pcb)
            .into_iter()
            .filter(|e| {
                !zones
                    .iter()
                    .any(|z| z.net == e.1 && z.layer == e.2 && point_in(e.0, &z.outline))
            })
            .collect();
        let t0 = pcb.traces.len();
        pcb.traces.retain(|t| {
            let leaf = free.iter().any(|e| {
                e.1 == t.net
                    && e.2 == t.layer
                    && (near(e.0, t.start, 1e-3) || near(e.0, t.end, 1e-3))
            });
            // input copper stays; say once that it has a free end
            if leaf && is_input(t.source) {
                let n = InputNote::trace(
                    "trim",
                    t,
                    "would remove it: it has an end on no copper of its net",
                );
                if !notes.contains(&n) {
                    notes.push(n);
                }
                return true;
            }
            !leaf
        });
        let dt = t0 - pcb.traces.len();
        // vias: layers on which the via meets its net's copper
        let pads: Vec<_> = pcb
            .footprints
            .iter()
            .flat_map(|f| {
                f.pads.iter().filter_map(move |p| {
                    Some((
                        vcad_ecad_pcb::geometry::pad_world_position(f, p),
                        p.net.clone()?,
                        p.layers.clone(),
                    ))
                })
            })
            .collect();
        let v0 = pcb.vias.len();
        let traces = pcb.traces.clone();
        let vias_all = pcb.vias.clone();
        let copper: Vec<vcad_ir::ecad::PcbLayer> = pcb
            .stackup
            .layers
            .iter()
            .map(|l| l.layer)
            .filter(|l| l.is_copper())
            .collect();
        let idx = |l: vcad_ir::ecad::PcbLayer| copper.iter().position(|&c| c == l);
        pcb.vias.retain(|v| {
            let mut layers: std::collections::BTreeSet<vcad_ir::ecad::PcbLayer> = traces
                .iter()
                .filter(|t| {
                    t.net == v.net
                        && (near(t.start, v.position, v.diameter / 2.0)
                            || near(t.end, v.position, v.diameter / 2.0))
                })
                .map(|t| t.layer)
                .collect();
            for p in pads
                .iter()
                .filter(|p| p.1 == v.net && near(p.0, v.position, 0.3))
            {
                layers.extend(p.2.iter().filter(|l| l.is_copper()).copied());
            }
            layers.extend(poured.iter().filter(|(n, _)| *n == v.net).map(|(_, l)| *l));
            // an HDI stack: another same-net via at this point whose span
            // meets this one's - their shared layer is a live end of it
            let span = |w: &vcad_ir::ecad::Via| {
                let (a, b) = (
                    idx(w.start_layer).unwrap_or(0),
                    idx(w.end_layer).unwrap_or(0),
                );
                (a.min(b), a.max(b))
            };
            let (v0_, v1_) = span(v);
            for w in vias_all.iter().filter(|w| {
                w.net == v.net
                    && near(w.position, v.position, v.diameter / 2.0)
                    && (w.start_layer, w.end_layer) != (v.start_layer, v.end_layer)
            }) {
                let (w0, w1) = span(w);
                let (lo, hi) = (w0.max(v0_), w1.min(v1_));
                if lo <= hi {
                    layers.extend(&copper[lo..=hi]);
                }
            }
            if layers.len() >= 2 {
                return true;
            }
            // hand-laid or source copper (a BGA's fanout) stays whether or not it
            // was used; say once that source copper reaches too few layers
            if is_input(v.source) {
                let n = InputNote::via(
                    "trim",
                    v,
                    "would remove it: it meets its net on fewer than two layers",
                );
                if !notes.contains(&n) {
                    notes.push(n);
                }
            }
            vcad_ir::ecad::CopperSource::is_fixed(v.source)
        });
        let dv = v0 - pcb.vias.len();
        nt += dt;
        nv += dv;
        if dt + dv == 0 {
            break;
        }
    }
    // never make a net worse
    let nets: std::collections::BTreeSet<String> =
        orig.traces.iter().map(|t| t.net.clone()).collect();
    let names: Vec<String> = nets.into_iter().collect();
    let (ia, ib) = (
        vcad_ecad_pcb::drc::net_islands(&orig, &names),
        vcad_ecad_pcb::drc::net_islands(pcb, &names),
    );
    for n in names {
        let (a, b) = (ia[&n], ib[&n]);
        if b > a {
            pcb.traces.retain(|t| t.net != n);
            pcb.vias.retain(|v| v.net != n);
            pcb.traces
                .extend(orig.traces.iter().filter(|t| t.net == n).cloned());
            pcb.vias
                .extend(orig.vias.iter().filter(|v| v.net == n).cloned());
        }
    }
    (nt, nv, notes)
}

/// Even-odd point-in-polygon test.
fn point_in(p: vcad_ir::Vec2, poly: &[vcad_ir::Vec2]) -> bool {
    let mut inside = false;
    let n = poly.len();
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        if (a.y > p.y) != (b.y > p.y) && p.x < (b.x - a.x) * (p.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
    }
    inside
}

/// Distance from `p` to segment `a`-`b`.
fn seg_dist(p: vcad_ir::Vec2, a: vcad_ir::Vec2, b: vcad_ir::Vec2) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (a.x + t * dx - p.x).hypot(a.y + t * dy - p.y)
}

/// Drop exact duplicate traces and vias (clean-up passes can re-add a stub).
/// Input copper is never dropped: a router copy of it goes instead, and a
/// duplicate within the input itself stays and is noted.
fn dedupe_copper(pcb: &mut vcad_ir::ecad::Pcb) -> Vec<vcad_ecad_pcb::input_copper::InputNote> {
    use vcad_ecad_pcb::input_copper::{is_input, InputNote};
    let key = |p: vcad_ir::Vec2| ((p.x * 1e4).round() as i64, (p.y * 1e4).round() as i64);
    let tkey = |t: &vcad_ir::ecad::Trace| {
        let (a, b) = (key(t.start), key(t.end));
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        (
            t.net.clone(),
            format!("{:?}", t.layer),
            a,
            b,
            (t.width * 1e4).round() as i64,
        )
    };
    // a via's span is part of its identity: an HDI stack is two or more vias
    // at one point (F-In1 + In1-In3), and keying on position alone kept the
    // first and dropped the rest - the stack's lower hop vanished
    let vkey = |v: &vcad_ir::ecad::Via| {
        (
            v.net.clone(),
            key(v.position),
            format!("{:?}{:?}", v.start_layer, v.end_layer),
        )
    };
    let mut notes = Vec::new();
    const WHY: &str = "would remove it as an exact duplicate";
    // input copies claim their keys first, so a router copy is the one dropped
    let mut seen = std::collections::BTreeSet::new();
    for t in pcb.traces.iter().filter(|t| is_input(t.source)) {
        if !seen.insert(tkey(t)) {
            notes.push(InputNote::trace("dedupe", t, WHY));
        }
    }
    pcb.traces
        .retain(|t| is_input(t.source) || seen.insert(tkey(t)));
    let mut seen = std::collections::BTreeSet::new();
    for v in pcb.vias.iter().filter(|v| is_input(v.source)) {
        if !seen.insert(vkey(v)) {
            notes.push(InputNote::via("dedupe", v, WHY));
        }
    }
    pcb.vias
        .retain(|v| is_input(v.source) || seen.insert(vkey(v)));
    notes
}

#[cfg(test)]
mod floating_floor_tests {
    use super::floating_floor_message;

    /// A flat `n` × `n` grid of squares at `height`, over one triangle at 0.
    fn shelf(n: u32, height: f32) -> (Vec<f32>, Vec<u32>) {
        let mut vertices = vec![-9.0, -9.0, 0.0, -8.0, -9.0, 0.0, -9.0, -8.0, 0.0];
        let mut indices = vec![0, 1, 2];
        for y in 0..=n {
            for x in 0..=n {
                vertices.extend([x as f32, y as f32, height]);
            }
        }
        for y in 0..n {
            for x in 0..n {
                let a = 3 + y * (n + 1) + x;
                let b = a + n + 1;
                indices.extend([a, a + 1, b, a + 1, b + 1, b]);
            }
        }
        (vertices, indices)
    }

    #[test]
    fn a_small_part_still_gets_the_full_note() {
        let (vertices, indices) = shelf(10, 20.0);
        assert_eq!(
            floating_floor_message(&vertices, &indices).unwrap(),
            "note[floating_floor]: support-free print orientation(s): -Z up, +Y up, -Y up, \
             +X up, -X up. Other orientations have floating floors (+Z up: 100 mm2)."
        );
    }

    /// 64,801 triangles, far below the triangle limit, but nearly all flat:
    /// more than four thousand million pairs.
    #[test]
    fn many_flat_triangles_skip_the_scan() {
        let (vertices, indices) = shelf(180, 20.0);
        let message = floating_floor_message(&vertices, &indices).unwrap();
        assert!(message.contains("skipped"), "{message}");
        assert!(message.contains("64801 triangles"), "{message}");
    }
}

#[cfg(test)]
mod closed_export_tests {
    use super::*;

    /// A tetrahedron with `indices` for its faces, moved up by 2.
    fn lid(indices: &str) -> vcad_ir::Document {
        serde_json::from_str(&format!(
            r#"{{"version":"0.1","materials":{{}},"part_materials":{{}},
            "nodes":{{
              "1":{{"id":1,"name":"Lid","op":{{"type":"ImportedMesh",
                "positions":[0,0,0, 3,0,0, 0,4,0, 0,0,1],"indices":[{indices}]}}}},
              "2":{{"id":2,"name":null,"op":{{"type":"Translate","child":1,
                "offset":{{"x":0,"y":0,"z":2}}}}}}}},
            "roots":[{{"root":2,"material":"default"}}]}}"#
        ))
        .unwrap()
    }

    #[test]
    fn an_open_part_is_not_written_unless_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let (input, output) = (dir.path().join("lid.vcad"), dir.path().join("lid.stl"));
        let export = |rules| export_file(&input, &output, rules, &[], &Default::default());

        std::fs::write(&input, lid("0,1,3, 1,2,3, 2,0,3").to_json().unwrap()).unwrap();
        let e = export(ExportRules::default()).unwrap_err().to_string();
        assert!(
            e.contains("'Lid' has 3 open edges, the longest (5 mm) at (0, 4, 2)"),
            "{e}"
        );
        assert!(e.contains("--allow-open"), "{e}");
        assert!(!output.exists());
        // The same for G-code and 3MF, sliced from the document or laid out
        // from its STL.
        let sliced = ["lid.3mf", "lid.gcode"].map(|f| dir.path().join(f));
        let slice = |out: &PathBuf, rules| {
            let (n, p) = (None, "generic");
            slice_file(
                &input, out, p, n, None, None, false, None, None, false, false, rules,
            )
        };
        for out in &sliced {
            let e = slice(out, ExportRules::default()).unwrap_err().to_string();
            assert!(e.contains("'Lid' has 3 open edges"), "{e}");
            assert!(!out.exists());
        }
        // The REPL's export has no such flag.
        assert!(export_file_from_doc(&lid("0,1,3, 1,2,3, 2,0,3"), &output).is_err());
        assert!(!output.exists());

        let allow = ExportRules {
            allow_open: true,
            ..Default::default()
        };
        export(allow).unwrap();
        assert_eq!(std::fs::read(&output).unwrap().len(), 84 + 3 * 50);
        for out in &sliced {
            slice(out, allow).unwrap();
            assert!(out.exists());
        }

        let spec = dir.path().join("kit.json");
        std::fs::write(&spec, r#"{"parts":[{"mesh":"lid.stl","x":50,"y":50}]}"#).unwrap();
        let kit = |allow_open| {
            kit::run(&kit::KitArgs {
                spec: spec.clone(),
                output: Some(dir.path().join("kit.3mf")),
                allow_open,
            })
        };
        let e = kit(false).unwrap_err().to_string();
        assert!(
            e.contains("'lid' has 3 open edges, the longest (5 mm) at (0, 4, 2)"),
            "{e}"
        );
        assert!(!dir.path().join("kit.3mf").exists());
        assert!(kit(true).unwrap().exists());

        std::fs::write(&input, lid("0,2,1, 0,1,3, 1,2,3, 2,0,3").to_json().unwrap()).unwrap();
        export(ExportRules::default()).unwrap();
        assert_eq!(std::fs::read(&output).unwrap().len(), 84 + 4 * 50);
    }
}
