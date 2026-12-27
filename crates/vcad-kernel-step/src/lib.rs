#![warn(missing_docs)]

//! STEP file import/export for the vcad kernel.
//!
//! Provides reading and writing of STEP files (ISO 10303-21) for B-rep solids.
//! Targets AP214 (Automotive Design) protocol, the most common mechanical CAD protocol.
//!
//! # Single-body import
//!
//! ```no_run
//! use vcad_kernel_step::{read_step, write_step};
//!
//! // Read a STEP file
//! let solids = read_step("model.step").unwrap();
//!
//! // Write a B-rep solid to STEP
//! write_step(&solids[0], "output.step").unwrap();
//! ```
//!
//! # Assembly import
//!
//! ```no_run
//! use vcad_kernel_step::read_step_assembly;
//!
//! let asm = read_step_assembly("assembly.step").unwrap();
//! for part in &asm.parts {
//!     println!("{}: {} solids", part.name, part.solids.len());
//! }
//! for inst in &asm.instances {
//!     let tx = &inst.transform.origin;
//!     println!("  instance {} at ({:.1}, {:.1}, {:.1})", inst.id, tx[0], tx[1], tx[2]);
//! }
//! ```
//!
//! # PMI extraction (stretch)
//!
//! ```no_run
//! use vcad_kernel_step::read_step_pmi;
//!
//! let pmi = read_step_pmi("annotated.step").unwrap();
//! for dim in &pmi.dimensions {
//!     println!("dim {:?}: {}", dim.kind, dim.value);
//! }
//! ```

mod assembly;
mod crossing;
mod edge_use;
mod entities;
mod error;
mod outline;
mod pmi;
mod reader;
mod reconstruct;
mod short_edges;
mod style;
mod units;
mod writer;

pub use assembly::{
    read_step_assembly, read_step_assembly_from_buffer, solid_occurrences, SolidOccurrence,
    StepAssembly, StepInstance, StepPart, StepPlacement,
};
pub use edge_use::{closed_shell_edge_use, EdgeUseReport, ShellEdgeUse};
pub use error::StepError;
pub use pmi::{
    read_step_pmi, read_step_pmi_from_buffer, DimensionKind, StepDatum, StepDimension, StepPmi,
    StepTolerance,
};
pub use reader::{
    read_step, read_step_from_buffer, read_step_from_buffer_with_report, read_step_with_progress,
    read_step_with_report, ReadResult, SkippedFace, SolidImportReport, StepImportReport,
    StepProgress, StepStage,
};
pub use writer::{
    write_step, write_step_solids, write_step_solids_styled_to_buffer, write_step_solids_to_buffer,
    write_step_to_buffer,
};

// Re-export stepperoni types for downstream consumers
pub use stepperoni::{
    parse, tokenize, Lexer, Parser, Position, SpannedToken, StepEntity, StepFile, StepValue, Token,
};
