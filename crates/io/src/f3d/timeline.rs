// SPDX-License-Identifier: MIT
//! A `.f3d` file's parametric history decoded into neutral structs, and how much of it a rebuild
//! could stand on.
//!
//! cadmpeg's `f3d` codec reads the file into its neutral model with the design history included
//! ([`DecodeDepth::Full`]); this module walks that model once and restates it as [`F3dTimeline`]:
//! the design parameters, the solved sketches, and the features in construction order.
//!
//! A feature whose family has no neutral definition here is **named, never faked and never
//! fatal**: it keeps its place in the timeline with an [`F3dFeatureStatus::Unsupported`] reason,
//! so the file's other features still read and the report says what is missing. Nothing is
//! rebuilt in this module; a neutral definition being present is not a claim that the rebuild
//! reproduces the file's solids ([`super::timeline_report`] stops at that line).
//!
//! Every count is capped ([`MAX_FEATURES`] and the rest): a file past a cap is refused with the
//! count, not truncated, because a half-read history would build a part the file does not hold.

use std::collections::HashMap;

use cadmpeg_ir::document::Model;
use cadmpeg_ir::features::{DesignParameter, Feature, FeatureOperation, NativeFeatureKind, ParameterValue};
use cadmpeg_ir::report::Severity;
use cadmpeg_ir::scalar::{FiniteReal, PositiveLength, PositiveReal};
use cadmpeg_ir::sketches::{OrderedMajorRadius, ReferenceLineDirection, SketchGeometryDefinition, SketchPlacement};
use cadmpeg_ir::units::FinitePoint2;

/// The solved sketch geometry the neutral model admits: finite coordinates, positive radii, and
/// the checked ellipse and reference-line directions.
type SolvedGeometry = SketchGeometryDefinition<FinitePoint2, PositiveLength, FiniteReal, PositiveReal, ReferenceLineDirection, OrderedMajorRadius>;

/// Most parameters a timeline may hold.
pub const MAX_PARAMETERS: usize = 4000;

/// Most sketches a timeline may hold.
pub const MAX_SKETCHES: usize = 2000;

/// Most solved curves a timeline may hold, over every sketch.
pub const MAX_CURVES: usize = 20_000;

/// Most features a timeline may hold.
pub const MAX_FEATURES: usize = 2000;

/// A `.f3d` file's parametric history, read as far as this import can express it.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dTimeline {
    /// The design's parameters, in file order.
    pub parameters: Vec<F3dParameter>,
    /// The design's sketches, in file order.
    pub sketches: Vec<F3dSketch>,
    /// Every item of the file's timeline, in construction order: the features the decode read,
    /// and the items it could not read at all, which keep their place with a reason.
    pub features: Vec<F3dFeature>,
    /// What this decode itself could not do, one line each.
    pub warnings: Vec<String>,
    /// What the codec reported while decoding, severity and code preserved.
    pub notes: Vec<F3dNote>,
}

/// One design parameter.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dParameter {
    /// The name the design gives it.
    pub name: String,
    /// The expression the design stores, as written.
    pub expression: String,
    /// What the value measures: `mm`, `rad`, or nothing for a plain number, count, flag or text.
    pub unit: String,
    /// The evaluated number, where the value is one.
    pub value: Option<f64>,
}

/// One solved sketch.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dSketch {
    /// The name the file gives the sketch, or `Sketch <n>`.
    pub name: String,
    /// The plane the sketch is drawn on, where the decode resolved it.
    pub plane: Option<F3dPlane>,
    /// The sketch's solved curves, in file order.
    pub curves: Vec<F3dCurve>,
    /// How many constraints hold the sketch, dimensional ones among them.
    pub constraints: usize,
    /// How many closed profiles the sketch holds.
    pub profile_count: usize,
}

/// A sketch's plane in model space, in millimetres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct F3dPlane {
    pub origin: [f64; 3],
    pub normal: [f64; 3],
    pub u_axis: [f64; 3],
}

/// One solved curve of a sketch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct F3dCurve {
    pub kind: F3dCurveKind,
    /// Construction geometry: the sketch draws it, the profile does not use it.
    pub construction: bool,
}

