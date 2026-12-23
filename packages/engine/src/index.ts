import type { Document, Vec3, SketchSegment2D, NodeId } from "@vcad/ir";
import {
  evaluateDocument,
  evaluateDocumentTS,
  convertSegment,
  type EvaluateOptions,
} from "./evaluate.js";
import type { EvaluatedScene, TriangleMesh } from "./mesh.js";
import type { Solid, WasmAnnotationLayer } from "@vcad/kernel-wasm";
import { SolidCache } from "./solid-cache.js";
export { missingParts, refuseMissingParts } from "./missing-parts.js";
import { MeshCache } from "./mesh-cache.js";
import { DependencyGraph } from "./dependency-graph.js";
import {
  buildSheetMetalChain,
  findSheetMetalChainRoot,
  checkSheetMetalManufacturability,
  costSheetMetalChain,
  sheetMetalSequence as runSheetMetalSequence,
  nestSheetMetalParts as runNestSheetMetalParts,
  getSheetMetalMaterials as readSheetMetalMaterials,
  getSheetMetalBendTable as readSheetMetalBendTable,
  getSheetMetalShopCatalog as readSheetMetalShopCatalog,
  foldedSheetMetalStep as buildFoldedSheetMetalStep,
  flattenSolidToSheetMetal as runFlattenSolidToSheetMetal,
} from "./sheet-metal.js";
import type {
  SheetMetalShopProfile,
  SheetMetalCheckResult,
  SheetMetalMaterial,
  SheetMetalBendTable,
  SheetMetalCostRates,
  SheetMetalCostResult,
  SheetMetalBendStep,
  SheetMetalPartFootprint,
  SheetMetalNestingParams,
  SheetMetalNestingResult,
  SheetMetalShopCatalog,
} from "./sheet-metal.js";

export type {
  TriangleMesh,
  EvaluatedPart,
  EvaluatedPartDef,
  EvaluatedInstance,
  EvaluatedScene,
  EvalTimingData,
  NodeTimingData,
} from "./mesh.js";

export {
  solveForwardKinematics,
  applyForwardKinematics,
} from "./kinematics.js";

export {
  getKernelWasm,
  getKernelWasmSync,
  primeKernelWasm,
  resetKernelWasm,
  lastKernelTrapReason,
  kernelWasmGeneration,
} from "./wasm-singleton.js";

export {
  runDfm,
  estimateCost,
  getDefaultDfmPack,
} from "./dfm.js";
export type {
  DfmProcess,
  DfmSeverity,
  DfmFix,
  DfmIssue,
  DfmReport,
  DfmRuleResult,
  DfmRuleset,
  DfmCostEstimate,
  RunDfmOptions,
  EstimateCostOptions,
} from "./dfm.js";

export {
  initializeGpu,
  isGpuAvailable,
  processGeometryGpu,
  computeCreasedNormalsGpu,
  decimateMeshGpu,
  mergeMeshes,
  initializeRayTracer,
  getRayTracer,
  isRayTracerAvailable,
} from "./gpu.js";

export type { GpuGeometryResult } from "./gpu.js";

// Caching and incremental evaluation
export {
  semanticDiff,
  threeWayMerge,
  mergeAvailable,
  type DocumentDiff,
  type EntityChange,
  type EntityKind as DiffEntityKind,
  type FieldChange,
  type MergeConflict,
  type MergeResolution,
  type MergeOutcome,
} from "./diff.js";
export { SolidCache, hashCsgOp } from "./solid-cache.js";
export {
  applyDocumentDelta,
  applyEngineDelta,
  applyPartsDelta,
  EngineRefusal,
  parseDeltaEnvelope,
  stateFromEnvelope,
} from "./delta.js";
export type { DeltaChanges, EngineState } from "./delta.js";
export {
  DocumentEngineClient,
  EngineHostError,
  handleEngineRequest,
  inProcessTransport,
  sharedEngineTransport,
  workerTransport,
} from "./engine-host.js";
export type {
  CommandOutcome,
  EngineHostState,
  EngineRequest,
  EngineResponse,
  EngineTransport,
  EvaluateOverlay,
  HostedEngine,
  HostedEngineClass,
  HostedEvaluator,
} from "./engine-host.js";

/** Spawn the document-engine worker (browser only). */
export function createEngineWorker(): Worker {
  return new Worker(new URL("./engine-worker.js", import.meta.url), { type: "module" });
}
export { MeshCache } from "./mesh-cache.js";
export { DependencyGraph } from "./dependency-graph.js";
export type { EvaluateOptions } from "./evaluate.js";
// The authoritative TS-side Transform3D application (extrinsic X→Y→Z euler,
// matrix Rz·Ry·Rx) — exported so renderers can regression-test against it.
export { transformMesh } from "./evaluate.js";
// Kernel-preferred variants: same contract, but computed by the WASM kernel
// when the loaded build has the bindings (TS above is the fallback).
export {
  transformMeshWithKernel,
  embroideryPatternToMeshWithKernel,
  type MeshKernel,
} from "./evaluate.js";
export type { TransformInfo } from "./transform-walk.js";

// Animation sequencer — samples a document Timeline into per-frame state.
export {
  sampleSequence,
  poseDocument,
  sampleTrackValue,
} from "./sequence.js";
export type { CameraPose, SequenceFrame } from "./sequence.js";

// Sheet-metal — thin types that ride on EvaluatedPart.sheetMetal so the
// UI can render the flat pattern and bend list without re-querying WASM.
// All actual geometry lives in the Rust kernel.
export type {
  SheetMetalBendSummary,
  SheetMetalModelSummary,
  SheetMetalFlatCrease,
  SheetMetalFlatPattern,
  SheetMetalRendered,
  SheetMetalFromSolid,
  SheetMetalFlattenOptions,
  SheetMetalPanelReport,
  SheetMetalBendReport,
  SheetMetalViolation,
  SheetMetalShopProfile,
  SheetMetalCheckResult,
  SheetMetalMaterial,
  SheetMetalBendTable,
  SheetMetalBendTableRow,
  SheetMetalCostRates,
  SheetMetalCostBreakdown,
  SheetMetalCostResult,
  SheetMetalBendStep,
  SheetMetalPartFootprint,
  SheetMetalNestingParams,
  SheetMetalNestingResult,
  SheetMetalPlacement,
  SheetMetalShopCatalog,
  SheetMetalShopCatalogMaterial,
  SheetMetalShopCatalogRow,
} from "./sheet-metal.js";
export {
  DEFAULT_SHOP_PROFILE,
  DEFAULT_COST_RATES,
  DEFAULT_NESTING_PARAMS,
} from "./sheet-metal.js";

// Parametric expressions
export {
  parse as parseExpression,
  evaluate as evaluateExpression,
  evalAst,
  evalExprSafe,
  freeVars as expressionFreeVars,
  resolveDocument,
  resolveParameters,
  parseBindingKey,
  ParseError as ExpressionParseError,
  EvalError as ExpressionEvalError,
} from "./expressions.js";
export type { Ast as ExpressionAst } from "./expressions.js";

// ECAD (Electronics)
export {
  isEcadAvailable,
  runDrc,
  runDrcInRegion,
  runPcbDfm,
  getPcbDfmPack,
  tryRunDrc,
  runFabPrep,
  critiqueRoute,
  netContinuity,
  runErc,
  checkErc,
  generateNetlist,
  routeNet,
  routeNetShove,
  routeNetMaze,
  routeAll,
  routeDiffPair,
  matchTraceLengths,
  fillZones,
  exportFabFiles,
  tryExportFabFiles,
  parseKicadPcb,
  parseKicadPcbWithWarnings,
  parseAltiumAsciiPcb,
  parseAltiumPcbDoc,
  parseAltiumPcbLib,
  parseEagleBrd,
  exportKicadPcb,
  exportKicadProject,
  exportKicadSch,
  builtinSymbols,
  footprintForName,
  resolveFootprint,
  placePart,
  flipBoardY,
  footprintFaults,
  computeRatsnest,
  componentMeshes,
  pcbPreviewMeshes,
  tryPcbPreviewMeshes,
  createCircuitSim,
  circuitFromSchematic,
  circuitDcOperatingPoint,
  circuitAcResponse,
  circuitTune,
  evaluateMotor,
  airgapFluxDensity,
  airgapSolve,
  resolvePart,
  searchEcadParts,
  partsManifest,
  resolvePartDef,
  jellybeanManifest,
  findAlternatives,
  verifySubstitution,
  buildReceipt,
  verifyReceipt,
  solveDesignConstraints,
  checkDesignConstraints,
} from "./ecad.js";
export type { DesignSolveReport, ConstraintGroupReport } from "./ecad.js";
export type {
  EcadProbe,
  DrcViolationResult,
  FabPrepOptions,
  FabPrepReport,
  PcbFabProfile,
  PcbDfmSeverity,
  PcbDfmLocation,
  PcbDfmRuleResult,
  PcbDfmReport,
  ErcViolationResult,
  ErcOutcome,
  NetlistResult,
  NetlistNet,
  NetConnection,
  RouteResult,
  RouteAllResult,
  RoutedTrace,
  RoutedVia,
  UnroutedDiagnostic,
  LengthMatchOptions,
  LengthMatchResult,
  NetLengthReport,
  FilledZoneResult,
  FabFile,
  RatsnestLine,
  ComponentMesh,
  PcbPreviewMesh,
  PcbPreviewEntity,
  CircuitObservation,
  CircuitSimHandle,
  CircuitSpecDevice,
  CircuitBlocker,
  CircuitMapOptions,
  CircuitMapResult,
  CircuitDcResult,
  CircuitAcResult,
  CircuitTuneResult,
  FootprintTemplate,
  FootprintResolution,
  PartMove,
  BoardY,
  FootprintFault,
  PlacedPart,
  MotorSpecInput,
  MotorPerformanceResult,
  AirGapSpecInput,
  TeethSpecInput,
  AirGapSolutionResult,
  SpecValue,
  ComponentClass,
  ElecXref,
  ResolvedPart,
  ResolvedPartDef,
  PartDefPin,
  FootprintCompat,
  Alternative,
  Substitution,
  NetContinuity,
  NetIsland,
} from "./ecad.js";

// Parts library
export {
  loadPartsManifest,
  clearPartsManifestCache,
  defaultParamsFor,
  searchParts,
  buildPartDocument,
  partInfo,
} from "./parts.js";
export type { PartManifestEntry, PartParam, PartXref, PartPort, PartInfo } from "./parts.js";

// Analyze mode (#592): off-main-thread solver studies
export { AnalyzeClient, getAnalyzeClient } from "./analyze.js";
export type {
  FeaAnalysis,
  FeaStudyResult,
  FeaSolutionSummary,
  ToleranceAnalysis,
  ToleranceDistribution,
} from "./analyze.js";

// Physics simulation
export { PhysicsEnv, isPhysicsAvailable } from "./physics.js";
export type {
  PhysicsObservation,
  PhysicsContactState,
  PhysicsStepResult,
  PhysicsStepInfo,
  PhysicsEnvOptions,
  PhysicsEnvConfig,
  PhysicsRange,
  PhysicsDomainRandomization,
  PhysicsObservationNoise,
  PhysicsTerminationConfig,
  PhysicsGroundOptions,
  ActionType as PhysicsActionType,
} from "./physics.js";

// Atomic / molecular domain: structure I/O, MD, minimization, receipts.
export {
  MdEnv,
  isAtomsAvailable,
  parseXyz,
  writeXyz,
  inspectMolecule,
  minimizeEnergy,
  homogenizeMaterial,
  buildReceipt as buildMoleculeReceipt,
} from "./atoms.js";
export type {
  MoleculeReport,
  MdObservation,
  MinimizeResult as AtomsMinimizeResult,
  MdConfig,
  MaterialCard,
} from "./atoms.js";

// Cross-domain PCB ↔ enclosure verification (backed by vcad-kernel-enclosure
// via WASM — callers must initialize the kernel first)
export {
  checkEnclosureFit,
  deriveBoardFromCavity,
  mountingHolesFromPcb,
  connectorsFromPcb,
  componentExtentsFromMeshes,
  outlineAabb,
  toWorld,
} from "./enclosure-fit.js";
export type {
  EnclosureCavity,
  EnclosureFeatures,
  EnclosureFitInput,
  EnclosureFitReport,
  EnclosureFitCheck,
  CheckStatus as EnclosureCheckStatus,
  BoardPlacement,
  MountingHole,
  ConnectorRef,
  ComponentExtent,
  Standoff,
  WallOpening,
  WallEdge,
  DeriveBoardOptions,
} from "./enclosure-fit.js";
export { extractEnclosureFeatures } from "./enclosure-mesh.js";

/** Re-export Solid class for direct use */
export type { Solid, WasmAnnotationLayer } from "@vcad/kernel-wasm";

/** 2D projected edge with visibility info */
/** Analytic parameters of the surface carrying a B-rep face. */
export type FaceSurfaceInfo =
  | { kind: "plane"; normal: [number, number, number]; point: [number, number, number] }
  | {
      kind: "cylinder";
      radius_mm: number;
      diameter_mm: number;
      axis: [number, number, number];
      axis_point: [number, number, number];
      axial_range_mm: [number, number];
      axial_length_mm: number;
      /** True for a shaft/boss (material inside), false for a bore. */
      convex: boolean;
    }
  | {
      kind: "cone";
      apex: [number, number, number];
      axis: [number, number, number];
      half_angle_deg: number;
    }
  | { kind: "sphere"; center: [number, number, number]; radius_mm: number }
  | {
      kind: "torus";
      center: [number, number, number];
      axis: [number, number, number];
      major_radius_mm: number;
      minor_radius_mm: number;
    }
  | { kind: "other"; surface_type: string };

/** One B-rep face. Areas/bboxes/centroids are tessellation-bound; the
 * `surface` parameters are analytic. */
export interface FaceInfo {
  id: string;
  name: string | null;
  stable: boolean;
  surface_type: string;
  area_mm2: number;
  bbox_min_mm: [number, number, number];
  bbox_max_mm: [number, number, number];
  centroid_mm: [number, number, number];
  inner_loops: number;
  surface: FaceSurfaceInfo;
}

/** Cylindrical faces sharing one axis line. */
export interface CoaxialGroup {
  axis: [number, number, number];
  axis_point: [number, number, number];
  max_radius_mm: number;
  max_diameter_mm: number;
  min_radius_mm: number;
  radii_mm: number[];
  total_area_mm2: number;
  axial_range_mm: [number, number];
  face_ids: string[];
}

/** Faces tallied by surface type (and radius, for cylinders/spheres). */
export interface FaceGroup {
  surface_type: string;
  radius_mm?: number;
  count: number;
  total_area_mm2: number;
  example_face_ids: string[];
}

/** Face-level report for one solid. */
export interface FaceReport {
  face_count: number;
  named: boolean;
  faces: FaceInfo[];
  groups: FaceGroup[];
  coaxial_groups: CoaxialGroup[];
}

/** {@link Engine.documentFaces} result: one entry per visible scene root. */
export interface DocumentFaceReport {
  units: "mm";
  parts: Array<{
    node_id: string;
    name: string;
    brep: boolean;
    error?: string;
    report?: FaceReport;
  }>;
}

export interface ProjectedEdge {
  start: { x: number; y: number };
  end: { x: number; y: number };
  visibility: "Visible" | "Hidden";
  edge_type: "Sharp" | "Silhouette" | "Boundary";
  depth: number;
}

