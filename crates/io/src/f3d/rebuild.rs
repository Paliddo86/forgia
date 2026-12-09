// SPDX-License-Identifier: MIT
//! A `.f3d` file's decoded history rebuilt as SolidCraft features, and measured against the body
//! the file's own body map selects.
//!
//! [`super::timeline`] reads the file's parameters, solved sketches and features; this module turns
//! them into a [`Document`] with one feature per timeline item, in the file's construction order —
//! a [`FeatureKind::Sketch`] per sketch, a [`FeatureKind::Extrude`] per extrude with the file's
//! operation (new body, join, cut, intersect) and the side it states — a blind distance, or a face
//! of an earlier feature it ends at — and a [`FeatureKind::Revolve`] per revolve, turning its
//! profile a full turn about the axis the file places.
//!
//! The rebuild is **all or nothing** ([`f3d_native_design`]): a feature this import cannot make, or
//! a rebuilt body that does not measure up to the file's own, refuses the whole history with the
//! reason. A history that was only partly rebuilt would leave a native prefix no feature governs,
//! which is the dead branch this import must never produce; the caller then imports the file's
//! body whole instead ([`super::f3d_bodies`]).
//!
//! A feature's parameters drive it: the file's `d3` is the distance of the extrude that names it,
//! so a design opened here changes with its parameters like the file does.

use std::collections::{BTreeMap, HashMap, HashSet};

use solidcraft_doc::sketch::{ConstraintKind, CurveKind, Sketch};
use solidcraft_doc::thread_forms::ThreadHand;
use solidcraft_doc::{
    AxisRef, CurveSide, Dir, Direction, Document, Expr, Extent, ExtrudeConvention, FeatureKind, FilletCorner, FilletFit, FilletStyle, FilletTurn,
    HoleKind, Operation, PlaneRef, Position, ProfileSel, RevolveConvention, SidedCurve, SketchId, SketchPoints,
};
use solidcraft_geom::prelude::*;
use solidcraft_kernel::api::record::{Plane, Vec2, Vec3};
use solidcraft_kernel::measure;
use solidcraft_sketch::{LinkKind, LinkSource, TextAlign, TextStyle, TextVerticalAlign};

use super::bindings::{BoundText, F3dBindings, F3dDecision};
use super::timeline::{
    F3dCurve, F3dCurveGeometry, F3dCurveSide, F3dEdgeSel, F3dExtrude, F3dFeatureDefinition, F3dFilletStyle, F3dFontWeight, F3dHoleKind,
    F3dHolePlacement, F3dHolePoints, F3dHoleTermination, F3dLoop, F3dOperation, F3dPlane, F3dProfileSel, F3dSidedCurve, F3dSketch, F3dTermination,
    F3dTextAlign, F3dTextVAlign, F3dThreadHand, F3dThreadSel, F3dTimeline,
};
use crate::native_cad::{Ctx, KEPT, Locus, Role, admit};

/// A volume may differ from the file's by this share and still be the same part.
const VOLUME_SHARE: f64 = 1e-3;

/// A bounding box corner and a centre of mass may differ by this much (mm).
const POSITION_MM: f64 = 1e-2;

/// A body rebuilt from a `.f3d` history, with what each feature measured.
#[derive(Debug)]
pub struct F3dNativeDesign {
    /// The design to open: the file's sketches and the operations on them, in its order.
    pub doc: Document,
    /// What each feature came to, in construction order.
    pub features: Vec<F3dRebuiltFeature>,
    /// The bodies the design ends with, in the order the file's body map names them.
    pub bodies: Vec<F3dMetric>,
    /// What came over only in part, one line each.
    pub warnings: Vec<String>,
}

/// A history this rebuild did not take: nothing of it is native, so the file's body imports whole.
#[derive(Debug)]
pub struct F3dRebuildRefusal {
    /// What each feature came to before the history was refused.
    pub features: Vec<F3dRebuiltFeature>,
    /// Why it was refused, one line each.
    pub reasons: Vec<String>,
    /// What the file leaves open and this rebuild needs a user to state, one per thing: a text whose
    /// profile no binding answers, and a hole whose thread the file states beside it rather than on
    /// it.
    pub needs: Vec<F3dDecision>,
}

impl F3dRebuildRefusal {
    /// The refusal as the lines a report reads.
    pub fn report(&self) -> String {
        let mut report = String::new();
        for feature in &self.features {
            let line = match &feature.status {
                F3dRebuiltStatus::Built => format!("{} — built", feature.name),
                F3dRebuiltStatus::NotBuilt { reason } => format!("{} — not built: {reason}", feature.name),
            };
            report.push_str(&line);
            report.push('\n');
        }
        for reason in &self.reasons {
            report.push_str(&format!("the history is not rebuilt: {reason}\n"));
        }
        report
    }
}

/// What became of one feature of the history.
#[derive(Debug)]
pub struct F3dRebuiltFeature {
    pub name: String,
    pub kind: String,
    pub status: F3dRebuiltStatus,
    /// The body the history ends with once this feature has run, where it built.
    pub body: Option<F3dMetric>,
}

/// Whether a feature built.
#[derive(Debug)]
pub enum F3dRebuiltStatus {
    Built,
    NotBuilt { reason: String },
}

/// A body as the metric check sees it: what the file's body and the rebuilt one are compared on.
#[derive(Debug, Clone, PartialEq)]
pub struct F3dMetric {
    pub name: String,
    pub volume: f64,
    pub area: f64,
    pub bbox_min: [f64; 3],
    pub bbox_max: [f64; 3],
    pub centroid: [f64; 3],
    pub faces: usize,
    pub closed: bool,
}

impl F3dMetric {
    /// Measure a body. `closed` is the kernel's own verdict on it, which a body carries differently
    /// from a measurement ([`solidcraft_kernel::validation::failing_check`]).
    pub fn of(name: &str, body: &solidcraft_doc::kernel::Body, closed: bool) -> Result<F3dMetric, String> {
        let m = measure(body).map_err(|e| format!("{name} does not measure: {e}"))?;
        let (lo, hi) = (m.bbox.min, m.bbox.max);
        let c = m.centroid;
        Ok(F3dMetric {
            name: name.to_string(),
            volume: m.volume,
            area: m.area,
            bbox_min: [lo.x, lo.y, lo.z],
            bbox_max: [hi.x, hi.y, hi.z],
            centroid: [c.x, c.y, c.z],
            faces: m.faces,
            closed,
        })
    }

    /// Why `self` is not the same part as `reference`, or `Ok` when it is: volume within
    /// [`VOLUME_SHARE`], each bounding-box corner and the centre of mass within [`POSITION_MM`],
    /// the same face count, and both closed.
    pub fn check_against(&self, reference: &F3dMetric) -> Result<(), String> {
        let mut wrong = Vec::new();
        if !self.closed {
            wrong.push("it is not a closed solid".to_string());
        }
        let share = (self.volume - reference.volume).abs() / reference.volume.abs().max(1.0);
        if share > VOLUME_SHARE {
            wrong.push(format!("its volume is {:.3} mm³ against the file's {:.3} ({:+.3}%)", self.volume, reference.volume, share * 100.0));
        }
        let near = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b.iter()).all(|(a, b)| (a - b).abs() <= POSITION_MM);
        if !near(self.bbox_min, reference.bbox_min) || !near(self.bbox_max, reference.bbox_max) {
            wrong.push(format!(
                "its box is {:?}…{:?} against the file's {:?}…{:?}",
                self.bbox_min, self.bbox_max, reference.bbox_min, reference.bbox_max
            ));
        }
        if !near(self.centroid, reference.centroid) {
            wrong.push(format!("its centre of mass is {:?} against the file's {:?}", self.centroid, reference.centroid));
        }
        if self.faces != reference.faces {
            wrong.push(format!("it has {} face(s) against the file's {}", self.faces, reference.faces));
        }
        if wrong.is_empty() {
            return Ok(());
        }
        Err(wrong.join("; "))
    }
}

/// Rebuild a decoded history as a [`Document`], and check the body it ends with against the body the
/// file's own body map selects (`reference`, measured by the caller from the file's geometry), with
/// no [`F3dBindings`]: every question the file leaves open is still open.
///
/// `Ok` only when **every** feature built and the body measures up to the reference (see
/// [`F3dMetric::check_against`]). Anything else — a family this import does not make, a profile it
/// cannot select, a body that differs — is `Err` with what each feature came to and why the history
/// was refused, and the caller imports the file's body whole instead.
pub fn f3d_native_design(timeline: &F3dTimeline, reference: &[F3dMetric]) -> Result<F3dNativeDesign, F3dRebuildRefusal> {
    native_design(timeline, reference, &F3dBindings::default())
}

/// [`f3d_native_design`] with what a user has stated about the file ([`F3dBindings`]): a text a
/// binding answers becomes the regions of that text, drawn in SolidCraft's own font, and one no
/// binding answers stops the rebuild with the [`F3dDecision`] it asks ([`F3dRebuildRefusal::needs`]).
pub(super) fn native_design(timeline: &F3dTimeline, reference: &[F3dMetric], bindings: &F3dBindings) -> Result<F3dNativeDesign, F3dRebuildRefusal> {
    if reference.is_empty() {
        return Err(F3dRebuildRefusal { features: Vec::new(), reasons: vec!["the file's body map names no body".to_string()], needs: Vec::new() });
    }
    // What the file leaves open, stated before the build: the questions a refusal hands back are every
    // one of them, not only the sketch the build happens to stop on.
    let mut needs = super::bindings::text_decisions(timeline, bindings);
    needs.extend(super::bindings::thread_decisions(timeline, bindings));
    // The features are measured even when one of them stopped the build: the refusal says what each
    // one came to, and the ones the stop cut off are the ones that did not build.
    let names: Vec<&str> = reference.iter().map(|metric| metric.name.as_str()).collect();
    let (doc, warnings, refused) = build(timeline, &names, bindings);
    let features = measure_each(&doc, timeline);
    if let Some(reason) = refused {
        return Err(F3dRebuildRefusal { features, reasons: vec![reason], needs });
    }
    let built = features.iter().all(|feature| matches!(feature.status, F3dRebuiltStatus::Built));
    if !built {
        let reasons = features
            .iter()
            .filter_map(|feature| match &feature.status {
                F3dRebuiltStatus::NotBuilt { reason } => Some(format!("{}: {reason}", feature.name)),
                F3dRebuiltStatus::Built => None,
            })
            .collect();
        return Err(F3dRebuildRefusal { features, reasons, needs });
    }
    let bodies = match evaluate(&doc) {
        Ok(bodies) => bodies,
        Err(reason) => return Err(F3dRebuildRefusal { features, reasons: vec![reason], needs }),
    };
    let measured = match matched(&bodies, reference) {
        Ok(measured) => measured,
        Err(reason) => return Err(F3dRebuildRefusal { features, reasons: vec![reason], needs }),
    };
    // A thread the file states beside its hole is a question, not a rebuild: the hole builds its bore
    // either way, and a design that dropped the thread would look like the file's part while carrying
    // no thread at all. Only this decision is refused here; an open text keeps its own path.
    let unthreaded: Vec<String> = needs
        .iter()
        .filter_map(|need| match need {
            F3dDecision::ThreadOnHole { hole, .. } => {
                Some(format!("{hole}: the file states its thread beside the hole; a binding states which thread it carries"))
            }
            F3dDecision::TextProfile { .. } => None,
        })
        .collect();
    if !unthreaded.is_empty() {
        return Err(F3dRebuildRefusal { features, reasons: unthreaded, needs });
    }
    Ok(F3dNativeDesign { doc, features, bodies: measured, warnings })
}