/// What a sketch curve is, as the neutral model states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum F3dCurveKind {
    Point,
    Line,
    ReferenceLine,
    Circle,
    Arc,
    Ellipse,
    Hyperbola,
    Parabola,
    Nurbs,
    Text,
    /// A curve the source points at in another document, which this decode does not follow.
    ExternalReference,
    /// Source-native geometry with no neutral form, named as the source names it.
    Native(String),
}

impl F3dCurveKind {
    /// The kind as the report spells it.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Point => "point",
            Self::Line => "line",
            Self::ReferenceLine => "reference line",
            Self::Circle => "circle",
            Self::Arc => "arc",
            Self::Ellipse => "ellipse",
            Self::Hyperbola => "hyperbola",
            Self::Parabola => "parabola",
            Self::Nurbs => "NURBS",
            Self::Text => "text",
            Self::ExternalReference => "external reference",
            Self::Native(name) => name,
        }
    }
}

/// One feature of the file, in construction order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct F3dFeature {
    /// The name the file gives the feature; `Sketch 1`, `Extrude 2` and the like where it gives
    /// none, the ordinal being its place in the timeline.
    pub name: String,
    /// The construction order the file stores, from zero.
    pub ordinal: u64,
    pub kind: F3dFeatureKind,
    /// The features it consumes, by name.
    pub inputs: Vec<String>,
    /// The bodies it produces or changes, by the file's identity.
    pub outputs: Vec<String>,
    pub status: F3dFeatureStatus,
}

/// The families a rebuild here can express today, and the ones it cannot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum F3dFeatureKind {
    Sketch,
    Extrude,
    Revolve,
    Fillet,
    Chamfer,
    Shell,
    Draft,
    Combine,
    /// A family with no neutral definition here yet: the file's own name for the operation
    /// (`hole`, `pattern`, ...), and for those `status` is [`F3dFeatureStatus::Unsupported`].
    Unsupported {
        name: String,
    },
}

impl F3dFeatureKind {
    /// The kind as the report spells it.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Sketch => "sketch",
            Self::Extrude => "extrude",
            Self::Revolve => "revolve",
            Self::Fillet => "fillet",
            Self::Chamfer => "chamfer",
            Self::Shell => "shell",
            Self::Draft => "draft",
            Self::Combine => "combine",
            Self::Unsupported { name } => name,
        }
    }
}

/// What became of one feature: the definition is there, or it is not, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum F3dFeatureStatus {
    /// The neutral definition is there and its family is one a rebuild here can express.
    Decoded,
    /// The file holds the feature and this import has no neutral definition for its family.
    Unsupported { reason: String },
    /// The file holds the feature and there is nothing to build: the design suppresses it, or it
    /// is a structural node of the timeline.
    Dropped { reason: String },
}

/// Something the codec reported while decoding the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct F3dNote {
    pub severity: F3dSeverity,
    /// The codec's stable loss code, `--` for a note without one.
    pub code: String,
    pub message: String,
}

/// How serious a codec note is, as the codec grades it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum F3dSeverity {
    Info,
    Warning,
    Error,
    /// The decode could not go on faithfully; the timeline after it is what got through.
    Blocking,
}

impl F3dSeverity {
    /// The severity as the report spells it.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Info => "info",
            Self::Warning => "warning",
            Self::Error => "error",
            Self::Blocking => "blocking",
        }
    }

    fn of(severity: Severity) -> Self {
        match severity {
            Severity::Info => Self::Info,
            Severity::Warning => Self::Warning,
            Severity::Error => Self::Error,
            Severity::Blocking => Self::Blocking,
        }
    }
}

