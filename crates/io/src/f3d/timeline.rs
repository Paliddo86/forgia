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
use cadmpeg_ir::features::edge_treatments::{FilletGroup, RadiusSpec};
use cadmpeg_ir::features::holes::{
    HoleBottom, HoleConstruction, HoleKind, HolePlacement, HoleProfileFilter, HoleShape, HoleSpecification, HoleThreadDepth, ThreadHand,
};
use cadmpeg_ir::features::{
    AngularTermination, BooleanOp, DesignParameter, EdgeSelection, ExtrudeDirection, ExtrudeExtent, FaceSelection, Feature, FeatureDirection3,
    FeatureInputTopology, FeatureOperation, LinearTermination, NativeFeatureKind, NonEmptyMembers, ParameterValue, PlanarProfileRef, ProfileRef,
    RevolveConstruction, RevolveExtent, SketchProfileBoundaryUse, SketchProfileRegion,
};
use cadmpeg_ir::report::Severity;
use cadmpeg_ir::scalar::{FiniteReal, InteriorAngle, Length, PositiveLength, PositiveReal};
use cadmpeg_ir::sketches::{
    OrderedMajorRadius, ReferenceLineDirection, SketchFontWeight, SketchGeometryDefinition, SketchId, SketchPlacement, SketchTextHorizontalAlignment,
    SketchTextVerticalAlignment,
};
use cadmpeg_ir::units::FinitePoint2;

use super::bindings::ThreadCandidate;

/// The solved sketch geometry the neutral model admits: finite coordinates, positive radii, and
/// the checked ellipse and reference-line directions.
type SolvedGeometry = SketchGeometryDefinition<FinitePoint2, PositiveLength, FiniteReal, PositiveReal, ReferenceLineDirection, OrderedMajorRadius>;

/// Most parameters a timeline may hold.
pub const MAX_PARAMETERS: usize = 4000;

/// Most sketches a timeline may hold.
pub const MAX_SKETCHES: usize = 2000;

/// Most solved curves a timeline may hold, over every sketch.
pub const MAX_CURVES: usize = 20_000;

/// Most constraints a timeline may hold, over every sketch.
pub const MAX_CONSTRAINTS: usize = 20_000;

/// Most features a timeline may hold.
pub const MAX_FEATURES: usize = 2000;

/// What a hole states when its thread is source-native geometry rather than a named standard: the
/// file keeps the thread as the shape it cut, not as the parameters a thread is rebuilt from.
const NATIVE_THREAD: &str = "its thread is native geometry with no standard";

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
    /// The identity the file gives it, which a constraint names it by.
    pub id: String,
    /// The name the design gives it.
    pub name: String,
    /// The expression the design stores, as written.
    pub expression: String,
    /// What the value measures: `mm`, `rad`, or nothing for a plain number, count, flag or text.
    pub unit: String,
    /// The evaluated number, where the value is one.
    pub value: Option<f64>,
    /// The feature the parameter drives, by name: the dimension of a sketch, or the distance or
    /// taper angle of an extrude. `None` for a parameter of the design itself.
    pub owner: Option<String>,
}

/// One solved sketch.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dSketch {
    /// The file's own identity for the sketch, which a feature's profile names.
    pub id: String,
    /// The name the file gives the sketch, or `Sketch <n>`.
    pub name: String,
    /// The plane the sketch is drawn on, where the decode resolved it.
    pub plane: Option<F3dPlane>,
    /// The sketch's solved curves, in file order.
    pub curves: Vec<F3dCurve>,
    /// The closed chains the file groups its curves into, each with the curves it runs through:
    /// the outlines of the regions the sketch draws.
    pub profiles: Vec<F3dLoop>,
    /// The sketch's constraints, in file order, each with the parameter that drives it.
    pub constraints: Vec<F3dConstraint>,
    /// How many closed profiles the sketch holds.
    pub profile_count: usize,
}

/// A sketch constraint as the file states it, and the parameter that drives it.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dConstraint {
    /// The constraint's definition in the neutral model's own form, as the shared constraint
    /// mapper reads it.
    pub definition: serde_json::Value,
    /// The value the file states, in the definition's own unit, where it states one.
    pub value: Option<f64>,
    /// The name of the parameter that drives it, where the file names one.
    pub parameter: Option<String>,
    /// Whether the file marks the constraint as a reference (driven) rather than a driver.
    pub driven: bool,
}

/// A sketch's plane in model space, in millimetres.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct F3dPlane {
    pub origin: [f64; 3],
    pub normal: [f64; 3],
    pub u_axis: [f64; 3],
}

/// One closed chain of a sketch's profile: the curves it runs through, in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct F3dLoop {
    pub curves: Vec<F3dLoopCurve>,
}

/// One curve of a profile chain, and whether the chain runs against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct F3dLoopCurve {
    /// The identity the file gives the curve, which [`F3dCurve::id`] repeats.
    pub curve: String,
    pub reversed: bool,
}

/// One solved curve of a sketch.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dCurve {
    /// The identity the file gives the curve.
    pub id: String,
    pub kind: F3dCurveKind,
    /// Construction geometry: the sketch draws it, the profile does not use it.
    pub construction: bool,
    /// The solved geometry, in the sketch's own millimetre coordinates; `None` for a curve whose
    /// kind this import does not draw (text, an external reference, source-native geometry).
    pub geometry: Option<F3dCurveGeometry>,
}

/// The solved geometry of one sketch curve, in the sketch's own millimetre coordinates.
#[derive(Debug, Clone, PartialEq)]
pub enum F3dCurveGeometry {
    Point {
        at: [f64; 2],
    },
    Line {
        start: [f64; 2],
        end: [f64; 2],
    },
    Circle {
        center: [f64; 2],
        radius: f64,
    },
    /// Counter-clockwise from `start_angle` to `end_angle`, both in radians.
    Arc {
        center: [f64; 2],
        radius: f64,
        start_angle: f64,
        end_angle: f64,
    },
    Ellipse {
        center: [f64; 2],
        major_angle: f64,
        major_radius: f64,
        minor_radius: f64,
    },
    /// A control spline: `poles` in parameter order, over `knots`, of `degree`. The poles carry
    /// their weights, all `1` for a curve the file stores as a polynomial one.
    Nurbs {
        degree: usize,
        knots: Vec<f64>,
        poles: Vec<F3dPole>,
    },
    /// Text the file states in the sketch's coordinates. The file states the words and how they are
    /// set, never the outlines they make: those are drawn from this, and only once a user has said
    /// which profile of the sketch the text is ([`super::bindings`]).
    Text {
        /// The words, as the file states them.
        text: String,
        /// The font family the file names, which this import hands to the font reader as it stands
        /// (a family name or a font file).
        font_family: String,
        /// The weight the file sets the text in.
        font_weight: F3dFontWeight,
        /// The capital height, in millimetres.
        height: f64,
        /// How much wider than its font the text is set, where the file states it.
        width_factor: Option<f64>,
        /// Where the text sits and the way it is turned, where the file states it.
        placement: Option<F3dTextPlacement>,
        /// Where the text's lines sit against their anchor, where the file states it.
        horizontal_alignment: Option<F3dTextAlign>,
        /// Where the text's block sits against its anchor, where the file states it.
        vertical_alignment: Option<F3dTextVAlign>,
    },
}

/// One control point of a NURBS curve, with its rational weight.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct F3dPole {
    pub at: [f64; 2],
    pub weight: f64,
}

/// Where a text is placed in its sketch and the way it is turned.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct F3dTextPlacement {
    /// The point the text is placed about, in the sketch's own millimetres.
    pub anchor: [f64; 2],
    /// Counter-clockwise rotation from the sketch's u axis, in radians.
    pub rotation: f64,
}

/// The weight a text is set in, as the file states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum F3dFontWeight {
    Regular,
    Medium,
    Bold,
}

impl F3dFontWeight {
    /// The number the neutral model states the weight with: 400 for a regular face, 500 for a
    /// medium one, 750 for a bold one.
    pub fn weight(self) -> u32 {
        match self {
            Self::Regular => 400,
            Self::Medium => 500,
            Self::Bold => 750,
        }
    }
}

/// Where each line of a text sits against its anchor, as the file states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum F3dTextAlign {
    Left,
    Center,
    Right,
    /// An alignment of the source's own, by its number, which this import does not draw.
    Native(u32),
}

/// Where a text's block of lines sits against its anchor, as the file states it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum F3dTextVAlign {
    Top,
    Middle,
    Bottom,
    /// An alignment of the source's own, by its number, which this import does not draw.
    Native(u32),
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
#[derive(Debug, Clone, PartialEq)]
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
    /// What the feature builds: the neutral definition, where its family has one here.
    pub definition: F3dFeatureDefinition,
}

/// What a feature builds, restated from its neutral definition.
#[derive(Debug, Clone, PartialEq)]
pub enum F3dFeatureDefinition {
    /// A sketch drawn on its plane: [`F3dSketch::id`] names it.
    Sketch {
        sketch: String,
    },
    Extrude(F3dExtrude),
    Revolve(F3dRevolve),
    Fillet(F3dFillet),
    Hole(F3dHole),
    /// The body the design starts from, which it did not build: the file's older history state,
    /// restated as STEP text ([`F3dBaseFeature`]).
    BaseFeature(F3dBaseFeature),
    /// A family this import has no neutral definition for, or a feature with nothing to build.
    None,
}

/// The body a `base_feature` starts its design from, restated the way the import restates a body.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dBaseFeature {
    /// The body as ISO 10303-21 text, which the rebuild imports like any other import's text.
    pub step: std::sync::Arc<str>,
}

/// An extrude, as the file states it.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dExtrude {
    /// The identity of the sketch whose profiles it sweeps ([`F3dSketch::id`]).
    pub sketch: String,
    /// Which of that sketch's profiles it sweeps.
    pub profile: F3dProfileSel,
    /// Where the one side it has ends.
    pub termination: F3dTermination,
    /// How many holes the file states in the regions this extrude sweeps: a region the file says has
    /// holes says which curves bound it, and one it says nothing about does not.
    pub holes: usize,
    /// Whether it sweeps against the profile's normal.
    pub reversed: bool,
    pub operation: F3dOperation,
}

/// Where an extrude's one side ends.
#[derive(Debug, Clone, PartialEq)]
pub enum F3dTermination {
    /// A stated distance along the side's own direction, in millimetres, positive.
    Blind { distance: f64 },
    /// At a face of an earlier feature, located by a point on one of its sampled edges: that point
    /// in millimetres in model space, and the displacement past the face, where the file states one.
    ToFace { point: [f64; 3], offset: Option<f64> },
}

/// A revolve, as the file states it.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dRevolve {
    /// The identity of the sketch whose profiles it turns ([`F3dSketch::id`]).
    pub sketch: String,
    /// Which of that sketch's profiles it turns.
    pub profile: F3dProfileSel,
    /// The angle turned, in radians, positive; the only turn this import restates is a full one.
    pub angle: f64,
    /// A point on the axis, in millimetres, in model space.
    pub axis_origin: [f64; 3],
    /// The axis direction, unit length, in model space.
    pub axis_direction: [f64; 3],
    pub operation: F3dOperation,
}