/// The bodies a rebuild made, paired with the bodies the file's body map names: the file's own order,
/// each checked against the body it matches (volume, box, centre of mass, faces).
///
/// A file whose body map names more than one body is a design that makes more than one, so the pairing
/// is by measurement and never by position: each named body takes the one body closest in volume to
/// it, and that body has to measure up to it — a design that made the same part twice is refused
/// rather than matched twice.
fn matched(built: &[solidcraft_doc::kernel::Body], reference: &[F3dMetric]) -> Result<Vec<F3dMetric>, String> {
    if built.len() != reference.len() {
        return Err(format!("the history ends with {} bodies where the file's body map names {}", built.len(), reference.len()));
    }
    let mut measured_of: Vec<Option<F3dMetric>> = built.iter().map(|body| F3dMetric::of("", body, closed(body)).ok()).collect();
    let mut paired = Vec::with_capacity(reference.len());
    for named in reference {
        let closest = measured_of
            .iter()
            .enumerate()
            .filter_map(|(k, metric)| metric.as_ref().map(|metric| (k, (metric.volume - named.volume).abs())))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(k, _)| k)
            .ok_or_else(|| format!("the history ends with no body left for {}", named.name))?;
        let mut metric = measured_of[closest].take().ok_or_else(|| format!("the body for {} was counted twice", named.name))?;
        metric.name = named.name.clone();
        metric.check_against(named)?;
        paired.push(metric);
    }
    Ok(paired)
}

/// Whether the kernel takes a body as a closed solid: its check passing is what `closed` means for
/// a body this design made (an imported body carries the flag its reader set instead).
fn closed(body: &solidcraft_doc::kernel::Body) -> bool {
    matches!(solidcraft_kernel::failing_check(body), Ok(None))
}

/// The body each feature leaves, measured: the history rebuilt up to and including that feature.
fn measure_each(doc: &Document, timeline: &F3dTimeline) -> Vec<F3dRebuiltFeature> {
    let mut features = Vec::new();
    let mut made = 0usize;
    for feature in &timeline.features {
        let built = !matches!(feature.definition, F3dFeatureDefinition::None);
        if built {
            made += 1;
        }
        let mut prefix = doc.clone();
        prefix.features.truncate(made);
        // A sketch builds no body of its own: what it comes to is the geometry the features after it
        // sweep, so it is built as soon as its curves are.
        let sketch = matches!(feature.kind, super::timeline::F3dFeatureKind::Sketch);
        let (status, body) = if !built {
            (F3dRebuiltStatus::NotBuilt { reason: format!("this import has no rebuild for {} yet", feature.kind.as_str()) }, None)
        } else if made > doc.features.len() {
            // The build stopped at an earlier feature: this one is not in the design at all.
            (F3dRebuiltStatus::NotBuilt { reason: "the history was refused at an earlier feature".to_string() }, None)
        } else if sketch {
            (F3dRebuiltStatus::Built, None)
        } else {
            let swept = evaluate(&prefix).and_then(|bodies| match bodies.last() {
                Some(body) => F3dMetric::of(&feature.name, body, closed(body)).map(Some),
                None => Ok(None),
            });
            match swept {
                Ok(body) => (F3dRebuiltStatus::Built, body),
                Err(reason) => (F3dRebuiltStatus::NotBuilt { reason }, None),
            }
        };
        features.push(F3dRebuiltFeature { name: feature.name.clone(), kind: feature.kind.as_str().to_string(), status, body });
    }
    features
}

/// Bodies the document builds, in its order.
fn evaluate(doc: &Document) -> Result<Vec<solidcraft_doc::kernel::Body>, String> {
    let mut model = solidcraft_doc::Model::new();
    model.evaluate(doc);
    if let Some(r) = model.results.iter().find(|r| r.error.is_some()) {
        return Err(format!("{}: {}", r.name, r.error.clone().unwrap_or_default()));
    }
    Ok(model.state().bodies.iter().map(|b| b.body.clone()).collect())
}

/// The design a decoded history makes, as far as it goes, and why it stops there: its parameters,
/// its sketches, and the operations on them. `bodies` are the names the file's own body map gives the
/// bodies the history ends with, in its order, so each new body a feature makes takes its own name.
/// The document holds the features before the one that stopped it, so the refusal can say what each
/// of them came to.
fn build(timeline: &F3dTimeline, bodies: &[&str], bindings: &F3dBindings) -> (Document, Vec<String>, Option<String>) {
    let mut doc = Document::new("f3d");
    let mut warnings = Vec::new();
    let refused = fill(&mut doc, &mut warnings, timeline, bodies, bindings).err();
    (doc, warnings, refused)
}