/// Read a `.f3d` or `.f3z` file's parametric history, with everything this import cannot express
/// named. `file` is the name the messages use; nothing is read from disk.
pub fn f3d_timeline(bytes: &[u8], file: &str) -> Result<F3dTimeline, String> {
    if bytes.len() as u64 > super::MAX_BYTES {
        return Err(format!("{file}: the file is larger than the {} MiB we read", super::MAX_BYTES / (1024 * 1024)));
    }
    let decoded = crate::native_cad::f3d_neutral(bytes, file)?;
    let (ir, report, _) = decoded.into_parts();
    let model = &ir.model;
    // The design's own ordered list of timeline items: the decoded features cover it except where
    // the codec read no feature at all, and those items still belong in the timeline. The list is
    // taken under the cap, so a file past it costs an error and no more than a cap's allocation.
    let items = timeline_items(&ir, MAX_FEATURES + 1);
    // The caps come before the copy, so a file past one costs an error and no allocation.
    over_limit(model.features.len(), MAX_FEATURES, file, "features")?;
    over_limit(items.len(), MAX_FEATURES, file, "features")?;
    over_limit(model.parameters.len(), MAX_PARAMETERS, file, "parameters")?;
    over_limit(model.sketches.len(), MAX_SKETCHES, file, "sketches")?;
    over_limit(model.sketch_entities.len(), MAX_CURVES, file, "sketch curves")?;

    let read = features_of(model);
    let unread = unread_items(&read, &items);
    // One timeline: the features the decode read and the items it could not are one list, and the
    // list as a whole is under the cap.
    over_limit(read.len().saturating_add(unread.len()), MAX_FEATURES, file, "features")?;
    let mut features = read;
    features.extend(unread);
    features.sort_by_key(|feature| feature.ordinal);
    let mut timeline = F3dTimeline {
        parameters: model.parameters.iter().map(parameter_of).collect(),
        sketches: sketches_of(model),
        features,
        warnings: Vec::new(),
        notes: report
            .losses
            .iter()
            .map(|loss| F3dNote { severity: F3dSeverity::of(loss.severity), code: loss.code.to_string(), message: loss.message.clone() })
            .collect(),
    };
    timeline.warnings.extend(report.notes.iter().map(|note| format!("the codec noted: {note}")));
    if !timeline.features.iter().any(|feature| feature.status == F3dFeatureStatus::Decoded) {
        timeline.warnings.push(format!("{file}: the design's history holds no feature this import can express"));
    }
    Ok(timeline)
}

/// The error a decode returns when `count` of `what` passes `max`, and `Ok` when it does not.
///
/// Refused rather than truncated: a history cut at a cap would build a part the file does not
/// hold, so the caller gets the count and the ceiling instead.
pub(crate) fn over_limit(count: usize, max: usize, file: &str, what: &str) -> Result<(), String> {
    if count <= max {
        return Ok(());
    }
    Err(format!("{file}: this design has {count} {what}, and the history reads at most {max}"))
}

/// One parameter of the design.
fn parameter_of(parameter: &DesignParameter) -> F3dParameter {
    let (unit, value) = match &parameter.value {
        Some(ParameterValue::Length(length)) => ("mm".to_string(), Some(length.get())),
        Some(ParameterValue::Angle(angle)) => ("rad".to_string(), Some(angle.get())),
        Some(ParameterValue::Real(real)) => (String::new(), Some(real.get())),
        Some(ParameterValue::Integer(count)) => (String::new(), Some(*count as f64)),
        Some(ParameterValue::Boolean(flag)) => (String::new(), Some(if *flag { 1.0 } else { 0.0 })),
        // A text parameter carries no number, and an unevaluated one says nothing more than its
        // expression, which is kept as written.
        Some(ParameterValue::String(_)) | None => (String::new(), None),
    };
    F3dParameter { name: parameter.name.clone(), expression: parameter.expression.clone(), unit, value }
}

/// The design's sketches, each with its own curves and constraint count.
fn sketches_of(model: &Model) -> Vec<F3dSketch> {
    let mut curves: HashMap<&str, Vec<F3dCurve>> = HashMap::new();
    let mut constraints: HashMap<&str, usize> = HashMap::new();
    for entity in &model.sketch_entities {
        curves
            .entry(entity.sketch.as_str())
            .or_default()
            .push(F3dCurve { kind: curve_kind(entity.geometry.definition()), construction: entity.construction });
    }
    for constraint in &model.sketch_constraints {
        *constraints.entry(constraint.sketch.as_str()).or_default() += 1;
    }
    model
        .sketches
        .iter()
        .zip(1u64..)
        .map(|(sketch, position)| F3dSketch {
            name: sketch.name.clone().filter(|name| !name.trim().is_empty()).unwrap_or_else(|| format!("Sketch {position}")),
            plane: plane_of(&sketch.placement),
            curves: curves.remove(sketch.id.as_str()).unwrap_or_default(),
            constraints: constraints.get(sketch.id.as_str()).copied().unwrap_or(0),
            profile_count: sketch.profiles.len(),
        })
        .collect()
}