/// A fillet, as the file states it.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dFillet {
    /// The edges to round.
    pub edges: F3dEdgeSel,
    /// One radius per edge, in the same order, in millimetres; the first is the fillet's radius.
    pub radii: Vec<f64>,
    pub style: F3dFilletStyle,
}

/// Where a fillet's edges are, as the file states them.
#[derive(Debug, Clone, PartialEq)]
pub enum F3dEdgeSel {
    /// One point per edge, in millimetres in model space: the interior of the edge in the input
    /// state of the feature that made it, which is where the rebuild finds that edge again.
    Points(Vec<[f64; 3]>),
    /// A selection this import cannot restate as points: why.
    Unresolved { reason: String },
}

/// The law a fillet's radius follows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum F3dFilletStyle {
    /// A constant radius along each edge.
    Constant,
    /// A constant chord: the radius is the width across the blend.
    Chord,
}

/// A hole, as the file states it: where it starts, how far it goes and what shape its bore is.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dHole {
    /// The identity of the sketch whose points it drills ([`F3dSketch::id`]).
    pub sketch: String,
    /// The sketch entities that give it its locations.
    pub points: F3dHolePoints,
    /// Where it ends.
    pub termination: F3dHoleTermination,
    /// The bore diameter, in millimetres.
    pub diameter: Option<f64>,
    /// The shape of its bore and of its entry.
    pub kind: F3dHoleKind,
    /// Where it starts and the way it drills, in model space.
    pub placement: F3dHolePlacement,
    /// The thread it states beside it, where it states one: the candidates a user chooses from, with
    /// the hole's own [`F3dHole::thread`] stating none.
    pub thread_candidates: Vec<ThreadCandidate>,
    /// The thread it states, where it states one.
    pub thread: F3dThreadSel,
}

/// The sketch entities a hole starts from, as the file states them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum F3dHolePoints {
    /// The entities that generate it, by [`F3dCurve::id`]: the sketch's points it drills at.
    Points(Vec<String>),
    /// No sketch: the file places the hole on a point of a face, and its
    /// [`F3dHole::placement`] is where it starts.
    AtPlacement,
    /// A selection this import cannot restate as points: why.
    Unresolved { reason: String },
}

/// Where a hole ends.
#[derive(Debug, Clone, PartialEq)]
pub enum F3dHoleTermination {
    /// Through all the material it meets.
    ThroughAll,
    /// A stated distance to the shoulder, in millimetres.
    Blind { distance: f64 },
    /// An extent this import cannot restate: why.
    Unresolved { reason: String },
}

/// The shape of a hole's bore and entry.
#[derive(Debug, Clone, PartialEq)]
pub enum F3dHoleKind {
    /// A plain cylindrical bore.
    Simple,
    /// A cylindrical bore ending in a conical drill point, its included angle in degrees.
    Drilled { tip_angle: f64 },
    /// A bore whose shape this import cannot restate: why.
    Unresolved { reason: String },
}

/// Where a hole starts and the way it drills.
#[derive(Debug, Clone, PartialEq)]
pub enum F3dHolePlacement {
    /// A position in millimetres in model space, and a drilling direction of unit length.
    Directed { position: [f64; 3], direction: [f64; 3] },
    /// A placement this import cannot restate: why.
    Unresolved { reason: String },
}

/// The thread a hole states.
#[derive(Debug, Clone, PartialEq)]
pub enum F3dThreadSel {
    /// No thread: the bore is plain.
    None,
    /// A thread a standard names.
    Threaded(F3dThread),
    /// A thread this import cannot restate: why.
    Unresolved { reason: String },
}

/// A threaded hole's standard and the geometry it states for the thread.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dThread {
    /// The designation the standard names the thread by, as the file writes it (`M6`).
    pub designation: String,
    /// The tolerance or thread class, where the file states one.
    pub class: Option<String>,
    /// Whether the file models the exact thread geometry rather than a cosmetic thread.
    pub modeled: bool,
    pub hand: F3dThreadHand,
    /// An explicit thread length in millimetres; `None` for a thread along the whole bore.
    pub depth: Option<f64>,
}

/// A thread's handedness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum F3dThreadHand {
    Right,
    Left,
}

/// Which profiles of a sketch a feature sweeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum F3dProfileSel {
    /// Every profile of the sketch.
    All,
    /// The profiles at these zero-based positions in the sketch's own profile list.
    Indices(Vec<u32>),
    /// Each profile by the sketch entities its outer boundary runs on, which is how a region the
    /// file states as a boundary is found again: its ring switches curves where the sketch's own
    /// curves cross, so no position in the profile list names it.
    Curves {
        /// One loop of sketch entity ids per profile, each entity named once in the order the ring
        /// meets it.
        loops: Vec<Vec<String>>,
        /// The side of each of those curves the region lies on, one entry per loop and in the
        /// same order as its loop; a loop that states no sides sweeps whatever its curves alone
        /// bound.
        sides: Vec<Vec<F3dSidedCurve>>,
    },
    /// A selection this import cannot restate as profiles by position or by curves: why.
    Unresolved { reason: String },
}

/// One curve of a profile's outer loop and the side of it the region lies on, as the file's
/// boundary states it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct F3dSidedCurve {
    /// The identity the file gives the curve, which [`F3dCurve::id`] repeats.
    pub curve: String,
    pub side: F3dCurveSide,
}

/// The side of a sketch curve a region lies on: inside or outside a circle or an arc (toward its
/// centre or away from it), left or right of a line from its start to its end, or both sides, where
/// the ring runs along the curve on one side and on the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum F3dCurveSide {
    Inside,
    Outside,
    Left,
    Right,
    Both,
}

/// How an extrude combines with the bodies already there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum F3dOperation {
    NewBody,
    Join,
    Cut,
    Intersect,
}

impl F3dOperation {
    /// The operation as the report spells it.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::NewBody => "new body",
            Self::Join => "join",
            Self::Cut => "cut",
            Self::Intersect => "intersect",
        }
    }
}

/// The families a rebuild here can express today, and the ones it cannot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum F3dFeatureKind {
    Sketch,
    Extrude,
    Revolve,
    Fillet,
    Hole,
    Chamfer,
    Shell,
    Draft,
    Combine,
    /// The body the design starts from, which it did not build: the file states it as a
    /// `base_feature`, and that body is a history state of the file's body blob
    /// ([`base_feature_of`]).
    BaseFeature,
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
            Self::Hole => "hole",
            Self::Chamfer => "chamfer",
            Self::Shell => "shell",
            Self::Draft => "draft",
            Self::Combine => "combine",
            Self::BaseFeature => "base_feature",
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
    over_limit(model.sketch_constraints.len(), MAX_CONSTRAINTS, file, "sketch constraints")?;

    let (sketches, sketch_warnings) = sketches_of(model);
    let read = features_of(model, &sketches);
    let unread = unread_items(&read, &items);
    // One timeline: the features the decode read and the items it could not are one list, and the
    // list as a whole is under the cap.
    over_limit(read.len().saturating_add(unread.len()), MAX_FEATURES, file, "features")?;
    let mut features = read;
    features.extend(unread);
    features.sort_by_key(|feature| feature.ordinal);
    let mut timeline = F3dTimeline {
        parameters: {
            // A parameter names the feature it drives, by the name the timeline gives it.
            let names: HashMap<&str, String> = model.features.iter().map(|feature| (feature.id.as_str(), name_of(feature))).collect();
            model.parameters.iter().map(|parameter| parameter_of(parameter, &names)).collect()
        },
        sketches,
        features,
        warnings: Vec::new(),
        notes: report
            .losses
            .iter()
            .map(|loss| F3dNote { severity: F3dSeverity::of(loss.severity), code: loss.code.to_string(), message: loss.message.clone() })
            .collect(),
    };
    timeline.warnings.extend(sketch_warnings);
    timeline.warnings.extend(report.notes.iter().map(|note| format!("the codec noted: {note}")));
    // A design that starts from a body it did not build needs that body's own history state, which
    // the neutral model does not carry: the feature is read here, before the timeline is called
    // decoded or not. A file with no such feature costs nothing: nothing is opened twice.
    base_feature_of(&mut timeline, bytes, file);
    if !timeline.features.iter().any(|feature| feature.status == F3dFeatureStatus::Decoded) {
        timeline.warnings.push(format!("{file}: the design's history holds no feature this import can express"));
    }
    Ok(timeline)
}

/// Points along one piece of a curve, from the first parameter to the second, the first point of
/// the piece left out because the piece before it ends there. `None` for a curve this import does
/// not sample: an ellipse or a spline states no side of itself here.
fn piece_samples(geometry: &F3dCurveGeometry, from: f64, to: f64, reversed: bool) -> Option<Vec<[f64; 2]>> {
    const STEPS: usize = 16;
    let (from, to) = if reversed { (to, from) } else { (from, to) };
    let at = |parameter: f64| -> Option<[f64; 2]> {
        match geometry {
            F3dCurveGeometry::Line { start, end } => Some([start[0] + (end[0] - start[0]) * parameter, start[1] + (end[1] - start[1]) * parameter]),
            F3dCurveGeometry::Circle { center, radius } | F3dCurveGeometry::Arc { center, radius, .. } => {
                Some([center[0] + radius * parameter.cos(), center[1] + radius * parameter.sin()])
            }
            _ => None,
        }
    };
    (1..=STEPS).map(|step| at(from + (to - from) * step as f64 / STEPS as f64)).collect()
}

