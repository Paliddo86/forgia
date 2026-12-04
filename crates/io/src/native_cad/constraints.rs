// SPDX-License-Identifier: MIT
//! The admission rule a rebuilt sketch's constraints go through, shared by the readers that
//! rebuild a sketch from another program's constraints: a constraint is kept only when the sketch
//! still solves with it, loses a degree of freedom, and keeps every point where the file has it.
//!
//! [`Ctx`] says which of our constraints may say what a file's constraint says; [`admit`] is the
//! one place that decides whether one of them is kept. A reader states its own value and undo of
//! the constraint's parameter around the call.

use std::collections::HashMap;

use serde_json::Value;
use solidcraft_doc::sketch::{ConstraintKind, CurveKind, Sketch};
use solidcraft_geom::prelude::*;

use super::design::s;

/// A solve may move a point this far (mm) and still keep the file's geometry.
pub(crate) const KEPT: f64 = 1e-6;

/// The parts of a sketch entity a constraint can name.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(crate) enum Role {
    Start,
    End,
    Center,
    Point,
}

/// One locus key: an entity and the part of it.
pub(crate) type Locus = (String, Role);

pub(crate) fn locus(v: &Value) -> Option<Locus> {
    let role = match s(v, "kind")? {
        "start" => Role::Start,
        "end" => Role::End,
        "center" => Role::Center,
        "entity" => Role::Point,
        _ => return None,
    };
    Some((s(v, "entity")?.to_string(), role))
}

/// Add `k` with `param` when the sketch still solves, loses a degree of freedom, and keeps every
/// point where `geometry` has it; `sk` keeps the constraint only when it does.
pub(crate) fn admit(sk: &mut Sketch, k: ConstraintKind, param: Option<String>, dof: usize, geometry: &Sketch) -> Option<usize> {
    let mut trial = sk.clone();
    if trial.add_constraint(k, param).is_err() {
        return None;
    }
    let rep = solidcraft_doc::sketch::solve(&mut trial);
    let moved = trial.points.iter().zip(&geometry.points).any(|(a, b)| a.pos.dist(b.pos) > KEPT);
    if rep.ok() && rep.dof < dof && !moved {
        *sk = trial;
        return Some(rep.dof);
    }
    None
}

pub(crate) struct Ctx<'a> {
    pub(crate) pt: &'a HashMap<Locus, usize>,
    pub(crate) curve_of: &'a HashMap<String, usize>,
    pub(crate) sk: &'a Sketch,
}