/** 2D bounding box */
export interface BoundingBox2D {
  min_x: number;
  min_y: number;
  max_x: number;
  max_y: number;
}

/** Result of projecting a 3D mesh to a 2D view */
export interface ProjectedView {
  edges: ProjectedEdge[];
  bounds: BoundingBox2D;
  view_direction: string;
}

/** Detail view parameters */
export interface DetailViewParams {
  center: { x: number; y: number };
  scale: number;
  width: number;
  height: number;
  label: string;
}

/** A magnified region view */
export interface DetailView {
  edges: ProjectedEdge[];
  bounds: BoundingBox2D;
  params: DetailViewParams;
}

/** A 2D section cut curve (from sectioning a mesh with a plane) */
export interface SectionCurve {
  points: Array<{ x: number; y: number }>;
  is_closed: boolean;
}

/** Result of sectioning a mesh: cut curves, hatch lines, bounds */
export interface SectionView {
  curves: SectionCurve[];
  hatch_lines: Array<[{ x: number; y: number }, { x: number; y: number }]>;
  bounds: BoundingBox2D;
}

/** A cutting plane for section views */
export interface SectionPlane {
  origin: [number, number, number];
  normal: [number, number, number];
  up: [number, number, number];
}

/** One step (jog span) of an offset section */
export interface OffsetSectionStep {
  u_start: number;
  u_end: number;
  offset: number;
}

/** An offset (stepped) section plane: base plane + jogs */
export interface OffsetSectionPlane {
  base: SectionPlane;
  steps: OffsetSectionStep[];
}

/** Title block field values for a drawing sheet (kernel snake_case shape) */
export interface TitleBlockFields {
  part_name: string;
  material: string;
  finish: string;
  scale: string;
  drawn_by: string;
  date: string;
  revision: string;
  units: string;
  tolerance_note: string;
}

/** One row of a drawing BOM table */
export interface BomRow {
  item: number;
  name: string;
  qty: number;
  material: string;
}

/** A rendered drawing block (title block / BOM table) plus its footprint */
export interface RenderedBlock {
  rendered: RenderedDimension;
  width: number;
  height: number;
}

/** Spec for composing a drawing sheet for PDF export */
export interface DrawingSheetSpec {
  size?: "a4" | "a3" | "letter" | { custom: { width: number; height: number } };
  views?: Array<{ view: ProjectedView; center: [number, number]; scale: number; label?: string }>;
  sections?: Array<{ view: SectionView; center: [number, number]; scale: number; label?: string }>;
  annotations?: RenderedDimension[];
  title_block?: TitleBlockFields;
  bom?: BomRow[];
}

/** A face omitted during STEP import because its surface type is unsupported. */
export interface StepSkippedFace {
  face_id: number;
  surface_id: number;
  reason: string;
}

/** Per-solid STEP import degradation report. */
export interface StepSolidImportReport {
  solid_id: number;
  total_faces: number;
  skipped_faces: StepSkippedFace[];
  notes: string[];
}

/** STEP import result with the degradation report alongside the meshes. */
export interface StepImportResult {
  meshes: TriangleMesh[];
  /** Per-solid reports; empty when the kernel WASM predates the report API. */
  report: StepSolidImportReport[];
  /** Ready-to-display warning; null when the import dropped nothing. */
  summary: string | null;
}

/** Per-solid B-rep stats returned when STEP contents are registered. */
export interface RegisteredStepSolid {
  /** 0-based index — the value a `step_import` node stores as `solid_index`. */
  index: number;
  /** B-rep face count. Zero would mean the body arrived mesh-only. */
  faces: number;
  /** Signed volume, mm³. */
  volume: number;
  /** Axis-aligned bounds as `[min, max]`. */
  bbox: [[number, number, number], [number, number, number]];
}

/** Result of registering STEP contents for `step_import` resolution. */
/** Result of {@link Engine.importStepMeshDocument}, besides the document. */
export interface StepMeshDocumentResult {
  report: RegisterStepSourceResult["report"];
  summary: string | null;
  bodies: number;
  triangles: number;
  vertices: number;
}

export interface RegisterStepSourceResult {
  /** The key registered — the exact string a `step_import` node must carry. */
  path: string;
  solids: RegisteredStepSolid[];
  report: StepSolidImportReport[];
  summary: string | null;
}

/** Type for the initialized kernel module */
export interface KernelModule {
  Solid: typeof Solid;
  WasmAnnotationLayer: typeof WasmAnnotationLayer;
  projectMesh: (mesh: { positions: Float32Array; indices: Uint32Array }, viewDirection: string) => ProjectedView | null;
  importStepBuffer: (data: Uint8Array) => Array<{ positions: Float32Array; indices: Uint32Array }>;
  /** Like importStepBuffer, but also reports faces skipped as unsupported.
   * Optional: absent on kernel WASM builds older than the report API. */
  importStepBufferWithReport?: (data: Uint8Array) => {
    meshes: Array<{ positions: Float32Array; indices: Uint32Array }>;
    report: StepSolidImportReport[];
    summary: string | null;
  };
  /** Export a document's scene roots to a STEP AP214 buffer (BRep-preserving). */
  documentToStepBuffer?: (docJson: string) => Uint8Array;
  /** Register STEP bytes so `step_import` nodes with this path resolve to BRep.
   * Optional: absent on kernel WASM builds older than the registry. */
  registerStepSource?: (path: string, data: Uint8Array) => RegisterStepSourceResult;
  /** Document for a B-rep STEP import (one step_import node per solid). */
  stepImportDocument?: (path: string, solid_indices: Uint32Array, part_name: string, material: string) => string;
  /** Tessellated STEP import straight to a document. */
  importStepMeshDocument?: (
    data: Uint8Array,
    part_name: string,
    material: string,
    source: string,
  ) => StepMeshDocumentResult & { document: string };
  /** Whether STEP contents are registered under a path. */
  stepSourceRegistered?: (path: string) => boolean;
  /** Forget STEP contents registered under a path. */
  unregisterStepSource?: (path: string) => void;
  /** Enumerate the B-rep faces of every visible scene root, as a JSON string.
   * Optional: absent on kernel WASM builds older than the face-query API. */
  inspectDocumentFaces?: (docJson: string) => string;
  /**
   * Import a URDF (Unified Robot Description Format) file. Returns a
   * JSON-encoded {@link Document} that the caller deserialises with
   * `Document.fromJson` (or hands directly to the document store).
   *
   * `<mesh>` references in the URDF are resolved best-effort: the
   * browser cannot read the user's filesystem, so any mesh path that
   * isn't already absolute on a virtual FS falls back to a 1cm
   * placeholder cube. Joint topology and `<inertial>` mass / inertia
   * still flow through correctly, so simulation behaves like the real
   * robot to first order.
   */
  importUrdfBuffer: (data: Uint8Array) => string;
  /** As `importUrdfBuffer`, but able to synthesize a floating base. */
  importUrdfBufferWithOptions?: (
    data: Uint8Array,
    floating_base: boolean,
    root_link: string | undefined,
    spawn_height_mm: number | undefined,
  ) => string;
  /** Name of a floating joint found in a commented-out region, if any. */
  urdfCommentedFloatingJoint?: (data: Uint8Array) => string | undefined;
  /** Build a sheet-metal document from a sheet_metal_create request. */
  buildSheetMetalDocument?: (args_json: string) => string;
  /** Rewrite MeshImport nodes to ImportedMesh from host-read STL bytes. */
  inlineMeshImports?: (doc_json: string, keys: string[], blobs: Uint8Array[]) => string;
  exportProjectedViewToDxf: (view_json: string) => Uint8Array;
  /** Offset (stepped) section of a mesh; null on parse failure. */
  offsetSectionMesh?: (
    mesh: { positions: Float32Array; indices: Uint32Array },
    plane_json: string,
    hatch_json?: string,
  ) => SectionView | null;
  /** Render a title block at origin (0,0). */
  renderTitleBlock?: (fields_json: string) => RenderedBlock | null;
  /** Render a BOM table at origin (0,0). */
  renderBomTable?: (rows_json: string) => RenderedBlock | null;
  /** Compose a drawing sheet and export it as PDF bytes. */
  drawingSheetToPdf?: (spec_json: string) => Uint8Array;
  createDetailView: (
    parent_json: string,
    center_x: number,
    center_y: number,
    scale: number,
    width: number,
    height: number,
    label: string,
  ) => DetailView;
  /** Full document evaluator (Rust-side, handles all CsgOp variants). */
  evaluateDocument?: (docJson: string, skipClashDetection: boolean) => unknown;
  /** Evaluate loon source → JSON-serialized Document. */
  evalVcadSource?: (source: string) => string;
  /** Evaluate loon source with an in-memory `[use ...]` module map. */
  evalVcadSourceWithModules?: (source: string, modulesJson: string) => string;
  /** Evaluate loon to a document stamped with its provenance. */
  evalLoonDocument?: (source: string, modulesJson: string, baseDir?: string, path?: string) => string;
  evalVcadSourceParametric?: (
    source: string,
    modulesJson: string | undefined,
  ) => string;
  /** d(mass-property + bbox QoIs)/dθ for a named document parameter. */
  documentParameterGradient?: (
    docJson: string,
    parameter: string,
    density: number,
    probeStep: number,
  ) => unknown;
  /** Ranked, trust-bounded sensitivity table for a set of parameters. */
  documentSensitivities?: (docJson: string, requestJson: string) => unknown;
  /** Document-level optimizer over named parameters (trajectory + KKT). */
  optimizeDocument?: (docJson: string, requestJson: string) => unknown;
  /** JSON-serialized parts manifest for the stdlib. */
  getPartsManifest?: () => string;
  /** Build a stdlib part's sub-document given path and params JSON. */
  buildPart?: (path: string, paramsJson: string) => string;
  /** Describe a stdlib part: mate ports + metadata JSON. */
  partInfo?: (path: string, paramsJson: string) => string;
  /** Evaluate a sheet-metal op chain → mesh + flat pattern + summary JSON. */
  evaluateSheetMetalChain?: (chainJson: string) => string;
  /** Run sheet-metal manufacturability vs. a shop profile → JSON. */
  checkSheetMetal?: (chainJson: string, shopJson: string) => string;
  /** Estimate sheet-metal cost for a chain → JSON. */
  costSheetMetal?: (chainJson: string, ratesJson: string, quantity: number) => string;
  /** Compute a bend sequence for a chain → JSON. */
  sheetMetalSequence?: (chainJson: string) => string;
  /** Nest multiple part footprints on stock sheets → JSON. */
  nestSheetMetalParts?: (partsJson: string, paramsJson: string) => string;
  /** Built-in materials registry → JSON array. */
  getSheetMetalMaterials?: () => string;
  /** Mallet-strike pipeline on a flat free-free bar → JSON. */
  simulateStrikeKernel?: (inputJson: string) => string;
  /** Document → ported box → bass-reflex analysis (JSON in, JSON string out). */
  simulateCavity?: (
    docJson: string,
    selectionJson: string,
    optionsJson: string,
    paramsJson: string,
  ) => string;
  /** Note name ("C6", "F#4") → Hz. Throws on garbage. */
  noteToHz?: (note: string) => number;
  /** Built-in bend table → JSON `{id, rows}`. */
  getSheetMetalBendTable?: () => string;
  /** Built-in shop catalog (e.g. `"sendcutsend"`) → JSON or `{error}`. */
  getSheetMetalShopCatalog?: (shopId: string) => string;
  /** Folded sheet-metal solid as STEP AP214 → JSON `{step, error}`. */
  sheetMetalFoldedStep?: (chainJson: string) => string;
  flattenSolidToSheetMetal?: (requestJson: string) => string;
  /** Mesh-to-mesh clearance over raw evaluated-mesh buffers. */
  mesh_clearance?: (
    positionsA: Float32Array,
    indicesA: Uint32Array,
    positionsB: Float32Array,
    indicesB: Uint32Array,
  ) => ClearanceResult;
  /** SIMP topology optimization over a box design domain. */
  topologyOptimizeBox?: (
    specJson: string,
    minX: number,
    minY: number,
    minZ: number,
    maxX: number,
    maxY: number,
    maxZ: number,
  ) => unknown;
  /** SIMP topology optimization inside a closed evaluated mesh. */
  topologyOptimizeMesh?: (
    specJson: string,
    positions: Float32Array,
    indices: Uint32Array,
  ) => unknown;
  /** Charged-particle optics simulation (DeviceSpec/params/options JSON). */
  particleSimulate?: (
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ) => unknown;
  /** 3D (non-axisymmetric) charged-particle optics (DeviceSpec3d JSON). */
  particleSimulate3d?: (
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ) => unknown;
  /** Charged-particle yield optimization over named spec parameters. */
  particleOptimize?: (
    specJson: string,
    paramsJson: string,
    optimizeJson: string,
  ) => unknown;
  /** Magnetic field of posed 3D sources (SceneSpec/QuerySpec JSON). */
  magneticField?: (sceneJson: string, queryJson: string) => unknown;
  /** Tolerance stackup analysis (StackupSpec/params/options JSON). */
  toleranceAnalyze?: (
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ) => unknown;
  /** Steady heat-conduction solve (ThermalSpec/params/options JSON). */
  thermalSolve?: (
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ) => unknown;
  /** Steady thermal solve of a document's own parts (Document/ThermalStudy JSON). */
  thermalSolveDocument?: (
    docJson: string,
    studyJson: string,
    studyId: string,
    paramsJson: string,
    optionsJson: string,
  ) => unknown;
  /** Transient heat-conduction solve (adds a TransientSpec schedule). */
  thermalSolveTransient?: (
    specJson: string,
    transientJson: string,
    paramsJson: string,
    optionsJson: string,
  ) => unknown;
  /** Steady laminar LBM flow solve (FlowSpec/options JSON + fields flag). */
  simulateFlow?: (
    specJson: string,
    optionsJson: string,
    includeFields: boolean,
  ) => unknown;
  /** Semantic entity-level diff of two `.vcad` documents (JSON strings). */
  documentDiff?: (oldJson: string, newJson: string) => unknown;
  /** Apply a `DocumentDiff` to a document, returning the patched document. */
  documentDiffApply?: (oldJson: string, diffJson: string) => unknown;
  /** Fail-closed three-way merge with optional conflict resolutions. */
  documentMerge?: (
    baseJson: string,
    oursJson: string,
    theirsJson: string,
    resolutionsJson?: string | null,
  ) => unknown;
  /** Human-readable rendering of a `DocumentDiff` JSON string. */
  documentDiffHuman?: (diffJson: string) => string;
  /** Circuit DC operating point (`{devices:[...]}` spec JSON). */
  circuitDcOperatingPoint?: (specJson: string) => unknown;
  /** Circuit small-signal AC sweep at the given angular frequencies. */
  circuitAcResponse?: (
    specJson: string,
    sourceId: number,
    omegas: Float64Array | number[],
  ) => unknown;
  /** Circuit adjoint sensitivities (`{"dc":true}` or `{"ac":{...}}`). */
  circuitSensitivities?: (
    specJson: string,
    outNode: number,
    analysisJson: string,
  ) => unknown;
  /** Batched circuit transient run (trapezoidal). */
  circuitTransient?: (
    specJson: string,
    steps: number,
    sampleEvery: number,
  ) => unknown;
  /** Adjoint gradient-descent circuit tuning (TuneSpec JSON). */
  circuitTune?: (specJson: string, tuneJson: string) => unknown;
  /** Static structural FEA with convergence gating (FeaSpec/options JSON + mesh). */
  feaAnalyzeMesh?: (
    specJson: string,
    optionsJson: string,
    positions: Float32Array,
    indices: Uint32Array,
  ) => unknown;
  /** Closed-form prismatic member check (BeamCase JSON). */
  feaCheckBeam?: (caseJson: string) => unknown;
  /** Closed-form shell external-pressure buckling screen (ShellCase JSON). */
  feaCheckShell?: (caseJson: string) => unknown;
  /** EM field simulation (problem-tagged spec/params/options JSON). */
  emSimulate?: (
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ) => unknown;
  /** Thin-wire MoM antenna analysis (AntennaSpec/params/options JSON). */
  antennaAnalyze?: (
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ) => unknown;
  /** Raw instrument file → claims-ledger measurements (format/text/context JSON). */
  importMeasurementFile?: (format: string, text: string, contextJson: string) => unknown;
  /** PcbBoard → AntennaSpec extraction (Document/AntennaExtraction JSON). */
  extractAntennaSpec?: (docJson: string, selectionJson: string) => unknown;
  /** Forward 2D FDTD photonics run (device spec/options JSON). */
  photonicsSimulate?: (specJson: string, optionsJson: string) => unknown;
  /** Monte Carlo neutron shielding run (ShieldSpec/params JSON). */
  neutronicsSimulate?: (specJson: string, paramsJson: string) => unknown;
  neutronicsSimulateScene?: (specJson: string, paramsJson: string) => unknown;
  /** Document → DeviceSpec extraction (Document/DeviceExtraction JSON). */
  extractDeviceSpec?: (docJson: string, selectionJson: string) => unknown;
  /** Document → ShieldSpec extraction (Document/ShieldExtraction JSON). */
  extractShieldSpec?: (docJson: string, selectionJson: string) => unknown;
  /** Document → AxisymSpec extraction (Document/AxisymMagExtraction JSON). */
  extractAxisymMagSpec?: (docJson: string, selectionJson: string) => unknown;
  /** Document → StackupSpec extraction (Document/StackupExtraction JSON). */
  extractStackupSpec?: (docJson: string, selectionJson: string) => unknown;
  /** Signed analytic radial fit gap between two part groups. */
  signedRadialGap?: (docJson: string, queryJson: string) => unknown;
  /** Closed-form (parallel cylinder) refinement of mesh pair clearances. */
  refineClearance?: (docJson: string, queryJson: string) => unknown;
  /** Lattice gauge theory Monte Carlo run (SimSpec JSON). */
  latticeGaugeSimulate?: (specJson: string) => unknown;
  /** Static structural analysis of a box solid. */
  analyzeStaticsBox?: (
    specJson: string,
    minX: number,
    minY: number,
    minZ: number,
    maxX: number,
    maxY: number,
    maxZ: number,
  ) => unknown;
  /** Static structural analysis inside a closed evaluated mesh. */
  analyzeStaticsMesh?: (
    specJson: string,
    positions: Float32Array,
    indices: Uint32Array,
  ) => unknown;
}

