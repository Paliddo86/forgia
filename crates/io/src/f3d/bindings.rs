// SPDX-License-Identifier: MIT
//! What a `.f3d` file leaves open, as questions a user answers, and the answers the rebuild takes.
//!
//! A file states a text — its words, its font, its height — and the curves that bound the profile
//! it is drawn into, but it never says that the one is the other: a profile of a sketch that
//! carries a text names plain lines, and the text is not among them. Deduction (the loop inside the
//! text's frame, the one text of a sketch) is refused: a wrong profile cuts the wrong shape out of
//! the part and looks like a part.
//!
//! So the reader states the decision instead. A rebuild that stops on a text with no stated profile
//! hands back the [`F3dDecision`] with the text and the loops of its sketch, as the file states
//! them; a caller that has the answer hands it back as a [`TextBinding`], and the rebuild draws the
//! text's letters in SolidCraft's own font as the regions of the profile edited features sweep. A
//! binding that does not reproduce the file is refused like any other difference, and the rebuild
//! never asks again for a text a binding already answers.
//!
//! The threads a hole carries arrive the same way ([`ThreadBinding`]): the file states one beside
//! the hole, in a scope of its own, and never as the hole's thread, so the hole asks which thread it
//! carries and the answer states it.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::rebuild::{F3dMetric, F3dNativeDesign, F3dRebuildRefusal};
use super::timeline::{
    F3dCurve, F3dCurveGeometry, F3dFeatureDefinition, F3dFontWeight, F3dSketch, F3dTextAlign, F3dTextVAlign, F3dThreadSel, F3dTimeline,
};

/// What a user has stated about a `.f3d` file's history, over the file's own reading of it.
///
/// A command takes it as `bindings`, and the import cache keys an open on it: two sets of answers
/// are two imports of the same file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct F3dBindings {
    /// The profile each text of the file draws.
    #[serde(default)]
    pub texts: Vec<TextBinding>,
    /// The thread each hole of the file carries.
    #[serde(default)]
    pub threads: Vec<ThreadBinding>,
}

/// The profile a text of the file draws: the loop its letters are cut into.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TextBinding {
    /// The sketch the text is in, by the file's identity ([`F3dSketch::id`]).
    pub sketch: String,
    /// The text entity, by the file's identity ([`F3dCurve::id`]).
    pub text: String,
    /// The curves of the loop the text is drawn into, by the file's identity: the loop the profile
    /// edited features sweep becomes the text's regions.
    pub profile: Vec<String>,
}

/// The thread a hole of the file carries, where the file states one beside the hole in a scope of
/// its own: the hole's own construction states no specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadBinding {
    /// The hole's feature, by the name the timeline gives it ([`super::timeline::F3dFeature::name`]).
    pub hole: String,
    /// The thread's designation, as it is written on a drawing: `M6x1` and the like.
    pub designation: String,
    /// The tolerance class the thread is cut to, where the user names one.
    pub class: Option<String>,
    /// How deep the thread is cut, in millimetres; `None` for a thread through the hole.
    pub depth: Option<f64>,
    /// Whether the thread is cut as geometry of its own.
    pub modeled: bool,
}

/// Something the file states and never resolves, which a rebuild needs a user to state.
///
/// A command hands the reader's questions back in its reply's `needs`, one object each, `kind`
/// naming which question it is, so a caller can answer them as the `bindings` of another import.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum F3dDecision {
    /// A text of a sketch, and the loops of that sketch it could be drawn into.
    TextProfile {
        /// The sketch the text is in ([`F3dSketch::id`]).
        sketch: String,
        /// The text, as the file states it.
        text: F3dTextCandidate,
        /// The loops of its sketch, each with the box its curves bound: which one the letters are.
        profiles: Vec<ProfileCandidate>,
    },
    /// A hole, and the thread the file states beside the hole.
    ThreadOnHole {
        /// The hole's feature, by the name the timeline gives it.
        hole: String,
        /// What the file states about its thread.
        candidates: Vec<ThreadCandidate>,
    },
}