/// The signed area of a ring's points: positive for a ring that runs counter-clockwise.
fn signed_area(points: &[[f64; 2]]) -> f64 {
    let mut sum = 0.0;
    for (index, [x, y]) in points.iter().enumerate() {
        let [next_x, next_y] = points[(index + 1) % points.len()];
        sum += x * next_y - next_x * y;
    }
    sum / 2.0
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
fn parameter_of(parameter: &DesignParameter, names: &HashMap<&str, String>) -> F3dParameter {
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
    let owner = parameter.owner.as_ref().map(|id| names.get(id.as_str()).cloned().unwrap_or_else(|| id.as_str().to_string()));
    F3dParameter { id: parameter.id.as_str().to_string(), name: parameter.name.clone(), expression: parameter.expression.clone(), unit, value, owner }
}

/// The identity a constraint's definition names its parameter by, where it names one. An offset
/// states it as an object of its own, which keeps the identity under `id`.
fn parameter_id(definition: &serde_json::Value) -> Option<&str> {
    match definition.get("parameter")? {
        serde_json::Value::String(id) => Some(id.as_str()),
        stated => stated.get("id")?.as_str(),
    }
}

/// The number a parameter stands for, in the unit its value is measured in; `None` for a
/// parameter that carries no number of its own.
fn parameter_number(parameter: Option<&DesignParameter>) -> Option<f64> {
    match &parameter?.value {
        Some(ParameterValue::Length(length)) => Some(length.get()),
        Some(ParameterValue::Angle(angle)) => Some(angle.get()),
        Some(ParameterValue::Real(real)) => Some(real.get()),
        _ => None,
    }
}

/// The design's sketches, each with its own curves and constraints, and what the read could not do.
fn sketches_of(model: &Model) -> (Vec<F3dSketch>, Vec<String>) {
    let mut curves: HashMap<&str, Vec<F3dCurve>> = HashMap::new();
    let mut warnings = Vec::new();
    for entity in &model.sketch_entities {
        let (kind, geometry) = curve_of(entity.geometry.definition());
        curves.entry(entity.sketch.as_str()).or_default().push(F3dCurve {
            id: entity.id().as_str().to_string(),
            kind,
            construction: entity.construction,
            geometry,
        });
    }
    // A constraint states the parameter that drives it by identity; the timeline names parameters
    // the way the design does.
    let parameters: HashMap<&str, &DesignParameter> = model.parameters.iter().map(|parameter| (parameter.id.as_str(), parameter)).collect();
    let mut constraints: HashMap<&str, Vec<F3dConstraint>> = HashMap::new();
    for constraint in &model.sketch_constraints {
        let definition = match serde_json::to_value(&constraint.definition) {
            Ok(definition) => definition,
            Err(error) => {
                warnings.push(format!("a sketch constraint was left out: the codec states it in no form this import reads ({error})"));
                continue;
            }
        };
        let parameter = parameter_id(&definition).and_then(|id| parameters.get(id)).copied();
        constraints.entry(constraint.sketch.as_str()).or_default().push(F3dConstraint {
            value: parameter_number(parameter),
            parameter: parameter.map(|parameter| parameter.name.clone()),
            driven: constraint.driving == Some(false),
            definition,
        });
    }
    let sketches = model
        .sketches
        .iter()
        .zip(1u64..)
        .map(|(sketch, position)| F3dSketch {
            id: sketch.id.as_str().to_string(),
            name: sketch.name.clone().filter(|name| !name.trim().is_empty()).unwrap_or_else(|| format!("Sketch {position}")),
            plane: plane_of(&sketch.placement),
            curves: curves.remove(sketch.id.as_str()).unwrap_or_default(),
            profiles: sketch
                .profiles
                .iter()
                .map(|chain| F3dLoop {
                    curves: chain.iter().map(|used| F3dLoopCurve { curve: used.entity.as_str().to_string(), reversed: used.reversed }).collect(),
                })
                .collect(),
            constraints: constraints.remove(sketch.id.as_str()).unwrap_or_default(),
            profile_count: sketch.profiles.len(),
        })
        .collect();
    (sketches, warnings)
}

/// The plane a sketch's local coordinates sit on, where the decode resolved it.
fn plane_of(placement: &SketchPlacement) -> Option<F3dPlane> {
    let (origin, normal, u_axis) = placement.resolved()?;
    let (origin, normal, u_axis) = (origin.as_raw(), normal.as_raw(), u_axis.as_raw());
    Some(F3dPlane { origin: [origin.x, origin.y, origin.z], normal: [normal.x, normal.y, normal.z], u_axis: [u_axis.x, u_axis.y, u_axis.z] })
}

/// What one solved sketch entity is, and the geometry a rebuild draws it from.
fn curve_of(definition: &SolvedGeometry) -> (F3dCurveKind, Option<F3dCurveGeometry>) {
    let point = |p: &FinitePoint2| uv(&p.get());
    match definition {
        SketchGeometryDefinition::Point { position } => (F3dCurveKind::Point, Some(F3dCurveGeometry::Point { at: point(position) })),
        SketchGeometryDefinition::Line { start, end } => (F3dCurveKind::Line, Some(F3dCurveGeometry::Line { start: point(start), end: point(end) })),
        SketchGeometryDefinition::ReferenceLine { .. } => (F3dCurveKind::ReferenceLine, None),
        SketchGeometryDefinition::Circle { center, radius } => {
            (F3dCurveKind::Circle, Some(F3dCurveGeometry::Circle { center: point(center), radius: radius.get() }))
        }
        SketchGeometryDefinition::Arc { center, radius, start_angle, end_angle } => (
            F3dCurveKind::Arc,
            Some(F3dCurveGeometry::Arc { center: point(center), radius: radius.get(), start_angle: start_angle.get(), end_angle: end_angle.get() }),
        ),
        SketchGeometryDefinition::Ellipse { center, major_angle, radii, .. } => (
            F3dCurveKind::Ellipse,
            Some(F3dCurveGeometry::Ellipse {
                center: point(center),
                major_angle: major_angle.get(),
                major_radius: radii.major().get(),
                minor_radius: radii.minor().get(),
            }),
        ),
        SketchGeometryDefinition::Hyperbola { .. } => (F3dCurveKind::Hyperbola, None),
        SketchGeometryDefinition::Parabola { .. } => (F3dCurveKind::Parabola, None),
        SketchGeometryDefinition::Nurbs { curve } => (F3dCurveKind::Nurbs, Some(nurbs_of(curve))),
        SketchGeometryDefinition::Text {
            text,
            font_family,
            font_weight,
            height,
            width_factor,
            placement,
            horizontal_alignment,
            vertical_alignment,
        } => (
            F3dCurveKind::Text,
            Some(F3dCurveGeometry::Text {
                text: text.as_str().to_string(),
                font_family: font_family.as_str().to_string(),
                font_weight: font_weight_of(*font_weight),
                height: height.get(),
                width_factor: width_factor.as_ref().map(|width| width.get()),
                placement: placement
                    .as_ref()
                    .map(|placement| F3dTextPlacement { anchor: uv(&placement.anchor.get()), rotation: placement.rotation.get() }),
                horizontal_alignment: horizontal_alignment.map(|align| match align {
                    SketchTextHorizontalAlignment::Left => F3dTextAlign::Left,
                    SketchTextHorizontalAlignment::Center => F3dTextAlign::Center,
                    SketchTextHorizontalAlignment::Right => F3dTextAlign::Right,
                    SketchTextHorizontalAlignment::Native(number) => F3dTextAlign::Native(number),
                }),
                vertical_alignment: vertical_alignment.map(|align| match align {
                    SketchTextVerticalAlignment::Top => F3dTextVAlign::Top,
                    SketchTextVerticalAlignment::Middle => F3dTextVAlign::Middle,
                    SketchTextVerticalAlignment::Bottom => F3dTextVAlign::Bottom,
                    SketchTextVerticalAlignment::Native(number) => F3dTextVAlign::Native(number),
                }),
            }),
        ),
        SketchGeometryDefinition::ExternalReference { .. } => (F3dCurveKind::ExternalReference, None),
        SketchGeometryDefinition::Native { native_kind } => (F3dCurveKind::Native(native_kind.to_string()), None),
    }
}

/// The weight a text is set in, as the neutral model states it.
fn font_weight_of(weight: SketchFontWeight) -> F3dFontWeight {
    match weight {
        SketchFontWeight::Regular => F3dFontWeight::Regular,
        SketchFontWeight::Medium => F3dFontWeight::Medium,
        SketchFontWeight::Bold => F3dFontWeight::Bold,
    }
}

/// A solved NURBS curve's degree, knots and weighted poles.
fn nurbs_of(curve: &cadmpeg_ir::geometry::pcurve::PcurveNurbs) -> F3dCurveGeometry {
    let weights = curve.weights().map(|weights| weights.into_iter().map(|weight| weight.get()).collect::<Vec<f64>>());
    let poles = curve
        .control_points()
        .iter()
        .enumerate()
        .map(|(index, point)| F3dPole { at: uv(&point.get()), weight: weights.as_ref().and_then(|w| w.get(index).copied()).unwrap_or(1.0) })
        .collect();
    F3dCurveGeometry::Nurbs { degree: curve.degree() as usize, knots: curve.knots().as_slice().to_vec(), poles }
}

fn uv(p: &cadmpeg_ir::math::Point2) -> [f64; 2] {
    [p.u, p.v]
}

/// The input-topology states a decoded file holds, by the identity an extrude's historical face
/// selection names its own state with.
type InputStates<'a> = HashMap<&'a str, &'a FeatureInputTopology>;

/// The file's features in construction order, each classified.
fn features_of(model: &Model, sketches: &[F3dSketch]) -> Vec<F3dFeature> {
    // The names first: a feature's inputs are other features, and the report names them the way
    // the timeline does.
    let names: HashMap<&str, String> = model.features.iter().map(|feature| (feature.id.as_str(), name_of(feature))).collect();
    // An extrude that ends at a face names that face in the input state of an earlier feature, so
    // the states are looked up by identity.
    let states: InputStates = model.feature_input_topologies.iter().map(|state| (state.id.as_str(), state)).collect();
    let mut features: Vec<F3dFeature> = model
        .features
        .iter()
        .map(|feature| {
            let operation = feature.evaluation.definition().operation();
            let (kind, status) = classify(feature, operation);
            let definition = definition_of(feature, sketches, &states);
            F3dFeature {
                name: name_of(feature),
                ordinal: feature.ordinal,
                kind,
                inputs: feature.dependencies.iter().map(|id| names.get(id.as_str()).cloned().unwrap_or_else(|| id.as_str().to_string())).collect(),
                outputs: feature.evaluation.outputs().iter().map(|id| id.as_str().to_string()).collect(),
                status,
                definition,
            }
        })
        .collect();
    // The neutral model keeps its features in an order of its own; the timeline is the file's
    // construction order, which the ordinal states.
    features.sort_by_key(|feature| feature.ordinal);
    features
}

/// The body a `base_feature` starts its design from, where the file still holds it, as that
/// feature's definition: the body blob's older history state, restated as STEP text.
///
/// A design that starts from a body it did not build states that body as a `base_feature` with no
/// construction recipe, and the neutral model then holds only the state the design ended in. So the
/// body the feature starts from is read from the blob's own history
/// ([`super::f3d_base_feature_state_bodies`]) and never taken to be the state the design ended in:
/// the features after it would build on a body the file does not hold there. Where the history
/// holds no such state, the feature keeps its unsupported status and the timeline says why.
///
/// Only a `base_feature` that is the first thing the design builds has a state before it to read;
/// one anywhere else, and a file that states more than one, keep the reason they were classified
/// with.
fn base_feature_of(timeline: &mut F3dTimeline, bytes: &[u8], file: &str) {
    let candidates: Vec<usize> = timeline
        .features
        .iter()
        .enumerate()
        .filter(|(_, feature)| matches!(feature.kind, F3dFeatureKind::BaseFeature) && matches!(feature.status, F3dFeatureStatus::Unsupported { .. }))
        .map(|(position, _)| position)
        .collect();
    let [position] = candidates.as_slice() else { return };
    let first_built = timeline.features.iter().position(|feature| !matches!(feature.kind, F3dFeatureKind::Sketch));
    if first_built != Some(*position) {
        return;
    }
    let name = timeline.features[*position].name.clone();
    let bodies = match super::f3d_base_feature_state_bodies(bytes, file) {
        Ok(Some(bodies)) => bodies,
        Ok(None) => {
            timeline.warnings.push(format!(
                "{file}: {name}: the body this feature starts from is not a state of the file's body blob that this import reads — a blob the design selects, carrying a history of exactly two states of the same bodies — so the feature keeps no definition"
            ));
            return;
        }
        Err(why) => {
            timeline.warnings.push(format!("{file}: {name}: {why}"));
            return;
        }
    };
    // The bodies as the STEP writer takes them: a body of a history state has no name of its own,
    // which the writer states as `body <n>`.
    let mut named: Vec<(&str, &super::brep::Body)> = Vec::with_capacity(bodies.len());
    for converted in &bodies {
        named.push(("", &converted.body));
    }
    // The title the writer states in the STEP header is the file's name, never the path it was
    // read from: a design must not carry the reader's own directories.
    let title = super::file_name(file);
    let step = match super::step_out::bodies_to_step(&named, title) {
        Ok((step, omitted)) => {
            // The writer says what it left out — a face with no STEP surface, an edge with no exact
            // curve. The rebuild's own check then refuses a base that is not the file's body; saying
            // it here names the feature it belongs to.
            timeline.warnings.extend(omitted.into_iter().map(|warning| format!("{file}: {name}: {warning}")));
            step
        }
        Err(why) => {
            timeline.warnings.push(format!(
                "{file}: {name}: the body this feature starts from does not restate as STEP ({why}), so the feature keeps no definition"
            ));
            return;
        }
    };
    let feature = &mut timeline.features[*position];
    feature.kind = F3dFeatureKind::BaseFeature;
    feature.status = F3dFeatureStatus::Decoded;
    feature.definition = F3dFeatureDefinition::BaseFeature(F3dBaseFeature { step: step.into() });
}

/// What a feature builds, where this import has a neutral definition for its family.
fn definition_of(feature: &Feature, sketches: &[F3dSketch], states: &InputStates) -> F3dFeatureDefinition {
    match feature.evaluation.definition().operation() {
        FeatureOperation::Sketch { sketch } => match sketch.id() {
            Some(id) => F3dFeatureDefinition::Sketch { sketch: id.as_str().to_string() },
            None => F3dFeatureDefinition::None,
        },
        FeatureOperation::Extrude { profile, direction, extent, op, .. } => match extrude_of(profile, direction, extent, op, sketches, states) {
            Some(extrude) => F3dFeatureDefinition::Extrude(extrude),
            None => F3dFeatureDefinition::None,
        },
        FeatureOperation::Revolve { construction, op } => revolved_of(construction, op, sketches),
        FeatureOperation::Fillet { groups } => filleted_of(groups, states),
        FeatureOperation::Hole { profile, profile_filter, direction, placements, shape, extent, bottom, taper_angle, .. } => {
            let mut hole = hole_of(HoleStated {
                profile: profile.as_ref(),
                profile_filter: *profile_filter,
                direction: direction.as_ref(),
                placements: placements.as_deref(),
                shape,
                extent: extent.as_ref(),
                bottom: *bottom,
                taper_angle: *taper_angle,
            });
            hole.thread_candidates = thread_candidates_of(feature);
            F3dFeatureDefinition::Hole(hole)
        }
        _ => F3dFeatureDefinition::None,
    }
}

/// The operands a hole states, as one group: what [`hole_of`] restates from them.
struct HoleStated<'a> {
    profile: Option<&'a PlanarProfileRef>,
    profile_filter: Option<HoleProfileFilter>,
    direction: Option<&'a FeatureDirection3>,
    placements: Option<&'a [HolePlacement]>,
    shape: &'a HoleShape,
    extent: Option<&'a LinearTermination>,
    bottom: Option<HoleBottom>,
    taper_angle: Option<InteriorAngle>,
}