/// The features of `timeline` into `doc`, in its order, warning as it goes, and why it stopped.
fn fill(doc: &mut Document, warnings: &mut Vec<String>, timeline: &F3dTimeline, bodies: &[&str], bindings: &F3dBindings) -> Result<(), String> {
    for parameter in &timeline.parameters {
        // The file's own name and expression, so the design changes with the file's parameters.
        doc.set_param(&parameter.name, &parameter.expression, None, Some("the .f3d file's parameter"))
            .map_err(|e| format!("the file's parameter {} cannot be a SolidCraft parameter: {e}", parameter.name))?;
    }
    let distances = distances_of(timeline);
    // A sketch dimension states the value of a parameter of the file's own, by name: the unit the
    // file measures that parameter in is what the dimension has to measure.
    let units: HashMap<&str, &str> = timeline.parameters.iter().map(|parameter| (parameter.name.as_str(), parameter.unit.as_str())).collect();
    // A sketch whose regions the file states holes in says which curves bound them; one it states no
    // holes for says nothing about the rest of its curves.
    let hole_bound: HashSet<&str> = timeline
        .features
        .iter()
        .filter_map(|feature| match &feature.definition {
            F3dFeatureDefinition::Extrude(extrude) if extrude.holes > 0 => Some(extrude.sketch.as_str()),
            _ => None,
        })
        .collect();
    let mut sketches: HashMap<&str, SketchId> = HashMap::new();
    let mut curve_ids: HashMap<&str, HashMap<String, String>> = HashMap::new();
    let mut point_ids: HashMap<&str, HashMap<String, String>> = HashMap::new();
    let mut sketch_regions: HashMap<&str, Regions> = HashMap::new();
    // The loops a user bound to a text of a sketch, by the sketch: the profile an extrude sweeps
    // becomes that text's letters.
    let mut sketch_texts: HashMap<&str, Vec<BoundText>> = HashMap::new();
    let mut made_bodies = 0usize;
    for feature in &timeline.features {
        match &feature.definition {
            F3dFeatureDefinition::Sketch { sketch } => {
                let source = timeline
                    .sketches
                    .iter()
                    .find(|candidate| candidate.id == *sketch)
                    .ok_or_else(|| format!("{} names a sketch the decode did not read", feature.name))?;
                confirmed_loop_unshared(timeline, source, bindings)?;
                let built = sketch_of(source, hole_bound.contains(sketch.as_str()), &units, bindings)?;
                warnings.extend(built.warnings);
                let regions = regions_of(&built.sketch, built.repaired);
                warnings.extend(regions.notes.iter().map(|note| format!("{}: {note}", source.name)));
                let id = add(doc, FeatureKind::Sketch { plane: plane_of(source.plane.as_ref())?, sketch: built.sketch }, &feature.name)?;
                sketches.insert(source.id.as_str(), SketchId(id));
                curve_ids.insert(source.id.as_str(), built.curves);
                point_ids.insert(source.id.as_str(), built.points);
                sketch_regions.insert(source.id.as_str(), regions);
                sketch_texts.insert(source.id.as_str(), bound_texts(source, bindings, &built.text_links));
            }
            F3dFeatureDefinition::Extrude(extrude) => {
                let (sketch, profiles) = swept_of(
                    &sketches,
                    &curve_ids,
                    &sketch_regions,
                    timeline,
                    &feature.name,
                    &extrude.sketch,
                    &extrude.profile,
                    sketch_texts.get(extrude.sketch.as_str()).map_or(&[], Vec::as_slice),
                )?;
                let kind = FeatureKind::Extrude {
                    sketch,
                    profiles,
                    extent: extent_of(extrude, distances.get(feature.name.as_str()).copied()),
                    operation: operation_of(extrude.operation),
                    targets: Vec::new(),
                    thin: None,
                };
                let id = add(doc, kind, &feature.name)?;
                let name = bodies.get(made_bodies).or_else(|| bodies.last()).copied().unwrap_or("Body");
                named_body(doc, id, extrude.operation, name);
                if extrude.operation == F3dOperation::NewBody {
                    made_bodies += 1;
                }
            }
            F3dFeatureDefinition::Revolve(revolve) => {
                let (sketch, profiles) = swept_of(
                    &sketches,
                    &curve_ids,
                    &sketch_regions,
                    timeline,
                    &feature.name,
                    &revolve.sketch,
                    &revolve.profile,
                    sketch_texts.get(revolve.sketch.as_str()).map_or(&[], Vec::as_slice),
                )?;
                let kind = FeatureKind::Revolve {
                    sketch,
                    profiles,
                    axis: AxisRef::Line {
                        origin: solidcraft_doc::point_expr(Vec3::from(revolve.axis_origin)),
                        dir: Dir(Vec3::from(revolve.axis_direction)),
                    },
                    angle: Expr::from(format!("{} deg", round(revolve.angle.to_degrees())).as_str()),
                    operation: operation_of(revolve.operation),
                    targets: Vec::new(),
                    angle2: None,
                    symmetric: false,
                    convention: RevolveConvention::SketchNormal,
                    join_profile_arcs: false,
                    join_profile_curves: false,
                    to: None,
                };
                let id = add(doc, kind, &feature.name)?;
                let name = bodies.get(made_bodies).or_else(|| bodies.last()).copied().unwrap_or("Body");
                named_body(doc, id, revolve.operation, name);
                if revolve.operation == F3dOperation::NewBody {
                    made_bodies += 1;
                }
            }
            F3dFeatureDefinition::Fillet(fillet) => {
                let points = match &fillet.edges {
                    F3dEdgeSel::Points(points) => points,
                    F3dEdgeSel::Unresolved { reason } => return Err(format!("{}: {reason}", feature.name)),
                };
                let Some(&radius) = fillet.radii.first() else {
                    return Err(format!("{}: it states no radius for its edges", feature.name));
                };
                let fitted = points.iter().copied().map(|point| Position(Vec3::from(point))).collect();
                let edge_radii = if fillet.radii.iter().any(|other| round(*other) != round(radius)) {
                    fillet.radii.iter().map(|radius| Expr::from(format!("{} mm", round(*radius)).as_str())).collect()
                } else {
                    Vec::new()
                };
                let kind = FeatureKind::Fillet {
                    faces: Vec::new(),
                    edges: fitted,
                    radius: Expr::from(format!("{} mm", round(radius)).as_str()),
                    body: None,
                    style: match fillet.style {
                        F3dFilletStyle::Constant => FilletStyle::Constant,
                        F3dFilletStyle::Chord => FilletStyle::Chord,
                    },
                    fit: FilletFit::Exact,
                    corner: FilletCorner::Rolling,
                    setbacks: Vec::new(),
                    turn: FilletTurn::Mitre,
                    tangent_chain: false,
                    edge_radii,
                };
                add(doc, kind, &feature.name)?;
            }
            F3dFeatureDefinition::Hole(hole) => {
                // A hole is placed by the file's own directed placement and drills the way that
                // placement says: its bore's diameter, the one extent the file states, and the shape
                // of its end. Every part the file leaves open stops the rebuild here, by name.
                let (position, direction) = match &hole.placement {
                    F3dHolePlacement::Directed { position, direction } => (*position, *direction),
                    F3dHolePlacement::Unresolved { reason } => return Err(format!("{}: {reason}", feature.name)),
                };
                let depth = match &hole.termination {
                    F3dHoleTermination::ThroughAll => None,
                    F3dHoleTermination::Blind { distance } => Some(Expr::from(format!("{} mm", round(*distance)).as_str())),
                    F3dHoleTermination::Unresolved { reason } => return Err(format!("{}: {reason}", feature.name)),
                };
                let bore = match &hole.kind {
                    F3dHoleKind::Simple => HoleKind::Simple,
                    F3dHoleKind::Drilled { tip_angle } => HoleKind::Drilled { tip_angle: Expr::from(format!("{} deg", round(*tip_angle)).as_str()) },
                    F3dHoleKind::Unresolved { reason } => return Err(format!("{}: {reason}", feature.name)),
                };
                let Some(diameter) = hole.diameter else { return Err(format!("{}: it states no bore diameter", feature.name)) };
                // A hole the file places on a point of a face states no sketch to drill: its position
                // and direction are the placement's own, and no sketch's plane is checked against them.
                let points = match &hole.points {
                    F3dHolePoints::AtPlacement => None,
                    F3dHolePoints::Points(points) => {
                        let sketch =
                            *sketches.get(hole.sketch.as_str()).ok_or_else(|| format!("{} drills a sketch that is not before it", feature.name))?;
                        let source = timeline
                            .sketches
                            .iter()
                            .find(|candidate| candidate.id == hole.sketch)
                            .ok_or_else(|| format!("{} drills a sketch the decode did not read", feature.name))?;
                        let normal =
                            source.plane.as_ref().ok_or_else(|| format!("{} drills a sketch whose plane was not resolved", feature.name))?.normal;
                        // The file's direction and the sketch's plane are what the drill is measured against:
                        // a hole square to its sketch goes into the material on one side of it or the other,
                        // and a direction across the plane is no hole this rebuild can place.
                        let facing = direction[0] * normal[0] + direction[1] * normal[1] + direction[2] * normal[2];
                        if facing.abs() < 1.0 - 1e-9 {
                            return Err(format!("{}: its drilling direction is not square to its sketch's plane", feature.name));
                        }
                        let named = point_ids
                            .get(hole.sketch.as_str())
                            .ok_or_else(|| format!("{}: the point it starts from is not in its sketch", feature.name))?;
                        let ids = points
                            .iter()
                            .map(|point| {
                                named.get(point).cloned().ok_or_else(|| format!("{}: the point it starts from is not in its sketch", feature.name))
                            })
                            .collect::<Result<Vec<String>, String>>()?;
                        Some(SketchPoints { sketch, ids, flip: facing > 0.0, single: false, legacy_face_roles: false })
                    }
                    F3dHolePoints::Unresolved { reason } => return Err(format!("{}: {reason}", feature.name)),
                };
                // The thread a user confirmed, where the file states one beside the hole rather than on
                // it: it is stated as cosmetic, so the bore the feature drills stays the file's own.
                let bound = bindings.threads.iter().find(|binding| binding.hole == feature.name);
                let (thread, modeled, thread_depth, hand, thread_class) = match (bound, &hole.thread) {
                    (Some(binding), _) => {
                        // The bore drilled is the file's own, so a bound thread is stated as cosmetic:
                        // a binding that asks for geometry asks for a thread this rebuild does not
                        // cut, and is refused rather than built as a cosmetic one.
                        if binding.modeled {
                            return Err(format!("{}: a bound thread is cosmetic; a modelled thread is geometry", feature.name));
                        }
                        (
                            Some(binding.designation.clone()),
                            false,
                            binding.depth.map(|depth| Expr::from(format!("{} mm", round(depth)).as_str())),
                            ThreadHand::Right,
                            binding.class.clone(),
                        )
                    }
                    (None, F3dThreadSel::None) => (None, false, None, ThreadHand::Right, None),
                    (None, F3dThreadSel::Threaded(thread)) => (
                        Some(thread.designation.clone()),
                        thread.modeled,
                        thread.depth.map(|depth| Expr::from(format!("{} mm", round(depth)).as_str())),
                        thread_hand(thread.hand),
                        thread.class.clone(),
                    ),
                    (None, F3dThreadSel::Unresolved { reason }) => return Err(format!("{}: {reason}", feature.name)),
                };
                let kind = FeatureKind::Hole {
                    position: solidcraft_doc::FacePick(Vec3::from(position)),
                    at: None,
                    direction: solidcraft_doc::dir_expr(Vec3::from(direction)),
                    from_position: false,
                    position_in_component: false,
                    diameter: Expr::from(format!("{} mm", round(diameter)).as_str()),
                    depth,
                    hole: bore,
                    points,
                    thread,
                    modeled,
                    thread_depth,
                    hand,
                    thread_class,
                    ease_out: None,
                    face_as_drawn: false,
                    to: None,
                    references: Vec::new(),
                    old_surface_start: false,
                    mirror_outward: false,
                    measure_from: Default::default(),
                    auto_thread_diameter: false,
                    saved_drill_for: None,
                    hardware: None,
                    far: None,
                };
                add(doc, kind, &feature.name)?;
            }
            F3dFeatureDefinition::BaseFeature(base) => {
                // The body the design starts from is the file's own older history state, restated as
                // STEP text: an import of that text, which the features after it build on.
                let kind = FeatureKind::Import {
                    file: "f3d base feature".to_string(),
                    step: base.step.clone(),
                    components: Vec::new(),
                    skip: Vec::new(),
                    records: None,
                    body_index: None,
                };
                add(doc, kind, &feature.name)?;
            }
            F3dFeatureDefinition::None => return Err(format!("{}: this import has no rebuild for {} yet", feature.name, feature.kind.as_str())),
        }
    }
    Ok(())
}

/// Why `source` is a sketch the answers do not fit: a loop a user confirmed as a text's profile is
/// the box the file drew the text in, so its curves are not drawn beside the letters (`sketch_of`),
/// and a feature that still needs them for a profile that is not that text's has nothing to sweep.
fn confirmed_loop_unshared(timeline: &F3dTimeline, source: &F3dSketch, bindings: &F3dBindings) -> Result<(), String> {
    for binding in bindings.texts.iter().filter(|binding| binding.sketch == source.id) {
        for feature in &timeline.features {
            let (sketch, profile) = match &feature.definition {
                F3dFeatureDefinition::Extrude(extrude) => (&extrude.sketch, &extrude.profile),
                F3dFeatureDefinition::Revolve(revolve) => (&revolve.sketch, &revolve.profile),
                _ => continue,
            };
            if *sketch != source.id {
                continue;
            }
            let loops = named_curves(profile, source);
            if loops.iter().any(|loop_curves| same_curves(loop_curves, &binding.profile)) {
                continue;
            }
            if loops.iter().flatten().any(|curve| binding.profile.contains(curve)) {
                return Err(format!(
                    "{}: it sweeps a profile the text {} does not bound, and the curves of the loop that text is drawn into are not drawn beside its letters",
                    feature.name, binding.text
                ));
            }
        }
    }
    Ok(())
}

