// SPDX-License-Identifier: MIT
//! A `.f3d` file opened with its history: its bodies restated as STEP **once**, then the rebuild
//! that either stands in for them or says why it cannot.
//!
//! The restatement is what the rebuild is measured against ([`F3dMetric::of`] of the bodies the
//! file's own body map selects), and it is also what the caller imports when the rebuild is
//! refused. Writing it twice would read the file twice for the same text, so [`f3d_import`] hands
//! it back for the fallback ([`F3dImport::step`]).
//!
//! A body that does not come back as a closed solid — a face this import cannot express, a body
//! with no volume — is not a body to measure a history against: the rebuild is not attempted, and
//! the file opens with its exact bodies and the reason. Nothing here guesses, and a refused
//! history never asks a question twice ([`F3dImport::needs`] is empty when the bodies cannot be
//! the reference).

use super::bindings::{F3dBindings, F3dDecision, f3d_native_design_with};
use super::f3d_to_step;
use super::rebuild::{F3dMetric, F3dNativeDesign};
use super::timeline::f3d_timeline;
use crate::StepNames;

/// A `.f3d` file read for its history and for its bodies.
#[derive(Debug)]
pub struct F3dImport {
    /// The file's history rebuilt as SolidCraft features, checked against the file's own body:
    /// `Some` only when every feature built and the rebuilt body measures up.
    pub design: Option<F3dNativeDesign>,
    /// The file's bodies as STEP text, already read back once ([`f3d_import`] measured them): the
    /// fallback imports this text instead of restating the file again.
    pub step: String,
    /// What was left out of the bodies, and why the history was not rebuilt.
    pub warnings: Vec<String>,
    /// What the file leaves open and no binding answers: one per text whose profile is not stated,
    /// and one per hole whose thread the file states beside it. Empty when the rebuild was not
    /// attempted, so a refusal that could not be measured never asks a user anything.
    pub needs: Vec<F3dDecision>,
}

/// Read `bytes` (the file at `file`) into its history when that history rebuilds into the file's
/// own bodies, and into those bodies when it does not.
///
/// The order is the file's own: the bodies are restated as STEP once and measured, and only a file
/// whose bodies all come back closed with a volume is measured against a rebuild. A history that
/// does not read at all is not an error either: the bodies are the file, and the warning says the
/// history was not read.
pub fn f3d_import(bytes: &[u8], file: &str, bindings: &F3dBindings) -> Result<F3dImport, String> {
    let (step, mut warnings) = f3d_to_step(bytes, file)?;
    // The text is the one this import wrote: reading it here is the STEP door's own check that
    // the restatement holds, and the bodies it reads are what a rebuild is measured against.
    let feature = match crate::restated_step_import_feature(&step, file, StepNames::default(), None) {
        Ok(feature) => feature,
        Err(e) => return Err(format!("{file}: the file's bodies did not restate as STEP: {e}")),
    };
    let mut reference = Vec::with_capacity(feature.import.bodies.len());
    let mut not_solid = Vec::new();
    for body in &feature.import.bodies {
        match F3dMetric::of(&body.name, &body.body, body.closed) {
            Ok(metric) if metric.closed && metric.volume != 0.0 => reference.push(metric),
            Ok(metric) if !metric.closed => not_solid.push(format!("{} is open", metric.name)),
            Ok(metric) => not_solid.push(format!("{} has no volume", metric.name)),
            Err(e) => not_solid.push(format!("{} does not measure ({e})", body.name)),
        }
    }
    if !not_solid.is_empty() {
        warnings.push(format!("the file's bodies did not restate as closed STEP: {}", not_solid.join("; ")));
        return Ok(F3dImport { design: None, step, warnings, needs: Vec::new() });
    }
    let timeline = match f3d_timeline(bytes, file) {
        Ok(timeline) => timeline,
        Err(e) => {
            warnings.push(format!("the file's history did not read, so the file's bodies are imported instead: {e}"));
            return Ok(F3dImport { design: None, step, warnings, needs: Vec::new() });
        }
    };
    match f3d_native_design_with(&timeline, &reference, bindings) {
        Ok(design) => Ok(F3dImport { design: Some(design), step, warnings, needs: Vec::new() }),
        Err(refusal) => {
            warnings.push(refusal.report());
            Ok(F3dImport { design: None, step, warnings, needs: refusal.needs })
        }
    }
}