/// A hole as the file states it, restated where the file expresses it and named with the reason
/// where it does not.
///
/// Nothing is filled in: a hole whose extent the file leaves unresolved is never taken for a
/// through-all one, and a placement, a point or a diameter the file does not state is not guessed.
/// Each part that is not restated carries its own reason, so a rebuild can name what stopped it.
fn hole_of(stated: HoleStated<'_>) -> F3dHole {
    let sketch = stated.profile.and_then(planar_sketch).map_or_else(String::new, |sketch| sketch.as_str().to_string());
    let placement = match stated.placements {
        Some([HolePlacement::Directed { position, direction }]) => {
            let (at, vector) = (position.get(), direction.get());
            let length = vector.dot(vector).sqrt();
            if !(length > 0.0) {
                F3dHolePlacement::Unresolved { reason: "its drilling direction has no length".to_string() }
            } else {
                let unit = [vector.x / length, vector.y / length, vector.z / length];
                match stated.direction {
                    Some(stated) if !agrees(unit, stated) => {
                        F3dHolePlacement::Unresolved { reason: "its drilling direction is not the one its placement states".to_string() }
                    }
                    _ => F3dHolePlacement::Directed { position: [at.x, at.y, at.z], direction: unit },
                }
            }
        }
        Some([HolePlacement::Axis { .. }]) => {
            F3dHolePlacement::Unresolved { reason: "it is placed on an axis read from the bodies, not on a directed placement".to_string() }
        }
        Some(placements) => F3dHolePlacement::Unresolved { reason: format!("it states {} placements", placements.len()) },
        None => F3dHolePlacement::Unresolved { reason: "it states no placement".to_string() },
    };
    let points = match (stated.profile_filter, stated.profile) {
        (Some(HoleProfileFilter::Points), Some(PlanarProfileRef::SketchEntities { entities, .. })) => {
            F3dHolePoints::Points(entities.as_slice().iter().map(|entity| entity.as_str().to_string()).collect())
        }
        // A hole the file places on a point of a face states no sketch and no profile to filter: its
        // position and direction are the directed placement's own.
        (None, None) if matches!(placement, F3dHolePlacement::Directed { .. }) => F3dHolePoints::AtPlacement,
        (filter, profile) => F3dHolePoints::Unresolved {
            reason: format!(
                "its locations are taken from {} of {}, not from the points of a sketch's entities",
                filter.map_or_else(|| "a selection".to_string(), |filter| format!("a {} selection", hole_filter_form(&filter))),
                profile.map_or_else(|| "no profile".to_string(), |profile| format!("a {} profile", planar_form(profile))),
            ),
        },
    };
    // A tapered bore is not the cylinder this rebuild cuts, so its extent is not restated for it.
    let termination = match stated.taper_angle {
        Some(taper) => F3dHoleTermination::Unresolved { reason: format!("its bore is tapered {}", degrees(taper)) },
        None => match stated.extent {
            Some(LinearTermination::ThroughAll {}) => F3dHoleTermination::ThroughAll,
            Some(LinearTermination::Blind { length }) => F3dHoleTermination::Blind { distance: length.get() },
            Some(extent) => F3dHoleTermination::Unresolved { reason: format!("its extent is {}", termination_form(extent)) },
            None => F3dHoleTermination::Unresolved { reason: "it states no extent".to_string() },
        },
    };
    let kind = match stated.shape.exit_kind().as_ref() {
        Some(exit) => F3dHoleKind::Unresolved { reason: format!("its exit is a {} treatment", hole_kind_form(exit)) },
        None => match stated.shape.construction() {
            HoleConstruction::Form { kind: HoleKind::Simple, .. } => F3dHoleKind::Simple,
            HoleConstruction::Form { kind: HoleKind::SimpleDrilled { drill_point_angle }, .. } => {
                F3dHoleKind::Drilled { tip_angle: drill_point_angle.get().to_degrees() }
            }
            HoleConstruction::Form { kind, .. } => F3dHoleKind::Unresolved { reason: format!("its entry is a {} hole", hole_kind_form(kind)) },
            HoleConstruction::NativeThread { .. } => F3dHoleKind::Unresolved { reason: NATIVE_THREAD.to_string() },
        },
    };
    // The file states the blind end twice, by the entry's drill angle and by the bottom's own: the
    // rebuild cuts one cone, so the two have to be the same end of the same hole.
    let kind = match (&kind, stated.bottom) {
        (F3dHoleKind::Unresolved { .. }, _) => kind,
        (F3dHoleKind::Drilled { tip_angle }, Some(HoleBottom::Angled { included_angle, depth_to_tip: false })) => {
            if (tip_angle - included_angle.get().to_degrees()).abs() <= 1e-9 {
                kind
            } else {
                F3dHoleKind::Unresolved {
                    reason: format!("its blind end is a {} drill point where its entry states a {:.3}° one", degrees(included_angle), tip_angle),
                }
            }
        }
        (F3dHoleKind::Drilled { tip_angle }, Some(HoleBottom::Angled { included_angle, depth_to_tip: true })) => F3dHoleKind::Unresolved {
            reason: format!("its blind depth is measured to the {} drill point's tip, not its {:.3}°", degrees(included_angle), tip_angle),
        },
        (_, Some(HoleBottom::Angled { included_angle, .. })) => {
            F3dHoleKind::Unresolved { reason: format!("its blind end is a {} drill point where its bore is plain", degrees(included_angle)) }
        }
        (_, Some(HoleBottom::Flat)) => F3dHoleKind::Unresolved { reason: "its blind end is flat".to_string() },
        (_, None) => kind,
    };
    let thread = match stated.shape.construction() {
        HoleConstruction::Form { specification: None, .. } => F3dThreadSel::None,
        HoleConstruction::Form { specification: Some(specification), .. } => thread_of(specification),
        HoleConstruction::NativeThread { .. } => F3dThreadSel::Unresolved { reason: NATIVE_THREAD.to_string() },
    };
    F3dHole {
        sketch,
        points,
        termination,
        diameter: stated.shape.diameter().map(PositiveLength::get),
        kind,
        placement,
        thread_candidates: Vec::new(),
        thread,
    }
}

/// The thread a hole's standard specification states, where it states one this rebuild can make: a
/// named designation, and a depth it measures along the bore. A clearance sizing that models no
/// geometry is no thread at all; every other specification is named by what it does not state.
fn thread_of(specification: &HoleSpecification) -> F3dThreadSel {
    match specification {
        HoleSpecification::Threaded { designation, class, modeled, hand, depth, .. } => {
            let Some(designation) = designation.as_deref().map(str::trim).filter(|designation| !designation.is_empty()) else {
                return F3dThreadSel::Unresolved { reason: "its thread states no designation".to_string() };
            };
            let depth = match depth {
                HoleThreadDepth::HoleDepth => None,
                HoleThreadDepth::Blind { depth } => Some(depth.get()),
                // A tapped standard's thread stops a runout short of the bore's bottom, which is not
                // the whole length this rebuild states.
                HoleThreadDepth::TappedStandard => {
                    return F3dThreadSel::Unresolved { reason: "its thread depth follows the tapped standard's runout".to_string() };
                }
            };
            F3dThreadSel::Threaded(F3dThread {
                designation: designation.to_string(),
                class: class.clone(),
                modeled: *modeled,
                hand: thread_hand(*hand),
                depth,
            })
        }
        HoleSpecification::Clearance { modeled: false, clearance, .. } if clearance.is_none_or(|clearance| clearance.get() == 0.0) => {
            F3dThreadSel::None
        }
        HoleSpecification::Clearance { .. } => F3dThreadSel::Unresolved { reason: "its clearance-sized bore is modeled as geometry".to_string() },
    }
}