/// The curves a feature's profile selection names in `source`, one list per loop it names: the
/// chains the file's own profile list holds by position, the loops a boundary selection states, and
/// every outline the sketch draws where the selection names the sketch whole.
fn named_curves(profile: &F3dProfileSel, source: &F3dSketch) -> Vec<Vec<String>> {
    match profile {
        F3dProfileSel::Unresolved { .. } => Vec::new(),
        F3dProfileSel::Curves { loops, .. } => loops.clone(),
        F3dProfileSel::All => outlines(source).into_iter().map(|chain| chain.curves.iter().map(|used| used.curve.clone()).collect()).collect(),
        F3dProfileSel::Indices(indices) => indices
            .iter()
            .filter_map(|index| source.profiles.get(*index as usize))
            .map(|chain| chain.curves.iter().map(|used| used.curve.clone()).collect())
            .collect(),
    }
}

/// The loops a user bound to the texts of `source`, by the text: each says which loop of the file's
/// own profile list the text is drawn into, and the link the rebuild drew its letters as.
fn bound_texts(source: &F3dSketch, bindings: &F3dBindings, links: &HashMap<String, String>) -> Vec<BoundText> {
    bindings
        .texts
        .iter()
        .filter(|binding| binding.sketch == source.id)
        .filter_map(|binding| {
            Some(BoundText { text: binding.text.clone(), profile: binding.profile.clone(), link: links.get(&binding.text)?.clone() })
        })
        .collect()
}

/// The sketch a feature sweeps and the profiles it sweeps of it, as this design states them: the
/// sketch the history built before it, and [`profiles_of`]'s restatement of the file's selection. A
/// sketch swept whole is swept over the regions it draws, less the folds of them.
#[allow(clippy::too_many_arguments)]
fn swept_of(
    sketches: &HashMap<&str, SketchId>,
    curve_ids: &HashMap<&str, HashMap<String, String>>,
    sketch_regions: &HashMap<&str, Regions>,
    timeline: &F3dTimeline,
    feature: &str,
    sketch: &str,
    profile: &F3dProfileSel,
    texts: &[BoundText],
) -> Result<(SketchId, ProfileSel), String> {
    if let F3dProfileSel::Unresolved { reason } = profile {
        return Err(format!("{feature}: {reason}"));
    }
    let id = *sketches.get(sketch).ok_or_else(|| format!("{feature} sweeps a sketch that is not before it"))?;
    let source = timeline
        .sketches
        .iter()
        .find(|candidate| candidate.id == sketch)
        .ok_or_else(|| format!("{feature} sweeps a sketch the decode did not read"))?;
    let ids = curve_ids.get(sketch).ok_or_else(|| format!("{feature} sweeps a sketch with no curves"))?;
    let profiles = profiles_of(profile, source, ids, sketch_regions.get(sketch), texts).map_err(|reason| format!("{feature}: {reason}"))?;
    if !matches!(profiles, ProfileSel::All) {
        return Ok((id, profiles));
    }
    match sketch_regions.get(sketch).map(Regions::selection) {
        Some(selection) => Ok((id, selection.map_err(|reason| format!("{feature}: {reason}"))?)),
        None => Ok((id, profiles)),
    }
}

/// Name the body a new-body feature makes after the body the file's own body map gives it.
fn named_body(doc: &mut Document, id: u64, operation: F3dOperation, body: &str) {
    if operation == F3dOperation::NewBody
        && let Some(made) = doc.feature_mut(id)
    {
        made.body_names = vec![body.to_string()];
    }
}

/// The regions a sketch draws, less the folds of them: the closed loops the sketch's own curves make,
/// and how many the region finder read as loops of one curve twice (`["c2", "c2", "c3"]`), which are
/// the finder folding a curve back over its neighbour rather than a region the sketch draws.
struct Regions {
    /// The outer loop of each region, by the sketch's own curve names.
    loops: Vec<Vec<String>>,
    /// The holes each region states, by the sketch's own curve names: one list per loop, in the
    /// same order, each hole's curves as the region finder read them.
    holes: Vec<Vec<Vec<String>>>,
    /// How many regions were folds and are not loops.
    folds: usize,
    /// What the sketch's regions came to, for the report.
    notes: Vec<String>,
}

impl Regions {
    /// `true` when the finder read `inner` as one of the holes of the region `outer` bounds: the
    /// file states that region once, so the inner chain is its bore and not a profile of its own.
    fn states_region(&self, outer: &[String], inner: &[String]) -> bool {
        self.loops.iter().zip(&self.holes).any(|(region, holes)| same_curves(region, outer) && holes.iter().any(|hole| same_curves(hole, inner)))
    }

    /// The regions as the profile an extrude sweeps: [`ProfileSel::Curves`], or the reason there is
    /// nothing left to sweep. A sketch that draws regions that are not folds keeps [`ProfileSel::All`]
    /// (its own region list), so nothing changes for a sketch this import reads as drawn.
    fn selection(&self) -> Result<ProfileSel, String> {
        if self.folds == 0 {
            return Ok(ProfileSel::All);
        }
        if self.loops.is_empty() {
            return Err(format!(
                "the sketch draws no profile: all {} region(s) it finds are folds of its own curves (one curve listed twice)",
                self.folds
            ));
        }
        Ok(ProfileSel::Curves { loops: self.loops.clone(), sides: Vec::new() })
    }
}

/// The regions `built` draws, with the folds among them counted: a region whose outer loop (or a
/// hole's) names the same curve more than once is one the region finder folded, not one the file
/// draws, so it is no profile an extrude can sweep.
fn regions_of(built: &Sketch, repaired: bool) -> Regions {
    let found = solidcraft_sketch::find_profiles(built);
    if repaired {
        let loops: Vec<Vec<String>> = found.iter().map(|profile| profile.outer_curves.clone()).collect();
        let holes: Vec<Vec<Vec<String>>> = found.iter().map(|profile| profile.hole_curves.clone()).collect();
        let notes = vec![format!("{} region(s) read, the profile was closed by marking a duplicate curve construction", found.len())];
        return Regions { loops, holes, folds: 0, notes };
    }
    let mut loops = Vec::new();
    let mut holes = Vec::new();
    let mut folds = 0;
    for profile in &found {
        if repeats_a_curve(&profile.outer_curves) || profile.hole_curves.iter().any(|hole| repeats_a_curve(hole)) {
            folds += 1;
            continue;
        }
        loops.push(profile.outer_curves.clone());
        holes.push(profile.hole_curves.clone());
    }
    let notes = if folds == 0 {
        Vec::new()
    } else {
        vec![format!("{} region(s) read, {folds} of them folds of one curve, {} kept", found.len(), loops.len())]
    };
    Regions { loops, holes, folds, notes }
}

/// `true` when two loops name the same curves, in any order: the file's chain and the finder's
/// loop are the same region when they run through the same curves.
fn same_curves(a: &[String], b: &[String]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut a = a.to_vec();
    let mut b = b.to_vec();
    a.sort();
    b.sort();
    a == b
}

/// `true` when a loop names one curve more than once: the region finder folded a curve over its
/// neighbour there, so the loop encloses no region the sketch draws.
fn repeats_a_curve(loop_curves: &[String]) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    loop_curves.iter().any(|curve| !seen.insert(curve))
}

/// The parameter that states each extrude's distance: the first length parameter the feature owns,
/// which is the file's own order (`d3` for `Extrude 1`, `d9` for `Extrude 3`).
fn distances_of(timeline: &F3dTimeline) -> HashMap<&str, (&str, f64)> {
    let mut distances: HashMap<&str, (&str, f64)> = HashMap::new();
    for parameter in &timeline.parameters {
        let Some(owner) = parameter.owner.as_deref() else { continue };
        if parameter.unit == "mm" {
            distances.entry(owner).or_insert((parameter.name.as_str(), parameter.value.unwrap_or(0.0)));
        }
    }
    distances
}

/// The extent of an extrude: one side, along the profile's normal or against it, ending either at a
/// stated distance or at a face of an earlier feature.
///
/// The file states a blind extrude's side twice: the direction of the feature, and the sign of the
/// parameter it stores its distance in (`d5` is `-17.00 mm` where the feature says reversed). Its
/// number is what the design carries, so it drives the distance as it stands, sign included; the
/// direction says the side only where that number has no sign to say it with.
///
/// A side that ends at a face carries the point the decode located on that face, and the To face
/// decides the reach, so the distance is inert there (`Extent::to`): the file's own parameter still
/// travels with the feature, and the side runs toward the face in the feature's own direction.
fn extent_of(extrude: &F3dExtrude, distance: Option<(&str, f64)>) -> Extent {
    // A distance the file names as a parameter travels with it; one it states outright is a number.
    let named = distance.map(|(name, _)| Expr::from(name));
    let (distance, direction, to, to_offset) = match &extrude.termination {
        F3dTermination::Blind { distance: blind } => {
            let signed = distance.map_or(*blind, |(_, value)| value);
            let distance = named.unwrap_or_else(|| Expr::from(format!("{} mm", round(*blind)).as_str()));
            let direction = if extrude.reversed && signed > 0.0 { Direction::Negative } else { Direction::Positive };
            (distance, direction, None, None)
        }
        F3dTermination::ToFace { point, offset } => {
            let distance = named.unwrap_or_else(|| Expr::from("0 mm"));
            let direction = if extrude.reversed { Direction::Negative } else { Direction::Positive };
            let to = Some(solidcraft_doc::FacePick(Vec3::new(point[0], point[1], point[2])));
            let to_offset = offset.map(|offset| Expr::from(format!("{} mm", round(offset)).as_str()));
            (distance, direction, to, to_offset)
        }
    };
    Extent {
        distance,
        convention: ExtrudeConvention::LegacyPerSide,
        direction,
        distance2: None,
        start_offset: None,
        symmetric_offset: false,
        through_all: false,
        through_all_to_corner: false,
        through_all_by_direction: false,
        second_follows_first: false,
        taper: None,
        taper2: None,
        corner: None,
        to,
        to_offset,
        from: None,
        through_all2: false,
        to2: None,
        to_offset2: None,
        from_level: false,
        pick_clamped: false,
        from_curved_level: false,
        to_body_apart: false,
        picked_placements: Vec::new(),
        one_sided_direction: None,
        to_ref: None,
        from_ref: None,
        extend_to_face: false,
        to_snapped_face: false,
    }
}