/**
 * Static analysis parameters (mirrors `vcad_kernel_topopt::AnalysisSpec`;
 * unset fields take the kernel defaults). Resolution is the fidelity dial:
 * 32 is the fast predict tier, 64–96 the verify tier.
 */
export interface StaticAnalysisSpec {
  loads: TopoOptLoad[];
  supports: TopoOptSupport[];
  /** Voxels along the longest domain axis. Default 32. */
  resolution?: number;
  /** Young's modulus in MPa (N/mm²). Default 69 000 (6061 aluminum). */
  youngs_modulus_mpa?: number;
  /** Poisson's ratio. Default 0.33. */
  poisson?: number;
}

/** Result of a static analysis solve (mirrors `WasmStaticAnalysis`). */
export interface StaticAnalysisResult {
  /** Compliance `fᵀu` in N·mm (lower = stiffer under these loads). */
  compliance: number;
  /** Maximum nodal displacement magnitude in mm. */
  maxDisplacementMm: number;
  /** World position of the most-displaced node, mm. */
  maxDisplacementAt: [number, number, number];
  /** Max element-centroid von Mises stress in MPa (voxel estimate). */
  maxVonMisesMpa: number;
  /** World position of the most-stressed element centroid, mm. */
  maxStressAt: [number, number, number];
  /** Voxel grid dimensions `[nx, ny, nz]`. */
  grid: [number, number, number];
  /** Voxel edge length in mm. */
  voxelSizeMm: number;
  /** Relative residual the PCG solve reached. */
  relativeResidual: number;
  /** Whether the solve converged. */
  converged: boolean;
}

/** Axis-aligned box region (mm) selecting grid nodes for loads/supports. */
export interface TopoOptRegion {
  /** Minimum corner `[x, y, z]` in mm. */
  min: [number, number, number];
  /** Maximum corner `[x, y, z]` in mm. */
  max: [number, number, number];
}

/** A load for topology optimization: total force spread over a region. */
export interface TopoOptLoad {
  region: TopoOptRegion;
  /** Total force vector `[fx, fy, fz]` (any consistent unit). */
  force: [number, number, number];
}

/** A support (fixed boundary) for topology optimization. */
export interface TopoOptSupport {
  region: TopoOptRegion;
  /** Which translational directions are fixed; defaults to fully fixed. */
  fix?: [boolean, boolean, boolean];
}

/**
 * Topology optimization parameters (mirrors `vcad_kernel_topopt::TopoOptSpec`;
 * unset fields take the kernel defaults).
 */
export interface TopoOptSpec {
  loads: TopoOptLoad[];
  supports: TopoOptSupport[];
  /** Material fraction of the domain to keep, in (0, 1). Default 0.3. */
  volume_fraction?: number;
  /** Voxels along the longest domain axis (8–128). Default 48. */
  resolution?: number;
  /** SIMP penalization exponent. Default 3. */
  penalty?: number;
  /** Sensitivity filter radius in voxels. Default 1.5. */
  filter_radius?: number;
  /** Max optimization iterations. Default 40. */
  max_iterations?: number;
  /** Convergence tolerance on density change. Default 0.01. */
  tolerance?: number;
  /** Poisson's ratio. Default 0.3. */
  poisson?: number;
  /** Taubin smoothing passes on the extracted surface. Default 5. */
  smooth_iterations?: number;
}

/** Result of a topology optimization run (mirrors `WasmTopoOptResult`). */
export interface TopoOptResult {
  /** Optimized structure as a watertight surface mesh (mm, Z-up). */
  mesh: {
    positions: Float32Array | number[];
    indices: Uint32Array | number[];
    normals?: Float32Array | number[];
  };
  /** Compliance after each SIMP iteration (decreasing = stiffer). */
  complianceHistory: number[];
  /** SIMP iterations actually run. */
  iterations: number;
  /** Whether the density change converged below the tolerance. */
  converged: boolean;
  /** Material fraction of the design domain actually used. */
  volumeFraction: number;
  /** Voxel grid dimensions `[nx, ny, nz]`. */
  grid: [number, number, number];
  /** Voxel edge length in mm. */
  voxelSize: number;
}

/**
 * Mesh-to-mesh clearance: minimum separation distance in mm, or the negated
 * deepest penetration when the meshes intersect (mirrors `WasmClearance`).
 */
export interface ClearanceResult {
  /** Signed distance in mm: `>= 0` separation, `< 0` penetration depth. */
  distance: number;
  /** True when the meshes intersect (crossing surfaces or containment). */
  intersecting: boolean;
  /** Point on the first mesh realizing the reported distance. */
  pointA: [number, number, number];
  /** Point on the second mesh realizing the reported distance. */
  pointB: [number, number, number];
}

/** One part pair's mesh clearance, to refine analytically. */
export interface ClearancePairQuery {
  /** Part id (root node id or stable part id) on the `pointA` side. */
  a: string;
  /** Part id on the `pointB` side. */
  b: string;
  /** The `meshClearance` result for the pair. */
  mesh: ClearanceResult;
}

/** A pair clearance after the closed-form cylinder refinement. */
export interface RefinedClearance extends ClearanceResult {
  /** `"analytic_cylinders"` when the closed form replaced the mesh number. */
  basis: "mesh" | "analytic_cylinders";
  /** The mesh distance before refinement, mm. */
  meshDistance: number;
  /** Combined chord-sag band of the cylinder pair, mm (analytic only). */
  chordBandMm?: number;
}

/**
 * Per-part gradient of the mass-property + bounding-box QoIs with respect to
 * a single named document parameter (`d QoI / dθ`), from the differentiable
 * seam. Volume/mass/centroid derivatives are exact analytic seam evaluations;
 * `dBboxExtents` is a central finite difference (a bbox extent is a
 * non-smooth max over vertices).
 */
export interface PartParameterGradient {
  /** Index of the part in the evaluated scene's solid-part order. */
  partIndex: number;
  /** Signed volume at θ (mm³). */
  volume: number;
  /** dVolume/dθ (analytic). */
  dVolume: number;
  /** Mass at θ (`density · volume`). */
  mass: number;
  /** dMass/dθ (analytic). */
  dMass: number;
  /** Centroid `[x, y, z]` at θ. */
  centroid: [number, number, number];
  /** dCentroid/dθ `[x, y, z]` (analytic). */
  dCentroid: [number, number, number];
  /** AABB extents `[x, y, z]` at θ. */
  bboxExtents: [number, number, number];
  /** dBboxExtents/dθ `[x, y, z]` (central finite difference). */
  dBboxExtents: [number, number, number];
}

/**
 * The interval of a parameter over which a derivative is meaningful, and
 * why it ends. `topology_stable` radii are *searched for* — bisected
 * outward until the document's topology signature changes — not assumed.
 */
export interface TrustRadius {
  lower: number;
  upper: number;
  limited_by:
    | "linearity"
    | "topology_stable"
    | "grid_resolution"
    | "parameter_bounds"
    | "model_validity";
}

/** One fully-described derivative. */
export interface SensitivityRow {
  /** Named document parameter. */
  parameter: string;
  /** Quantity name, e.g. `volume`, `mass`, `bbox_z`. */
  objective: string;
  /** dJ/dθ. */
  value: number;
  /** Unit of the derivative, e.g. `mm^3/mm`. */
  unit: string;
  /** Parameter value the derivative was taken at. */
  at: number;
  /** How it was obtained. */
  route: { route: string; step?: number; completeness?: unknown };
  /** `predicted` | `verified` | `measured`. */
  basis: "predicted" | "verified" | "measured";
  /** `pass` | `fail` | `unverifiable`. */
  verdict: "pass" | "provisional" | "fail" | "unverifiable";
  /** Where it stops being true, when a radius could be established. */
  trust?: TrustRadius;
  /** Caveats worth reading. */
  note?: string;
}

/** A ranked, trust-bounded sensitivity table plus its receipt claims. */
export interface SensitivityReport {
  table: { rows: SensitivityRow[] };
  /** Fixed-width rendering — read this first. */
  rendered: string;
  /** Objective → parameter names, most influential first. */
  ranked: Record<string, string[]>;
  /** Rows that may not steer an optimizer, with the reason. */
  unusable: string[];
  /** Whether every row is safe to act on. */
  allUsable: boolean;
  /** One receipt claim per row. */
  claims: unknown[];
}

/** A quantity of interest: name + optional solid-part index. */
export interface OptimizeQoiRef {
  /** `volume`, `mass`, `centroid_x|y|z` (built-in seam QoIs). */
  qoi: string;
  part?: number;
}

/** How a QoI enters the objective. */
export type OptimizeTermShape =
  | "linear"
  | { target: number }
  | { hinge_below: number }
  | { hinge_above: number };

/** Request shape for {@link Engine.optimizeDocument} (mirrors `vcad_eval::optimize::OptimizeDocRequest`). */
export interface OptimizeDocRequest {
  parameters: Array<{ name: string; lo: number; hi: number }>;
  objective: Array<OptimizeQoiRef & { weight?: number; shape?: OptimizeTermShape }>;
  constraints?: Array<
    | { expr: string; scale?: number }
    | (OptimizeQoiRef & { op: "<=" | ">="; value: number })
  >;
  options?: Record<string, number | boolean>;
}

/** Route that produced one gradient component. */
export type OptimizeProvenance =
  | { route: "seam" }
  | { route: "fd"; step: number; scheme: "central" | "forward" | "backward" }
  | { route: "seam_fd"; step: number; scheme: "central" | "forward" | "backward" }
  | { route: "adjoint" }
  | { route: "linear" };

/** One gradient component `∂q/∂θ_k` with its provenance. */
export interface OptimizeGradComponent {
  param: string;
  value: number;
  provenance: OptimizeProvenance;
}

/** One accepted iterate of {@link Engine.optimizeDocument}. */
export interface OptimizeTrajectoryStep {
  iter: number;
  round: number;
  theta: number[];
  objective: number;
  merit: number;
  max_violation: number;
  objective_gradient: OptimizeGradComponent[];
  terms: Array<{
    label: string;
    qoi_value: number;
    contribution: number;
    gradient: OptimizeGradComponent[];
  }>;
  constraints: Array<{
    label: string;
    g: number;
    multiplier: number;
    gradient: OptimizeGradComponent[];
  }>;
  qois: Array<OptimizeQoiRef & { value: number; gradient: OptimizeGradComponent[] }>;
  cost: {
    wall_ms: number;
    base_eval_ms: number;
    document_evals: number;
    plugin_evals: number;
    reused_solids: number;
  };
}

/** Result of {@link Engine.optimizeDocument}. */
export interface OptimizeDocResult {
  params: string[];
  theta: number[];
  objective: number;
  trajectory: OptimizeTrajectoryStep[];
  stop: "converged" | "max_rounds" | "stalled";
  kkt: {
    max_violation: number;
    stationarity: number;
    complementarity: number;
    multipliers: number[];
    active_bounds: Array<[string, string]>;
    feasible: boolean;
    satisfied: boolean;
    kkt_tol: number;
  };
  seam_fd_check: Array<{
    qoi: string;
    param: string;
    seam: number;
    fd: number;
    step: number;
    rel_error: number;
  }>;
  /** Parameter vectors sampled with gradients. */
  samples: number;
  /** Line-search trials sampled for their value only. */
  value_samples: number;
  document_evals: number;
  plugin_evals: number;
  wall_ms: number;
}

/** Request shape for {@link Engine.documentSensitivities}. */
export interface SensitivityRequest {
  /** Parameters to differentiate. Omit for every named parameter. */
  parameters?: string[];
  /** Quantity names. Omit for volume + mass. */
  quantities?: string[];
  /** Part index; omit for the whole document. */
  part?: number;
  /** Density for the mass integrals (mass = density · volume). */
  density?: number;
  /** Seeding-synthesis probe step. */
  probeStep?: number;
  /** Search for the topology trust radius (default true). */
  findTrustRadius?: boolean;
  /** How far the topology search reaches, relative to |θ|. */
  topologyReach?: number;
}

/** Rendered dimension types from the annotation layer */
export interface RenderedText {
  position: { x: number; y: number };
  text: string;
  height: number;
  rotation: number;
  alignment: string;
}

export interface RenderedArrow {
  tip: { x: number; y: number };
  direction: number;
  arrow_type: string;
  size: number;
}

export interface RenderedArc {
  center: { x: number; y: number };
  radius: number;
  start_angle: number;
  end_angle: number;
}