/// A text a decision names, as the file states it: the fields a user needs to recognise the words
/// on the screen and the box they should be drawn into.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct F3dTextCandidate {
    /// The text entity, by the file's identity: what a [`TextBinding`] names.
    pub id: String,
    /// The words.
    pub text: String,
    /// The font family the file names.
    pub font: String,
    /// The capital height, in millimetres.
    pub height: f64,
    /// The rotation about the anchor, in radians.
    pub angle: f64,
    /// Whether the text is set bold.
    pub bold: bool,
    /// Where the text's lines sit against their anchor, where the file states it.
    pub horizontal_alignment: Option<F3dTextAlign>,
    /// Where the text's block sits against its anchor, where the file states it.
    pub vertical_alignment: Option<F3dTextVAlign>,
    /// The box the file's own text frame bounds, `[u min, v min, u max, v max]` in the sketch's
    /// millimetres, where the file states a frame for it.
    pub frame: Option<[f64; 4]>,
}

/// One loop of a sketch a text could be drawn into.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileCandidate {
    /// The curves of the loop, by the file's identity.
    pub curves: Vec<String>,
    /// The box the loop's curves bound, `[u min, v min, u max, v max]` in the sketch's millimetres;
    /// `None` for a loop whose curves this import draws no geometry for.
    pub bbox: Option<[f64; 4]>,
}

/// What a hole's thread could be, where the file states a thread beside the hole rather than on it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadCandidate {
    /// The thread's designation, as it is written on a drawing: `M6x1` and the like.
    pub designation: String,
    /// The tolerance class the thread is cut to, where the file states one.
    pub class: Option<String>,
    /// How deep the thread is cut, in millimetres; `None` for a thread through the hole.
    pub depth: Option<f64>,
    /// Whether the file's own geometry already holds the helical form.
    pub modeled: bool,
}

/// The loop the letters of a text are, as the rebuild states it: the curves the user bound to the
/// text, and the link the rebuild drew those letters with.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct BoundText {
    /// The text entity, by the file's identity: what the reason of a mixed selection names.
    pub text: String,
    /// The curves of the loop the user bound to it, by the file's identity.
    pub profile: Vec<String>,
    /// The link of the rebuilt sketch the letters were drawn as.
    pub link: String,
}

/// Rebuild a decoded history as a [`F3dNativeDesign`], with what a user has stated about it
/// ([`F3dBindings`]), and check the body it ends with against the body the file's body map selects.
///
/// [`super::rebuild::f3d_native_design`] is this with no bindings: the same history, with every
/// question the file leaves open still open.
pub fn f3d_native_design_with(timeline: &F3dTimeline, reference: &[F3dMetric], bindings: &F3dBindings) -> Result<F3dNativeDesign, F3dRebuildRefusal> {
    super::rebuild::native_design(timeline, reference, bindings)
}

/// What the file leaves open and no binding answers: one [`F3dDecision::TextProfile`] per text of the
/// file whose profile a user has not stated yet. Every one of them is stated, not only the first the
/// build would stop on — a history that stopped at the first question would hide the rest, and the
/// answers would then come one rebuild at a time. A text a binding answers is never asked again, and
/// a binding that fails to reproduce the file does not make its text a question either.
pub(super) fn text_decisions(timeline: &F3dTimeline, bindings: &F3dBindings) -> Vec<F3dDecision> {
    let mut decisions = Vec::new();
    for sketch in &timeline.sketches {
        for curve in &sketch.curves {
            if !matches!(curve.geometry, Some(F3dCurveGeometry::Text { .. })) {
                continue;
            }
            if bindings.texts.iter().any(|binding| binding.sketch == sketch.id && binding.text == curve.id) {
                continue;
            }
            if let Some(decision) = text_profile_decision(sketch, curve) {
                decisions.push(decision);
            }
        }
    }
    decisions
}