/// Which profiles of its sketch an extrude sweeps.
///
/// The file states a selection as positions in its own profile list, which is a list of *chains*:
/// the outline of the region it draws, and the chains inside it that bound its holes. A sketch whose
/// curves nest draws two profiles here — the region and the island inside it — so the file's
/// selection is restated by the curves of each region's outline ([`ProfileSel::Curves`]), which
/// finds that region and its holes on every evaluation. A sketch with one chain draws one region:
/// everything it draws is the same thing the file means.
///
/// A file may name two chains that are not two regions: the region finder already reads one as the
/// other's hole, so the file states that region once, with the inner chain cutting its bore rather
/// than adding a second solid on top. The finder's own reading decides ([`Regions::states_region`]),
/// so only a chain it lists as a hole of another chosen region is dropped; two chains that do not
/// nest still state two profiles.
///
/// A selection the file states as boundaries already names curves, so it is swept by exactly those
/// and is not restated by position at all: a sketch that draws one chain is swept by the curves it
/// was picked by, not as whatever the sketch draws whole.
///
/// A chain a user bound to a text is not swept as its curves: the letters of that text are, which
/// the rebuild drew from what the file states and the profile edited features sweep takes as its
/// regions ([`ProfileSel::TextRegions`]). A selection that takes the letters with other curves is
/// neither, and is refused by the text's name.
fn profiles_of(
    profile: &F3dProfileSel,
    source: &F3dSketch,
    ids: &HashMap<String, String>,
    regions: Option<&Regions>,
    texts: &[BoundText],
) -> Result<ProfileSel, String> {
    let chosen: Vec<Vec<String>> = match profile {
        F3dProfileSel::Unresolved { reason } => return Err(format!("its profiles are not stated as profile positions: {reason}")),
        F3dProfileSel::Curves { loops, .. } => loops.clone(),
        F3dProfileSel::All => outlines(source).into_iter().map(|chain| chain.curves.iter().map(|used| used.curve.clone()).collect()).collect(),
        F3dProfileSel::Indices(indices) => {
            let mut chosen = Vec::new();
            for index in indices {
                let chain =
                    source.profiles.get(*index as usize).ok_or_else(|| format!("it sweeps profile {index}, which the sketch does not have"))?;
                chosen.push(chain.curves.iter().map(|used| used.curve.clone()).collect());
            }
            chosen
        }
    };
    if let Some(regions) = texts_of(&chosen, texts)? {
        return Ok(regions);
    }
    if let F3dProfileSel::Curves { loops, sides } = profile {
        return curves_of(loops, sides, ids);
    }
    if chosen.is_empty() || source.profiles.len() == 1 {
        return Ok(ProfileSel::All);
    }
    let mut loops = Vec::with_capacity(chosen.len());
    for chain in &chosen {
        let mut loop_ids = Vec::with_capacity(chain.len());
        for id in chain {
            loop_ids.push(ids.get(id).cloned().ok_or_else(|| format!("its profile names a curve the sketch does not draw ({id})"))?);
        }
        loops.push(loop_ids);
    }
    if let Some(regions) = regions {
        loops = regions_without_holes(loops, regions);
    }
    Ok(ProfileSel::Curves { loops, sides: Vec::new() })
}

/// The regions of the texts `chosen` names, where every loop of the selection is a loop a user bound
/// to a text: `Ok(None)` when no loop is, and the reason when the selection takes the letters of a
/// text together with curves that are not those letters.
fn texts_of(chosen: &[Vec<String>], texts: &[BoundText]) -> Result<Option<ProfileSel>, String> {
    let bound: Vec<Option<&BoundText>> = chosen.iter().map(|loop_curves| texts.iter().find(|text| same_curves(&text.profile, loop_curves))).collect();
    let links: Vec<String> = bound.iter().flatten().map(|text| text.link.clone()).collect();
    if links.is_empty() {
        return Ok(None);
    }
    if links.len() != chosen.len() {
        let named: Vec<&str> = bound.iter().flatten().map(|text| text.text.as_str()).collect();
        return Err(format!("its profile mixes the letters of the text {} with curves that are not its letters", named.join(", ")));
    }
    Ok(Some(ProfileSel::TextRegions { links }))
}

/// The chosen loops less the ones the region finder reads as a hole of another chosen region: one
/// chain inside another states that region's bore, not a profile to sweep on top of it.
fn regions_without_holes(loops: Vec<Vec<String>>, regions: &Regions) -> Vec<Vec<String>> {
    let mut kept = Vec::with_capacity(loops.len());
    for (index, loop_ids) in loops.iter().enumerate() {
        let hole = loops.iter().enumerate().any(|(other, outer)| other != index && regions.states_region(outer, loop_ids));
        if !hole {
            kept.push(loop_ids.clone());
        }
    }
    kept
}

/// A selection the file states as boundaries, as the profiles those curves bound: each sketch
/// entity by the name the rebuild gave it, and a curve the sketch does not draw is the reason the
/// profile cannot be swept.
///
/// The sides come over with the loops that state them, one entry per loop: where a region's sides
/// name it, the profile the curves alone cannot tell from its twin is found again by them.
fn curves_of(loops: &[Vec<String>], sides: &[Vec<F3dSidedCurve>], ids: &HashMap<String, String>) -> Result<ProfileSel, String> {
    let mut mapped = Vec::with_capacity(loops.len());
    for loop_ids in loops {
        let mut curves = Vec::with_capacity(loop_ids.len());
        for id in loop_ids {
            curves.push(ids.get(id).cloned().ok_or_else(|| format!("its profile names a curve the sketch does not draw ({id})"))?);
        }
        mapped.push(curves);
    }
    let mut mapped_sides = Vec::new();
    for loop_sides in sides {
        let mut named = Vec::with_capacity(loop_sides.len());
        for sided in loop_sides {
            let curve =
                ids.get(&sided.curve).cloned().ok_or_else(|| format!("its profile names a curve the sketch does not draw ({})", sided.curve))?;
            named.push(SidedCurve { curve, side: side_of(sided.side) });
        }
        mapped_sides.push(named);
    }
    Ok(ProfileSel::Curves { loops: mapped, sides: mapped_sides })
}

/// The side a region lies on, as our own profiles state it.
fn side_of(side: F3dCurveSide) -> CurveSide {
    match side {
        F3dCurveSide::Inside => CurveSide::Inside,
        F3dCurveSide::Outside => CurveSide::Outside,
        F3dCurveSide::Left => CurveSide::Left,
        F3dCurveSide::Right => CurveSide::Right,
        F3dCurveSide::Both => CurveSide::Both,
    }
}

/// The chains of a sketch that are not inside another: one per region it draws.
fn outlines(source: &F3dSketch) -> Vec<&F3dLoop> {
    let geometry: HashMap<&str, &F3dCurveGeometry> =
        source.curves.iter().filter_map(|curve| Some((curve.id.as_str(), curve.geometry.as_ref()?))).collect();
    let polygons: Vec<Vec<Vec2>> = source.profiles.iter().map(|chain| polygon_of(chain, &geometry)).collect();
    source
        .profiles
        .iter()
        .enumerate()
        .filter(|(i, _)| !polygons.iter().enumerate().any(|(j, other)| j != *i && contains(other, &polygons[*i])))
        .map(|(_, chain)| chain)
        .collect()
}

/// A chain as the polygon its curves run around, sampled: enough points to say what lies inside it.
pub(super) fn polygon_of(chain: &F3dLoop, geometry: &HashMap<&str, &F3dCurveGeometry>) -> Vec<Vec2> {
    chain.curves.iter().filter_map(|used| geometry.get(used.curve.as_str())).flat_map(|geometry| samples_of(geometry)).collect()
}

/// Points along a curve, in sketch coordinates: a polygon where enough of them are taken to tell
/// what lies inside the chain, which is all a nesting test needs.
pub(super) fn samples_of(geometry: &F3dCurveGeometry) -> Vec<Vec2> {
    const AROUND: usize = 32;
    let around = |center: [f64; 2], radius: f64, from: f64, to: f64| -> Vec<Vec2> {
        let c = Vec2::from(center);
        (0..=AROUND)
            .map(|i| {
                c + Vec2::new((from + (to - from) * i as f64 / AROUND as f64).cos(), (from + (to - from) * i as f64 / AROUND as f64).sin()) * radius
            })
            .collect()
    };
    match geometry {
        F3dCurveGeometry::Point { at } => vec![Vec2::from(*at)],
        F3dCurveGeometry::Line { start, end } => vec![Vec2::from(*start), Vec2::from(*end)],
        F3dCurveGeometry::Circle { center, radius } => around(*center, *radius, 0.0, std::f64::consts::TAU),
        F3dCurveGeometry::Arc { center, radius, start_angle, end_angle } => around(*center, *radius, *start_angle, *end_angle),
        F3dCurveGeometry::Ellipse { center, major_angle, major_radius, .. } => {
            around(*center, *major_radius, *major_angle, *major_angle + std::f64::consts::TAU)
        }
        // A spline's control points stand in for it: a nesting test needs the shape it runs around,
        // not the curve it draws, and the points lie no further from it than the ink does.
        F3dCurveGeometry::Nurbs { poles, .. } => poles.iter().map(|pole| Vec2::from(pole.at)).collect(),
        // A text's letters are not a curve of the sketch's own: the curves its letters make are
        // linked into the sketch, and those are the curves the region finder reads.
        F3dCurveGeometry::Text { .. } => Vec::new(),
    }
}

/// `true` when most of `inner`'s points lie inside `outer`: the chain `inner` bounds a hole.
pub(super) fn contains(outer: &[Vec2], inner: &[Vec2]) -> bool {
    if outer.len() < 3 || inner.is_empty() {
        return false;
    }
    let inside = inner.iter().filter(|point| inside_polygon(outer, **point)).count();
    inside * 2 > inner.len()
}