export interface RenderedDimension {
  lines: Array<[{ x: number; y: number }, { x: number; y: number }]>;
  arcs: RenderedArc[];
  arrows: RenderedArrow[];
  texts: RenderedText[];
  is_basic: boolean;
}

/** Maximum number of cached scenes to keep */
const SCENE_CACHE_MAX = 10;

/** CSG evaluation engine backed by vcad-kernel (WASM). */
export class Engine {
  /** Enable timing logs. Auto-detected from Vite/Node env, or set manually. */
  static DEV: boolean = (() => {
    try {
      // Vite injects import.meta.env at build time
      return !!(import.meta as unknown as { env?: { DEV?: boolean } }).env?.DEV;
    } catch {
      return typeof process !== "undefined" && process.env?.NODE_ENV !== "production";
    }
  })();

  /** Log full timing breakdown to console. */
  static logTiming(timing: import("./mesh.js").EvalTimingData, workerMs?: number): void {
    // Extract node entries — serde_wasm_bindgen may produce Map or Object
    const nodeEntries: [string, import("./mesh.js").NodeTimingData][] =
      timing.nodes instanceof Map
        ? [...timing.nodes.entries()]
        : Object.entries(timing.nodes);

    // Sort by eval_ms descending
    nodeEntries.sort((a, b) => b[1].eval_ms - a[1].eval_ms);

    // One-line summary: total + phases
    const summary = [
      `total:${timing.total_ms.toFixed(0)}ms`,
      timing.parse_ms != null ? `parse:${timing.parse_ms.toFixed(0)}ms` : null,
      `tess:${timing.tessellate_ms.toFixed(0)}ms`,
      timing.serialize_ms != null ? `ser:${timing.serialize_ms.toFixed(0)}ms` : null,
      timing.clash_ms > 0.5 ? `clash:${timing.clash_ms.toFixed(0)}ms` : null,
      timing.assembly_ms > 0.5 ? `asm:${timing.assembly_ms.toFixed(0)}ms` : null,
      workerMs != null ? `worker:${workerMs.toFixed(0)}ms` : null,
    ].filter(Boolean).join(" ");

    // Per-node breakdown: show all ops >1ms
    const ops = nodeEntries
      .filter(([, n]) => n.eval_ms > 1)
      .map(([id, n]) => `${n.op}#${id}:${n.eval_ms.toFixed(0)}ms${n.mesh_ms > 0.5 ? `(mesh:${n.mesh_ms.toFixed(0)})` : ""}`)
      .join(" > ");

    console.debug(`[ENGINE] ${summary}${ops ? `\n         ${ops}` : ""}`);
  }

  private kernel: KernelModule;

  /** Persistent cache for evaluated solids */
  readonly solidCache: SolidCache;

  /** Cache for tessellated meshes */
  readonly meshCache: MeshCache;

  /** Dependency graph for incremental evaluation */
  readonly dependencyGraph: DependencyGraph;

  /** Last evaluated document hash for change detection */
  private lastDocHash: string | null = null;

  /** Web Worker for off-main-thread evaluation */
  private worker: Worker | null = null;

  /** Resolves when the worker has finished WASM init */
  private workerReady: Promise<void> | null = null;

  /**
   * Resolves once the eval worker's WASM init is done (or the worker path is
   * unavailable). Bootstrap awaits this before transitioning to the
   * "evaluating" phase so the splash doesn't lie about what's happening.
   */
  whenWorkerReady(): Promise<void> {
    return this.workerReady ?? Promise.resolve();
  }

  /** Document-level scene cache (keyed by doc hash + options) */
  private sceneCache = new Map<string, EvaluatedScene>();

  /**
   * Separate cache for scenes that include BRep `solid` handles.
   * Worker-eval'd scenes drop solids (handles can't cross threads), so we
   * can't share a cache with `sceneCache` — a hit there might be
   * solid-less even though the caller asked for solids.
   */
  private solidSceneCache = new Map<string, EvaluatedScene>();

  private constructor(kernel: KernelModule, compiledWasmModule?: WebAssembly.Module) {
    this.kernel = kernel;
    this.solidCache = new SolidCache();
    this.meshCache = new MeshCache();
    this.dependencyGraph = new DependencyGraph();
    this.initWorker(compiledWasmModule);
  }

  /** Spin up the eval worker (browser only, best-effort). */
  private initWorker(compiledWasmModule?: WebAssembly.Module): void {
    // Workers only available in browser
    if (typeof Worker === "undefined") return;

    try {
      const worker = new Worker(
        new URL("./eval-worker.js", import.meta.url),
        { type: "module" },
      );

      this.workerReady = new Promise<void>((resolve, reject) => {
        const onMessage = (e: MessageEvent) => {
          if (e.data.type === "ready") {
            worker.removeEventListener("message", onMessage);
            resolve();
          } else if (e.data.type === "error" && e.data.id === null) {
            worker.removeEventListener("message", onMessage);
            console.warn("[ENGINE] Worker WASM init failed:", e.data.message);
            this.worker = null;
            this.workerReady = null;
            reject(new Error(e.data.message));
          }
        };
        worker.addEventListener("message", onMessage);
      });

      // Pass compiled WASM module to worker to avoid recompilation (~3s savings)
      worker.postMessage({ type: "init", module: compiledWasmModule });
      this.worker = worker;
    } catch (e) {
      console.warn("[ENGINE] Failed to create eval worker:", e);
    }
  }

  /**
   * Load the vcad-kernel WASM module and return a ready engine.
   *
   * The browser path accepts an optional pre-fetched WASM buffer or Response,
   * forwarded to wasm-bindgen's init. Callers that want real byte-level
   * download progress (see `packages/app/src/lib/bootstrap.ts`) fetch the
   * asset themselves and pass the buffer here.
   */
  static async init(opts?: {
    wasmInput?: BufferSource | Response;
  }): Promise<Engine> {
    const { getKernelWasm, primeKernelWasm } = await import("./wasm-singleton.js");
    if (opts?.wasmInput) primeKernelWasm(opts.wasmInput);
    const wasmModule = await getKernelWasm();

    // Get the compiled WebAssembly.Module to share with the worker.
    // This avoids a ~3s recompilation in the worker thread.
    const getCompiledModule = (wasmModule as Record<string, unknown>).getCompiledModule as (() => WebAssembly.Module | undefined) | undefined;
    const compiledWasmModule = getCompiledModule?.();

    return new Engine({
      Solid: wasmModule.Solid,
      WasmAnnotationLayer: wasmModule.WasmAnnotationLayer,
      projectMesh: wasmModule.projectMesh,
      importStepBuffer: wasmModule.importStepBuffer,
      importStepBufferWithReport: (wasmModule as Record<string, unknown>).importStepBufferWithReport as KernelModule["importStepBufferWithReport"],
      documentToStepBuffer: (wasmModule as Record<string, unknown>).documentToStepBuffer as KernelModule["documentToStepBuffer"],
      registerStepSource: (wasmModule as Record<string, unknown>).registerStepSource as KernelModule["registerStepSource"],
      stepImportDocument: (wasmModule as Record<string, unknown>).stepImportDocument as KernelModule["stepImportDocument"],
      importStepMeshDocument: (wasmModule as Record<string, unknown>).importStepMeshDocument as KernelModule["importStepMeshDocument"],
      stepSourceRegistered: (wasmModule as Record<string, unknown>).stepSourceRegistered as KernelModule["stepSourceRegistered"],
      unregisterStepSource: (wasmModule as Record<string, unknown>).unregisterStepSource as KernelModule["unregisterStepSource"],
      inspectDocumentFaces: (wasmModule as Record<string, unknown>).inspectDocumentFaces as KernelModule["inspectDocumentFaces"],
      importUrdfBuffer: (wasmModule as Record<string, unknown>).importUrdfBuffer as KernelModule["importUrdfBuffer"],
      importUrdfBufferWithOptions: (wasmModule as Record<string, unknown>).importUrdfBufferWithOptions as KernelModule["importUrdfBufferWithOptions"],
      urdfCommentedFloatingJoint: (wasmModule as Record<string, unknown>).urdfCommentedFloatingJoint as KernelModule["urdfCommentedFloatingJoint"],
      buildSheetMetalDocument: (wasmModule as Record<string, unknown>).buildSheetMetalDocument as KernelModule["buildSheetMetalDocument"],
      inlineMeshImports: (wasmModule as Record<string, unknown>).inlineMeshImports as KernelModule["inlineMeshImports"],
      exportProjectedViewToDxf: wasmModule.exportProjectedViewToDxf,
      offsetSectionMesh: (wasmModule as Record<string, unknown>).offsetSectionMesh as KernelModule["offsetSectionMesh"],
      renderTitleBlock: (wasmModule as Record<string, unknown>).renderTitleBlock as KernelModule["renderTitleBlock"],
      renderBomTable: (wasmModule as Record<string, unknown>).renderBomTable as KernelModule["renderBomTable"],
      drawingSheetToPdf: (wasmModule as Record<string, unknown>).drawingSheetToPdf as KernelModule["drawingSheetToPdf"],
      createDetailView: wasmModule.createDetailView,
      evaluateDocument: (wasmModule as Record<string, unknown>).evaluateDocument as KernelModule["evaluateDocument"],
      evalVcadSource: (wasmModule as Record<string, unknown>).evalVcadSource as KernelModule["evalVcadSource"],
      evalVcadSourceWithModules: (wasmModule as Record<string, unknown>).evalVcadSourceWithModules as KernelModule["evalVcadSourceWithModules"],
      evalLoonDocument: (wasmModule as Record<string, unknown>).evalLoonDocument as KernelModule["evalLoonDocument"],
      evalVcadSourceParametric: (wasmModule as Record<string, unknown>).evalVcadSourceParametric as KernelModule["evalVcadSourceParametric"],
      documentParameterGradient: (wasmModule as Record<string, unknown>).documentParameterGradient as KernelModule["documentParameterGradient"],
      documentSensitivities: (wasmModule as Record<string, unknown>).documentSensitivities as KernelModule["documentSensitivities"],
      optimizeDocument: (wasmModule as Record<string, unknown>).optimizeDocument as KernelModule["optimizeDocument"],
      getPartsManifest: (wasmModule as Record<string, unknown>).getPartsManifest as KernelModule["getPartsManifest"],
      buildPart: (wasmModule as Record<string, unknown>).buildPart as KernelModule["buildPart"],
      partInfo: (wasmModule as Record<string, unknown>).partInfo as KernelModule["partInfo"],
      evaluateSheetMetalChain: (wasmModule as Record<string, unknown>).evaluateSheetMetalChain as KernelModule["evaluateSheetMetalChain"],
      checkSheetMetal: (wasmModule as Record<string, unknown>).checkSheetMetal as KernelModule["checkSheetMetal"],
      costSheetMetal: (wasmModule as Record<string, unknown>).costSheetMetal as KernelModule["costSheetMetal"],
      sheetMetalSequence: (wasmModule as Record<string, unknown>).sheetMetalSequence as KernelModule["sheetMetalSequence"],
      nestSheetMetalParts: (wasmModule as Record<string, unknown>).nestSheetMetalParts as KernelModule["nestSheetMetalParts"],
      getSheetMetalMaterials: (wasmModule as Record<string, unknown>).getSheetMetalMaterials as KernelModule["getSheetMetalMaterials"],
      simulateStrikeKernel: (wasmModule as Record<string, unknown>).simulateStrikeKernel as KernelModule["simulateStrikeKernel"],
      simulateCavity: (wasmModule as Record<string, unknown>).simulateCavity as KernelModule["simulateCavity"],
      noteToHz: (wasmModule as Record<string, unknown>).noteToHz as KernelModule["noteToHz"],
      getSheetMetalBendTable: (wasmModule as Record<string, unknown>).getSheetMetalBendTable as KernelModule["getSheetMetalBendTable"],
      getSheetMetalShopCatalog: (wasmModule as Record<string, unknown>).getSheetMetalShopCatalog as KernelModule["getSheetMetalShopCatalog"],
      sheetMetalFoldedStep: (wasmModule as Record<string, unknown>).sheetMetalFoldedStep as KernelModule["sheetMetalFoldedStep"],
      flattenSolidToSheetMetal: (wasmModule as Record<string, unknown>).flattenSolidToSheetMetal as KernelModule["flattenSolidToSheetMetal"],
      mesh_clearance: (wasmModule as Record<string, unknown>).mesh_clearance as KernelModule["mesh_clearance"],
      topologyOptimizeBox: (wasmModule as Record<string, unknown>).topologyOptimizeBox as KernelModule["topologyOptimizeBox"],
      topologyOptimizeMesh: (wasmModule as Record<string, unknown>).topologyOptimizeMesh as KernelModule["topologyOptimizeMesh"],
      particleSimulate: (wasmModule as Record<string, unknown>).particleSimulate as KernelModule["particleSimulate"],
      particleSimulate3d: (wasmModule as Record<string, unknown>).particleSimulate3d as KernelModule["particleSimulate3d"],
      extractDeviceSpec: (wasmModule as Record<string, unknown>).extractDeviceSpec as KernelModule["extractDeviceSpec"],
      extractShieldSpec: (wasmModule as Record<string, unknown>).extractShieldSpec as KernelModule["extractShieldSpec"],
      extractAxisymMagSpec: (wasmModule as Record<string, unknown>).extractAxisymMagSpec as KernelModule["extractAxisymMagSpec"],
      extractStackupSpec: (wasmModule as Record<string, unknown>).extractStackupSpec as KernelModule["extractStackupSpec"],
      signedRadialGap: (wasmModule as Record<string, unknown>).signedRadialGap as KernelModule["signedRadialGap"],
      refineClearance: (wasmModule as Record<string, unknown>).refineClearance as KernelModule["refineClearance"],
      particleOptimize: (wasmModule as Record<string, unknown>).particleOptimize as KernelModule["particleOptimize"],
      magneticField: (wasmModule as Record<string, unknown>).magneticField as KernelModule["magneticField"],
      toleranceAnalyze: (wasmModule as Record<string, unknown>).toleranceAnalyze as KernelModule["toleranceAnalyze"],
      thermalSolve: (wasmModule as Record<string, unknown>).thermalSolve as KernelModule["thermalSolve"],
      thermalSolveTransient: (wasmModule as Record<string, unknown>).thermalSolveTransient as KernelModule["thermalSolveTransient"],
      thermalSolveDocument: (wasmModule as Record<string, unknown>).thermalSolveDocument as KernelModule["thermalSolveDocument"],
      simulateFlow: (wasmModule as Record<string, unknown>).simulateFlow as KernelModule["simulateFlow"],
      documentDiff: (wasmModule as Record<string, unknown>).documentDiff as KernelModule["documentDiff"],
      documentDiffApply: (wasmModule as Record<string, unknown>).documentDiffApply as KernelModule["documentDiffApply"],
      documentMerge: (wasmModule as Record<string, unknown>).documentMerge as KernelModule["documentMerge"],
      documentDiffHuman: (wasmModule as Record<string, unknown>).documentDiffHuman as KernelModule["documentDiffHuman"],
      circuitDcOperatingPoint: (wasmModule as Record<string, unknown>).circuitDcOperatingPoint as KernelModule["circuitDcOperatingPoint"],
      circuitAcResponse: (wasmModule as Record<string, unknown>).circuitAcResponse as KernelModule["circuitAcResponse"],
      circuitSensitivities: (wasmModule as Record<string, unknown>).circuitSensitivities as KernelModule["circuitSensitivities"],
      circuitTransient: (wasmModule as Record<string, unknown>).circuitTransient as KernelModule["circuitTransient"],
      circuitTune: (wasmModule as Record<string, unknown>).circuitTune as KernelModule["circuitTune"],
      feaAnalyzeMesh: (wasmModule as Record<string, unknown>).feaAnalyzeMesh as KernelModule["feaAnalyzeMesh"],
      feaCheckBeam: (wasmModule as Record<string, unknown>).feaCheckBeam as KernelModule["feaCheckBeam"],
      feaCheckShell: (wasmModule as Record<string, unknown>).feaCheckShell as KernelModule["feaCheckShell"],
      emSimulate: (wasmModule as Record<string, unknown>).emSimulate as KernelModule["emSimulate"],
      antennaAnalyze: (wasmModule as Record<string, unknown>).antennaAnalyze as KernelModule["antennaAnalyze"],
      importMeasurementFile: (wasmModule as Record<string, unknown>).importMeasurementFile as KernelModule["importMeasurementFile"],
      extractAntennaSpec: (wasmModule as Record<string, unknown>).extractAntennaSpec as KernelModule["extractAntennaSpec"],
      photonicsSimulate: (wasmModule as Record<string, unknown>).photonicsSimulate as KernelModule["photonicsSimulate"],
      neutronicsSimulate: (wasmModule as Record<string, unknown>).neutronicsSimulate as KernelModule["neutronicsSimulate"],
      neutronicsSimulateScene: (wasmModule as Record<string, unknown>).neutronicsSimulateScene as KernelModule["neutronicsSimulateScene"],
      latticeGaugeSimulate: (wasmModule as Record<string, unknown>).latticeGaugeSimulate as KernelModule["latticeGaugeSimulate"],
      analyzeStaticsBox: (wasmModule as Record<string, unknown>).analyzeStaticsBox as KernelModule["analyzeStaticsBox"],
      analyzeStaticsMesh: (wasmModule as Record<string, unknown>).analyzeStaticsMesh as KernelModule["analyzeStaticsMesh"],
    }, compiledWasmModule);
  }