/// The plane a sketch's local coordinates sit on, where the decode resolved it.
fn plane_of(placement: &SketchPlacement) -> Option<F3dPlane> {
    let (origin, normal, u_axis) = placement.resolved()?;
    let (origin, normal, u_axis) = (origin.as_raw(), normal.as_raw(), u_axis.as_raw());
    Some(F3dPlane { origin: [origin.x, origin.y, origin.z], normal: [normal.x, normal.y, normal.z], u_axis: [u_axis.x, u_axis.y, u_axis.z] })
}

/// What one solved sketch entity is.
fn curve_kind(definition: &SolvedGeometry) -> F3dCurveKind {
    match definition {
        SketchGeometryDefinition::Point { .. } => F3dCurveKind::Point,
        SketchGeometryDefinition::Line { .. } => F3dCurveKind::Line,
        SketchGeometryDefinition::ReferenceLine { .. } => F3dCurveKind::ReferenceLine,
        SketchGeometryDefinition::Circle { .. } => F3dCurveKind::Circle,
        SketchGeometryDefinition::Arc { .. } => F3dCurveKind::Arc,
        SketchGeometryDefinition::Ellipse { .. } => F3dCurveKind::Ellipse,
        SketchGeometryDefinition::Hyperbola { .. } => F3dCurveKind::Hyperbola,
        SketchGeometryDefinition::Parabola { .. } => F3dCurveKind::Parabola,
        SketchGeometryDefinition::Nurbs { .. } => F3dCurveKind::Nurbs,
        SketchGeometryDefinition::Text { .. } => F3dCurveKind::Text,
        SketchGeometryDefinition::ExternalReference { .. } => F3dCurveKind::ExternalReference,
        SketchGeometryDefinition::Native { native_kind } => F3dCurveKind::Native(native_kind.to_string()),
    }
}

/// The file's features in construction order, each classified.
fn features_of(model: &Model) -> Vec<F3dFeature> {
    // The names first: a feature's inputs are other features, and the report names them the way
    // the timeline does.
    let names: HashMap<&str, String> = model.features.iter().map(|feature| (feature.id.as_str(), name_of(feature))).collect();
    let mut features: Vec<F3dFeature> = model
        .features
        .iter()
        .map(|feature| {
            let operation = feature.evaluation.definition().operation();
            let (kind, status) = classify(feature, operation);
            F3dFeature {
                name: name_of(feature),
                ordinal: feature.ordinal,
                kind,
                inputs: feature.dependencies.iter().map(|id| names.get(id.as_str()).cloned().unwrap_or_else(|| id.as_str().to_string())).collect(),
                outputs: feature.evaluation.outputs().iter().map(|id| id.as_str().to_string()).collect(),
                status,
            }
        })
        .collect();
    // The neutral model keeps its features in an order of its own; the timeline is the file's
    // construction order, which the ordinal states.
    features.sort_by_key(|feature| feature.ordinal);
    features
}

/// The design's timeline items as the file lists them, by ordinal: the record index of each, in
/// authored feature order, at most `most` of them. Empty when the file carries no such list, which
/// leaves the decoded features as the whole timeline. `most` is the cap and one, so a list past the
/// cap states itself in the length without being held whole.
fn timeline_items(ir: &cadmpeg_ir::document::CadIr, most: usize) -> Vec<u64> {
    let Some(rows) = ir.native.namespace("f3d").and_then(|namespace| namespace.arenas().get("design_feature_timelines")) else { return Vec::new() };
    let Some(items) = rows.first().and_then(|row| row.field("item_record_indices")) else { return Vec::new() };
    let Some(items) = items.as_array() else { return Vec::new() };
    items.iter().filter_map(|item| item.as_u64()).take(most).collect()
}