/// The threads the codec states beside a hole, as that hole's source properties carry them: the
/// `Thread` scope this reads is outside the file's ordinal list, so the hole is where the file's
/// thread is read.
fn thread_candidates_of(feature: &Feature) -> Vec<ThreadCandidate> {
    let stated = |index: usize, field: &str| {
        let key = format!("thread:{index}:{field}");
        feature.source_properties.iter().find(|(property, _)| property.as_str() == key).map(|(_, value)| value.clone())
    };
    let mut candidates = Vec::new();
    let mut index = 0;
    while let Some(designation) = stated(index, "designation") {
        candidates.push(ThreadCandidate {
            designation,
            class: stated(index, "class"),
            depth: stated(index, "depth").and_then(|depth| depth.parse().ok()),
            modeled: stated(index, "modeled").is_some_and(|modeled| modeled == "true"),
        });
        index = index.saturating_add(1);
    }
    candidates
}

/// A fillet's edges, radii and law, where the file states them as this rebuild can make: one group
/// of edges located by a point each in an input state, and one constant radius or chord for all of
/// them.
///
/// The group's tangency weight is what makes the file's round wider than a circular arc of its
/// stated size: no weight, or one, is the plain round this rebuild makes. Any other weight is a law
/// this import has no neutral form for, and the reason names it.
fn filleted_of(groups: &NonEmptyMembers<FilletGroup>, states: &InputStates) -> F3dFeatureDefinition {
    let [group] = groups.as_slice() else {
        return F3dFeatureDefinition::Fillet(unresolved_fillet(format!("it rounds its edges in {} groups", groups.as_slice().len())));
    };
    if let Some(weight) = group.tangency_weight
        && weight.get() != 1.0
    {
        return F3dFeatureDefinition::Fillet(unresolved_fillet(format!("its tangency weight {} is not one this rebuild states", weight.get())));
    }
    let (style, radius) = match &group.radius {
        RadiusSpec::Constant { radius } => (F3dFilletStyle::Constant, radius.get()),
        RadiusSpec::Chordal { chord_length } => (F3dFilletStyle::Chord, chord_length.get()),
        other => return F3dFeatureDefinition::Fillet(unresolved_fillet(format!("its radius is {}", radius_form(other)))),
    };
    let points = match fillet_points_of(&group.edges, states) {
        Ok(points) => points,
        Err(reason) => return F3dFeatureDefinition::Fillet(unresolved_fillet(reason)),
    };
    let radii = vec![radius; points.len()];
    F3dFeatureDefinition::Fillet(F3dFillet { edges: F3dEdgeSel::Points(points), radii, style })
}

/// The point that locates each of a fillet's edges, in the state the selection names, or why this
/// import cannot state them.
///
/// As for an extrude's face, the neutral model carries no edge geometry: an edge is an identity in
/// one earlier feature's input state, and that state samples each edge's interior in model space.
fn fillet_points_of(edges: &EdgeSelection, states: &InputStates) -> Result<Vec<[f64; 3]>, String> {
    let (state, edges) = match edges {
        EdgeSelection::Historical { state, edges, .. } => (state, edges.as_slice()),
        // A partial selection rounds the edges it resolved only, unless the ones it did not resolve
        // are left out of the round, which would round other edges than the file does.
        EdgeSelection::HistoricalPartial { state, edges, unresolved, .. } => {
            if !unresolved.as_slice().is_empty() {
                return Err(format!("{} of its edges are stated as native references, not historical ones", unresolved.as_slice().len()));
            }
            (state, edges.as_slice())
        }
        other => return Err(format!("its edges are stated as {}", edge_form(other))),
    };
    let state = states.get(state.as_str()).ok_or_else(|| "its edges name a state this file does not hold".to_string())?;
    edges
        .iter()
        .map(|edge| {
            let geometry = state
                .edge_geometry
                .iter()
                .find(|geometry| &geometry.edge == edge)
                .ok_or_else(|| format!("its edge {} has no sampled point", edge.as_str()))?;
            let interior = geometry.interior.get();
            Ok([interior.x, interior.y, interior.z])
        })
        .collect()
}

/// A fillet whose edges, radius or law this import cannot restate: the edges are
/// [`F3dEdgeSel::Unresolved`], and the reason says what was not mapped.
fn unresolved_fillet(reason: String) -> F3dFillet {
    F3dFillet { edges: F3dEdgeSel::Unresolved { reason }, radii: Vec::new(), style: F3dFilletStyle::Constant }
}

/// An extrude's profile, where its side ends, its direction and its operation, where they state one
/// this rebuild can make: a profile by the sketch's own profile positions, one side that ends on a
/// blind distance or at a face of an earlier feature, and a known operation. Anything else is
/// `None`, and the rebuild then leaves the whole history to the import.
fn extrude_of(
    profile: &ProfileRef,
    direction: &ExtrudeDirection,
    extent: &ExtrudeExtent,
    op: &BooleanOp,
    sketches: &[F3dSketch],
    states: &InputStates,
) -> Option<F3dExtrude> {
    let holes = stated_holes(profile);
    let (sketch, profile) = match profile_selection(profile, sketches) {
        Ok(selection) => selection,
        Err((reason, sketch)) => return Some(unresolved_extrude(reason, sketch)),
    };
    let reversed = match direction {
        ExtrudeDirection::ProfileNormal {} => false,
        ExtrudeDirection::ReversedProfileNormal {} => true,
        other => return Some(unresolved_extrude(format!("its direction is {}", direction_form(other)), sketch)),
    };
    let ExtrudeExtent::OneSided { side } = extent else {
        return Some(unresolved_extrude("it travels on two sides, or symmetrically".to_string(), sketch));
    };
    let termination = match &side.termination {
        LinearTermination::Blind { length } => F3dTermination::Blind { distance: length.get() },
        LinearTermination::ToFace { face, offset } => match to_face_of(face, states) {
            Ok(point) => F3dTermination::ToFace { point, offset: offset.map(Length::get) },
            Err(reason) => return Some(unresolved_extrude(reason, sketch)),
        },
        _ => return Some(unresolved_extrude("its side does not end at a blind distance".to_string(), sketch)),
    };
    let operation = match operation_form(op) {
        Some(operation) => operation,
        None => return Some(unresolved_extrude("its operation is unresolved".to_string(), sketch)),
    };
    Some(F3dExtrude { sketch, profile, termination, holes, reversed, operation })
}

/// How many holes the file states in the regions an extrude sweeps: a region it states as a whole
/// loop carries its hole loops, and a trimmed region carries its hole rings. A selection that states
/// no region says nothing about holes.
fn stated_holes(profile: &ProfileRef) -> usize {
    let ProfileRef::Planar(PlanarProfileRef::SketchRegions { regions, .. }) = profile else { return 0 };
    regions
        .as_slice()
        .iter()
        .map(|region| match region {
            SketchProfileRegion::Loops { loops } => loops.holes().len(),
            SketchProfileRegion::Trimmed { hole_boundaries, .. } => hole_boundaries.len(),
        })
        .sum()
}

/// The point that locates the face an extrude ends at, or why this import cannot state it.
///
/// The neutral model carries no face geometry: a face is an identity in one earlier feature's input
/// state, and that state samples its edges, each with the faces that use it. The point is the
/// interior of the first such edge in the state's own order, which is a point on the face.
fn to_face_of(face: &FaceSelection, states: &InputStates) -> Result<[f64; 3], String> {
    let FaceSelection::Historical { state, faces, .. } = face else {
        return Err(format!("its To face is stated as {}", face_form(face)));
    };
    let [target] = faces.as_slice() else {
        return Err(format!("its To face is a selection of {} historical faces", faces.len()));
    };
    let state = states.get(state.as_str()).ok_or_else(|| "its To face names a state this file does not hold".to_string())?;
    let geometry = state
        .edge_geometry
        .iter()
        .find(|geometry| geometry.faces.iter().any(|used| used == target))
        .ok_or_else(|| "its To face has no sampled edge to locate it".to_string())?;
    let interior = geometry.interior.get();
    Ok([interior.x, interior.y, interior.z])
}

/// A revolve's profile, angle, axis and operation, where they state one this rebuild can make: a
/// profile it can select, a full turn, an axis the decode placed in model space, and a known
/// operation.
///
/// A turn short of a full one is not rebuilt: the file turns the profile right-handed about the axis
/// it states, and a profile swept on one side of its sketch does not say which of those sides it
/// lands on here, so a partial turn would be a guess. A full turn lands on both, so the sense it
/// turns in makes no difference to the body.
fn revolved_of(construction: &RevolveConstruction, op: &BooleanOp, sketches: &[F3dSketch]) -> F3dFeatureDefinition {
    let RevolveConstruction::Resolved { profile, axis, extent, solid, .. } = construction else {
        return F3dFeatureDefinition::Revolve(unresolved_revolve("its profile or axis could not be read".to_string(), String::new()));
    };
    if *solid == Some(false) {
        return F3dFeatureDefinition::Revolve(unresolved_revolve("it turns a surface rather than a solid".to_string(), String::new()));
    }
    // The file states a revolve's profile as a planar selection already; the restatement is shared
    // with the extrude, which takes a whole profile reference.
    let (sketch, profile) = match profile_selection(&ProfileRef::Planar(profile.clone()), sketches) {
        Ok(selection) => selection,
        Err((reason, sketch)) => return F3dFeatureDefinition::Revolve(unresolved_revolve(reason, sketch)),
    };
    let RevolveExtent::OneSided { termination } = extent else {
        return F3dFeatureDefinition::Revolve(unresolved_revolve("it turns on two sides, or symmetrically".to_string(), sketch));
    };
    let AngularTermination::Angle { angle } = termination else {
        return F3dFeatureDefinition::Revolve(unresolved_revolve("its side does not end at an angle".to_string(), sketch));
    };
    let angle = angle.get();
    if (angle - std::f64::consts::TAU).abs() > 1e-9 {
        let reason = format!("it turns {:.3}°, and a turn short of a full one lands on a side this import has not restated", angle.to_degrees());
        return F3dFeatureDefinition::Revolve(unresolved_revolve(reason, sketch));
    }
    let Some(operation) = operation_form(op) else {
        return F3dFeatureDefinition::Revolve(unresolved_revolve("its operation is unresolved".to_string(), sketch));
    };
    let origin = axis.origin.get();
    let direction = axis.direction.get();
    let length = direction.dot(direction).sqrt();
    let axis_origin = [origin.x, origin.y, origin.z];
    let axis_direction = [direction.x / length, direction.y / length, direction.z / length];
    F3dFeatureDefinition::Revolve(F3dRevolve { sketch, profile, angle, axis_origin, axis_direction, operation })
}