  /** Evaluate an IR document into triangle meshes (synchronous, main-thread). */
  evaluate(doc: Document, options: EvaluateOptions = {}): EvaluatedScene {
    // Rebuild dependency graph if document structure changed significantly
    const nodeCount = Object.keys(doc.nodes).length;
    const currentHash = `${nodeCount}:${doc.roots.length}`;
    if (this.lastDocHash !== currentHash) {
      this.dependencyGraph.build(doc);
      this.lastDocHash = currentHash;
    }

    // Check scene cache
    const cacheKey = this.sceneCacheKey(doc, options);
    const cached = this.sceneCache.get(cacheKey);
    if (cached) return cached;

    const scene = evaluateDocument(doc, this.kernel, options);
    this.cacheScene(cacheKey, scene);
    return scene;
  }

  /**
   * Differentiate a document's mass-property + bounding-box QoIs with respect
   * to a single named parameter (`d QoI / dθ`) via the differentiable seam.
   * Returns one entry per solid part. Throws if `parameter` is not declared in
   * `doc.parameters`, or if the parameter crosses a topology/part-count
   * boundary at its current value.
   */
  parameterGradient(
    doc: Document,
    parameter: string,
    options: { density?: number; probeStep?: number } = {},
  ): PartParameterGradient[] {
    const fn = this.kernel.documentParameterGradient;
    if (typeof fn !== "function") {
      throw new Error(
        "kernel WASM is missing documentParameterGradient — rebuild @vcad/kernel-wasm",
      );
    }
    const density = options.density ?? 1.0;
    const probeStep = options.probeStep ?? 0;
    return fn(
      JSON.stringify(doc),
      parameter,
      density,
      probeStep,
    ) as PartParameterGradient[];
  }

  /**
   * Differentiate a set of quantities with respect to a set of named
   * document parameters, returning a ranked, trust-bounded table.
   *
   * Where {@link parameterGradient} returns bare numbers for one parameter,
   * this returns rows that say what they mean: unit, route, whether that
   * route is exact, and the interval over which the derivative still
   * describes the same solid. That interval is searched for, not assumed.
   */
  documentSensitivities(
    doc: Document,
    request: SensitivityRequest = {},
  ): SensitivityReport {
    const fn = this.kernel.documentSensitivities;
    if (typeof fn !== "function") {
      throw new Error(
        "kernel WASM is missing documentSensitivities — rebuild @vcad/kernel-wasm",
      );
    }
    return fn(
      JSON.stringify(doc),
      JSON.stringify(request),
    ) as SensitivityReport;
  }

  /**
   * Optimize named document parameters: minimize a weighted sum of QoIs
   * subject to parameter-expression and QoI constraints, by augmented
   * Lagrangian over projected L-BFGS. Returns the optimum, a KKT report and
   * the full trajectory, every gradient component labeled with the route
   * that produced it (`seam`, `fd`, `adjoint`, `linear`). The browser kernel
   * carries the built-in seam QoIs only (volume, mass, centroid).
   */
  optimizeDocument(doc: Document, request: OptimizeDocRequest): OptimizeDocResult {
    const fn = this.kernel.optimizeDocument;
    if (typeof fn !== "function") {
      throw new Error(
        "kernel WASM is missing optimizeDocument — rebuild @vcad/kernel-wasm",
      );
    }
    return fn(JSON.stringify(doc), JSON.stringify(request)) as OptimizeDocResult;
  }

  /**
   * Evaluate a document off the main thread via Web Worker.
   * Falls back to synchronous evaluation if the worker is unavailable.
   */
  async evaluateAsync(doc: Document, options: EvaluateOptions = {}): Promise<EvaluatedScene> {
    // Rebuild dependency graph
    const nodeCount = Object.keys(doc.nodes).length;
    const currentHash = `${nodeCount}:${doc.roots.length}`;
    if (this.lastDocHash !== currentHash) {
      this.dependencyGraph.build(doc);
      this.lastDocHash = currentHash;
    }

    // Check scene cache first
    const cacheKey = this.sceneCacheKey(doc, options);
    const cached = this.sceneCache.get(cacheKey);
    if (cached) return cached;

    // Try worker path
    if (this.worker && this.workerReady) {
      try {
        await this.workerReady;
      } catch {
        // Worker init failed — fall through to sync
      }

      if (this.worker) {
        try {
          const scene = await this.evaluateInWorker(doc, options);
          this.cacheScene(cacheKey, scene);
          return scene;
        } catch (e) {
          console.warn("[ENGINE] Worker eval failed, falling back to sync:", e);
        }
      }
    }

    // Fallback: synchronous on main thread
    const scene = evaluateDocument(doc, this.kernel, options);
    this.cacheScene(cacheKey, scene);
    return scene;
  }

  /**
   * Evaluate a document on the main thread and return a scene with BRep
   * `solid` handles populated on each part. Callers that need handles
   * (ray tracing, STEP export) must use this entry point — both the worker
   * eval and the WASM main-thread evaluator drop solids, so this routes
   * through the TS evaluator which keeps them.
   *
   * Uses a separate cache from `evaluate()` so a solid-less scene cached
   * for the same doc doesn't shadow the result.
   */
  evaluateWithSolids(doc: Document, options: EvaluateOptions = {}): EvaluatedScene {
    const nodeCount = Object.keys(doc.nodes).length;
    const currentHash = `${nodeCount}:${doc.roots.length}`;
    if (this.lastDocHash !== currentHash) {
      this.dependencyGraph.build(doc);
      this.lastDocHash = currentHash;
    }

    const cacheKey = this.sceneCacheKey(doc, options);
    const cached = this.solidSceneCache.get(cacheKey);
    if (cached) return cached;

    const scene = evaluateDocumentTS(doc, this.kernel, options);
    this.solidSceneCache.set(cacheKey, scene);
    if (this.solidSceneCache.size > SCENE_CACHE_MAX) {
      const oldest = this.solidSceneCache.keys().next().value;
      if (oldest !== undefined) this.solidSceneCache.delete(oldest);
    }
    return scene;
  }

  /** Send an evaluate message to the worker and await the result. */
  private evaluateInWorker(doc: Document, options: EvaluateOptions): Promise<EvaluatedScene> {
    const worker = this.worker!;
    const id = Math.random().toString(36).slice(2);
    const skipClash = options.skipClashDetection ?? false;

    return new Promise<EvaluatedScene>((resolve, reject) => {
      const onMessage = (e: MessageEvent) => {
        if (e.data.id !== id) return;
        worker.removeEventListener("message", onMessage);

        if (e.data.type === "result") {
          const scene = e.data.scene as EvaluatedScene;
          // Log timing in dev mode
          if (scene.timing && Engine.DEV) {
            Engine.logTiming(scene.timing, e.data.workerTotalMs as number | undefined);
          }
          resolve(scene);
        } else if (e.data.type === "error") {
          reject(new Error(e.data.message));
        }
      };
      worker.addEventListener("message", onMessage);
      worker.postMessage({
        type: "evaluate",
        id,
        docJson: JSON.stringify(doc),
        skipClashDetection: skipClash,
      });
    });
  }

  /** Document content hash for scene caching. */
  private sceneCacheKey(doc: Document, options: EvaluateOptions): string {
    // Full content hash — JSON.stringify is fast for typical documents (<1ms)
    // and ensures cache correctness when node parameters change.
    const skipClash = options.skipClashDetection ?? false;
    return `${skipClash}:${JSON.stringify(doc)}`;
  }

  /** Insert a scene into the cache, evicting oldest if over limit. */
  private cacheScene(key: string, scene: EvaluatedScene): void {
    this.sceneCache.set(key, scene);
    if (this.sceneCache.size > SCENE_CACHE_MAX) {
      const oldest = this.sceneCache.keys().next().value;
      if (oldest !== undefined) this.sceneCache.delete(oldest);
    }
  }

  /**
   * Invalidate cached data for specific nodes.
   * Call this when you know which nodes have changed.
   */
  invalidateNodes(nodeIds: Set<NodeId>): void {
    // Get all affected nodes (including dependents)
    const affected = this.dependencyGraph.getAffectedNodes(nodeIds);
    this.solidCache.invalidate(affected);
  }

  /**
   * Clear all caches.
   */
  clearCaches(): void {
    this.solidCache.clear();
    this.meshCache.clear();
    this.sceneCache.clear();
    this.solidSceneCache.clear();
  }

  /** Get the Solid class for direct use */
  get Solid(): typeof Solid {
    return this.kernel.Solid;
  }

  /** Get the WasmAnnotationLayer class for creating dimensions */
  get WasmAnnotationLayer(): typeof WasmAnnotationLayer {
    return this.kernel.WasmAnnotationLayer;
  }

  /**
   * Get the CpuRayTracer class for direct BRep rendering (if available).
   * Returns undefined if the cpu-raytrace feature is not enabled.
   */
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  get CpuRayTracer(): any {
    return (this.kernel as any).CpuRayTracer;
  }

  /** Project a mesh to a 2D view */
  projectMesh(mesh: TriangleMesh, viewDirection: string): ProjectedView | null {
    return this.kernel.projectMesh(
      { positions: mesh.positions, indices: mesh.indices },
      viewDirection,
    );
  }