/// The timeline items the decode read no feature for: the file lists them and the codec states no
/// neutral definition, so they keep their place with a reason and no definition rather than
/// vanishing from the timeline.
fn unread_items(read: &[F3dFeature], items: &[u64]) -> Vec<F3dFeature> {
    let known: std::collections::HashSet<u64> = read.iter().map(|feature| feature.ordinal).collect();
    items
        .iter()
        .enumerate()
        .filter(|(position, _)| !known.contains(&(*position as u64)))
        .map(|(position, record)| F3dFeature {
            name: format!("Timeline item {}", position + 1),
            ordinal: position as u64,
            kind: F3dFeatureKind::Unsupported { name: "unknown".to_string() },
            inputs: Vec::new(),
            outputs: Vec::new(),
            status: F3dFeatureStatus::Unsupported {
                reason: format!("the file's timeline lists an item here and the decode read no neutral definition for it (record {record})"),
            },
        })
        .collect()
}

/// The name the file gives a feature, or the family and the feature's ordinal where it gives none:
/// every line of the report names the file and where in it the feature sits, so a feature the file
/// does not name reads `Sketch 3` beside the file's own `Sketch 1`.
fn name_of(feature: &Feature) -> String {
    let name = feature.name.clone().filter(|name| !name.trim().is_empty());
    name.unwrap_or_else(|| format!("{} {}", family_title(feature.evaluation.definition().operation()), feature.ordinal + 1))
}

/// A family as a name reads: the wire tag with its underscores opened out and its first letter
/// capitalized.
fn family_title(operation: &FeatureOperation) -> String {
    let family = family_of(operation).replace('_', " ");
    let mut characters = family.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => family,
    }
}

/// The kind a feature reads as, and what became of it. A suppressed feature and a structural node
/// are dropped; a family this import does not map is unsupported, never an error.
fn classify(feature: &Feature, operation: &FeatureOperation) -> (F3dFeatureKind, F3dFeatureStatus) {
    if feature.suppressed == Some(true) {
        return (kind_of(operation), F3dFeatureStatus::Dropped { reason: "the design suppresses this feature".to_string() });
    }
    if matches!(operation, FeatureOperation::TreeNode { .. }) {
        return (kind_of(operation), F3dFeatureStatus::Dropped { reason: "a node of the design tree with no construction of its own".to_string() });
    }
    let kind = kind_of(operation);
    let status = match &kind {
        F3dFeatureKind::Unsupported { name } => {
            F3dFeatureStatus::Unsupported { reason: format!("this import has no neutral definition for a {name} feature yet") }
        }
        _ => F3dFeatureStatus::Decoded,
    };
    (kind, status)
}

/// The family a feature belongs to.
fn kind_of(operation: &FeatureOperation) -> F3dFeatureKind {
    match operation {
        FeatureOperation::Sketch { .. } => F3dFeatureKind::Sketch,
        FeatureOperation::Extrude { .. } => F3dFeatureKind::Extrude,
        FeatureOperation::Revolve { .. } => F3dFeatureKind::Revolve,
        FeatureOperation::Fillet { .. } => F3dFeatureKind::Fillet,
        FeatureOperation::Chamfer { .. } => F3dFeatureKind::Chamfer,
        FeatureOperation::Shell { .. } => F3dFeatureKind::Shell,
        FeatureOperation::Draft { .. } => F3dFeatureKind::Draft,
        FeatureOperation::Combine { .. } => F3dFeatureKind::Combine,
        other => F3dFeatureKind::Unsupported { name: family_of(other) },
    }
}

/// The file's own name for an operation's family: the source feature kind where the file keeps the
/// feature natively, else the neutral operation's own wire name.
fn family_of(operation: &FeatureOperation) -> String {
    match operation {
        FeatureOperation::Native { kind, .. } => match kind {
            NativeFeatureKind::Other(name) => name.clone(),
            kind => kind.as_str().to_string(),
        },
        FeatureOperation::Unresolved { family } => {
            serde_json::to_value(family).ok().and_then(|value| value.as_str().map(str::to_string)).unwrap_or_else(|| "unresolved".to_string())
        }
        other => serde_json::to_value(other)
            .ok()
            .and_then(|value| value.get("definition").and_then(|tag| tag.as_str()).map(str::to_string))
            .unwrap_or_else(|| "unknown".to_string()),
    }
}