impl Ctx<'_> {
    fn point(&self, v: Option<&Value>) -> Option<usize> {
        let l = locus(v?)?;
        self.pt.get(&l).copied().or_else(|| self.pt.get(&(l.0, Role::Point)).copied())
    }
    fn curve(&self, v: Option<&Value>) -> Option<usize> {
        self.curve_of.get(v?.as_str()?).copied()
    }
    /// A locus naming a whole line (`kind: entity` on a line).
    fn line_locus(&self, v: Option<&Value>) -> Option<usize> {
        let v = v?;
        if s(v, "kind") != Some("entity") {
            return None;
        }
        self.curve(v.get("entity"))
    }
    fn axis(v: Option<&Value>) -> Option<&'static str> {
        let id = v?.as_str()?;
        if id.ends_with(":reference-horizontal-axis") {
            Some("h")
        } else if id.ends_with(":reference-vertical-axis") {
            Some("v")
        } else {
            None
        }
    }
    fn is_line(&self, c: usize) -> bool {
        self.sk.curves.get(c).is_some_and(|c| matches!(c.kind, CurveKind::Line { .. }))
    }
    fn line_points(&self, c: usize) -> Option<(usize, usize)> {
        match self.sk.curves.get(c)?.kind {
            CurveKind::Line { a, b } => Some((a, b)),
            _ => None,
        }
    }

    /// Our constraints that may say what `def` says, most likely first.
    pub(crate) fn candidates(&self, def: &Value, value: Option<f64>) -> Vec<ConstraintKind> {
        use ConstraintKind::*;
        let first = |k: &str| def.get(k);
        let two = |a: Option<usize>, b: Option<usize>| a.zip(b);
        let mut out = Vec::new();
        match s(def, "kind").unwrap_or_default() {
            "horizontal" => out.extend(self.curve(first("entity")).map(|l| Horizontal { l })),
            "vertical" => out.extend(self.curve(first("entity")).map(|l| Vertical { l })),
            "parallel" => out.extend(two(self.curve(first("first")), self.curve(first("second"))).map(|(a, b)| Parallel { a, b })),
            "perpendicular" => out.extend(two(self.curve(first("first")), self.curve(first("second"))).map(|(a, b)| Perpendicular { a, b })),
            "tangent" => out.extend(two(self.curve(first("first")), self.curve(first("second"))).map(|(a, b)| Tangent { a, b })),
            "tangent_loci" => {
                let entity = |v: Option<&Value>| self.curve(v.and_then(|v| v.get("entity")));
                out.extend(two(entity(first("first")), entity(first("second"))).map(|(a, b)| Tangent { a, b }));
            }
            "equal" => out.extend(two(self.curve(first("first")), self.curve(first("second"))).map(|(a, b)| Equal { a, b })),
            "collinear" => out.extend(two(self.curve(first("first")), self.curve(first("second"))).map(|(a, b)| Collinear { a, b })),
            "concentric" => out.extend(two(self.curve(first("first")), self.curve(first("second"))).map(|(a, b)| Concentric { a, b })),
            "midpoint" => out.extend(two(self.point(first("point")), self.curve(first("entity"))).map(|(p, l)| Midpoint { p, l })),
            "symmetric" => {
                if let (Some(p), Some(q)) = (self.point(first("first")), self.point(first("second"))) {
                    match (self.curve(first("axis")), Self::axis(first("axis"))) {
                        (Some(l), _) if self.is_line(l) => out.push(Symmetric { p, q, l }),
                        (_, Some("h")) => out.extend([VerticalPoints { p, q }]),
                        (_, Some("v")) => out.extend([HorizontalPoints { p, q }]),
                        _ => {}
                    }
                }
            }
            "point_on_object" => {
                if let Some(p) = self.point(first("point")) {
                    match (Self::axis(first("entity")), self.curve(first("entity"))) {
                        // On the sketch's horizontal axis: level with the origin.
                        (Some("h"), _) => out.push(HorizontalPoints { p, q: 0 }),
                        (Some("v"), _) => out.push(VerticalPoints { p, q: 0 }),
                        (_, Some(c)) => out.push(PointOnCurve { p, c }),
                        _ => {}
                    }
                }
            }
            "fixed" => {
                if let Some(l) = self.curve(first("entity")) {
                    if let Some((a, b)) = self.line_points(l) {
                        out.push(Fix { p: a });
                        out.push(Fix { p: b });
                    }
                } else if let Some(p) = first("entity").and_then(Value::as_str).and_then(|e| self.pt.get(&(e.to_string(), Role::Point)).copied()) {
                    out.push(Fix { p });
                }
            }
            "radius" => out.extend(self.curve(first("entity")).zip(value).map(|(c, value)| Radius { c, value: value.abs() })),
            "diameter" => out.extend(self.curve(first("entity")).zip(value).map(|(c, value)| Diameter { c, value: value.abs() })),
            "horizontal_distance" => {
                out.extend(two(self.point(first("first")), self.point(first("second"))).zip(value).map(|((p, q), v)| DistanceX {
                    p,
                    q,
                    value: v.abs(),
                }))
            }
            "vertical_distance" => out.extend(two(self.point(first("first")), self.point(first("second"))).zip(value).map(|((p, q), v)| DistanceY {
                p,
                q,
                value: v.abs(),
            })),
            "distance_loci" => {
                let v = value.map(f64::abs);
                match (self.line_locus(first("first")), self.line_locus(first("second"))) {
                    (Some(l), None) if self.is_line(l) => {
                        out.extend(self.point(first("second")).zip(v).map(|(p, value)| PointLineDistance { p, l, value }))
                    }
                    (None, Some(l)) if self.is_line(l) => {
                        out.extend(self.point(first("first")).zip(v).map(|(p, value)| PointLineDistance { p, l, value }))
                    }
                    _ => out.extend(two(self.point(first("first")), self.point(first("second"))).zip(v).map(|((p, q), value)| Distance {
                        p,
                        q,
                        value,
                    })),
                }
            }
            "distance" => {
                let ids: Vec<&Value> = first("entities").and_then(Value::as_array).map(|a| a.iter().collect()).unwrap_or_default();
                let v = value.map(f64::abs);
                match ids.as_slice() {
                    [one] => {
                        if let (Some(l), Some(value)) = (self.curve(Some(*one)), v)
                            && self.is_line(l)
                        {
                            out.push(Length { l, value });
                        }
                    }
                    [a, b] => {
                        let point = |e: &Value| e.as_str().and_then(|e| self.pt.get(&(e.to_string(), Role::Point)).copied());
                        if let (Some(p), Some(l), Some(value)) = (point(a), self.curve(Some(*b)), v) {
                            out.push(PointLineDistance { p, l, value });
                        }
                    }
                    _ => {}
                }
            }
            "angle_to_axis" => {
                if let (Some(l), Some(v)) = (self.curve(first("entity")), value) {
                    let base = if s(def, "axis") == Some("vertical") { v + std::f64::consts::FRAC_PI_2 } else { v };
                    for a in [base, -base, std::f64::consts::PI - base, base - std::f64::consts::PI] {
                        out.push(LineAngle { l, value: a });
                    }
                }
            }
            "angle" => {
                if let (Some(a), Some(b), Some(v)) = (self.curve(first("first")), self.curve(first("second")), value)
                    && self.is_line(a)
                    && self.is_line(b)
                {
                    for (value, flip) in [(v, false), (v, true), (-v, false), (-v, true)] {
                        out.push(Angle { a, b, value: value.abs(), flip });
                        if value < 0.0 {
                            out.push(Angle { a: b, b: a, value: value.abs(), flip });
                        }
                    }
                }
            }
            _ => {}
        }
        out
    }
}