/// Even-odd point-in-polygon.
fn inside_polygon(polygon: &[Vec2], point: Vec2) -> bool {
    let mut inside = false;
    let mut j = polygon.len() - 1;
    for i in 0..polygon.len() {
        let (a, b) = (polygon[i], polygon[j]);
        if (a.y > point.y) != (b.y > point.y) && point.x < (b.x - a.x) * (point.y - a.y) / (b.y - a.y) + a.x {
            inside = !inside;
        }
        j = i;
    }
    inside
}

fn operation_of(operation: F3dOperation) -> Operation {
    match operation {
        F3dOperation::NewBody => Operation::NewBody,
        F3dOperation::Join => Operation::Join,
        F3dOperation::Cut => Operation::Cut,
        F3dOperation::Intersect => Operation::Intersect,
    }
}

/// The hand a hole's thread is cut with, as our own holes state it.
fn thread_hand(hand: F3dThreadHand) -> ThreadHand {
    match hand {
        F3dThreadHand::Right => ThreadHand::Right,
        F3dThreadHand::Left => ThreadHand::Left,
    }
}

/// The plane a sketch is drawn on.
fn plane_of(plane: Option<&F3dPlane>) -> Result<PlaneRef, String> {
    let Some(plane) = plane else { return Err("a sketch's plane was not resolved".to_string()) };
    let (origin, normal, u) = (Vec3::from(plane.origin), Vec3::from(plane.normal), Vec3::from(plane.u_axis));
    let plane = Plane::new(origin, u, normal.cross(u)).ok_or_else(|| "a sketch's plane is degenerate".to_string())?;
    Ok(if near(&plane, &Plane::XY, 1e-9) { PlaneRef::Origin { name: "XY".into() } } else { PlaneRef::Custom { plane } })
}

fn near(a: &Plane, b: &Plane, tolerance: f64) -> bool {
    let close = |p: Vec3, q: Vec3| (p - q).len() <= tolerance;
    close(a.origin, b.origin) && close(a.x, b.x) && close(a.y, b.y)
}

/// The sketches a document feature and its name, numbered when the file's own name is taken.
fn add(doc: &mut Document, kind: FeatureKind, name: &str) -> Result<u64, String> {
    let free = if doc.name_clash(&kind, name) { solidcraft_doc::copy_name(name, |n| doc.name_clash(&kind, n)) } else { name.to_string() };
    doc.add_feature(kind, Some(&free)).map_err(|e| format!("{name}: {e}"))
}

/// A decoded sketch as our own sketch, with the names the rebuild gave the file's own curves and
/// points: the profiles and the features the file states are restated through them.
struct RebuiltSketch {
    sketch: Sketch,
    /// The name of each curve, by the file's identity for it.
    curves: HashMap<String, String>,
    /// The name of each point the file states on its own, by the file's identity for it.
    points: HashMap<String, String>,
    /// The link the letters of each text are, by the file's identity for the text.
    text_links: HashMap<String, String>,
    warnings: Vec<String>,
    /// Whether the profile was closed by marking one of two coincident curves construction.
    repaired: bool,
}