/// The operation a feature combines its body with, `None` where the decode did not resolve it.
fn operation_form(op: &BooleanOp) -> Option<F3dOperation> {
    match op {
        BooleanOp::NewBody => Some(F3dOperation::NewBody),
        BooleanOp::Join => Some(F3dOperation::Join),
        BooleanOp::Cut => Some(F3dOperation::Cut),
        BooleanOp::Intersect => Some(F3dOperation::Intersect),
        BooleanOp::Unresolved => None,
    }
}

/// The sketch an extrude's profile names, for every planar form that carries one.
fn profile_sketch(profile: &ProfileRef) -> Option<&SketchId> {
    match profile {
        ProfileRef::Planar(planar) => planar_sketch(planar),
        _ => None,
    }
}

/// The sketch a planar profile names, for every planar form that carries one.
fn planar_sketch(profile: &PlanarProfileRef) -> Option<&SketchId> {
    match profile {
        PlanarProfileRef::Sketch(sketch)
        | PlanarProfileRef::SketchProfiles { sketch, .. }
        | PlanarProfileRef::SketchRegions { sketch, .. }
        | PlanarProfileRef::SketchEntities { sketch, .. }
        | PlanarProfileRef::SketchSelection { sketch, .. } => Some(sketch),
        _ => None,
    }
}

/// The sketch and profile an extrude sweeps, or why this import cannot restate the profile. The
/// sketch id is kept even when the profile is not: the refusal then names the profile, not a sketch
/// it never looked up.
///
/// A region the file states as a boundary is stated by the curves its ring runs on and the side of
/// each the region lies on: two regions the same curves bound are told apart by those sides.
fn profile_selection(profile: &ProfileRef, sketches: &[F3dSketch]) -> Result<(String, F3dProfileSel), (String, String)> {
    let sketch = profile_sketch(profile).map(|sketch| sketch.as_str().to_string()).unwrap_or_default();
    let source = sketches.iter().find(|candidate| candidate.id == sketch);
    match profile {
        ProfileRef::Planar(PlanarProfileRef::Sketch(_)) => Ok((sketch, F3dProfileSel::All)),
        ProfileRef::Planar(PlanarProfileRef::SketchProfiles { profiles, .. }) => Ok((sketch, F3dProfileSel::Indices(profiles.as_slice().to_vec()))),
        ProfileRef::Planar(PlanarProfileRef::SketchRegions { regions, .. }) => {
            let mut indices = Vec::new();
            let mut loops: Vec<Vec<String>> = Vec::new();
            let mut sides: Vec<Vec<F3dSidedCurve>> = Vec::new();
            for region in regions.as_slice() {
                match region {
                    SketchProfileRegion::Loops { loops: whole } => indices.push(whole.outer()),
                    // A hole boundary is no profile of its own: the rebuild finds it inside the
                    // outer loop it is cut from.
                    SketchProfileRegion::Trimmed { outer_boundary, .. } => {
                        let (curves, loop_sides) = trimmed_loop(outer_boundary.as_slice(), source);
                        loops.push(curves);
                        sides.push(loop_sides);
                    }
                }
            }
            match (indices.is_empty(), loops.is_empty()) {
                (false, true) => Ok((sketch, F3dProfileSel::Indices(indices))),
                (true, false) => Ok((sketch, F3dProfileSel::Curves { loops, sides })),
                // A selection holding both kinds is stated by neither: refuse it rather than sweep
                // one kind of region and drop the other.
                _ => Err(("its profile mixes whole-loop and trimmed sketch regions".to_string(), sketch)),
            }
        }
        other => Err((format!("its profile is {}", profile_form(other)), sketch)),
    }
}

/// A trimmed region's outer ring as the rebuild states a profile: the entities the ring runs on,
/// each once in the order it is met, and the side of each the region lies on.
///
/// The sides are empty when the ring cannot be read — a curve this import does not draw, an ellipse
/// or a spline, a ring that encloses nothing — which leaves the profile stated by its curves alone,
/// exactly as a region whose sides say nothing. A curve listed twice says nothing more than once,
/// and a ring that runs along the same curve on one side and on the other lies on both.
fn trimmed_loop(boundary: &[SketchProfileBoundaryUse], source: Option<&F3dSketch>) -> (Vec<String>, Vec<F3dSidedCurve>) {
    let mut curves: Vec<String> = Vec::with_capacity(boundary.len());
    for used in boundary {
        let entity = used.entity.as_str().to_string();
        if !curves.contains(&entity) {
            curves.push(entity);
        }
    }
    let Some(source) = source else { return (curves, Vec::new()) };
    // The ring's points and, per piece, the two sides of its curve it can lie on.
    let mut ring: Vec<[f64; 2]> = Vec::new();
    let mut pieces: Vec<(&str, bool, F3dCurveSide, F3dCurveSide)> = Vec::with_capacity(boundary.len());
    for used in boundary {
        let Some(curve) = source.curves.iter().find(|curve| curve.id == used.entity.as_str()) else { return (curves, Vec::new()) };
        let Some(geometry) = curve.geometry.as_ref() else { return (curves, Vec::new()) };
        let Some((towards, away)) = sides_beside(geometry) else { return (curves, Vec::new()) };
        let [from, to] = used.parameter_range.endpoints();
        let Some(points) = piece_samples(geometry, from, to, used.reversed) else { return (curves, Vec::new()) };
        ring.extend(points);
        pieces.push((used.entity.as_str(), used.reversed, towards, away));
    }
    let area = signed_area(&ring);
    // A ring that encloses nothing states no side: there is no region to lie beside its curves.
    if ring.len() < 3 || area.abs() < 1e-9 {
        return (curves, Vec::new());
    }
    let counter_clockwise = area > 0.0;
    let mut sides: Vec<F3dSidedCurve> = Vec::with_capacity(pieces.len());
    for (curve, reversed, towards, away) in pieces {
        // The region lies on the left of a ring that runs counter-clockwise and on the right of one
        // that runs clockwise; that is the curve's own left or inside when the ring runs along it
        // as it is stored, and the other side when it runs against it.
        let side = if counter_clockwise == !reversed { towards } else { away };
        add_side(&mut sides, curve, side);
    }
    (curves, sides)
}

/// The two sides a region can lie on beside one curve: left and right of a line, inside and outside
/// a circle or an arc, `towards` naming the side a ring that runs along the curve turns its region
/// to. `None` for a curve whose side this import does not state.
fn sides_beside(geometry: &F3dCurveGeometry) -> Option<(F3dCurveSide, F3dCurveSide)> {
    match geometry {
        F3dCurveGeometry::Line { .. } => Some((F3dCurveSide::Left, F3dCurveSide::Right)),
        F3dCurveGeometry::Circle { .. } | F3dCurveGeometry::Arc { .. } => Some((F3dCurveSide::Inside, F3dCurveSide::Outside)),
        _ => None,
    }
}

/// Record that the region lies on `side` of `curve`: a curve the ring runs along once is named once,
/// and one it runs along on either side is named on both.
fn add_side(sides: &mut Vec<F3dSidedCurve>, curve: &str, side: F3dCurveSide) {
    if let Some(named) = sides.iter_mut().find(|named| named.curve == curve) {
        if named.side != side {
            named.side = F3dCurveSide::Both;
        }
        return;
    }
    sides.push(F3dSidedCurve { curve: curve.to_string(), side });
}

/// An extrude whose profile or extent this import cannot restate: the sketch it names is kept, the
/// profile is [`F3dProfileSel::Unresolved`], and the reason says what was not mapped.
fn unresolved_extrude(reason: String, sketch: String) -> F3dExtrude {
    F3dExtrude {
        sketch,
        profile: F3dProfileSel::Unresolved { reason },
        termination: F3dTermination::Blind { distance: 0.0 },
        holes: 0,
        reversed: false,
        operation: F3dOperation::NewBody,
    }
}

/// A revolve whose profile, extent or operation this import cannot restate: the sketch it names is
/// kept where the file said which one, the profile is [`F3dProfileSel::Unresolved`], and the reason
/// says what was not mapped.
fn unresolved_revolve(reason: String, sketch: String) -> F3dRevolve {
    F3dRevolve {
        sketch,
        profile: F3dProfileSel::Unresolved { reason },
        angle: 0.0,
        axis_origin: [0.0; 3],
        axis_direction: [0.0, 0.0, 1.0],
        operation: F3dOperation::NewBody,
    }
}

/// The wire name of a profile reference, for a reason line.
fn profile_form(profile: &ProfileRef) -> String {
    let form = serde_json::to_value(profile).ok();
    let kind = form.as_ref().and_then(|value| value.get("kind")).and_then(|kind| kind.as_str()).unwrap_or("unread");
    kind.replace('_', " ")
}

/// The wire name of a direction, for a reason line.
fn direction_form(direction: &ExtrudeDirection) -> String {
    let form = serde_json::to_value(direction).ok();
    let kind = form.as_ref().and_then(|value| value.get("kind")).and_then(|kind| kind.as_str()).unwrap_or("unread");
    kind.replace('_', " ")
}

/// The wire name of a face selection, for a reason line.
fn face_form(face: &FaceSelection) -> String {
    let form = serde_json::to_value(face).ok();
    let kind = form.as_ref().and_then(|value| value.get("kind")).and_then(|kind| kind.as_str()).unwrap_or("unread");
    kind.replace('_', " ")
}

/// The wire name of an edge selection, for a reason line.
fn edge_form(edges: &EdgeSelection) -> String {
    let form = serde_json::to_value(edges).ok();
    let kind = form.as_ref().and_then(|value| value.get("kind")).and_then(|kind| kind.as_str()).unwrap_or("unread");
    kind.replace('_', " ")
}

/// The wire name of a radius law, for a reason line.
fn radius_form(radius: &RadiusSpec) -> String {
    let form = serde_json::to_value(radius).ok();
    let kind = form.as_ref().and_then(|value| value.get("kind")).and_then(|kind| kind.as_str()).unwrap_or("unread");
    kind.replace('_', " ")
}

/// The wire name of a planar profile's own form, for a reason line.
fn planar_form(profile: &PlanarProfileRef) -> String {
    let form = serde_json::to_value(profile).ok();
    let kind = form.as_ref().and_then(|value| value.get("kind")).and_then(|kind| kind.as_str()).unwrap_or("unread");
    kind.replace('_', " ")
}

/// The wire name of a hole's location filter, for a reason line.
fn hole_filter_form(filter: &HoleProfileFilter) -> String {
    let form = serde_json::to_value(filter).ok();
    form.as_ref().and_then(serde_json::Value::as_str).map(|kind| kind.replace('_', " ")).unwrap_or_else(|| "unread".to_string())
}