/// The decision one text with no stated profile asks: the text as the file states it, and the loops of
/// its sketch, each with the box its curves bound. `None` for a curve that states no text.
fn text_profile_decision(source: &F3dSketch, text: &F3dCurve) -> Option<F3dDecision> {
    let Some(F3dCurveGeometry::Text { text: words, font_family, font_weight, height, placement, horizontal_alignment, vertical_alignment, .. }) =
        &text.geometry
    else {
        return None;
    };
    let candidate = F3dTextCandidate {
        id: text.id.clone(),
        text: words.clone(),
        font: font_family.clone(),
        height: *height,
        angle: placement.map_or(0.0, |placement| placement.rotation),
        bold: *font_weight == F3dFontWeight::Bold,
        horizontal_alignment: *horizontal_alignment,
        vertical_alignment: *vertical_alignment,
        frame: frame_of(source, &text.id),
    };
    let geometry: HashMap<&str, &F3dCurveGeometry> =
        source.curves.iter().filter_map(|curve| Some((curve.id.as_str(), curve.geometry.as_ref()?))).collect();
    let profiles = source
        .profiles
        .iter()
        .map(|chain| {
            let curves: Vec<String> = chain.curves.iter().map(|used| used.curve.clone()).collect();
            ProfileCandidate { bbox: bbox_of(curves.iter().map(String::as_str), &geometry), curves }
        })
        .collect();
    Some(F3dDecision::TextProfile { sketch: source.id.clone(), text: candidate, profiles })
}

/// The decision one hole asks: the threads the file states beside it, which a user chooses from. A
/// hole the file states a thread on, or one it states no candidate beside, asks nothing; nor does a
/// hole a binding already answers, so a failed attempt never asks again.
pub(super) fn thread_decisions(timeline: &F3dTimeline, bindings: &F3dBindings) -> Vec<F3dDecision> {
    let mut decisions = Vec::new();
    for feature in &timeline.features {
        let F3dFeatureDefinition::Hole(hole) = &feature.definition else { continue };
        if !matches!(hole.thread, F3dThreadSel::None) || hole.thread_candidates.is_empty() {
            continue;
        }
        if bindings.threads.iter().any(|binding| binding.hole == feature.name) {
            continue;
        }
        decisions.push(F3dDecision::ThreadOnHole { hole: feature.name.clone(), candidates: hole.thread_candidates.clone() });
    }
    decisions
}

/// The box the file's own text frame bounds about `text`, where the file states a frame: the
/// constraint the file keeps the frame in names the text and the curves that draw it.
pub(super) fn frame_of(source: &F3dSketch, text: &str) -> Option<[f64; 4]> {
    let frame = source.constraints.iter().find_map(|constraint| {
        let definition = &constraint.definition;
        (definition.get("kind")?.as_str()? == "text_frame" && definition.get("text")?.as_str()? == text).then_some(definition.get("frame")?)
    })?;
    let curves: Vec<&str> = frame.as_array()?.iter().filter_map(serde_json::Value::as_str).collect();
    let geometry: HashMap<&str, &F3dCurveGeometry> =
        source.curves.iter().filter_map(|curve| Some((curve.id.as_str(), curve.geometry.as_ref()?))).collect();
    bbox_of(curves.into_iter(), &geometry)
}

/// The box `curves` bound in the sketch's own millimetres, `[u min, v min, u max, v max]`: the
/// points the curves are sampled at, so a loop of lines, arcs and splines comes to one box.
fn bbox_of<'a>(curves: impl Iterator<Item = &'a str>, geometry: &HashMap<&str, &F3dCurveGeometry>) -> Option<[f64; 4]> {
    let points = curves.filter_map(|id| geometry.get(id)).flat_map(|geometry| super::rebuild::samples_of(geometry));
    let mut box_: Option<[f64; 4]> = None;
    for point in points {
        box_ = Some(match box_ {
            None => [point.x, point.y, point.x, point.y],
            Some([u0, v0, u1, v1]) => [u0.min(point.x), v0.min(point.y), u1.max(point.x), v1.max(point.y)],
        });
    }
    box_
}