  /**
   * Minimum signed distance between two evaluated meshes in mm: `>= 0` is
   * the separation, `< 0` the deepest penetration when they intersect.
   * Meshes are measured as placed (positions are used verbatim), so callers
   * can compare any two parts of an evaluated scene.
   */
  meshClearance(a: TriangleMesh, b: TriangleMesh): ClearanceResult {
    if (typeof this.kernel.mesh_clearance !== "function") {
      throw new Error(
        "mesh_clearance is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return this.kernel.mesh_clearance(a.positions, a.indices, b.positions, b.indices);
  }

  /**
   * SIMP topology optimization over a box design domain: find the stiffest
   * material layout inside `[min, max]` (mm) using only
   * `spec.volume_fraction` of the volume, under the spec's loads and
   * supports. Returns the optimized structure as a watertight mesh plus run
   * diagnostics.
   */
  /**
   * Charged-particle optics simulation: solve an axisymmetric electrode
   * device, trace a deuteron ensemble, and return figures of merit plus
   * predicted receipt claims. Inputs are JSON strings (DeviceSpec, named
   * parameter bindings, options); see `vcad-kernel-particle`.
   */
  particleSimulate(
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ): unknown {
    const fn = this.kernel.particleSimulate;
    if (typeof fn !== "function") {
      throw new Error(
        "particleSimulate is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, paramsJson, optionsJson);
  }

  /**
   * 3D charged-particle optics: solve a non-axisymmetric wire-electrode
   * device (great-circle / lat-long globes, arbitrary circles, arcs,
   * polylines) in a grounded sphere with the thin-wire BEM, trace a
   * full-sphere deuteron ensemble, and return figures of merit plus the
   * solver's surface-residual report. Inputs are JSON strings
   * (DeviceSpec3d, named parameter bindings, options).
   */
  particleSimulate3d(
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ): unknown {
    const fn = this.kernel.particleSimulate3d;
    if (typeof fn !== "function") {
      throw new Error(
        "particleSimulate3d is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, paramsJson, optionsJson);
  }

  /**
   * Multi-start gradient ascent over named device-spec parameters against
   * predicted D-D yield per ion. Inputs are JSON strings; see
   * `vcad-kernel-particle::electrode_opt` (`gradient: "fd" | "hybrid"`).
   */
  particleOptimize(
    specJson: string,
    paramsJson: string,
    optimizeJson: string,
  ): unknown {
    const fn = this.kernel.particleOptimize;
    if (typeof fn !== "function") {
      throw new Error(
        "particleOptimize is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, paramsJson, optimizeJson);
  }

  /**
   * Magnetic field of posed 3D sources — current loops, solenoids, disc /
   * ring and block magnets — at query points or on a plane grid. Inputs are
   * JSON strings (SceneSpec, QuerySpec); see
   * `vcad-kernel-particle::field3d_spec`.
   */
  magneticField(sceneJson: string, queryJson: string): unknown {
    const fn = this.kernel.magneticField;
    if (typeof fn !== "function") {
      throw new Error(
        "magneticField is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(sceneJson, queryJson);
  }

  /**
   * Tolerance stackup analysis: worst-case, RSS, seeded Monte Carlo, and
   * exact sensitivities over a linear assembly chain, plus predicted
   * receipt claims. Inputs are JSON strings (StackupSpec, named parameter
   * bindings, options); see `vcad-kernel-tolerance`.
   */
  toleranceAnalyze(
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ): unknown {
    const fn = this.kernel.toleranceAnalyze;
    if (typeof fn !== "function") {
      throw new Error(
        "toleranceAnalyze is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, paramsJson, optionsJson);
  }

  /**
   * Steady heat-conduction solve on a voxel grid: T_max, per-source theta
   * (junction-to-ambient), energy balance, and predicted receipt claims.
   * Inputs are JSON strings (ThermalSpec, named parameter bindings,
   * options); see `vcad-kernel-thermal`.
   */
  thermalSolve(
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ): unknown {
    const fn = this.kernel.thermalSolve;
    if (typeof fn !== "function") {
      throw new Error(
        "thermalSolve is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, paramsJson, optionsJson);
  }

  /**
   * Steady thermal solve of a document's own parts: the study's parts are
   * voxelized from their tessellations (`vcad_eval::thermal_extract`),
   * sources/sinks tied to parts, and solved. `studyJson` is an inline
   * `ThermalStudy` ("" = use the document's study `studyId`, or its only
   * thermal study). Returns the `thermalSolve` summary plus `extracted`
   * (grid, per-part voxel audit, sources/sinks as solved).
   */
  thermalSolveDocument(
    docJson: string,
    studyJson: string,
    studyId: string,
    paramsJson: string,
    optionsJson: string,
  ): unknown {
    const fn = this.kernel.thermalSolveDocument;
    if (typeof fn !== "function") {
      throw new Error(
        "thermalSolveDocument is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(docJson, studyJson, studyId, paramsJson, optionsJson);
  }

  /**
   * Transient heat-conduction solve: backward-Euler stepping over a
   * piecewise-constant drive schedule (TransientSpec JSON), returning
   * T_max/per-source time series, the final-state summary, and the
   * integrated energy audit with predicted receipt claims.
   */
  thermalSolveTransient(
    specJson: string,
    transientJson: string,
    paramsJson: string,
    optionsJson: string,
  ): unknown {
    const fn = this.kernel.thermalSolveTransient;
    if (typeof fn !== "function") {
      throw new Error(
        "thermalSolveTransient is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, transientJson, paramsJson, optionsJson);
  }

  /**
   * Steady laminar flow solve (D3Q19 BGK lattice Boltzmann): pressure
   * drop, flow rates, mass audit, optional thermal pickup, and predicted
   * receipt claims. Per-voxel fields are only returned when
   * `includeFields` is true. Inputs are JSON strings (FlowSpec, options);
   * see `vcad-kernel-flow`.
   */
  simulateFlow(
    specJson: string,
    optionsJson: string,
    includeFields: boolean,
  ): unknown {
    const fn = this.kernel.simulateFlow;
    if (typeof fn !== "function") {
      throw new Error(
        "simulateFlow is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, optionsJson, includeFields);
  }

  private circuitFn<K extends keyof KernelModule>(name: K): NonNullable<KernelModule[K]> {
    const fn = this.kernel[name];
    if (typeof fn !== "function") {
      throw new Error(
        `${String(name)} is not exported by this kernel WASM build — rebuild packages/kernel-wasm`,
      );
    }
    return fn as NonNullable<KernelModule[K]>;
  }

  /**
   * Circuit DC operating point: node voltages, device currents, the Tellegen
   * power-balance residual, and predicted `vcad.spice-claims/1` claims.
   * `specJson` is the same `{devices:[{kind,p,n,value}]}` shape `CircuitSim`
   * takes; see `vcad-ecad-sim::circuit`.
   */
  circuitDcOperatingPoint(specJson: string): unknown {
    return this.circuitFn("circuitDcOperatingPoint")(specJson);
  }

  /** Small-signal AC sweep: per-omega complex node voltages (re/im arrays). */
  circuitAcResponse(
    specJson: string,
    sourceId: number,
    omegas: number[],
  ): unknown {
    return this.circuitFn("circuitAcResponse")(
      specJson,
      sourceId,
      new Float64Array(omegas),
    );
  }

  /** Adjoint sensitivities of the voltage at `outNode` to every device primary. */
  circuitSensitivities(
    specJson: string,
    outNode: number,
    analysisJson: string,
  ): unknown {
    return this.circuitFn("circuitSensitivities")(specJson, outNode, analysisJson);
  }

  /** Batched circuit transient run (trapezoidal integrator). */
  circuitTransient(
    specJson: string,
    steps: number,
    sampleEvery: number,
  ): unknown {
    return this.circuitFn("circuitTransient")(specJson, steps, sampleEvery);
  }

  /** Adjoint gradient-descent tuning toward a filter or DC target. */
  circuitTune(specJson: string, tuneJson: string): unknown {
    return this.circuitFn("circuitTune")(specJson, tuneJson);
  }

  /**
   * Static structural FEA on a closed triangle mesh: lattice tet fill at
   * two or more refinement levels, linear-elastic solve, and fail-closed
   * convergence gating (Unverifiable when QoIs disagree across levels).
   * Returns the study, the `vcad.fea-claims/1` set (converged only), and
   * unified receipt claims; see `vcad-kernel-fea`.
   */
  feaAnalyzeMesh(
    specJson: string,
    optionsJson: string,
    positions: Float32Array,
    indices: Uint32Array,
  ): unknown {
    const fn = this.kernel.feaAnalyzeMesh;
    if (typeof fn !== "function") {
      throw new Error(
        "feaAnalyzeMesh is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, optionsJson, positions, indices);
  }

  /**
   * Closed-form check of a prismatic member: exact section properties,
   * beam bending with the Timoshenko shear term, Bredt thin-wall (or
   * Saint-Venant series) torsion, and Euler buckling — the route for
   * thin-walled sheet-metal and tube-frame members, which no affordable
   * lattice pitch can resolve. Same fail-closed contract and
   * `vcad.fea-claims/1` predicted claims as `feaAnalyzeMesh`; see
   * `vcad-kernel-fea::section`.
   */
  feaCheckBeam(caseJson: string): unknown {
    const fn = this.kernel.feaCheckBeam;
    if (typeof fn !== "function") {
      throw new Error(
        "feaCheckBeam is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(caseJson);
  }

  /**
   * Closed-form external-pressure buckling screen for a thin cylinder,
   * sphere or dished head: classical bifurcation pressure, the cited
   * imperfection knockdown, yield cap, allowable and margin, plus
   * `vcad.fea-claims/1` predicted claims; see `vcad-kernel-fea::shell`.
   */
  feaCheckShell(caseJson: string): unknown {
    const fn = this.kernel.feaCheckShell;
    if (typeof fn !== "function") {
      throw new Error(
        "feaCheckShell is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(caseJson);
  }

  /**
   * EM field simulation (2D/axisymmetric finite-volume magnetostatics or
   * electrostatics): inductance, force, torque, capacitance extraction and
   * predicted receipt claims. The spec JSON carries a `problem` tag; see
   * `vcad-kernel-em`.
   */
  emSimulate(
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ): unknown {
    const fn = this.kernel.emSimulate;
    if (typeof fn !== "function") {
      throw new Error(
        "emSimulate is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, paramsJson, optionsJson);
  }

  /**
   * Thin-wire MoM antenna analysis: Z_in/S11 sweep, in-band resonance,
   * peak gain, and predicted receipt claims. Inputs are JSON strings
   * (AntennaSpec, named parameter bindings, options with the required
   * frequency band); see `vcad-kernel-antenna`.
   */
  antennaAnalyze(
    specJson: string,
    paramsJson: string,
    optionsJson: string,
  ): unknown {
    const fn = this.kernel.antennaAnalyze;
    if (typeof fn !== "function") {
      throw new Error(
        "antennaAnalyze is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, paramsJson, optionsJson);
  }

  /**
   * Reduce a raw instrument file to measurements for the claims ledger:
   * `touchstone_s1p` (NanoVNA → antenna), `rew_impedance` (REW → port tuning
   * f_b), `thermocouple_csv` (log → one temperature). Fail-closed parsers
   * live in the kernel crates; see `importMeasurementFile` in
   * `vcad-kernel-wasm`.
   */
  importMeasurementFile(format: string, text: string, contextJson: string): unknown {
    const fn = this.kernel.importMeasurementFile;
    if (typeof fn !== "function") {
      throw new Error(
        "importMeasurementFile is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(format, text, contextJson);
  }

  /**
   * Extract a thin-wire `AntennaSpec` from a document's `PcbBoard` node:
   * antenna-net trace centerlines → wires (radius = width/4), delta-gap
   * feed at a pad, infinite ground at the pour edge (recorded). Returns
   * `{spec, parameters, feed, frame, ground, substrate, notes, ...}`.
   * Fail-closed; see `vcad_eval::antenna_extract`.
   */
  extractAntennaSpec(docJson: string, selectionJson: string): unknown {
    const fn = this.kernel.extractAntennaSpec;
    if (typeof fn !== "function") {
      throw new Error(
        "extractAntennaSpec is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(docJson, selectionJson);
  }

  /**
   * Forward 2D TM FDTD photonics run: rect-composed device, slab-mode
   * source, transmission spectrum, and predicted receipt claims. Inputs
   * are JSON strings (device spec, options); see `vcad-kernel-photonics`.
   */
  photonicsSimulate(specJson: string, optionsJson: string): unknown {
    const fn = this.kernel.photonicsSimulate;
    if (typeof fn !== "function") {
      throw new Error(
        "photonicsSimulate is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, optionsJson);
  }

  /**
   * Monte Carlo neutron shielding run: dose at detector shells with
   * statistical error bars and predicted receipt claims. Inputs are JSON
   * strings (ShieldSpec, named parameter bindings); see
   * `vcad-kernel-neutronics`.
   */
  neutronicsSimulate(specJson: string, paramsJson: string): unknown {
    const fn = this.kernel.neutronicsSimulate;
    if (typeof fn !== "function") {
      throw new Error(
        "neutronicsSimulate is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, paramsJson);
  }

  /**
   * Room-scale (3D CSG) Monte Carlo neutron run: dose map, detector
   * instrument readings (counts/min, bubbles/h) with error bars, and
   * predicted claims. Inputs are JSON strings (SceneSpec, named parameter
   * bindings); see `vcad-kernel-neutronics::scene_spec`.
   */
  neutronicsSimulateScene(specJson: string, paramsJson: string): unknown {
    const fn = this.kernel.neutronicsSimulateScene;
    if (typeof fn !== "function") {
      throw new Error(
        "neutronicsSimulateScene is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson, paramsJson);
  }

  /**
   * Extract an axisymmetric `DeviceSpec` from a document's evaluated solids
   * (chamber cavity + toroidal wire rings; potentials/ampere-turns bound to
   * named document parameters). Returns `{spec, parameters, cavity,
   * ring_parts}`. Fail-closed; see `vcad_eval::sim_extract`.
   */
  extractDeviceSpec(docJson: string, selectionJson: string): unknown {
    const fn = this.kernel.extractDeviceSpec;
    if (typeof fn !== "function") {
      throw new Error(
        "extractDeviceSpec is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(docJson, selectionJson);
  }

  /**
   * Extract a spherical `ShieldSpec` from a document's evaluated solids
   * (concentric spherical shells → layer stack). Returns `{spec,
   * parameters, center, layer_parts}`. Fail-closed; see
   * `vcad_eval::sim_extract`.
   */
  extractShieldSpec(docJson: string, selectionJson: string): unknown {
    const fn = this.kernel.extractShieldSpec;
    if (typeof fn !== "function") {
      throw new Error(
        "extractShieldSpec is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(docJson, selectionJson);
  }

  /**
   * Extract an axisymmetric magnetostatic `AxisymSpec` from a document's
   * revolved steel / magnet / coil parts. Returns `{spec, parameters,
   * axis, parts, grid}`. Fail-closed; see `vcad_eval::sim_extract::em`.
   */
  extractAxisymMagSpec(docJson: string, selectionJson: string): unknown {
    const fn = this.kernel.extractAxisymMagSpec;
    if (typeof fn !== "function") {
      throw new Error(
        "extractAxisymMagSpec is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(docJson, selectionJson);
  }

  /**
   * Extract a linear tolerance `StackupSpec` from a document's clearance
   * assertion + toleranced parameters. Returns `{spec, parameters, gap_mm,
   * fit_parts, contributors, independent, fixed_geometry_mm}`. Fail-closed;
   * see `vcad_eval::sim_extract::tolerance`.
   */
  signedRadialGap(
    docJson: string,
    query: { label: string; group_a: string[]; group_b: string[]; fit_window_mm: number },
  ): { gap_mm: number; parts: [string, string] } {
    const fn = this.kernel.signedRadialGap;
    if (typeof fn !== "function") {
      throw new Error(
        "signedRadialGap is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(docJson, JSON.stringify(query)) as { gap_mm: number; parts: [string, string] };
  }

  /** True when this kernel build exports {@link Engine.refineClearance}. */
  hasRefineClearance(): boolean {
    return typeof this.kernel.refineClearance === "function";
  }

  /**
   * Refine mesh pair clearances with the closed form for parallel cylinders
   * (shaft in bore, pins side by side): chord error otherwise turns a
   * running fit tighter than the chord sag into a false interference. One
   * entry per pair; `null` when a part is not a BRep document root (keep
   * the mesh number). Re-evaluates `docJson` once per call. See
   * `vcad_kernel::analytic_clearance` for the fail-closed rules.
   */
  refineClearance(docJson: string, pairs: ClearancePairQuery[]): Array<RefinedClearance | null> {
    const fn = this.kernel.refineClearance;
    if (typeof fn !== "function") {
      throw new Error(
        "refineClearance is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    const query = {
      pairs: pairs.map((p) => ({
        a: p.a,
        b: p.b,
        distance: p.mesh.distance,
        intersecting: p.mesh.intersecting,
        point_a: p.mesh.pointA,
        point_b: p.mesh.pointB,
      })),
    };
    type Raw = {
      distance: number;
      intersecting: boolean;
      point_a: [number, number, number];
      point_b: [number, number, number];
      basis: "mesh" | "analytic_cylinders";
      mesh_distance: number;
      chord_band_mm?: number;
    } | null;
    const raw = fn(docJson, JSON.stringify(query)) as Raw[];
    return raw.map((r) =>
      r
        ? {
            distance: r.distance,
            intersecting: r.intersecting,
            pointA: r.point_a,
            pointB: r.point_b,
            basis: r.basis,
            meshDistance: r.mesh_distance,
            ...(r.chord_band_mm !== undefined && r.chord_band_mm !== null
              ? { chordBandMm: r.chord_band_mm }
              : {}),
          }
        : null,
    );
  }

  extractStackupSpec(docJson: string, selectionJson: string): unknown {
    const fn = this.kernel.extractStackupSpec;
    if (typeof fn !== "function") {
      throw new Error(
        "extractStackupSpec is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(docJson, selectionJson);
  }

  /**
   * Lattice gauge theory Monte Carlo (quenched SU(2)/SU(3) Wilson
   * action): plaquette, Wilson loops, string tension, Polyakov order
   * parameter, flux-tube profile, field snapshots — jackknife errors
   * throughout; see `vcad-kernel-qcd`.
   */
  latticeGaugeSimulate(specJson: string): unknown {
    const fn = this.kernel.latticeGaugeSimulate;
    if (typeof fn !== "function") {
      throw new Error(
        "latticeGaugeSimulate is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(specJson);
  }

  topologyOptimizeBox(
    min: [number, number, number],
    max: [number, number, number],
    spec: TopoOptSpec,
  ): TopoOptResult {
    const fn = this.kernel.topologyOptimizeBox;
    if (typeof fn !== "function") {
      throw new Error(
        "topologyOptimizeBox is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(
      JSON.stringify(spec),
      min[0],
      min[1],
      min[2],
      max[0],
      max[1],
      max[2],
    ) as TopoOptResult;
  }

  /**
   * SIMP topology optimization inside a closed evaluated mesh: the mesh's
   * interior becomes the design domain, so material only appears where the
   * original part had volume ("lightweight this bracket").
   */
  topologyOptimizeMesh(mesh: TriangleMesh, spec: TopoOptSpec): TopoOptResult {
    const fn = this.kernel.topologyOptimizeMesh;
    if (typeof fn !== "function") {
      throw new Error(
        "topologyOptimizeMesh is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(JSON.stringify(spec), mesh.positions, mesh.indices) as TopoOptResult;
  }

  /**
   * Static structural analysis of a solid box under the spec's loads and
   * supports. Resolution is the fidelity dial: ~32 answers fast (the
   * `predicted` tier), 64–96 is the trusted `verified` tier — same solver,
   * finer grid.
   */
  analyzeStaticsBox(
    min: [number, number, number],
    max: [number, number, number],
    spec: StaticAnalysisSpec,
  ): StaticAnalysisResult {
    const fn = this.kernel.analyzeStaticsBox;
    if (typeof fn !== "function") {
      throw new Error(
        "analyzeStaticsBox is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(
      JSON.stringify(spec),
      min[0],
      min[1],
      min[2],
      max[0],
      max[1],
      max[2],
    ) as StaticAnalysisResult;
  }

  /**
   * Static structural analysis inside a closed evaluated mesh: the mesh
   * interior is voxelized and solved under the given loads/supports.
   */
  analyzeStaticsMesh(
    mesh: TriangleMesh,
    spec: StaticAnalysisSpec,
  ): StaticAnalysisResult {
    const fn = this.kernel.analyzeStaticsMesh;
    if (typeof fn !== "function") {
      throw new Error(
        "analyzeStaticsMesh is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return fn(
      JSON.stringify(spec),
      mesh.positions,
      mesh.indices,
    ) as StaticAnalysisResult;
  }

  /** Import solids from a STEP file buffer.
   *
   * Returns an array of triangle meshes, one for each body in the STEP file.
   */
  importStep(data: ArrayBuffer): TriangleMesh[] {
    const bytes = new Uint8Array(data);
    const meshes = this.kernel.importStepBuffer(bytes);
    return meshes.map((m) => ({
      positions: new Float32Array(m.positions),
      indices: new Uint32Array(m.indices),
    }));
  }

  /** Import solids from a STEP file buffer, reporting skipped faces.
   *
   * Faces whose surface type the kernel doesn't support are omitted from
   * the meshes; the report identifies each one (STEP entity id + surface
   * type). On kernel WASM builds that predate the report API, falls back
   * to the bare import with an empty report.
   */
  importStepWithReport(data: ArrayBuffer): StepImportResult {
    const bytes = new Uint8Array(data);
    if (typeof this.kernel.importStepBufferWithReport !== "function") {
      return { meshes: this.importStep(data), report: [], summary: null };
    }
    const result = this.kernel.importStepBufferWithReport(bytes);
    return {
      meshes: result.meshes.map((m) => ({
        positions: new Float32Array(m.positions),
        indices: new Uint32Array(m.indices),
      })),
      report: result.report,
      summary: result.summary,
    };
  }

  /**
   * Build the document for a B-rep STEP import: one lazy `step_import` root
   * per solid index of the file registered under `path`, named `partName`
   * (or `partName_N` for several), in `material` (`vcad_eval::step_doc`).
   */
  stepImportDocument(path: string, solidIndices: number[], partName: string, material: string): Document {
    if (typeof this.kernel.stepImportDocument !== "function") {
      throw new Error("stepImportDocument is not available - rebuild the kernel WASM");
    }
    return JSON.parse(
      this.kernel.stepImportDocument(path, Uint32Array.from(solidIndices), partName, material),
    ) as Document;
  }

  /**
   * Tessellated STEP import straight to a document (one `ImportedMesh` root
   * per body), built in the kernel. Throws when the file has no geometry.
   */
  importStepMeshDocument(
    data: ArrayBuffer,
    partName: string,
    material: string,
    source: string,
  ): StepMeshDocumentResult & { document: Document } {
    if (typeof this.kernel.importStepMeshDocument !== "function") {
      throw new Error("importStepMeshDocument is not available - rebuild the kernel WASM");
    }
    const r = this.kernel.importStepMeshDocument(new Uint8Array(data), partName, material, source);
    return { ...r, document: JSON.parse(r.document) as Document };
  }

  /**
   * Register STEP file contents so `step_import` nodes resolve to B-rep.
   *
   * A `step_import` node keeps only a path, and the WASM kernel has no
   * filesystem — so without this the node evaluates to nothing. Register the
   * bytes under the exact path the node stores (do it again after a reload,
   * the registry is per-process), and every later evaluation resolves real
   * B-rep: analytic faces survive booleans, fillets, and STEP export.
   *
   * Returns per-solid B-rep stats plus the skipped-face report. Throws when
   * the kernel build predates the registry, or when the STEP fails to parse.
   */
  registerStepSource(path: string, data: ArrayBuffer): RegisterStepSourceResult {
    if (typeof this.kernel.registerStepSource !== "function") {
      throw new Error(
        "registerStepSource is not available in this kernel build — rebuild the WASM kernel",
      );
    }
    return this.kernel.registerStepSource(path, new Uint8Array(data));
  }

  /**
   * Return a copy of `doc` with every `step_import` node baked into an
   * `ImportedMesh`, for handing the document to somewhere that cannot resolve
   * the reference — a vcad.io share URL, a saved file meant to travel alone.
   *
   * The B-rep is deliberately lost in the copy: the recipient has no access to
   * the source STEP, and a node it cannot resolve would render as nothing at
   * all. The session's own document is untouched, so editing and STEP export
   * keep their analytic faces.
   */
  bakeStepImports(doc: Document): Document {
    const nodes = doc.nodes ?? {};
    const stepNodes = Object.entries(nodes).filter(
      ([, n]) => (n.op as { type?: string })?.type === "step_import",
    );
    if (stepNodes.length === 0) return doc;

    const copy = JSON.parse(JSON.stringify(doc)) as Document;
    for (const [key, node] of stepNodes) {
      const op = node.op as { path: string; solid_index?: number };
      const fromRegistered = (
        this.kernel.Solid as unknown as {
          fromRegisteredStep?: (path: string, solidIndex?: number) => Solid;
        }
      ).fromRegisteredStep;
      if (typeof fromRegistered !== "function") {
        throw new Error(
          "Solid.fromRegisteredStep is not available in this kernel build — rebuild the WASM kernel",
        );
      }
      const solid = fromRegistered(op.path, op.solid_index);
      const mesh = solid.getMesh();
      copy.nodes[key] = {
        ...copy.nodes[key],
        op: {
          type: "ImportedMesh",
          positions: Array.from(mesh.positions),
          indices: Array.from(mesh.indices),
          normals: mesh.normals ? Array.from(mesh.normals) : undefined,
          source: op.path,
        },
      } as (typeof copy.nodes)[string];
    }
    return copy;
  }

  /** Whether STEP contents are registered under `path`. */
  stepSourceRegistered(path: string): boolean {
    return this.kernel.stepSourceRegistered?.(path) ?? false;
  }

  /** Forget the STEP contents registered under `path`. */
  unregisterStepSource(path: string): void {
    this.kernel.unregisterStepSource?.(path);
  }

  /**
   * Import a URDF (Unified Robot Description Format) file. Returns a
   * JSON-encoded vcad `Document` that the caller deserialises with
   * `Document.fromJson` (or hands directly to the document store).
   *
   * Mesh references inside the URDF can't be resolved from the browser
   * filesystem, so any `<mesh>` falls back to a 1cm placeholder cube.
   * Joint topology and authored `<inertial>` properties still flow
   * through unchanged, so simulation behaves like the real robot to
   * first order.
   */
  importUrdf(
    data: ArrayBuffer,
    opts?: {
      floatingBase?: boolean;
      floatingBaseLink?: string;
      spawnHeightMm?: number;
    },
  ): string {
    const bytes = new Uint8Array(data);
    if (opts?.floatingBase) {
      if (typeof this.kernel.importUrdfBufferWithOptions !== "function") {
        throw new Error(
          "floating-base URDF import not available — kernel WASM predates the " +
            "importUrdfBufferWithOptions export; rebuild the kernel WASM",
        );
      }
      return this.kernel.importUrdfBufferWithOptions(
        bytes,
        true,
        opts.floatingBaseLink,
        opts.spawnHeightMm,
      );
    }
    if (typeof this.kernel.importUrdfBuffer !== "function") {
      throw new Error(
        "URDF import not available — kernel WASM was built without urdf support",
      );
    }
    return this.kernel.importUrdfBuffer(bytes);
  }

  /**
   * Name of a floating joint the URDF declares inside a **commented-out**
   * region, or `undefined`. Callers use it to suggest `floatingBase` —
   * a commented-out floating joint means the author expected the simulator
   * to supply the free base.
   */
  /**
   * Build a sheet-metal document (base flange + ordered flanges, hems, jogs,
   * bend relief) from a `sheet_metal_create` request, in the kernel
   * (`vcad_eval::sheet_build`). Throws on malformed input.
   */
  buildSheetMetalDocument(args: unknown): Document {
    if (typeof this.kernel.buildSheetMetalDocument !== "function") {
      throw new Error("sheet-metal document builder not available - rebuild the kernel WASM");
    }
    return JSON.parse(this.kernel.buildSheetMetalDocument(JSON.stringify(args))) as Document;
  }

  /**
   * Inline STL meshes into `doc` in place: each `MeshImport` node keyed in
   * `meshes` (node id -> STL bytes) becomes an `ImportedMesh` (metres -> mm,
   * URDF scale applied) via the kernel's `vcad_eval::mesh_inline`. Returns the
   * inlined count and per-node failures; failed nodes stay `MeshImport`.
   */
  inlineMeshImports(
    doc: Document,
    meshes: Map<string, Uint8Array>,
  ): { inlined: number; errors: Array<[string, string]> } {
    if (meshes.size === 0) return { inlined: 0, errors: [] };
    if (typeof this.kernel.inlineMeshImports !== "function") {
      throw new Error("mesh inlining not available - rebuild the kernel WASM");
    }
    const out = JSON.parse(
      this.kernel.inlineMeshImports(JSON.stringify(doc), [...meshes.keys()], [...meshes.values()]),
    ) as { document: Document; inlined: number; errors: Array<[string, string]> };
    doc.nodes = out.document.nodes;
    return { inlined: out.inlined, errors: out.errors };
  }

  urdfCommentedFloatingJoint(data: ArrayBuffer): string | undefined {
    if (typeof this.kernel.urdfCommentedFloatingJoint !== "function") {
      return undefined;
    }
    return this.kernel.urdfCommentedFloatingJoint(new Uint8Array(data));
  }

  /** Export a projected view to DXF format.
   *
   * Returns the DXF file content as a Uint8Array.
   */
  exportDrawingToDxf(view: ProjectedView): Uint8Array {
    const json = JSON.stringify(view);
    return this.kernel.exportProjectedViewToDxf(json);
  }

  /** Offset (stepped) section of a mesh. Returns null when the kernel lacks
   * the binding or the inputs fail to parse. */
  offsetSectionMesh(
    mesh: { positions: Float32Array; indices: Uint32Array },
    plane: OffsetSectionPlane,
    hatch?: { spacing: number; angle: number },
  ): SectionView | null {
    if (!this.kernel.offsetSectionMesh) return null;
    return this.kernel.offsetSectionMesh(
      mesh,
      JSON.stringify(plane),
      hatch ? JSON.stringify(hatch) : undefined,
    );
  }

  /** Render a title block (kernel-drawn, matches the PDF output). */
  renderTitleBlock(fields: TitleBlockFields): RenderedBlock | null {
    if (!this.kernel.renderTitleBlock) return null;
    return this.kernel.renderTitleBlock(JSON.stringify(fields));
  }

  /** Render a BOM table (kernel-drawn, matches the PDF output). */
  renderBomTable(rows: BomRow[]): RenderedBlock | null {
    if (!this.kernel.renderBomTable) return null;
    return this.kernel.renderBomTable(JSON.stringify(rows));
  }

  /** Compose a drawing sheet and export it as PDF bytes. Returns null when
   * the kernel lacks the binding. */
  drawingSheetToPdf(spec: DrawingSheetSpec): Uint8Array | null {
    if (!this.kernel.drawingSheetToPdf) return null;
    return this.kernel.drawingSheetToPdf(JSON.stringify(spec));
  }

  /**
   * Find the first visible sheet-metal part in `doc` and rebuild its op chain.
   *
   * Resolves the chain tip through any Translate/Rotate/Scale wrapper so a
   * POSITIONED bracket (e.g. `Translate(child: EdgeFlange)`) is found, not just
   * a bare root — the same recognition the render path uses. The chain is
   * placement-independent (flat-2D), so these pure queries don't need the
   * transform. Returns `null` when the document has no sheet-metal part.
   */
  private firstSheetMetalChain(
    doc: Document,
  ): ReturnType<typeof buildSheetMetalChain> {
    for (const entry of doc.roots) {
      if (entry.visible === false) continue;
      const sm = findSheetMetalChainRoot(entry.root, doc.nodes);
      if (!sm) continue;
      const chain = buildSheetMetalChain(sm.root, doc.nodes);
      if (chain) return chain;
    }
    return null;
  }

  /**
   * Estimate the manufacturing cost of the sheet-metal part in `doc`.
   *
   * Finds the first sheet-metal root, rebuilds its op chain, and asks the
   * kernel for a line-itemed breakdown using `rates` (or
   * {@link DEFAULT_COST_RATES} when omitted). Returns `null` if the document
   * has no sheet-metal part. Pure query — does not evaluate meshes.
   */
  costSheetMetal(
    doc: Document,
    rates?: SheetMetalCostRates,
    quantity = 1,
  ): SheetMetalCostResult | null {
    const chain = this.firstSheetMetalChain(doc);
    if (!chain) return null;
    return costSheetMetalChain(
      chain,
      this.kernel as unknown as Parameters<typeof costSheetMetalChain>[1],
      rates,
      quantity,
    );
  }

  /** Nest part footprints on stock sheets (bottom-left fill
   *  decreasing). Returns placements + per-sheet utilization. */
  nestSheetMetalParts(
    parts: SheetMetalPartFootprint[],
    params?: SheetMetalNestingParams,
  ): SheetMetalNestingResult {
    return runNestSheetMetalParts(
      parts,
      this.kernel as unknown as Parameters<typeof runNestSheetMetalParts>[1],
      params,
    );
  }

  /** Recover a flat pattern (panels, bends, DXF) from a solid part's mesh —
   *  the mechanical counterpart of `board_from_solid`. Throws when the solid
   *  is not constant-thickness sheet. */
  flattenSolidToSheetMetal(
    mesh: { positions: ArrayLike<number>; indices: ArrayLike<number> },
    options?: import("./sheet-metal.js").SheetMetalFlattenOptions,
  ): import("./sheet-metal.js").SheetMetalFromSolid {
    return runFlattenSolidToSheetMetal(
      mesh,
      this.kernel as unknown as Parameters<typeof runFlattenSolidToSheetMetal>[1],
      options,
    );
  }

  /** Compute a feasible bend sequence (outermost-first) for the
   *  sheet-metal part in `doc`. Returns `null` if there is none. */
  sheetMetalSequence(doc: Document): SheetMetalBendStep[] | null {
    const chain = this.firstSheetMetalChain(doc);
    if (!chain) return null;
    return runSheetMetalSequence(
      chain,
      this.kernel as unknown as Parameters<typeof runSheetMetalSequence>[1],
    );
  }

  /**
   * Extract a ported (bass-reflex) box from a document's evaluated solids
   * (`vcad_eval::cavity_extract`) and analyze it
   * (`vcad_kernel_acoustics::ported::analyze`): lumped band, field-solved
   * tuning, port volume-velocity curve, `vcad.acoustics-claims/1` claims.
   * Returns `{extracted, report}`. Fail-closed on non-axisymmetric geometry.
   */
  simulateCavity(
    docJson: string,
    selectionJson: string,
    optionsJson: string,
    paramsJson: string,
  ): unknown {
    const fn = this.kernel.simulateCavity;
    if (typeof fn !== "function") {
      throw new Error(
        "simulateCavity is not exported by this kernel WASM build — rebuild packages/kernel-wasm",
      );
    }
    return JSON.parse(fn(docJson, selectionJson, optionsJson, paramsJson));
  }

  /**
   * Run the kernel's mallet-strike pipeline (free-free bar modal analysis +
   * synthesis + FFT verdict). Input/output shapes are JSON mirrors of
   * `vcad_kernel_acoustics::strike::{StrikeInput, StrikeResult}` with the
   * WAV base64-encoded as `wav_base64`.
   */
  simulateStrike(input: unknown): unknown {
    const kernel = this.kernel as unknown as KernelModule;
    if (!kernel.simulateStrikeKernel) {
      throw new Error("kernel WASM build lacks simulateStrikeKernel — rebuild @vcad/kernel-wasm");
    }
    return JSON.parse(kernel.simulateStrikeKernel(JSON.stringify(input)));
  }

  /** Parse a note name ("C6", "F#4") to Hz via the kernel. */
  noteToHz(note: string): number {
    const kernel = this.kernel as unknown as KernelModule;
    if (!kernel.noteToHz) {
      throw new Error("kernel WASM build lacks noteToHz — rebuild @vcad/kernel-wasm");
    }
    return kernel.noteToHz(note);
  }

  /** Return the kernel's curated sheet-metal materials registry. */
  getSheetMetalMaterials(): SheetMetalMaterial[] {
    return readSheetMetalMaterials(
      this.kernel as unknown as Parameters<typeof readSheetMetalMaterials>[0],
    );
  }

  /** Return the kernel's curated bend table. */
  getSheetMetalBendTable(): SheetMetalBendTable {
    return readSheetMetalBendTable(
      this.kernel as unknown as Parameters<typeof readSheetMetalBendTable>[0],
    );
  }

  /** Return a built-in fab-service bending catalog (e.g. `"sendcutsend"`):
   *  per-material/thickness fixed radii, K-factors, die widths, min flange
   *  sizes, and relief depths. Throws on unknown ids. */
  getSheetMetalShopCatalog(shopId: string): SheetMetalShopCatalog {
    return readSheetMetalShopCatalog(
      this.kernel as unknown as Parameters<typeof readSheetMetalShopCatalog>[0],
      shopId,
    );
  }

  /**
   * Run sheet-metal manufacturability against a shop profile.
   *
   * Finds the first sheet-metal root in `doc`, rebuilds its op chain, and
   * asks the kernel for structured violations vs. `shop`. `shop` is a
   * profile object, a built-in catalog id string (e.g. `"sendcutsend"`),
   * or omitted (→ the chain's own shop profile if set, else generic).
   * Returns `null` if the document has no sheet-metal part. Pure query —
   * does not evaluate meshes or touch the scene cache.
   */
  checkSheetMetal(
    doc: Document,
    shop?: SheetMetalShopProfile | string,
  ): SheetMetalCheckResult | null {
    const chain = this.firstSheetMetalChain(doc);
    if (!chain) return null;
    return checkSheetMetalManufacturability(
      chain,
      this.kernel as unknown as Parameters<
        typeof checkSheetMetalManufacturability
      >[1],
      shop,
    );
  }

  /**
   * Export the document's FOLDED sheet-metal body as a STEP AP214 string.
   *
   * Finds the first sheet-metal root, rebuilds its op chain, and asks the
   * kernel for the folded solid with true cylindrical bend faces (radii/K
   * from the chain's shop profile when one is set) — the zero-data-entry
   * upload path for fab services with a 3D pipeline. Returns `null` when
   * the document has no sheet-metal part; throws on kernel errors (e.g.
   * hems/closed folds, which the folded body cannot represent).
   */
  foldedSheetMetalStep(doc: Document): string | null {
    const chain = this.firstSheetMetalChain(doc);
    if (!chain) return null;
    return buildFoldedSheetMetalStep(
      chain,
      this.kernel as unknown as Parameters<
        typeof buildFoldedSheetMetalStep
      >[1],
    );
  }

  /**
   * Export the document's scene roots to a STEP AP214 buffer, preserving
   * BRep through booleans, transforms, fillets, and sweeps — one STEP body
   * per visible root. Throws when a root evaluated to mesh-only geometry
   * (the kernel error names the offending roots) or when the loaded WASM
   * kernel predates the binding.
   */
  documentStep(doc: Document): Uint8Array {
    if (!this.kernel.documentToStepBuffer) {
      throw new Error(
        "documentToStepBuffer is not available in this kernel build — rebuild the WASM kernel",
      );
    }
    return this.kernel.documentToStepBuffer(JSON.stringify(doc));
  }

  /**
   * Enumerate the B-rep faces of every visible scene root: per face a stable
   * id, surface type, area, bbox, centroid and the *analytic* surface
   * parameters (cylinder radius/axis, plane normal/point, …), plus per-part
   * groupings and coaxial-cylinder groups.
   *
   * Unlike {@link Engine.evaluate}, this reads the kernel's topology, so
   * radii and axes are exact rather than tessellation-bound. Mesh-only roots
   * are reported with `brep: false` and an explanation, never a guess.
   */
  documentFaces(doc: Document): DocumentFaceReport {
    if (!this.kernel.inspectDocumentFaces) {
      throw new Error(
        "inspectDocumentFaces is not available in this kernel build — rebuild the WASM kernel",
      );
    }
    return JSON.parse(
      this.kernel.inspectDocumentFaces(JSON.stringify(doc)),
    ) as DocumentFaceReport;
  }

  /** Create a detail view (magnified region) from a projected view.
   *
   * @param view - The parent projected view
   * @param centerX - X coordinate of the region center
   * @param centerY - Y coordinate of the region center
   * @param scale - Magnification factor (e.g., 2.0 = 2x)
   * @param width - Width of the region to capture
   * @param height - Height of the region to capture
   * @param label - Label for the detail view (e.g., "A")
   */
  createDetailView(
    view: ProjectedView,
    centerX: number,
    centerY: number,
    scale: number,
    width: number,
    height: number,
    label: string,
  ): DetailView {
    const json = JSON.stringify(view);
    return this.kernel.createDetailView(json, centerX, centerY, scale, width, height, label);
  }

  /**
   * Evaluate loon source code and return a parsed Document.
   * Returns null if the kernel doesn't support loon evaluation.
   */
  evalVcadSource(source: string): Document | null {
    if (!this.kernel.evalVcadSource) return null;
    const json = this.kernel.evalVcadSource(source);
    return JSON.parse(json) as Document;
  }

  /**
   * Evaluate loon source whose `[use ...]` resolves against an in-memory
   * `name -> source` map — the browser's stand-in for a filesystem.
   *
   * With an empty map this is exactly {@link evalVcadSource}. Returns null
   * if the kernel doesn't support module-aware loon evaluation.
   */
  /**
   * Evaluate loon source to a session document stamped with its provenance
   * (`doc.source`: program, modules, origin dir/file, SHA-256), in the kernel.
   * Null on kernels predating the export.
   */
  evalLoonDocument(
    source: string,
    modules: Record<string, string>,
    origin: { baseDir?: string; path?: string } = {},
  ): Document | null {
    if (typeof this.kernel.evalLoonDocument !== "function") return null;
    const doc = JSON.parse(
      this.kernel.evalLoonDocument(source, JSON.stringify(modules), origin.baseDir, origin.path),
    ) as Document;
    // The wire format omits serde-default fields; restore them so the source
    // reads explicitly fresh (`diverged: false`) to session bookkeeping.
    // A loon program lays its board out in KiCad's coordinates, y down (see
    // BoardRecord in packages/mcp/src/tools/board-y.ts).
    if (doc.pcb) Object.assign(doc.pcb, { record: { origin: "vcad", laidOutIn: "loon", y: "down" } });
    if (doc.source) {
      doc.source.diverged ??= false;
      doc.source.diverged_by ??= [];
      doc.source.modules ??= {};
    }
    return doc;
  }

  evalVcadSourceWithModules(
    source: string,
    modules: Record<string, string>,
  ): Document | null {
    if (!Object.keys(modules).length) return this.evalVcadSource(source);
    if (!this.kernel.evalVcadSourceWithModules) return null;
    const json = this.kernel.evalVcadSourceWithModules(
      source,
      JSON.stringify(modules),
    );
    return JSON.parse(json) as Document;
  }

  /**
   * Evaluate loon source, returning the document alongside any parametric
   * warnings — intent the bridge could *not* preserve, such as a declared
   * parameter that ends up driving no geometry, or a field whose dependence
   * on a parameter is not affine and so keeps its literal.
   *
   * The document is identical to {@link evalVcadSourceWithModules}; only the
   * authoring feedback is extra. Returns null on kernels predating the
   * parametric loon forms, so callers can fall back.
   */
  evalVcadSourceParametric(
    source: string,
    modules: Record<string, string> = {},
  ): { document: Document; warnings: string[] } | null {
    if (!this.kernel.evalVcadSourceParametric) return null;
    const json = this.kernel.evalVcadSourceParametric(
      source,
      Object.keys(modules).length ? JSON.stringify(modules) : undefined,
    );
    return JSON.parse(json) as { document: Document; warnings: string[] };
  }

  /** Evaluate a preview extrusion without adding to document */
  evaluateExtrudePreview(
    origin: Vec3,
    xDir: Vec3,
    yDir: Vec3,
    segments: SketchSegment2D[],
    direction: Vec3,
  ): TriangleMesh | null {
    if (segments.length === 0) return null;

    try {
      const profile = {
        origin: [origin.x, origin.y, origin.z],
        x_dir: [xDir.x, xDir.y, xDir.z],
        y_dir: [yDir.x, yDir.y, yDir.z],
        segments: segments.map(convertSegment),
      };

      const dirArray = new Float64Array([direction.x, direction.y, direction.z]);
      const solid = this.kernel.Solid.extrude(JSON.stringify(profile), dirArray);
      const meshData = solid.getMesh();

      return {
        positions: new Float32Array(meshData.positions),
        indices: new Uint32Array(meshData.indices),
      };
    } catch (e) {
      // Log the error instead of silently swallowing it. A panic inside
      // `Solid.extrude` poisons the wasm borrow tracking and the very next
      // `WasmDocumentEngine.add_feature` call will fail with "recursive
      // use of an object detected" — without this log, the root cause is
      // invisible.
      console.warn("[engine] evaluateExtrudePreview failed:", e);
      return null;
    }
  }

  /** Evaluate a preview revolve without adding to document */
  evaluateRevolvePreview(
    origin: Vec3,
    xDir: Vec3,
    yDir: Vec3,
    segments: SketchSegment2D[],
    axisOrigin: Vec3,
    axisDir: Vec3,
    angleDeg: number,
  ): TriangleMesh | null {
    if (segments.length === 0) return null;

    try {
      const profile = {
        origin: [origin.x, origin.y, origin.z],
        x_dir: [xDir.x, xDir.y, xDir.z],
        y_dir: [yDir.x, yDir.y, yDir.z],
        segments: segments.map(convertSegment),
      };

      const axisOriginArray = new Float64Array([axisOrigin.x, axisOrigin.y, axisOrigin.z]);
      const axisDirArray = new Float64Array([axisDir.x, axisDir.y, axisDir.z]);
      const solid = this.kernel.Solid.revolve(JSON.stringify(profile), axisOriginArray, axisDirArray, angleDeg);
      const meshData = solid.getMesh();

      return {
        positions: new Float32Array(meshData.positions),
        indices: new Uint32Array(meshData.indices),
      };
    } catch (e) {
      // See evaluateExtrudePreview — silent catches here poison wasm
      // borrows and break the next mutation.
      console.warn("[engine] evaluateRevolvePreview failed:", e);
      return null;
    }
  }

  /**
   * Evaluate a preview sweep without adding to the document. Mirrors the
   * shape of `evaluateExtrudePreview` so the new continuous-preview hook can
   * dispatch by op kind. The path discriminant matches `addSweep`'s
   * `PathCurve` shape so callers can pass the same value to both.
   */
  evaluateSweepPreview(
    origin: Vec3,
    xDir: Vec3,
    yDir: Vec3,
    segments: SketchSegment2D[],
    path:
      | { type: "Line"; start: Vec3; end: Vec3 }
      | { type: "Helix"; radius: number; pitch: number; height: number; turns: number },
  ): TriangleMesh | null {
    if (segments.length === 0) return null;

    try {
      const profile = {
        origin: [origin.x, origin.y, origin.z],
        x_dir: [xDir.x, xDir.y, xDir.z],
        y_dir: [yDir.x, yDir.y, yDir.z],
        segments: segments.map(convertSegment),
      };

      const profileJson = JSON.stringify(profile);
      const solid =
        path.type === "Line"
          ? this.kernel.Solid.sweepLine(
              profileJson,
              new Float64Array([path.start.x, path.start.y, path.start.z]),
              new Float64Array([path.end.x, path.end.y, path.end.z]),
            )
          : this.kernel.Solid.sweepHelix(
              profileJson,
              path.radius,
              path.pitch,
              path.height,
              path.turns,
            );
      const meshData = solid.getMesh();

      return {
        positions: new Float32Array(meshData.positions),
        indices: new Uint32Array(meshData.indices),
      };
    } catch (e) {
      // See evaluateExtrudePreview — silent catches here poison wasm borrows.
      console.warn("[engine] evaluateSweepPreview failed:", e);
      return null;
    }
  }

  /**
   * Evaluate a preview loft across a list of profiles. Mirrors `addLoft`'s
   * profile shape so the continuous-preview hook can pass the same array.
   */
  evaluateLoftPreview(
    profiles: Array<{
      plane: { x_dir: Vec3; y_dir: Vec3 };
      origin: Vec3;
      segments: SketchSegment2D[];
    }>,
    closed?: boolean,
  ): TriangleMesh | null {
    if (profiles.length < 2) return null;

    try {
      const profileObjs = profiles.map((p) => ({
        origin: [p.origin.x, p.origin.y, p.origin.z],
        x_dir: [p.plane.x_dir.x, p.plane.x_dir.y, p.plane.x_dir.z],
        y_dir: [p.plane.y_dir.x, p.plane.y_dir.y, p.plane.y_dir.z],
        segments: p.segments.map((seg) => {
          if (seg.type === "Line") {
            return {
              type: "Line" as const,
              start: [seg.start.x, seg.start.y],
              end: [seg.end.x, seg.end.y],
            };
          } else {
            return {
              type: "Arc" as const,
              start: [seg.start.x, seg.start.y],
              end: [seg.end.x, seg.end.y],
              center: [seg.center.x, seg.center.y],
              ccw: seg.ccw,
            };
          }
        }),
      }));

      const solid = this.kernel.Solid.loft(JSON.stringify(profileObjs), closed ?? false);
      const meshData = solid.getMesh();

      return {
        positions: new Float32Array(meshData.positions),
        indices: new Uint32Array(meshData.indices),
      };
    } catch (e) {
      // See evaluateExtrudePreview — silent catches here poison wasm borrows.
      console.warn("[engine] evaluateLoftPreview failed:", e);
      return null;
    }
  }
}