/// The wire name of a termination law, for a reason line.
fn termination_form(termination: &LinearTermination) -> String {
    let form = serde_json::to_value(termination).ok();
    let kind = form.as_ref().and_then(|value| value.get("kind")).and_then(|kind| kind.as_str()).unwrap_or("unread");
    kind.replace('_', " ")
}

/// The wire name of a hole's entry or exit treatment, for a reason line.
fn hole_kind_form(kind: &HoleKind) -> String {
    let form = serde_json::to_value(kind).ok();
    let kind = form.as_ref().and_then(|value| value.get("kind")).and_then(|kind| kind.as_str()).unwrap_or("unread");
    kind.replace('_', " ")
}

/// An interior angle as the degrees a reason line reads.
fn degrees(angle: InteriorAngle) -> String {
    format!("{:.3}°", angle.get().to_degrees())
}

/// Whether a unit drilling direction is the one the file also states, to within rounding.
fn agrees(unit: [f64; 3], stated: &FeatureDirection3) -> bool {
    let stated = stated.get();
    (unit[0] * stated.x + unit[1] * stated.y + unit[2] * stated.z - 1.0).abs() <= 1e-9
}

fn thread_hand(hand: ThreadHand) -> F3dThreadHand {
    match hand {
        ThreadHand::Right => F3dThreadHand::Right,
        ThreadHand::Left => F3dThreadHand::Left,
    }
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
            definition: F3dFeatureDefinition::None,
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
        // The body a base feature starts from is a history state of the file's body blob, which
        // only the import can read ([`base_feature_of`]): until it does, there is no definition.
        F3dFeatureKind::BaseFeature => {
            F3dFeatureStatus::Unsupported { reason: "the body it starts from is a history state of the file's body blob".to_string() }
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
        FeatureOperation::Hole { .. } => F3dFeatureKind::Hole,
        FeatureOperation::Chamfer { .. } => F3dFeatureKind::Chamfer,
        FeatureOperation::Shell { .. } => F3dFeatureKind::Shell,
        FeatureOperation::Draft { .. } => F3dFeatureKind::Draft,
        FeatureOperation::Combine { .. } => F3dFeatureKind::Combine,
        FeatureOperation::BaseFeature { .. } => F3dFeatureKind::BaseFeature,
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

#[cfg(test)]
mod tests {
    use super::*;
    use cadmpeg_core::text::NonBlankString;
    use cadmpeg_ir::features::{FeatureDirection3, FinitePoint3, RevolutionAxis, SelectionMembers, SketchProfileRegions};
    use cadmpeg_ir::geometry::DirectedParameterRange;
    use cadmpeg_ir::math::Vector3;
    use cadmpeg_ir::scalar::{FiniteReal, NonZeroLength, PositiveAngle};
    use cadmpeg_ir::sketches::SketchEntityId;

    /// A revolve about the model's `Z` axis, turning `angle` radians from its sketch.
    fn revolve_about_z(angle: f64) -> RevolveConstruction {
        RevolveConstruction::Resolved {
            profile: PlanarProfileRef::Sketch(SketchId::mint("synthetic:test:sketch#revolve").expect("a valid sketch id")),
            axis: RevolutionAxis {
                origin: cadmpeg_ir::features::FinitePoint3::ZERO,
                direction: FeatureDirection3::new(Vector3::new(0.0, 0.0, 1.0)).expect("a direction"),
                reference: None,
            },
            extent: RevolveExtent::OneSided {
                termination: AngularTermination::Angle { angle: PositiveAngle::new(angle).expect("a positive angle") },
            },
            solid: Some(true),
            face_maker: None,
            fuse_order: None,
            allow_multi_profile_faces: None,
        }
    }

    /// A revolve states the axis the file placed and its angle; a turn short of a full one is
    /// refused by name, because the side it sweeps is the file's own convention and not restated.
    #[test]
    fn a_revolve_states_the_files_axis_and_only_a_full_turn() {
        let F3dFeatureDefinition::Revolve(revolve) = revolved_of(&revolve_about_z(std::f64::consts::TAU), &BooleanOp::NewBody, &[]) else {
            panic!("a full turn about a placed axis is a revolve this import makes")
        };
        assert_eq!(revolve.sketch, "synthetic:test:sketch#revolve");
        assert_eq!(revolve.profile, F3dProfileSel::All);
        assert_eq!(revolve.angle, std::f64::consts::TAU);
        assert_eq!(revolve.axis_origin, [0.0; 3]);
        assert_eq!(revolve.axis_direction, [0.0, 0.0, 1.0]);
        assert_eq!(revolve.operation, F3dOperation::NewBody);

        let F3dFeatureDefinition::Revolve(partial) = revolved_of(&revolve_about_z(std::f64::consts::FRAC_PI_2), &BooleanOp::NewBody, &[]) else {
            panic!("a short turn is stated, so the refusal names it")
        };
        let F3dProfileSel::Unresolved { reason } = &partial.profile else { panic!("a short turn states no profile to turn") };
        assert!(reason.contains("90.000°") && reason.contains("full one"), "{reason}");
    }

    /// A region-built profile keeps the sketch it names and becomes the loop positions the rebuild
    /// already sweeps by: the sketch is not thrown away when the profile is a region selection.
    #[test]
    fn a_region_profile_keeps_its_sketch_and_loop_indices() {
        let sketch = SketchId::mint("synthetic:test:sketch#regions").expect("a valid sketch id");
        let region = SketchProfileRegion::loops(0, Vec::new()).expect("an outer loop");
        let regions = SketchProfileRegions::try_from(vec![region]).expect("one region");
        let profile = ProfileRef::Planar(PlanarProfileRef::SketchRegions { sketch: sketch.clone(), regions });
        let (id, selection) = profile_selection(&profile, &[]).expect("a whole-loop region is restated");
        assert_eq!(id, sketch.as_str());
        assert_eq!(selection, F3dProfileSel::Indices(vec![0]));
        assert_eq!(profile_sketch(&profile), Some(&sketch));
    }

    /// One directed use of a sketch entity in a boundary, over a parameter range of its own.
    fn boundary(entity: &str, from: f64, to: f64) -> SketchProfileBoundaryUse {
        SketchProfileBoundaryUse {
            entity: SketchEntityId::mint(format!("synthetic:test:entity#{entity}")).expect("a valid entity id"),
            parameter_range: DirectedParameterRange::new([from, to]).expect("a directed range"),
            reversed: false,
        }
    }

    /// The sketch the boundaries below name: a line along `y = 0` from `(-1, 0)` to `(1, 0)`, and
    /// the unit circle about the origin, counter-clockwise from angle zero.
    fn sided_sketch() -> F3dSketch {
        let curve =
            |id: &str, kind, geometry| F3dCurve { id: format!("synthetic:test:entity#{id}"), kind, construction: false, geometry: Some(geometry) };
        F3dSketch {
            id: "synthetic:test:sketch#trimmed".to_string(),
            name: "Sketch 1".to_string(),
            plane: None,
            curves: vec![
                curve("e1", F3dCurveKind::Line, F3dCurveGeometry::Line { start: [-1.0, 0.0], end: [1.0, 0.0] }),
                curve("e2", F3dCurveKind::Circle, F3dCurveGeometry::Circle { center: [0.0, 0.0], radius: 1.0 }),
            ],
            profiles: Vec::new(),
            constraints: Vec::new(),
            profile_count: 0,
        }
    }

    /// The lower half of the unit circle as a trimmed region: the line across it and the arc that
    /// closes it, each use saying whether the ring runs along its curve or against it.
    fn lower_half(line_reversed: bool, arc_reversed: bool) -> SketchProfileRegion {
        let (line, arc) = (boundary("e1", 0.0, 1.0), boundary("e2", std::f64::consts::PI, std::f64::consts::TAU));
        SketchProfileRegion::trimmed(
            vec![SketchProfileBoundaryUse { reversed: line_reversed, ..line }, SketchProfileBoundaryUse { reversed: arc_reversed, ..arc }],
            Vec::new(),
        )
        .expect("a trimmed region")
    }

    fn selection_of(region: SketchProfileRegion, sketch: &F3dSketch) -> (String, F3dProfileSel) {
        let id = SketchId::mint(&sketch.id).expect("a valid sketch id");
        let profile = ProfileRef::Planar(PlanarProfileRef::SketchRegions {
            sketch: id,
            regions: SketchProfileRegions::try_from(vec![region]).expect("one region"),
        });
        profile_selection(&profile, std::slice::from_ref(sketch)).expect("a trimmed region is restated by its curves and sides")
    }

    /// A trimmed region names no whole loop: its ring switches curves where the sketch's curves
    /// cross, so the profile is stated as the entities the ring runs on and the side of each the
    /// region lies on. The same region states the same sides whichever way its ring is written, and
    /// a selection holding both kinds of region is stated by neither and says so.
    #[test]
    fn a_trimmed_region_states_the_entities_and_sides_its_boundary_runs_on() {
        let sketch = sided_sketch();
        let curves = vec!["synthetic:test:entity#e1".to_string(), "synthetic:test:entity#e2".to_string()];
        let sides = vec![
            F3dSidedCurve { curve: "synthetic:test:entity#e1".to_string(), side: F3dCurveSide::Right },
            F3dSidedCurve { curve: "synthetic:test:entity#e2".to_string(), side: F3dCurveSide::Inside },
        ];
        for (line_reversed, arc_reversed) in [(false, true), (true, false)] {
            let (id, selection) = selection_of(lower_half(line_reversed, arc_reversed), &sketch);
            assert_eq!(id, sketch.id);
            assert_eq!(selection, F3dProfileSel::Curves { loops: vec![curves.clone()], sides: vec![sides.clone()] });
        }

        // A ring this import cannot sample states no side: the profile is its curves alone.
        let only_ids = F3dSketch { curves: Vec::new(), ..sketch.clone() };
        let (_, selection) = selection_of(lower_half(false, true), &only_ids);
        assert_eq!(selection, F3dProfileSel::Curves { loops: vec![curves.clone()], sides: vec![Vec::new()] });

        let mixed = SketchProfileRegions::try_from(vec![
            SketchProfileRegion::loops(0, Vec::new()).expect("an outer loop"),
            SketchProfileRegion::trimmed(vec![boundary("e1", 0.0, 1.0)], Vec::new()).expect("a trimmed region"),
        ])
        .expect("two distinct regions");
        let sketch_id = SketchId::mint(&sketch.id).expect("a valid sketch id");
        let profile = ProfileRef::Planar(PlanarProfileRef::SketchRegions { sketch: sketch_id, regions: mixed });
        let (reason, id) = profile_selection(&profile, std::slice::from_ref(&sketch)).expect_err("a mixed selection is stated by neither kind");
        assert_eq!(id, sketch.id, "the refusal still names the sketch");
        assert!(reason.contains("mixes"), "{reason}");
    }

    /// A curve the ring runs along twice is named once, on both sides when the region lies on one
    /// side of it in one piece and on the other in the next.
    #[test]
    fn a_curve_the_ring_runs_along_twice_is_named_both_ways() {
        let mut sides = Vec::new();
        add_side(&mut sides, "a", F3dCurveSide::Left);
        add_side(&mut sides, "a", F3dCurveSide::Left);
        assert_eq!(sides, vec![F3dSidedCurve { curve: "a".to_string(), side: F3dCurveSide::Left }]);
        add_side(&mut sides, "a", F3dCurveSide::Right);
        assert_eq!(sides, vec![F3dSidedCurve { curve: "a".to_string(), side: F3dCurveSide::Both }]);
    }

    /// A profile selection of one sketch entity, as a hole that starts at points states it.
    fn point_profile(sketch: &SketchId, entity: &str) -> PlanarProfileRef {
        let entity = SketchEntityId::mint(format!("synthetic:test:entity#{entity}")).expect("a valid entity id");
        PlanarProfileRef::SketchEntities { sketch: sketch.clone(), entities: SelectionMembers::try_from(vec![entity]).expect("one entity") }
    }

    /// A hole whose parts the file all states: its points, a through-all extent, a bore drilled to a
    /// drill point, a diameter and a directed placement restate as they are, and the placement's
    /// direction comes over at unit length.
    #[test]
    fn a_hole_restates_the_points_extent_and_drill_point_the_file_states() {
        let sketch = SketchId::mint("synthetic:test:sketch#hole").expect("a valid sketch id");
        let angle = InteriorAngle::new(118f64.to_radians()).expect("an interior angle");
        let shape = HoleShape::new(
            HoleConstruction::Form { kind: HoleKind::SimpleDrilled { drill_point_angle: angle }, specification: None },
            None,
            Some(PositiveLength::new(6.036).expect("a positive diameter")),
        )
        .expect("a drilled hole");
        let placement = HolePlacement::Directed {
            position: FinitePoint3::from_coordinates(FiniteReal::ZERO, FiniteReal::ZERO, FiniteReal::new(10.0).expect("a finite coordinate")),
            direction: FeatureDirection3::new(Vector3::new(0.0, 0.0, -2.0)).expect("a direction"),
        };
        let hole = hole_of(HoleStated {
            profile: Some(&point_profile(&sketch, "hole")),
            profile_filter: Some(HoleProfileFilter::Points),
            direction: None,
            placements: Some(std::slice::from_ref(&placement)),
            shape: &shape,
            extent: Some(&LinearTermination::ThroughAll {}),
            bottom: Some(HoleBottom::Angled { included_angle: angle, depth_to_tip: false }),
            taper_angle: None,
        });
        assert_eq!(hole.sketch, sketch.as_str());
        assert_eq!(hole.points, F3dHolePoints::Points(vec!["synthetic:test:entity#hole".to_string()]));
        assert_eq!(hole.termination, F3dHoleTermination::ThroughAll);
        assert_eq!(hole.diameter, Some(6.036));
        assert!(matches!(hole.kind, F3dHoleKind::Drilled { tip_angle } if (tip_angle - 118.0).abs() < 1e-9), "{:?}", hole.kind);
        assert_eq!(hole.placement, F3dHolePlacement::Directed { position: [0.0, 0.0, 10.0], direction: [0.0, 0.0, -1.0] });
        assert_eq!(hole.thread, F3dThreadSel::None);
    }

    /// A hole whose extent the file leaves unresolved is not taken for a through-all one, and a hole
    /// the file places nowhere gets no placement: each says why rather than filling anything in.
    #[test]
    fn a_hole_states_no_extent_rather_than_a_through_one_the_file_does_not_state() {
        let sketch = SketchId::mint("synthetic:test:sketch#hole").expect("a valid sketch id");
        let shape = HoleShape::new(HoleConstruction::form(HoleKind::Simple), None, Some(PositiveLength::new(6.036).expect("a diameter")))
            .expect("a plain hole");
        let hole = hole_of(HoleStated {
            profile: Some(&point_profile(&sketch, "hole")),
            profile_filter: Some(HoleProfileFilter::Points),
            direction: None,
            placements: None,
            shape: &shape,
            extent: Some(&LinearTermination::Unresolved {}),
            bottom: None,
            taper_angle: None,
        });
        let F3dHoleTermination::Unresolved { reason } = &hole.termination else {
            panic!("an extent the file leaves unresolved is not a termination this import states")
        };
        assert!(reason.contains("unresolved"), "{reason}");
        let F3dHolePlacement::Unresolved { reason } = &hole.placement else { panic!("a hole with no placement states no position") };
        assert!(reason.contains("no placement"), "{reason}");
        assert_eq!(hole.kind, F3dHoleKind::Simple, "the rest of the hole is still restated");
    }

    /// A hole the file places on a point of a face states no sketch and no profile filter: its
    /// points are the placement's own, so the hole drills where the file put it.
    #[test]
    fn a_hole_placed_on_a_point_of_a_face_drills_at_its_placement() {
        let shape = HoleShape::new(HoleConstruction::form(HoleKind::Simple), None, Some(PositiveLength::new(6.0).expect("a diameter")))
            .expect("a plain hole");
        let placement = HolePlacement::Directed {
            position: FinitePoint3::from_coordinates(
                FiniteReal::new(20.0).expect("a coordinate"),
                FiniteReal::new(-10.0).expect("a coordinate"),
                FiniteReal::new(10.0).expect("a coordinate"),
            ),
            direction: FeatureDirection3::new(Vector3::new(0.0, 0.0, -1.0)).expect("a direction"),
        };
        let hole = hole_of(HoleStated {
            profile: None,
            profile_filter: None,
            direction: None,
            placements: Some(std::slice::from_ref(&placement)),
            shape: &shape,
            extent: Some(&LinearTermination::Blind { length: NonZeroLength::new(10.0).expect("a length") }),
            bottom: None,
            taper_angle: None,
        });
        assert_eq!(hole.points, F3dHolePoints::AtPlacement);
        assert_eq!(hole.sketch, "", "a hole placed on a face states no sketch of its own");
        assert_eq!(hole.placement, F3dHolePlacement::Directed { position: [20.0, -10.0, 10.0], direction: [0.0, 0.0, -1.0] });
    }

    /// A hole with no profile whose placement is read from a body's cylinder, not stated by the
    /// file, has no position this import can restate: it names why instead of drilling somewhere.
    #[test]
    fn a_hole_with_no_profile_and_no_directed_placement_stays_unresolved() {
        let shape = HoleShape::new(HoleConstruction::form(HoleKind::Simple), None, Some(PositiveLength::new(6.0).expect("a diameter")))
            .expect("a plain hole");
        let placement = HolePlacement::Axis {
            origin: FinitePoint3::from_coordinates(FiniteReal::ZERO, FiniteReal::ZERO, FiniteReal::new(10.0).expect("a coordinate")),
            axis: FeatureDirection3::new(Vector3::new(0.0, 0.0, 1.0)).expect("a direction"),
        };
        let hole = hole_of(HoleStated {
            profile: None,
            profile_filter: None,
            direction: None,
            placements: Some(std::slice::from_ref(&placement)),
            shape: &shape,
            extent: Some(&LinearTermination::ThroughAll {}),
            bottom: None,
            taper_angle: None,
        });
        let F3dHolePoints::Unresolved { reason } = &hole.points else { panic!("a hole with no profile and no directed placement states no points") };
        assert!(reason.contains("no profile"), "{reason}");
        let F3dHolePlacement::Unresolved { reason } = &hole.placement else { panic!("an axis is not a directed placement") };
        assert!(reason.contains("axis"), "{reason}");
    }

    /// A thread drawn from the standard the file names, with the designation, class, handedness and
    /// length it states.
    fn threaded(designation: Option<&str>, class: Option<&str>, modeled: bool, hand: ThreadHand, depth: HoleThreadDepth) -> HoleSpecification {
        HoleSpecification::Threaded {
            standard: NonBlankString::new("ISO").expect("a thread standard"),
            designation: designation.map(str::to_string),
            class: class.map(str::to_string),
            modeled,
            cosmetic: false,
            pitch: None,
            major_diameter: None,
            hand,
            depth,
            clearance: None,
        }
    }

    /// A hole the file threads restates the standard, the class, the handedness and the length it
    /// names: the bore is not taken for a plain one.
    #[test]
    fn a_threaded_hole_states_the_standard_and_length_the_file_names() {
        let sketch = SketchId::mint("synthetic:test:sketch#thread").expect("a valid sketch id");
        let depth = HoleThreadDepth::Blind { depth: PositiveLength::new(12.0).expect("a positive thread length") };
        let shape = HoleShape::new(
            HoleConstruction::Form {
                kind: HoleKind::Simple,
                specification: Some(Box::new(threaded(Some("M7"), Some("6H"), true, ThreadHand::Right, depth))),
            },
            None,
            Some(PositiveLength::new(6.036).expect("a diameter")),
        )
        .expect("a threaded hole");
        let hole = hole_of(HoleStated {
            profile: Some(&point_profile(&sketch, "thread")),
            profile_filter: Some(HoleProfileFilter::Points),
            direction: None,
            placements: None,
            shape: &shape,
            extent: Some(&LinearTermination::ThroughAll {}),
            bottom: None,
            taper_angle: None,
        });
        assert_eq!(
            hole.thread,
            F3dThreadSel::Threaded(F3dThread {
                designation: "M7".to_string(),
                class: Some("6H".to_string()),
                modeled: true,
                hand: F3dThreadHand::Right,
                depth: Some(12.0),
            })
        );
    }

    /// A thread this import cannot restate says why: one with no designation, one whose depth
    /// follows the tapped standard's runout, and a clearance bore the file models as geometry.
    #[test]
    fn a_thread_this_import_cannot_restate_says_why() {
        let unnamed = threaded(None, Some("6H"), true, ThreadHand::Right, HoleThreadDepth::HoleDepth);
        let F3dThreadSel::Unresolved { reason } = thread_of(&unnamed) else { panic!("a thread with no designation is not restated") };
        assert!(reason.contains("designation"), "{reason}");

        let runout = threaded(Some("M7"), Some("6H"), true, ThreadHand::Right, HoleThreadDepth::TappedStandard);
        let F3dThreadSel::Unresolved { reason } = thread_of(&runout) else { panic!("a tapped standard is not a length this import states") };
        assert!(reason.contains("runout"), "{reason}");

        let modelled = HoleSpecification::Clearance {
            standard: NonBlankString::new("ISO").expect("a fastener standard"),
            designation: Some("M7".to_string()),
            fit: None,
            modeled: true,
            cosmetic: false,
            hand: ThreadHand::Right,
            depth: HoleThreadDepth::HoleDepth,
            clearance: Some(Length::new(0.1).expect("a clearance")),
        };
        let F3dThreadSel::Unresolved { reason } = thread_of(&modelled) else { panic!("a modelled clearance bore is not a plain bore") };
        assert!(reason.contains("geometry"), "{reason}");
    }
}
