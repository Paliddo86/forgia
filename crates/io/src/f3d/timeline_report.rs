// SPDX-License-Identifier: MIT
//! What a decoded `.f3d` history holds, as lines a person reads: one per feature saying whether a
//! neutral definition is there, then the codec's own notes with their severity kept.
//!
//! It stops at that line. Whether a rebuild of these features reproduces the file's solids is the
//! next phase's question, so no line here calls a feature `exact` or `fallback`: the report says
//! the definition is there, or it says why it is not.

use std::fmt::Write as _;

use super::timeline::{F3dFeature, F3dFeatureKind, F3dFeatureStatus, F3dTimeline};

/// How many of a timeline's features a rebuild could stand on, and how many it could not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct F3dTimelineCounts {
    pub features: usize,
    /// Features whose neutral definition is there.
    pub decoded: usize,
    /// Features of a family this import does not map.
    pub unsupported: usize,
    /// Features with nothing to build: suppressed, or a node of the design tree.
    pub dropped: usize,
    /// The features of each mappable family, counted by [`F3dFeatureKind`].
    pub by_kind: [(&'static str, usize); 10],
}

impl F3dTimelineCounts {
    /// How many features of `kind` the timeline holds.
    pub fn of(&self, kind: F3dFeatureKind) -> usize {
        let name = kind.as_str();
        self.by_kind.iter().find(|(family, _)| *family == name).map_or(0, |(_, count)| *count)
    }
}

/// The counts over a decoded timeline.
pub fn timeline_counts(timeline: &F3dTimeline) -> F3dTimelineCounts {
    let mut counts = F3dTimelineCounts {
        features: timeline.features.len(),
        decoded: 0,
        unsupported: 0,
        dropped: 0,
        by_kind: [
            ("base_feature", 0),
            ("sketch", 0),
            ("extrude", 0),
            ("revolve", 0),
            ("fillet", 0),
            ("hole", 0),
            ("chamfer", 0),
            ("shell", 0),
            ("draft", 0),
            ("combine", 0),
        ],
    };
    for feature in &timeline.features {
        match feature.status {
            F3dFeatureStatus::Decoded => counts.decoded += 1,
            F3dFeatureStatus::Unsupported { .. } => counts.unsupported += 1,
            F3dFeatureStatus::Dropped { .. } => counts.dropped += 1,
        }
        if let Some((_, count)) = counts.by_kind.iter_mut().find(|(family, _)| *family == feature.kind.as_str()) {
            *count += 1;
        }
    }
    counts
}

/// The timeline as the lines a report reads: the parameters and sketches it holds, one line per
/// feature with its status and what it takes and gives, then what the decode and the codec said.
pub fn timeline_report(timeline: &F3dTimeline, file: &str) -> String {
    let counts = timeline_counts(timeline);
    let mut report = String::new();
    let _ = writeln!(
        report,
        "{file}: {} parameter(s), {} sketch(es), {} feature(s): {} decoded, {} unsupported, {} dropped",
        timeline.parameters.len(),
        timeline.sketches.len(),
        counts.features,
        counts.decoded,
        counts.unsupported,
        counts.dropped
    );
    for (position, feature) in timeline.features.iter().enumerate() {
        let _ = writeln!(report, "  {}. {}", position + 1, line(feature));
    }
    for sketch in &timeline.sketches {
        let curves: Vec<&str> = sketch.curves.iter().map(|curve| curve.kind.as_str()).collect();
        let _ = writeln!(
            report,
            "  sketch {}: {} curve(s) [{}], {} constraint(s), {} profile(s), {}",
            sketch.name,
            curves.len(),
            curves.join(", "),
            sketch.constraints.len(),
            sketch.profile_count,
            match &sketch.plane {
                Some(plane) => format!(
                    "on a plane at ({:.4}, {:.4}, {:.4}) along ({:.4}, {:.4}, {:.4})",
                    plane.origin[0], plane.origin[1], plane.origin[2], plane.normal[0], plane.normal[1], plane.normal[2]
                ),
                None => "on a plane the decode did not resolve".to_string(),
            }
        );
    }
    for warning in &timeline.warnings {
        let _ = writeln!(report, "  warning: {warning}");
    }
    for note in &timeline.notes {
        let _ = writeln!(report, "  {}: {}: {}", note.severity.as_str(), note.code, note.message);
    }
    report
}

/// One feature as a report line.
fn line(feature: &F3dFeature) -> String {
    let mut line = format!("{} — {}", feature.name, feature.kind.as_str());
    match &feature.status {
        F3dFeatureStatus::Decoded => line.push_str(" decoded"),
        F3dFeatureStatus::Unsupported { reason } => {
            let _ = write!(line, " unsupported: {reason}");
        }
        F3dFeatureStatus::Dropped { reason } => {
            let _ = write!(line, " dropped: {reason}");
        }
    }
    if !feature.inputs.is_empty() {
        let _ = write!(line, ", from [{}]", feature.inputs.join(", "));
    }
    if !feature.outputs.is_empty() {
        let _ = write!(line, ", to [{}]", feature.outputs.join(", "));
    }
    let _ = write!(line, ", ordinal {}", feature.ordinal);
    line
}