/// A decoded sketch as our own sketch: its solved curves, the points they share, and the points
/// the file states on their own.
///
/// The points two curves share are the ones the file's own chains join: a chain runs curve by
/// curve, so the end one curve leaves at is the end the next one starts from. Sharing them — and
/// only them — closes each chain exactly, and leaves a curve no chain runs through standing on its
/// own points instead of being dragged onto whichever chain point happens to lie within a
/// welding distance: this file's arcs cross the profile a few hundredths of a millimetre from it.
///
/// The file's own constraints then go through the shared admission rule ([`admit`]): one is kept
/// only where the sketch still solves to the file's geometry with it, loses a degree of freedom,
/// and the dimension is driven by a parameter of the file's own, of the unit that dimension
/// measures in.
///
/// A text is drawn from what the file states about it — its words, its font, its height, its place —
/// in SolidCraft's own font, as the linked outline of a text. The file never says which profile of
/// the sketch that text is, so only a text a [`F3dBindings`] answers is drawn: one it does not
/// answer stops the sketch here with the decision it asks ([`F3dDecision::TextProfile`]), and the
/// text's curves are no part of the sketch's profile until that answer comes.
fn sketch_of(source: &F3dSketch, states_holes: bool, units: &HashMap<&str, &str>, bindings: &F3dBindings) -> Result<RebuiltSketch, String> {
    let mut built = Sketch::new();
    let mut ids: HashMap<String, String> = HashMap::new();
    let mut point_ids: HashMap<String, String> = HashMap::new();
    let mut text_links: HashMap<String, String> = HashMap::new();
    let mut warnings = Vec::new();
    // The loop a user confirmed as a text's profile is the box the file drew the text in, not
    // geometry: its curves bound the letters the text is drawn into, and drawn as well they would
    // cut those letters into pieces. The answer says that loop is the text's own, so the curves of
    // it are the one thing the sketch leaves out (`fill` refuses a feature that still needs them).
    let claimed: HashSet<&str> =
        bindings.texts.iter().filter(|binding| binding.sketch == source.id).flat_map(|binding| binding.profile.iter().map(String::as_str)).collect();
    // The texts first, before the curves the sketch draws: a text no binding answers is a question
    // the refusal states ([`F3dDecision::TextProfile`]), and the sketch cannot be drawn without its
    // answer.
    for curve in &source.curves {
        let Some(F3dCurveGeometry::Text { .. }) = &curve.geometry else { continue };
        if let Some(link) = text_link(&mut built, source, curve, bindings, &mut warnings)? {
            text_links.insert(curve.id.clone(), link);
        } else {
            return Err(not_drawn(source, "text"));
        }
    }
    let joins = joins_of(source);
    let mut sets = chain_sets(&joins);
    // Which of a curve's two ends a chain joins, read from the sets rather than from the joins: the
    // end a curve is entered at is the join's other side, and it is as much one point as the end it
    // leaves at.
    let mut joined_ends: HashMap<String, (bool, bool)> = HashMap::new();
    for (curve, end) in sets.keys() {
        let ends = joined_ends.entry(curve.clone()).or_insert((false, false));
        if *end {
            ends.1 = true;
        } else {
            ends.0 = true;
        }
    }
    let mut shared: HashMap<(String, bool), usize> = HashMap::new();
    let mut endpoint = |built: &mut Sketch, curve: &str, end: bool, at: Vec2| -> Result<usize, String> {
        let root = chain_root(&mut sets, &(curve.to_string(), end));
        if let Some(index) = shared.get(&root) {
            return Ok(*index);
        }
        let index = built.add_point(at, None).map_err(|e| format!("{}: {e}", source.name))?;
        shared.insert(root, index);
        Ok(index)
    };
    let point = |built: &mut Sketch, at: Vec2| -> Result<usize, String> { built.add_point(at, None).map_err(|e| format!("{}: {e}", source.name)) };
    // Which of the sketch's own points each locus the file's constraints name stands for: the
    // entity, and the part of it.
    let mut pt: HashMap<Locus, usize> = HashMap::new();
    let mut curve_of: HashMap<String, usize> = HashMap::new();
    for curve in &source.curves {
        if claimed.contains(curve.id.as_str()) {
            continue;
        }
        let Some(geometry) = &curve.geometry else {
            return Err(not_drawn(source, curve.kind.as_str()));
        };
        let id = curve.id.as_str();
        // A curve no chain of the file runs through is drawn but is not part of any profile.
        let (joins_start, joins_end) = joined_ends.get(id).copied().unwrap_or((false, false));
        let (kind, roles): (CurveKind, Vec<(Role, usize)>) = match geometry {
            // A point on its own is a locus for a dimension, not something the sketch draws; the
            // pass below places it.
            F3dCurveGeometry::Point { .. } => continue,
            // A text was drawn as a link before this loop: its letters are curves of the sketch,
            // and the text itself states no curve of its own.
            F3dCurveGeometry::Text { .. } => continue,
            F3dCurveGeometry::Line { start, end } => {
                let a = if joins_start { endpoint(&mut built, id, false, Vec2::from(*start))? } else { point(&mut built, Vec2::from(*start))? };
                let b = if joins_end { endpoint(&mut built, id, true, Vec2::from(*end))? } else { point(&mut built, Vec2::from(*end))? };
                (CurveKind::Line { a, b }, vec![(Role::Start, a), (Role::End, b)])
            }
            F3dCurveGeometry::Circle { center, radius } => {
                let c = point(&mut built, Vec2::from(*center))?;
                (CurveKind::Circle { c, r: *radius }, vec![(Role::Center, c)])
            }
            F3dCurveGeometry::Arc { center, radius, start_angle, end_angle } => {
                let c = Vec2::from(*center);
                let at = |angle: f64| c + Vec2::new(angle.cos(), angle.sin()) * *radius;
                let a = if joins_start { endpoint(&mut built, id, false, at(*start_angle))? } else { point(&mut built, at(*start_angle))? };
                let b = if joins_end { endpoint(&mut built, id, true, at(*end_angle))? } else { point(&mut built, at(*end_angle))? };
                let center = point(&mut built, c)?;
                (CurveKind::Arc { c: center, a, b }, vec![(Role::Center, center), (Role::Start, a), (Role::End, b)])
            }
            F3dCurveGeometry::Ellipse { center, major_angle, major_radius, minor_radius } => {
                let c = Vec2::from(*center);
                let major = c + Vec2::new(major_angle.cos(), major_angle.sin()) * *major_radius;
                let center = point(&mut built, c)?;
                (CurveKind::Ellipse { c: center, m: point(&mut built, major)?, r: *minor_radius }, vec![(Role::Center, center)])
            }
            F3dCurveGeometry::Nurbs { degree, knots, poles } => {
                let last = poles.len().saturating_sub(1);
                let mut pts = Vec::with_capacity(poles.len());
                for (i, pole) in poles.iter().enumerate() {
                    let at = Vec2::from(pole.at);
                    let index = match (i, joins_start, joins_end) {
                        (0, true, _) => endpoint(&mut built, id, false, at)?,
                        (i, _, true) if i == last => endpoint(&mut built, id, true, at)?,
                        _ => point(&mut built, at)?,
                    };
                    pts.push(index);
                }
                let weights: Vec<f64> = poles.iter().map(|pole| pole.weight).collect();
                let uniform = weights.iter().all(|weight| (weight - 1.0).abs() <= 1e-12);
                let nurbs = solidcraft_doc::sketch::Nurbs { knots: knots.clone(), weights: if uniform { Vec::new() } else { weights } };
                let degree = u8::try_from(*degree).map_err(|_| format!("{}: a spline of degree {degree}", source.name))?;
                let ends = match (pts.first(), pts.last()) {
                    (Some(first), Some(last)) => vec![(Role::Start, *first), (Role::End, *last)],
                    _ => Vec::new(),
                };
                (CurveKind::Spline { pts, control: true, degree, periodic: false, nurbs: Some(nurbs), handles: Vec::new() }, ends)
            }
        };
        // The curve keeps a name of this sketch's own, short enough to read: the file's identity for
        // it is a stream reference, and the profiles the file states are restated through these.
        let name = format!("c{}", built.curves.len() + 1);
        let index = built.add_curve(kind, Some(name.as_str())).map_err(|e| format!("{}: {e}", source.name))?;
        if let Some(stored) = built.curves.get_mut(index) {
            // The file states the region's holes as chains of their own, so a curve no chain runs
            // through bounds no part of a region it states: drawn as geometry it would let the
            // region finder cut a stated region with it, which is how a rectangle hole stopped
            // being one. A sketch whose regions the file states no holes for says nothing about
            // the rest of its curves, and those stay drawn, as they do for a repaired profile.
            stored.construction = curve.construction || (states_holes && !joined_ends.contains_key(&curve.id));
        }
        ids.insert(curve.id.clone(), name.clone());
        curve_of.insert(curve.id.clone(), index);
        for (role, point) in roles {
            pt.insert((curve.id.clone(), role), point);
        }
    }
    // A point the file states on its own: where the sketch already has a point there, on a curve's
    // end or centre, the file's point is that one, so a dimension naming it moves the curve it sits
    // on; anywhere else it is a point of its own, which no profile runs through.
    for curve in &source.curves {
        let Some(F3dCurveGeometry::Point { at }) = &curve.geometry else { continue };
        let at = Vec2::from(*at);
        let welded = pt.values().copied().filter(|index| built.points.get(*index).is_some_and(|point| point.pos.dist(at) <= KEPT)).min();
        let index = match welded {
            Some(index) => index,
            None => built.add_point(at, None).map_err(|e| format!("{}: {e}", source.name))?,
        };
        let id = built
            .points
            .get(index)
            .map(|point| point.id.clone())
            .ok_or_else(|| format!("{}: a point it states has no place in the sketch", source.name))?;
        point_ids.insert(curve.id.clone(), id);
        pt.insert((curve.id.clone(), Role::Point), index);
    }
    if built.curves.is_empty() {
        return Err(format!("{}: nothing in it draws a profile", source.name));
    }
    // The file's constraints, each kept only where the sketch still solves to the file's geometry
    // with it, loses a degree of freedom, and the dimension states the value a parameter of the
    // file's own states.
    let solved = built.clone();
    let mut dof = solidcraft_doc::sketch::solve(&mut built.clone()).dof;
    let mut kept = 0usize;
    let mut left_out: BTreeMap<&str, usize> = BTreeMap::new();
    {
        let ctx = Ctx { pt: &pt, curve_of: &curve_of, sk: &solved };
        for constraint in &source.constraints {
            let definition = &constraint.definition;
            let named = constraint.parameter.as_deref().and_then(|name| units.get(name).map(|unit| (name, *unit)));
            let mut admitted = false;
            if !constraint.driven {
                for candidate in ctx.candidates(definition, constraint.value) {
                    // A dimension takes its value from the parameter the file drives it with: one
                    // that measures something else than the dimension does would state the wrong
                    // number, and a dimension with no parameter of the file's behind it states no
                    // value this rebuild can follow.
                    let param = match (candidate.value().is_some(), named) {
                        (false, _) => None,
                        (true, Some((name, unit))) if unit_fits(&candidate, unit) => Some(name.to_string()),
                        (true, _) => continue,
                    };
                    if let Some(degrees) = admit(&mut built, candidate, param, dof, &solved) {
                        dof = degrees;
                        kept += 1;
                        admitted = true;
                        break;
                    }
                }
            }
            if !admitted {
                *left_out.entry(definition.get("kind").and_then(serde_json::Value::as_str).unwrap_or_default()).or_default() += 1;
            }
        }
    }
    if !chains_close(source, &sets) {
        return Err(format!("{}: the file's profile chain does not close in this rebuild", source.name));
    }
    // A sketch with one profile chain that only ever folds back over itself is a sketch whose
    // region the finder cannot close: the file holds one curve twice, one copy a hair off the
    // other, so the graph crosses itself instead of running round. The two copies can only be told
    // apart by their complexity, and the simpler one is the curve the file draws: mark the copy
    // construction, and adopt that only when it makes a region the finder can keep.
    let mut repaired = false;
    if source.profiles.len() == 1 {
        let only_folds = |profiles: &[solidcraft_sketch::Profile]| {
            !profiles.is_empty()
                && profiles
                    .iter()
                    .all(|profile| repeats_a_curve(&profile.outer_curves) || profile.hole_curves.iter().any(|hole| repeats_a_curve(hole)))
        };
        let found = solidcraft_sketch::find_profiles(&built);
        if only_folds(&found) {
            let mut candidate = built.clone();
            let mut repairs: Vec<(usize, usize)> = Vec::new();
            for i in 0..candidate.curves.len() {
                if candidate.curves[i].construction {
                    continue;
                }
                let Some((a, b)) = candidate.curves[i].kind.ends() else { continue };
                for j in (i + 1)..candidate.curves.len() {
                    if candidate.curves[j].construction {
                        continue;
                    }
                    let Some((c, d)) = candidate.curves[j].kind.ends() else { continue };
                    if !((a == c && b == d) || (a == d && b == c)) {
                        continue;
                    }
                    let copy = if candidate.segs(i).len() >= candidate.segs(j).len() { i } else { j };
                    candidate.curves[copy].construction = true;
                    repairs.push((copy, if copy == i { j } else { i }));
                    if copy == i {
                        break;
                    }
                }
            }
            if !repairs.is_empty() {
                let after = solidcraft_sketch::find_profiles(&candidate);
                if after.len() == 1 {
                    let distinct: std::collections::BTreeSet<&str> = after[0].outer_curves.iter().map(String::as_str).collect();
                    if distinct.len() >= 3 {
                        for (copy, kept) in &repairs {
                            warnings.push(format!(
                                "{}: curve {} holds the same ends as curve {}; it is construction in the rebuild so the profile closes",
                                source.name,
                                source.curves.get(*copy).map_or("?", |curve| curve.id.as_str()),
                                source.curves.get(*kept).map_or("?", |curve| curve.id.as_str())
                            ));
                        }
                        built = candidate;
                        repaired = true;
                    }
                }
            }
        }
    }
    let by_kind: Vec<String> = left_out.iter().map(|(kind, count)| format!("{kind} ({count})")).collect();
    warnings.push(if by_kind.is_empty() {
        format!("{}: {} curve(s) came over, and {kept} of its {} constraint(s)", source.name, built.curves.len(), source.constraints.len())
    } else {
        format!(
            "{}: {} curve(s) came over, and {kept} of its {} constraint(s); left out: {}",
            source.name,
            built.curves.len(),
            source.constraints.len(),
            by_kind.join(", ")
        )
    });
    Ok(RebuiltSketch { sketch: built, curves: ids, points: point_ids, text_links, warnings, repaired })
}

/// Where a text's letters are set about: the box the file draws the text in, and the alignments it
/// states, name the point. The placement the file stores is a corner of that box and not that point —
/// a text the file centres is centred in its box, never on the corner — so the box and the alignments
/// decide it, and a text that states neither is placed where the file says.
fn text_anchor(
    placement: &super::timeline::F3dTextPlacement,
    frame: Option<[f64; 4]>,
    horizontal: Option<F3dTextAlign>,
    vertical: Option<F3dTextVAlign>,
) -> [f64; 2] {
    let Some([u0, v0, u1, v1]) = frame else { return placement.anchor };
    let u = match horizontal {
        Some(F3dTextAlign::Left) => u0,
        Some(F3dTextAlign::Center) => (u0 + u1) / 2.0,
        Some(F3dTextAlign::Right) => u1,
        Some(F3dTextAlign::Native(_)) | None => placement.anchor[0],
    };
    let v = match vertical {
        Some(F3dTextVAlign::Bottom) => v0,
        Some(F3dTextVAlign::Middle) => (v0 + v1) / 2.0,
        Some(F3dTextVAlign::Top) => v1,
        Some(F3dTextVAlign::Native(_)) | None => placement.anchor[1],
    };
    [u, v]
}

/// Why the sketch `source` is not drawn: it states a curve of `kind` whose geometry this import has
/// no way to draw.
fn not_drawn(source: &F3dSketch, kind: &str) -> String {
    format!("{}: a {kind} curve has no geometry this import draws", source.name)
}

/// The link `curve`'s text is drawn as, and what stopped it where it is not: the words set in the
/// font, height, place and style the file states, with SolidCraft's own font drawing the letters.
///
/// What the file states and this import does not draw is refused, never approximated: a medium
/// weight, a text scaled off its font's width, and an alignment of the source's own, each by name.
/// A text no binding answers is the question it asks ([`F3dDecision::TextProfile`]), answered by
/// `None`: the refusal states it, and the sketch it is in cannot be drawn.
fn text_link(
    built: &mut Sketch,
    source: &F3dSketch,
    curve: &F3dCurve,
    bindings: &F3dBindings,
    warnings: &mut Vec<String>,
) -> Result<Option<String>, String> {
    let Some(F3dCurveGeometry::Text { text, font_family, font_weight, height, width_factor, placement, horizontal_alignment, vertical_alignment }) =
        &curve.geometry
    else {
        return Err(not_drawn(source, "text"));
    };
    if !bindings.texts.iter().any(|binding| binding.sketch == source.id && binding.text == curve.id) {
        return Ok(None);
    }
    if *font_weight == F3dFontWeight::Medium {
        return Err(format!(
            "{}: the text {} is set in weight {}, which this import draws in regular and bold only",
            source.name,
            curve.id,
            font_weight.weight()
        ));
    }
    if let Some(width) = width_factor.filter(|width| (*width - 1.0).abs() > 1e-9) {
        return Err(format!("{}: the text {} is set {width} times as wide as its font, which this import does not draw", source.name, curve.id));
    }
    let align = match horizontal_alignment {
        None | Some(F3dTextAlign::Left) => TextAlign::Left,
        Some(F3dTextAlign::Center) => TextAlign::Center,
        Some(F3dTextAlign::Right) => TextAlign::Right,
        Some(F3dTextAlign::Native(number)) => {
            return Err(format!(
                "{}: the text {} is aligned by the source's own alignment {number}, which this import does not draw",
                source.name, curve.id
            ));
        }
    };
    let vertical_align = match vertical_alignment {
        None => TextVerticalAlign::Baseline,
        Some(F3dTextVAlign::Top) => TextVerticalAlign::Top,
        Some(F3dTextVAlign::Middle) => TextVerticalAlign::Middle,
        Some(F3dTextVAlign::Bottom) => TextVerticalAlign::Bottom,
        Some(F3dTextVAlign::Native(number)) => {
            return Err(format!(
                "{}: the text {} is aligned by the source's own vertical alignment {number}, which this import does not draw",
                source.name, curve.id
            ));
        }
    };
    let Some(placement) = placement else {
        return Err(format!("{}: the text {} states no place in its sketch", source.name, curve.id));
    };
    let style = TextStyle {
        bold: *font_weight == F3dFontWeight::Bold,
        italic: false,
        align,
        vertical_align,
        letter_spacing: 0.0,
        line_spacing: 1.0,
        path: None,
        reverse: false,
    };
    let at = Vec2::from(text_anchor(placement, super::bindings::frame_of(source, &curve.id), *horizontal_alignment, *vertical_alignment));
    // The rotation the file states is the text's own: counter-clockwise from the sketch's u axis,
    // which is the angle our own texts run at (`text-small-cut` and `Cubo Orbita` hold it, the two
    // files stating a turn of both nought and half a turn).
    let angle = placement.rotation;
    let (geometry, note) = solidcraft_sketch::saved_text_geometry(Some(font_family.as_str()), text, at, *height, angle, &style, None)
        .map_err(|e| format!("{}: the text {} is not drawn: {e}", source.name, curve.id))?;
    if let Some(note) = note {
        warnings.push(format!("{}: {note}", source.name));
    }
    let stated =
        LinkSource::Text { text: text.clone(), at, height: *height, angle, font: Some(font_family.clone()), style, exprs: Default::default() };
    let link = built.add_link(LinkKind::Text, stated, &geometry).map_err(|e| format!("{}: the text {} is not drawn: {e}", source.name, curve.id))?;
    Ok(Some(link))
}

/// Whether a parameter measured in `unit` states the number `kind` measures: millimetres for a
/// length, radians or degrees for an angle.
fn unit_fits(kind: &ConstraintKind, unit: &str) -> bool {
    if kind.is_angle() { matches!(unit, "rad" | "deg") } else { unit == "mm" }
}

fn round(value: f64) -> f64 {
    (value * 1e9).round() / 1e9
}

/// The ends of the curves each chain of the file joins, as `(curve, end)` pairs going forward: `end`
/// is `true` for the end a curve runs to and `false` for the end it starts from, and a chain runs a
/// reversed curve from its end to its start. A chain that holds one curve closes it on itself.
fn joins_of(source: &F3dSketch) -> HashMap<(String, bool), (String, bool)> {
    let mut joins = HashMap::new();
    for chain in &source.profiles {
        let count = chain.curves.len();
        for i in 0..count {
            let leaving = &chain.curves[i];
            let Some(entering) = chain.curves.get((i + 1) % count) else { continue };
            joins.insert((leaving.curve.clone(), !leaving.reversed), (entering.curve.clone(), entering.reversed));
        }
    }
    joins
}

/// The sketch point each curve's end shares with the rest of its chain, as a union-find over the
/// joins: two ends the file joins are one point, and joining is an equivalence, so the two sides of
/// one join reach the same set whichever side the lookup starts from (a walk that only followed the
/// joins forward gave the chain's two sides different roots, leaving a closed chain open). A curve
/// no chain runs through has no entry here and keeps its own points.
fn chain_sets(joins: &HashMap<(String, bool), (String, bool)>) -> HashMap<(String, bool), (String, bool)> {
    let mut sets: HashMap<(String, bool), (String, bool)> = HashMap::new();
    for (a, b) in joins {
        sets.entry(a.clone()).or_insert_with(|| a.clone());
        sets.entry(b.clone()).or_insert_with(|| b.clone());
        let (root_a, root_b) = (chain_root(&mut sets, a), chain_root(&mut sets, b));
        if root_a != root_b {
            // One representative per set, so a join made in another order reaches the same one.
            let (kept, folded) = if root_a < root_b { (root_a, root_b) } else { (root_b, root_a) };
            sets.insert(folded, kept);
        }
    }
    sets
}

/// The representative of `start`'s set in [`chain_sets`], with the path compressed as it is found.
fn chain_root(sets: &mut HashMap<(String, bool), (String, bool)>, start: &(String, bool)) -> (String, bool) {
    let mut root = start.clone();
    let mut steps = 0;
    while let Some(next) = sets.get(&root).cloned() {
        if next == root {
            break;
        }
        root = next;
        steps += 1;
        // A set that closed on itself ends the walk rather than running round it again.
        if steps > sets.len().saturating_add(1) {
            break;
        }
    }
    sets.insert(start.clone(), root.clone());
    root
}

/// `true` when every chain of the file closes in the sketch this import built: the end one curve
/// leaves at is the end the next one starts from, and no point of the chain is where three of its
/// curves meet. A chain that does not close bounds no one region, and the file's profile cannot be
/// swept from it.
fn chains_close(source: &F3dSketch, sets: &HashMap<(String, bool), (String, bool)>) -> bool {
    let mut ends_per_point: HashMap<(String, bool), usize> = HashMap::new();
    for chain in &source.profiles {
        let count = chain.curves.len();
        for used in &chain.curves {
            for end in [false, true] {
                if let Some(root) = sets.get(&(used.curve.clone(), end)) {
                    *ends_per_point.entry(root.clone()).or_default() += 1;
                }
            }
        }
        // A chain of one curve closes on itself; a longer one joins its curves one to the next.
        if count > 1 && chain.curves.iter().any(|used| !sets.contains_key(&(used.curve.clone(), !used.reversed))) {
            return false;
        }
    }
    ends_per_point.values().all(|ends| *ends == 2)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::f3d::timeline::F3dLoopCurve;

    /// One chain of the file's own profile list, as the curves it runs through.
    fn chain(curves: &[&str]) -> F3dLoop {
        F3dLoop { curves: curves.iter().map(|curve| F3dLoopCurve { curve: (*curve).to_string(), reversed: false }).collect() }
    }

    /// A chain's curves, by the sketch's own names.
    fn names(chain: &F3dLoop) -> Vec<String> {
        chain.curves.iter().map(|used| used.curve.clone()).collect()
    }

    /// A sketch that states `chains` as its profile list, with the rebuild naming each curve after
    /// itself.
    fn sketch_with(chains: &[F3dLoop]) -> (F3dSketch, HashMap<String, String>) {
        let ids = chains.iter().flat_map(|chain| chain.curves.iter()).map(|used| (used.curve.clone(), used.curve.clone())).collect();
        let sketch = F3dSketch {
            id: "synthetic:test:sketch#nested".to_string(),
            name: "Sketch 1".to_string(),
            plane: None,
            curves: Vec::new(),
            profiles: chains.to_vec(),
            constraints: Vec::new(),
            profile_count: chains.len(),
        };
        (sketch, ids)
    }

    /// Two chains the file names, one the region finder's hole of the other, state one region: the
    /// outer profile, whose holes the finder supplies.
    #[test]
    fn a_chain_the_region_finder_reads_as_a_hole_is_not_a_second_profile() {
        let outer = chain(&["c1", "c2", "c3", "c4"]);
        let hole = chain(&["c5", "c6", "c7", "c8"]);
        let (sketch, ids) = sketch_with(&[outer.clone(), hole.clone()]);
        let regions = Regions { loops: vec![names(&outer)], holes: vec![vec![names(&hole)]], folds: 0, notes: Vec::new() };

        let selection = profiles_of(&F3dProfileSel::Indices(vec![0, 1]), &sketch, &ids, Some(&regions), &[]).expect("nested chains state one region");

        assert_eq!(selection, ProfileSel::Curves { loops: vec![names(&outer)], sides: Vec::new() });
    }

    /// Two chains that are not one inside the other state two profiles.
    #[test]
    fn two_chains_that_do_not_nest_state_two_profiles() {
        let first = chain(&["c1", "c2", "c3", "c4"]);
        let second = chain(&["c5", "c6", "c7", "c8"]);
        let (sketch, ids) = sketch_with(&[first.clone(), second.clone()]);
        let regions = Regions { loops: vec![names(&first), names(&second)], holes: vec![Vec::new(), Vec::new()], folds: 0, notes: Vec::new() };

        let selection =
            profiles_of(&F3dProfileSel::Indices(vec![0, 1]), &sketch, &ids, Some(&regions), &[]).expect("disjoint chains state two profiles");

        assert_eq!(selection, ProfileSel::Curves { loops: vec![names(&first), names(&second)], sides: Vec::new() });
    }

    /// One chain states one region, with whatever holes the finder reads inside it.
    #[test]
    fn one_chain_states_one_region_with_its_holes() {
        let outer = chain(&["c1", "c2", "c3", "c4"]);
        let inside = chain(&["c5", "c6", "c7", "c8"]);
        let (sketch, ids) = sketch_with(&[outer.clone(), inside.clone()]);
        let regions = Regions { loops: vec![names(&outer)], holes: vec![vec![names(&inside)]], folds: 0, notes: Vec::new() };

        let selection = profiles_of(&F3dProfileSel::Indices(vec![0]), &sketch, &ids, Some(&regions), &[]).expect("one chain states one region");

        assert_eq!(selection, ProfileSel::Curves { loops: vec![names(&outer)], sides: Vec::new() });
    }
}
