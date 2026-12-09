// SPDX-License-Identifier: MIT
//! The neutral B-rep of [`super::brep`] as ISO 10303-21 (STEP) text, for the reader in
//! `crates/kernel/src/step_in`.
//!
//! Written from ISO 10303-21 (the exchange structure) and the public entity definitions of
//! ISO 10303-42 (geometry and topology): no other implementation's code.
//!
//! Two rules decide every line below.
//!
//! - **Exact or absent.** A face is written on the exact STEP surface, or it is not written at
//!   all and the reason is a warning naming the kind. Nothing is sampled, approximated or
//!   closed up: a body whose faces are left out arrives open, and says so. The one exception
//!   is a helix, which STEP has no `HELIX` entity for: it goes in as the non-rational degree-7
//!   B-spline the model already holds ([`super::brep::Helix::bspline`]), within ~6e-10 of its
//!   radius; every other entity is exact or absent.
//! - **No `PCURVE`.** The reader computes each face's parameter curves from its 3D edges
//!   (`crates/kernel/src/step_in/mod.rs:1324` → `crates/smlib/src/pcurves.rs:15`), so the
//!   writer never emits one; a face whose loop has an edge without an exact 3D curve is left
//!   out instead.
//!
//! Deviation from the plan, stated on purpose: [`bodies_to_step`] returns
//! `Result<(String, Vec<String>), String>`, not the plan's bare `Result<String, String>`, so the
//! caller can show what was left out without reading the text again.
//!
//! Numbers are Part 21 reals with the shortest round-tripping decimal (`{:?}`, the style of
//! `crates/kernel`'s own STEP writer): `0.1`, `10.0`, `1.E-7` — always with a `.`, so the reader
//! takes them for reals, and never in a form Part 21 refuses.
//!
//! Orientation: the model orients a face's loops counter-clockwise about its **material**
//! normal (`super::brep`, module doc lines 1-21), and STEP asks the loop in the file to be
//! counter-clockwise about the **face's** normal — `ADVANCED_FACE`'s `same_sense` says whether
//! that face normal is the surface's natural normal, it does not move the loop. So the writer
//! emits every loop exactly as the model holds it and only `same_sense` carries the side: `.T.`
//! when the material normal is the surface's natural normal, `.F.` when [`super::brep::Face`] is
//! reversed.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::brep::{BSplineCurve, BSplineSurface, Body, Curve, P3, Surface, Transform, add, cross, dot, norm, normalize, scale, sub};

/// The bodies as one STEP file, and what of them could not be written.
///
/// `bodies` is `(name, body)` per body: the name becomes the body's `MANIFOLD_SOLID_BREP` (or
/// `SHELL_BASED_SURFACE_MODEL`) label, which is the name the reader gives the imported body. The
/// file is **one** product ([`write_product`]), named after its only body, or after `title` when
/// it holds several. `title` also names the file in the header. Coordinates are millimetres and
/// the file says so (`SI_UNIT(.MILLI.,.METRE.)`); each body's [`Transform`] is baked into its
/// geometry, since STEP has one coordinate space per shape.
///
/// The warnings are one line each: per edge that has no exact STEP curve, per face that is left
/// out and why, and a summary per body that lost faces or could not be written at all.
///
/// The bodies-only form of [`bodies_to_step_with_hidden`], for a body the design states no hidden
/// flag of: the base feature a design starts from. `f3d_to_step` writes through the hidden form.
pub fn bodies_to_step(bodies: &[(&str, &Body)], title: &str) -> Result<(String, Vec<String>), String> {
    let hidden = vec![false; bodies.len()];
    bodies_to_step_with_hidden(bodies, &hidden, title)
}

/// [`bodies_to_step`], with the bodies the design hides named by `hidden` (one flag per body,
/// `true`: hidden).
///
/// A hidden body is put in a `PRESENTATION_LAYER_ASSIGNMENT('Hidden', ...)` layer, and an
/// `INVISIBILITY` record hides that layer — the shape our STEP reader turns into
/// `ImportedBody::hidden`. The layer lists the hidden bodies' own solids, never the file's shared
/// representation: a representation hides every body it holds.
pub fn bodies_to_step_with_hidden(bodies: &[(&str, &Body)], hidden: &[bool], title: &str) -> Result<(String, Vec<String>), String> {
    if bodies.is_empty() {
        return Err("no bodies to write".into());
    }
    let mut w = StepWriter::default();
    let contexts = write_context(&mut w);
    let mut warnings: Vec<String> = Vec::new();
    // The bodies written, in file order: their name, their item, whether it is a solid, and
    // whether the design hides it.
    let mut written: Vec<(String, u64, bool, bool)> = Vec::new();
    for (index, (name, body)) in bodies.iter().enumerate() {
        let name = if name.trim().is_empty() { format!("body {}", index + 1) } else { (*name).to_string() };
        let hides = hidden.get(index).copied().unwrap_or(false);
        let place = match body.transform {
            None => Placement3::IDENTITY,
            Some(transform) => match Placement3::of(transform) {
                Ok(place) => place,
                Err(why) => {
                    warnings.push(format!("{name}: no face is written: {why}"));
                    continue;
                }
            },
        };
        let (solid, closed) = {
            let mut writer = BodyWriter::new(&mut w, body, &name, place);
            let solid = writer.write();
            warnings.append(&mut writer.warnings);
            match solid {
                Some(solid) => solid,
                None => continue,
            }
        };
        written.push((name, solid, closed, hides));
    }
    // One product for the whole file, written after every body it holds.
    if !written.is_empty() {
        let name = match written.as_slice() {
            [(only, _, _, _)] => only.clone(),
            _ if !title.trim().is_empty() => title.trim().to_string(),
            _ => "Part".to_string(),
        };
        let items: Vec<u64> = written.iter().map(|(_, item, _, _)| *item).collect();
        let hidden: Vec<bool> = written.iter().map(|(_, _, _, hidden)| *hidden).collect();
        let all_closed = written.iter().all(|(_, _, closed, _)| *closed);
        write_product(&mut w, &name, &items, &hidden, all_closed, &contexts);
    }
    Ok((w.file(title), warnings))
}

/// One body's frame: the neutral model's [`Transform`] baked into every point and direction, so
/// nothing below rescales a surface it cannot rescale exactly.
#[derive(Clone, Copy)]
struct Placement3 {
    /// Rows of the linear part.
    m: [[f64; 3]; 3],
    /// The translation, in millimetres.
    t: P3,
    /// The one scale of the linear part.
    scale: f64,
}

impl Placement3 {
    const IDENTITY: Self = Self { m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], t: [0.0; 3], scale: 1.0 };

    /// The frame, when its linear part is one rotation (no mirror) and one scale: the only
    /// affine maps a STEP plane, cone, sphere and torus hold exactly, every radius scaling with
    /// them. Anything else would need a surface STEP does not have, so the body is refused
    /// rather than written wrong.
    fn of(transform: Transform) -> Result<Self, String> {
        let column = |j: usize| [transform.m[0][j], transform.m[1][j], transform.m[2][j]];
        let (c0, c1, c2) = (column(0), column(1), column(2));
        let square = dot(c0, c0);
        if !(square.is_finite() && square > 0.0) {
            return Err("its placement flattens the body".into());
        }
        let tolerance = 1e-9 * square;
        let equal_length = |c: P3| (dot(c, c) - square).abs() <= tolerance;
        let perpendicular = |a: P3, b: P3| dot(a, b).abs() <= tolerance;
        if !(equal_length(c1) && equal_length(c2) && perpendicular(c0, c1) && perpendicular(c0, c2) && perpendicular(c1, c2)) {
            return Err("its placement is not one rotation and one scale, which no STEP surface holds exactly".into());
        }
        if !(dot(c0, cross(c1, c2)) > 0.0) {
            return Err("its placement mirrors the body".into());
        }
        Ok(Self { m: transform.m, t: transform.t, scale: square.sqrt() })
    }

    fn point(&self, p: P3) -> P3 {
        add([dot(self.m[0], p), dot(self.m[1], p), dot(self.m[2], p)], self.t)
    }

    /// A direction: the linear part made a unit vector again (a similarity's scale does not
    /// change a direction).
    fn direction(&self, d: P3) -> P3 {
        normalize([dot(self.m[0], d), dot(self.m[1], d), dot(self.m[2], d)])
    }

    fn length(&self, x: f64) -> f64 {
        self.scale * x
    }
}

/// The DATA section under construction: entities numbered from 1, geometry shared by its text.
#[derive(Default)]
struct StepWriter {
    lines: Vec<String>,
    next: u64,
    /// Identical geometry (points, directions, curves, surfaces, placements) written once, as
    /// the reader shares it. Topology is never shared: it is written per body index instead.
    shared: HashMap<String, u64>,
}

impl StepWriter {
    /// `body` under a new number.
    fn fresh(&mut self, body: String) -> u64 {
        self.next += 1;
        let id = self.next;
        self.lines.push(format!("#{id}={body};"));
        id
    }

    /// `body` under its first number, when the same text was written before.
    fn shared(&mut self, body: String) -> u64 {
        if let Some(&id) = self.shared.get(&body) {
            return id;
        }
        let id = self.fresh(body.clone());
        self.shared.insert(body, id);
        id
    }

    /// The whole exchange file: the header (with no time stamp, because this runs in the browser
    /// too) and the entities written so far.
    fn file(&self, title: &str) -> String {
        let name = string(title);
        let mut o = String::new();
        o.push_str("ISO-10303-21;\nHEADER;\n");
        let _ = writeln!(o, "FILE_DESCRIPTION(({name}),'2;1');");
        let _ = writeln!(o, "FILE_NAME({name},'',(''),(''),'SolidCraft','SolidCraft','');");
        o.push_str("FILE_SCHEMA(('AUTOMOTIVE_DESIGN'));\nENDSEC;\nDATA;\n");
        for line in &self.lines {
            o.push_str(line);
            o.push('\n');
        }
        o.push_str("ENDSEC;\nEND-ISO-10303-21;\n");
        o
    }
}

/// The application context and the geometric context that states millimetres and radians.
struct Contexts {
    /// `GEOMETRIC_REPRESENTATION_CONTEXT` with the units: what a shape representation refers to.
    geometry: u64,
    /// `PRODUCT_CONTEXT` a product names.
    product: u64,
    /// `PRODUCT_DEFINITION_CONTEXT` a product definition names.
    definition: u64,
}

fn write_context(w: &mut StepWriter) -> Contexts {
    let application = w.fresh("APPLICATION_CONTEXT('configuration controlled 3D designs of mechanical parts and assemblies')".into());
    w.fresh(format!("APPLICATION_PROTOCOL_DEFINITION('international standard','automotive_design',2000,#{application})"));
    let product = w.fresh(format!("PRODUCT_CONTEXT('',#{application},'mechanical')"));
    let definition = w.fresh(format!("PRODUCT_DEFINITION_CONTEXT('part definition',#{application},'design')"));
    let length = w.fresh("(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.))".into());
    let angle = w.fresh("(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.))".into());
    let geometry =
        w.fresh(format!("(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNIT_ASSIGNED_CONTEXT((#{length},#{angle}))REPRESENTATION_CONTEXT('',''))"));
    Contexts { geometry, product, definition }
}

/// The file's one product structure: a `PRODUCT` of its name, and the one shape representation
/// that lists every body's `MANIFOLD_SOLID_BREP` or `SHELL_BASED_SURFACE_MODEL`.
///
/// One product per file, not one per body: a STEP file's products are the parts an assembly places
/// (it ties them with `NEXT_ASSEMBLY_USAGE_OCCURRENCE`, which this file has none of), so a
/// `PRODUCT` per body reads as an assembly. The engine makes one component per product below the
/// root and holds them together with rigid joints (`crates/engine/src/cmd/file_import.rs:1-7`), so
/// a part of fifteen bodies would arrive as fifteen components. The bodies keep their own names
/// through their brep labels (`MANIFOLD_SOLID_BREP('Bracket',…)`), which the reader prefers to the
/// product name (`crates/kernel/src/step_in/mod.rs:56`).
fn write_product(w: &mut StepWriter, name: &str, items: &[u64], hidden: &[bool], closed: bool, contexts: &Contexts) {
    let text = string(name);
    let product = w.fresh(format!("PRODUCT({text},{text},'',(#{product}))", product = contexts.product));
    let formation = w.fresh(format!("PRODUCT_DEFINITION_FORMATION('','',#{product})"));
    let definition = w.fresh(format!("PRODUCT_DEFINITION('design','',#{formation},#{context})", context = contexts.definition));
    let shape = w.fresh(format!("PRODUCT_DEFINITION_SHAPE('','',#{definition})"));
    // A representation may list solids and surface models alike, but its entity names the kind the
    // file holds: every body a solid, or one of them a surface model (a body that lost a face).
    let kind = if closed { "ADVANCED_BREP_SHAPE_REPRESENTATION" } else { "MANIFOLD_SURFACE_SHAPE_REPRESENTATION" };
    let representation = w.fresh(format!("{kind}({text},({}),#{context})", refs(items), context = contexts.geometry));
    w.fresh(format!("SHAPE_DEFINITION_REPRESENTATION(#{shape},#{representation})"));
    // Hidden bodies go in a layer of their own, which an INVISIBILITY record hides: the layer
    // names each hidden body's item, never this representation, which holds every body.
    let hidden_items: Vec<u64> = items.iter().zip(hidden).filter(|(_, hide)| **hide).map(|(item, _)| *item).collect();
    if !hidden_items.is_empty() {
        let layer = w.fresh(format!("PRESENTATION_LAYER_ASSIGNMENT('Hidden','',({}))", refs(&hidden_items)));
        w.fresh(format!("INVISIBILITY((#{layer}))"));
    }
}

/// A surface written for a face, with what the face must say about it.
#[derive(Clone)]
struct Emitted {
    id: u64,
    /// A note for the face's warning: the surface is the file's stored approximation, not exact.
    note: Option<String>,
}

/// The loop a face's file calls its outer one: the one whose vertices span the largest 3D
/// bounding-box diagonal, and the first loop when two measure the same.
///
/// The neutral model ([`super::brep`]) records no "outer" flag and neither does the ASM format, so
/// no loop of a face is known to be its outer boundary. STEP's `FACE_OUTER_BOUND` is nevertheless
/// needed: for a face whose loops have a computable (u, v) area the reader re-derives the outer
/// loop itself, but a B-spline face has no such area and the reader trusts this marker there. The
/// diagonal is a heuristic for exactly those faces — it holds while the outer loop is the widest
/// one, and a hole stretching further than the boundary it lies in would mark it wrong. Nesting,
/// which would settle that, is not in the neutral model yet. The first loop wins a tie, so the same
/// body always writes the same text.
fn outer_loop(body: &Body, face: usize) -> Option<usize> {
    let mut widest: Option<(usize, f64)> = None;
    for (index, lp) in body.faces.get(face)?.loops.iter().enumerate() {
        let (mut low, mut high) = ([f64::MAX; 3], [f64::MIN; 3]);
        for coedge in lp {
            let Some(edge) = body.edges.get(coedge.edge) else { continue };
            for vertex in edge.vertices {
                let Some(vertex) = body.vertices.get(vertex) else { continue };
                for k in 0..3 {
                    low[k] = low[k].min(vertex.point[k]);
                    high[k] = high[k].max(vertex.point[k]);
                }
            }
        }
        // A loop with no placed vertex at all spans nothing, so it never wins.
        let diagonal = norm(sub(high, low));
        let diagonal = if diagonal.is_finite() { diagonal } else { 0.0 };
        if widest.is_none_or(|(_, span)| diagonal > span) {
            widest = Some((index, diagonal));
        }
    }
    widest.map(|(index, _)| index)
}

/// A surface's own rotation, for cutting a face's loop where it crosses a meridian: what a
/// cylinder, cone or torus has and STEP's `u` is the angle of.
struct Meridian {
    /// A point of the axis.
    origin: P3,
    /// The axis direction, unit.
    axis: P3,
    /// The frame's `u = 0` direction, unit.
    x: P3,
    /// The frame's `u = pi/2` direction (`axis x x`), unit.
    y: P3,
}

impl Meridian {
    /// The frame of an analytic surface of revolution, or `None` for any other surface: a face on
    /// these is the only one a meridian cut helps.
    fn of(surface: &Surface) -> Option<Self> {
        let (origin, axis, ref_dir) = match surface {
            Surface::Cone { origin, axis, ref_dir, .. } => (*origin, *axis, *ref_dir),
            Surface::Torus { center, axis, ref_dir, .. } => (*center, *axis, *ref_dir),
            _ => return None,
        };
        let axis = normalize(axis);
        let x = normalize(sub(ref_dir, scale(axis, dot(ref_dir, axis))));
        if !(norm(axis) > 0.5 && norm(x) > 0.5 && axis.iter().chain(&x).all(|c| c.is_finite())) {
            return None;
        }
        Some(Self { origin, axis, x, y: cross(axis, x) })
    }

    /// The angle `p` makes about the axis: the surface's own `u`, in [0, 2 pi).
    fn angle(&self, p: P3) -> f64 {
        let d = sub(p, self.origin);
        dot(d, self.y).atan2(dot(d, self.x)).rem_euclid(std::f64::consts::TAU)
    }

    /// The meridian's own direction in the plane of `u`.
    fn along(&self, u: f64) -> P3 {
        let (s, c) = u.sin_cos();
        add(scale(self.x, c), scale(self.y, s))
    }

    /// The normal of the meridian's plane: positive on the `u` side, negative on the opposite one.
    fn across(&self, u: f64) -> P3 {
        let (s, c) = u.sin_cos();
        sub(scale(self.y, c), scale(self.x, s))
    }
}

/// The parameters inside `range` at which `curve` meets the meridian `u` of `surface`, solved in
/// closed form: a line and a circle are solved outright, a helix meets the meridian every turn.
/// Empty for a curve with no closed form for it (a B-spline) and for one that runs *along* the
/// meridian, which needs no cut.
fn meridian_crossings(surface: &Surface, curve: &Curve, u: f64, range: [f64; 2]) -> Vec<f64> {
    const TAU: f64 = std::f64::consts::TAU;
    let Some(meridian) = Meridian::of(surface) else { return Vec::new() };
    let [start, end] = range;
    if !(start < end && start.is_finite() && end.is_finite()) {
        return Vec::new();
    }
    // A cut this close to an end would make a sliver, and the end is a vertex already.
    let margin = 1e-9 * (end - start);
    let along = meridian.along(u);
    let across = meridian.across(u);
    // The half of the meridian's plane the angle `u` is on: the other half is `u + pi`.
    let on_this_side = |p: P3| dot(sub(p, meridian.origin), along) > 0.0;
    let mut out: Vec<f64> = Vec::new();
    match curve {
        Curve::Line { origin, dir } => {
            let denominator = dot(*dir, across);
            if !(denominator.abs() > 1e-9 * norm(*dir)) {
                return Vec::new();
            }
            let t = -dot(sub(*origin, meridian.origin), across) / denominator;
            if t > start + margin && t < end - margin && on_this_side(curve.eval(t)) {
                out.push(t);
            }
        }
        Curve::Ellipse { center, normal, major_dir, major, minor } => {
            // `p(t) = center + major cos t major_dir + minor sin t (normal x major_dir)` against
            // the meridian's plane: `a cos t + b sin t + c = 0`.
            let y_dir = cross(*normal, *major_dir);
            let a = major * dot(*major_dir, across);
            let b = minor * dot(y_dir, across);
            let c = dot(sub(*center, meridian.origin), across);
            let radius = a.hypot(b);
            if !(radius > 0.0 && radius.is_finite()) || c.abs() > radius {
                return Vec::new();
            }
            let phase = b.atan2(a);
            let offset = (-c / radius).clamp(-1.0, 1.0).acos();
            for angle in [phase + offset, phase - offset] {
                let first = ((start - angle) / TAU).ceil() as i64;
                let last = ((end - angle) / TAU).floor() as i64;
                for turn in first..=last {
                    let t = angle + TAU * turn as f64;
                    if t > start + margin && t < end - margin && on_this_side(curve.eval(t)) {
                        out.push(t);
                    }
                }
            }
        }
        Curve::Helix(helix) => {
            // A helix turns about the surface's axis with its own parameter: the angle it makes is
            // its parameter, one way or the other, from the angle of its major axis.
            let length = norm(helix.major).max(norm(helix.pitch));
            let about_axis = dot(helix.major, meridian.axis).abs() <= 1e-9 * length
                && dot(helix.minor, meridian.axis).abs() <= 1e-9 * length
                && norm(cross(helix.pitch, meridian.axis)) <= 1e-9 * length;
            let on_axis = norm(cross(sub(helix.center, meridian.origin), meridian.axis)) <= 1e-9 * length;
            if !(about_axis && on_axis && length > 0.0) {
                return Vec::new();
            }
            let phase = dot(helix.major, meridian.y).atan2(dot(helix.major, meridian.x));
            // Which way its parameter turns it: the sign of `du/dt` at its major axis, the cross
            // product of the two radius vectors in the surface's frame.
            let rate = dot(helix.major, meridian.x) * dot(helix.minor, meridian.y) - dot(helix.major, meridian.y) * dot(helix.minor, meridian.x);
            if !(rate.abs() > 1e-12 * length * length) {
                return Vec::new();
            }
            let turn = if rate > 0.0 { 1.0 } else { -1.0 };
            let angle = turn * (u - phase);
            let first = ((start - angle) / TAU).ceil() as i64;
            let last = ((end - angle) / TAU).floor() as i64;
            for k in first..=last {
                let t = angle + TAU * k as f64;
                if t > start + margin && t < end - margin && on_this_side(curve.eval(t)) {
                    out.push(t);
                }
            }
        }
        // No closed form for the meridian, so no exact cut: the edge is left as it stands.
        Curve::BSpline(_) | Curve::Interpolated { .. } | Curve::OnSurface { .. } | Curve::Unknown(_) => {}
    }
    out
}

/// An edge cut where a face that winds round its surface crosses the meridian its loop starts on.
struct EdgeSplit {
    /// The cuts, in increasing parameter, strictly inside the edge's own interval.
    params: Vec<f64>,
    /// The `VERTEX_POINT` written at each, made when the edge is first written.
    vertices: Vec<Option<u64>>,
}

/// A body as STEP topology: shells of faces, and the solid or surface model that holds them.
struct BodyWriter<'a> {
    w: &'a mut StepWriter,
    body: &'a Body,
    /// The caller's name: the body's name in every warning.
    name: String,
    place: Placement3,
    warnings: Vec<String>,
    vertices: Vec<Option<u64>>,
    /// The pieces of each edge, in increasing parameter: one for an edge no face cut, more where
    /// [`BodyWriter::split_winding_edges`] cut it, so that every face using it sees the same pieces.
    edges: Vec<Option<Vec<u64>>>,
    /// The cuts asked for per edge.
    splits: Vec<Option<EdgeSplit>>,
    surfaces: Vec<Option<Emitted>>,
}

impl<'a> BodyWriter<'a> {
    fn new(w: &'a mut StepWriter, body: &'a Body, name: &str, place: Placement3) -> Self {
        Self {
            w,
            body,
            name: name.to_string(),
            place,
            warnings: Vec::new(),
            vertices: vec![None; body.vertices.len()],
            edges: vec![None; body.edges.len()],
            splits: (0..body.edges.len()).map(|_| None).collect(),
            surfaces: vec![None; body.surfaces.len()],
        }
    }

    /// The body's topology; the closed flag says whether it is a solid (true) or a surface model
    /// (false), or `None` when no face could be written at all.
    fn write(&mut self) -> Option<(u64, bool)> {
        self.split_winding_edges();
        let body = self.body;
        // Every edge first: one warning per edge with no exact STEP curve, and no face that uses
        // one is written afterwards. Edges a face does not use stay unwritten.
        let mut used = vec![false; body.edges.len()];
        for face in &body.faces {
            for coedge in face.loops.iter().flatten() {
                if let Some(slot) = used.get_mut(coedge.edge) {
                    *slot = true;
                }
            }
        }
        for (index, is_used) in used.iter().enumerate() {
            if !is_used {
                continue;
            }
            if let Err(why) = self.edge(index) {
                self.warnings.push(format!("{}: edge {index} is not written: {why}", self.name));
            }
        }
        let mut shells: Vec<(u64, bool)> = Vec::new();
        let mut skipped = 0usize;
        for (lump_index, lump) in body.lumps.iter().enumerate() {
            for (shell_index, shell) in lump.shells.iter().enumerate() {
                let mut faces = Vec::with_capacity(shell.faces.len());
                let mut complete = true;
                for &face in &shell.faces {
                    match self.face(face) {
                        Ok(id) => faces.push(id),
                        Err(why) => {
                            complete = false;
                            skipped += 1;
                            self.warnings.push(format!("{}: face {face} is left out: {why}", self.name));
                        }
                    }
                }
                if !shell.wire_edges.is_empty() {
                    self.warnings.push(format!(
                        "{}: {} wire edges of shell {}.{} bound no face and are not written",
                        self.name,
                        shell.wire_edges.len(),
                        lump_index + 1,
                        shell_index + 1
                    ));
                }
                if faces.is_empty() {
                    continue;
                }
                // A shell STEP calls closed must have lost nothing: a face left out leaves a hole
                // the reader would read as free edges.
                let closed = complete && body.shell_is_closed(shell);
                let list = refs(&faces);
                let id = if closed { self.w.fresh(format!("CLOSED_SHELL('',({list}))")) } else { self.w.fresh(format!("OPEN_SHELL('',({list}))")) };
                shells.push((id, closed));
            }
        }
        if skipped > 0 {
            self.warnings.push(format!("{}: {skipped} of {} faces left out, so the body arrives open", self.name, body.faces.len()));
        }
        let shell_count: usize = body.lumps.iter().map(|lump| lump.shells.len()).sum();
        let Some(&(outer, outer_closed)) = shells.first() else {
            self.warnings.push(format!("{}: no face could be written, so the body is left out", self.name));
            return None;
        };
        let name = string(&self.name);
        if body.lumps.len() == 1 && shells.len() == shell_count && outer_closed && shells.iter().all(|(_, closed)| *closed) {
            if shells.len() == 1 {
                return Some((self.w.fresh(format!("MANIFOLD_SOLID_BREP({name},#{outer})")), true));
            }
            let voids: Vec<u64> = shells.iter().skip(1).map(|(id, _)| *id).collect();
            return Some((self.w.fresh(format!("BREP_WITH_VOIDS({name},#{outer},({}))", refs(&voids))), true));
        }
        let list: Vec<u64> = shells.iter().map(|(id, _)| *id).collect();
        Some((self.w.fresh(format!("SHELL_BASED_SURFACE_MODEL({name},({}))", refs(&list))), false))
    }

    /// Cut, before anything is written, every edge of a face on an analytic periodic surface — a
    /// cylinder, cone or torus — where it crosses the meridian the face's loop starts on.
    ///
    /// A reader counts a loop's turns round a surface a sample at a time over each edge
    /// (`solidcore/crates/solidcore-step/src/assembly/seams.rs:668`, sixteen samples an edge) and,
    /// on a thread's helix of eight turns, a sample steps half a turn: which way round such a step
    /// is taken is a rounding's, and the count a face with no seam at all is judged by is noise.
    /// A thread's cylindrical face — the land between two turns, which winds up the hole and back
    /// down — then reads as a face that winds once, and the reader's repair refuses it.
    ///
    /// Cut at the meridian, no piece runs more than one turn, the count is the loop's own (zero
    /// here, which needs no seam), and the face is read as the model holds it. The cut is the same
    /// for every face using the edge, so the shell stays closed, and a face that winds nowhere
    /// gains nothing but the pieces a rim of it was cut into.
    fn split_winding_edges(&mut self) {
        let body = self.body;
        let mut cuts: Vec<Vec<f64>> = vec![Vec::new(); body.edges.len()];
        for face in &body.faces {
            let Some(surface) = body.surfaces.get(face.surface) else { continue };
            let Some(meridian) = Meridian::of(surface) else { continue };
            for lp in &face.loops {
                // The meridian the loop starts on: the one through the vertex its first coedge
                // starts at, which is where a face that winds round its surface is cut.
                let Some(u0) = lp.first().and_then(|coedge| {
                    let edge = body.edges.get(coedge.edge)?;
                    let vertex = if coedge.forward { edge.vertices[0] } else { edge.vertices[1] };
                    body.vertices.get(vertex).map(|vertex| meridian.angle(vertex.point))
                }) else {
                    continue;
                };
                for coedge in lp {
                    let (Some(edge), Some(slot)) = (body.edges.get(coedge.edge), cuts.get_mut(coedge.edge)) else { continue };
                    let Some(curve) = body.curves.get(edge.curve) else { continue };
                    let reach = 1e-9 * (edge.t[1] - edge.t[0]).max(1.0);
                    for t in meridian_crossings(surface, curve, u0, edge.t) {
                        if !slot.iter().any(|cut| (cut - t).abs() <= reach) {
                            slot.push(t);
                        }
                    }
                }
            }
        }
        for (index, mut params) in cuts.into_iter().enumerate() {
            if params.is_empty() {
                continue;
            }
            params.sort_by(f64::total_cmp);
            let vertices = vec![None; params.len()];
            if let Some(slot) = self.splits.get_mut(index) {
                *slot = Some(EdgeSplit { params, vertices });
            }
        }
    }

    /// One face's `ADVANCED_FACE`, or why it is not written: no exact surface, a loop it cannot
    /// write, or a reference the body does not hold. The message names no geometry kind, so the
    /// one warning that names a refused surface or curve stays unique.
    fn face(&mut self, index: usize) -> Result<u64, String> {
        let body = self.body;
        let face = body.faces.get(index).ok_or_else(|| "the body does not hold it".to_string())?;
        let surface = body.surfaces.get(face.surface).ok_or_else(|| format!("its surface {} is not in the body", face.surface))?;
        if face.loops.is_empty() && face.point_loops.is_empty() {
            return Err("it has no loop".into());
        }
        let emitted = self.surface(face.surface)?;
        // The model's loops already run counter-clockwise about the face's material normal, which
        // is the winding STEP asks of the file's loop, so a loop is written exactly as it is and
        // only `same_sense` says which side of the surface the material is on.
        let reverse = face.reversed != step_flips(surface);
        // Which loop the file calls the outer one: the model records no such flag, so it is ranked
        // here (see [`outer_loop`]).
        let outer = outer_loop(body, index);
        let mut bounds: Vec<u64> = Vec::with_capacity(face.loops.len() + face.point_loops.len());
        for (loop_index, lp) in face.loops.iter().enumerate() {
            if lp.is_empty() {
                return Err("it has an empty loop".into());
            }
            let mut uses = Vec::with_capacity(lp.len());
            for coedge in lp {
                // Why an edge is not written is its own warning; this one only says the face
                // depends on it.
                let pieces = self.edge(coedge.edge).map_err(|_| format!("it uses edge {}, which is not written", coedge.edge))?;
                // A cut edge is used as its pieces, the way the coedge runs: forward, the pieces in
                // parameter order, reversed, the same pieces the other way round.
                if coedge.forward {
                    for piece in &pieces {
                        uses.push(self.w.fresh(format!("ORIENTED_EDGE('',*,*,#{piece},.T.)")));
                    }
                } else {
                    for piece in pieces.iter().rev() {
                        uses.push(self.w.fresh(format!("ORIENTED_EDGE('',*,*,#{piece},.F.)")));
                    }
                }
            }
            let edges = self.w.fresh(format!("EDGE_LOOP('',({}))", refs(&uses)));
            let kind = if Some(loop_index) == outer { "FACE_OUTER_BOUND" } else { "FACE_BOUND" };
            bounds.push(self.w.fresh(format!("{kind}('',#{edges},.T.)")));
        }
        for (loop_index, vertex) in face.point_loops.iter().enumerate() {
            let vertex = self.vertex(*vertex)?;
            let lp = self.w.fresh(format!("VERTEX_LOOP('',#{vertex})"));
            let kind = if face.loops.is_empty() && loop_index == 0 { "FACE_OUTER_BOUND" } else { "FACE_BOUND" };
            bounds.push(self.w.fresh(format!("{kind}('',#{lp},.T.)")));
        }
        if let Some(note) = &emitted.note {
            self.warnings.push(format!("{}: face {index}: {note}", self.name));
        }
        Ok(self.w.fresh(format!("ADVANCED_FACE('',({}),#{},{})", refs(&bounds), emitted.id, flag(!reverse))))
    }

    /// One edge's `EDGE_CURVE`s, in increasing parameter, or why it is not written. STEP's
    /// `same_sense` is `.T.` because the model's edges already run along increasing parameter of
    /// their curve, so an edge cut at a meridian is written as one `EDGE_CURVE` per piece, all on
    /// the same curve, each between the vertices the cut put there.
    fn edge(&mut self, index: usize) -> Result<Vec<u64>, String> {
        if let Some(pieces) = self.edges.get(index).and_then(Option::as_ref) {
            return Ok(pieces.clone());
        }
        let body = self.body;
        let edge = body.edges.get(index).ok_or_else(|| "the body does not hold it".to_string())?;
        let curve = body.curves.get(edge.curve).ok_or_else(|| format!("its curve {} is not in the body", edge.curve))?;
        let geometry = self.curve_entity(curve)?;
        let [start, end] = edge.vertices;
        let params: Vec<f64> = self.splits.get(index).and_then(Option::as_ref).map_or_else(Vec::new, |split| split.params.clone());
        let mut ends = Vec::with_capacity(params.len() + 2);
        ends.push(self.vertex(start)?);
        for (cut, t) in params.iter().enumerate() {
            let written = self.splits.get(index).and_then(Option::as_ref).and_then(|split| split.vertices.get(cut)).copied().flatten();
            let id = match written {
                Some(id) => id,
                None => {
                    let point = curve.eval(*t);
                    let position = self.point(point)?;
                    let id = self.w.fresh(format!("VERTEX_POINT('',#{position})"));
                    if let Some(split) = self.splits.get_mut(index).and_then(Option::as_mut).and_then(|split| split.vertices.get_mut(cut)) {
                        *split = Some(id);
                    }
                    id
                }
            };
            ends.push(id);
        }
        ends.push(self.vertex(end)?);
        let mut pieces = Vec::with_capacity(ends.len() - 1);
        for pair in ends.windows(2) {
            let (Some(&from), Some(&to)) = (pair.first(), pair.get(1)) else { continue };
            pieces.push(self.w.fresh(format!("EDGE_CURVE('',#{from},#{to},#{geometry},.T.)")));
        }
        if let Some(slot) = self.edges.get_mut(index) {
            *slot = Some(pieces.clone());
        }
        Ok(pieces)
    }

    fn vertex(&mut self, index: usize) -> Result<u64, String> {
        if let Some(id) = self.vertices.get(index).copied().flatten() {
            return Ok(id);
        }
        let body = self.body;
        let vertex = body.vertices.get(index).ok_or_else(|| format!("vertex {index} is not in the body"))?;
        let point = self.point(vertex.point)?;
        let id = self.w.fresh(format!("VERTEX_POINT('',#{point})"));
        if let Some(slot) = self.vertices.get_mut(index) {
            *slot = Some(id);
        }
        Ok(id)
    }

    fn surface(&mut self, index: usize) -> Result<Emitted, String> {
        if let Some(emitted) = self.surfaces.get(index).cloned().flatten() {
            return Ok(emitted);
        }
        let body = self.body;
        let surface = body.surfaces.get(index).ok_or_else(|| format!("its surface {index} is not in the body"))?;
        let emitted = self.surface_entity(surface)?;
        if let Some(slot) = self.surfaces.get_mut(index) {
            *slot = Some(emitted.clone());
        }
        Ok(emitted)
    }

    /// The surface as its exact STEP entity, or why STEP has none: the refusal names the kind.
    fn surface_entity(&mut self, surface: &Surface) -> Result<Emitted, String> {
        let exact = |id| Ok(Emitted { id, note: None });
        match surface {
            Surface::Plane { origin, normal, u_dir } => {
                let position = self.axis2(*origin, *normal, *u_dir)?;
                exact(self.w.shared(format!("PLANE('',#{position})")))
            }
            Surface::Cone { origin, axis, ref_dir, radius, half_angle } => {
                let radius = self.place.length(*radius);
                if !radius.is_finite() || !half_angle.is_finite() {
                    return Err("a cone whose radius or half angle is not a number".into());
                }
                let position = self.axis2(*origin, *axis, *ref_dir)?;
                if *half_angle == 0.0 {
                    if !(radius > 0.0) {
                        return Err(format!("a cylinder of radius {} mm", real(radius)));
                    }
                    return exact(self.w.shared(format!("CYLINDRICAL_SURFACE('',#{position},{})", real(radius))));
                }
                if !(radius >= 0.0) {
                    return Err(format!("a cone of negative radius {} mm", real(radius)));
                }
                if !(half_angle.abs() < std::f64::consts::FRAC_PI_2 && half_angle.abs() > 1e-12) {
                    return Err(format!("a cone of half angle {} rad", real(*half_angle)));
                }
                exact(self.w.shared(format!("CONICAL_SURFACE('',#{position},{},{})", real(radius), real(*half_angle))))
            }
            Surface::Sphere { center, axis, ref_dir, radius } => {
                let radius = self.place.length(*radius);
                if !(radius > 0.0 && radius.is_finite()) {
                    return Err(format!("a sphere of radius {} mm", real(radius)));
                }
                let position = self.axis2(*center, *axis, *ref_dir)?;
                exact(self.w.shared(format!("SPHERICAL_SURFACE('',#{position},{})", real(radius))))
            }
            Surface::Torus { center, axis, ref_dir, major, minor } => {
                let major = self.place.length(*major);
                let minor = self.place.length(*minor);
                if !(major.is_finite() && minor > 0.0 && minor.is_finite()) {
                    return Err(format!("a torus of radii {} and {} mm", real(major), real(minor)));
                }
                let position = self.axis2(*center, *axis, *ref_dir)?;
                exact(self.w.shared(format!("TOROIDAL_SURFACE('',#{position},{},{})", real(major), real(minor))))
            }
            Surface::BSpline(bspline) => self.bspline_surface_entity(bspline),
            Surface::Extrusion { curve, dir } => {
                let profile = self.curve_entity(curve)?;
                let axis = self.vector(*dir)?;
                exact(self.w.shared(format!("SURFACE_OF_LINEAR_EXTRUSION('',#{profile},#{axis})")))
            }
            Surface::Revolution { curve, origin, axis } => {
                let profile = self.curve_entity(curve)?;
                let axis = self.axis1(*origin, *axis)?;
                exact(self.w.shared(format!("SURFACE_OF_REVOLUTION('',#{profile},#{axis})")))
            }
            Surface::Ruled { from, to } => {
                let surface = ruled_surface(from, to)?;
                self.bspline_surface_entity(&surface).map_err(|why| format!("a ruled surface: {why}"))
            }
            Surface::ArcSweep { .. } => Err("an arc sweep surface is not written".into()),
            Surface::RollingBall { radius, stored, .. } => match stored {
                None => Err("a rolling-ball blend stored without its approximation is not written".into()),
                Some(stored) => {
                    let mut emitted = self.surface_entity(stored)?;
                    emitted.note = Some(format!(
                        "a rolling-ball blend (ball radius {} mm) is written as the file's stored approximation of it, not as the exact blend",
                        real(self.place.length(*radius))
                    ));
                    Ok(emitted)
                }
            },
            Surface::Offset { .. } => Err("an offset surface is not written".into()),
            Surface::Unknown(why) => Err(format!("an unknown surface ({why})")),
        }
    }

    /// `AXIS2_PLACEMENT_3D` of a surface: origin, axis, and the reference direction that fixes
    /// where its parameter zero is.
    fn axis2(&mut self, origin: P3, axis: P3, ref_dir: P3) -> Result<u64, String> {
        let point = self.point(origin)?;
        let z = self.direction(axis)?;
        let x = self.direction(ref_dir)?;
        Ok(self.w.shared(format!("AXIS2_PLACEMENT_3D('',#{point},#{z},#{x})")))
    }

    fn axis1(&mut self, origin: P3, axis: P3) -> Result<u64, String> {
        let point = self.point(origin)?;
        let direction = self.direction(axis)?;
        Ok(self.w.shared(format!("AXIS1_PLACEMENT('',#{point},#{direction})")))
    }

    fn point(&mut self, p: P3) -> Result<u64, String> {
        let p = self.place.point(p);
        if !p.iter().all(|x| x.is_finite()) {
            return Err("a point that is not a finite number".into());
        }
        Ok(self.w.shared(format!("CARTESIAN_POINT('',({}))", coords(p))))
    }

    fn direction(&mut self, d: P3) -> Result<u64, String> {
        let d = self.place.direction(d);
        if !(norm(d) > 0.5 && d.iter().all(|x| x.is_finite())) {
            return Err("a direction of no length".into());
        }
        Ok(self.w.shared(format!("DIRECTION('',({}))", coords(d))))
    }

    /// A `VECTOR` of magnitude 1: a line's and an extrusion's parameter is then a length in
    /// millimetres, as the model's is.
    fn vector(&mut self, d: P3) -> Result<u64, String> {
        let direction = self.direction(d)?;
        Ok(self.w.shared(format!("VECTOR('',#{direction},{})", real(1.0))))
    }

    /// The curve as its exact STEP entity, or why STEP has none: the refusal names the kind.
    fn curve_entity(&mut self, curve: &Curve) -> Result<u64, String> {
        match curve {
            Curve::Line { origin, dir } => {
                let point = self.point(*origin)?;
                let vector = self.vector(*dir)?;
                Ok(self.w.shared(format!("LINE('',#{point},#{vector})")))
            }
            Curve::Ellipse { center, normal, major_dir, major, minor } => {
                let major = self.place.length(*major);
                let minor = self.place.length(*minor);
                if !(major > 0.0 && minor > 0.0 && major.is_finite() && minor.is_finite()) {
                    return Err(format!("an ellipse of semi axes {} and {} mm", real(major), real(minor)));
                }
                let position = self.axis2(*center, *normal, *major_dir)?;
                if (major - minor).abs() <= 1e-12 * major.abs() {
                    return Ok(self.w.shared(format!("CIRCLE('',#{position},{})", real(major))));
                }
                Ok(self.w.shared(format!("ELLIPSE('',#{position},{},{})", real(major), real(minor))))
            }
            Curve::BSpline(bspline) => self.bspline_curve_entity(bspline),
            Curve::Interpolated { params, points } => {
                let bspline = interpolated_bspline(params, points)?;
                self.bspline_curve_entity(&bspline)
            }
            Curve::OnSurface { surface, pcurve } => match &**surface {
                // A curve on a plane lifts exactly: the parameter curve's poles, placed.
                Surface::Plane { origin, normal, u_dir } => {
                    if !pcurve.is_valid() {
                        return Err("a curve on a plane whose parameter curve is malformed".into());
                    }
                    let y = cross(*normal, *u_dir);
                    let poles = pcurve.poles.iter().map(|&[u, v]| add(*origin, add(scale(*u_dir, u), scale(y, v)))).collect();
                    let lifted = BSplineCurve {
                        degree: pcurve.degree,
                        knots: pcurve.knots.clone(),
                        mults: pcurve.mults.clone(),
                        poles,
                        weights: pcurve.weights.clone(),
                        periodic: false,
                    };
                    self.bspline_curve_entity(&lifted)
                }
                other => Err(format!("a curve on a {} surface, which lifts exactly only on a plane", other.kind())),
            },
            Curve::Helix(helix) => {
                // STEP has no HELIX entity: a helix is written as the model's own B-spline of it
                // ([`Helix::bspline`]: degree 7, C3, within 6e-10 of its radius — brep.rs), which
                // the kernel reads like any other B_SPLINE_CURVE_WITH_KNOTS.
                self.bspline_curve_entity(&helix.bspline(helix.spans))
            }
            Curve::Unknown(why) => Err(format!("an unknown curve ({why})")),
        }
    }

    fn bspline_curve_entity(&mut self, bspline: &BSplineCurve) -> Result<u64, String> {
        if !bspline.is_valid() {
            return Err("a B-spline curve whose control points and knots disagree".into());
        }
        if !bspline.knots.iter().all(|x| x.is_finite()) || !bspline.mults.iter().all(|m| *m > 0) {
            return Err("a B-spline curve with a knot that is not a number".into());
        }
        let mut points = Vec::with_capacity(bspline.poles.len());
        for &pole in &bspline.poles {
            points.push(format!("#{}", self.point(pole)?));
        }
        let degree = bspline.degree;
        let net = points.join(",");
        let knots = reals(&bspline.knots);
        let mults = ints(&bspline.mults);
        let closed = flag(bspline.periodic);
        // `self_intersect` is unknown: the model does not record it.
        let common = format!("{degree},({net}),.UNSPECIFIED.,{closed},.U.");
        Ok(match &bspline.weights {
            None => self.w.shared(format!("B_SPLINE_CURVE_WITH_KNOTS('',{common},{mults},{knots},.UNSPECIFIED.)")),
            Some(weights) => {
                if weights.len() != bspline.poles.len() || !weights.iter().all(|x| x.is_finite()) {
                    return Err("a rational B-spline curve whose weights do not match its control points".into());
                }
                self.w.shared(format!(
                    "(BOUNDED_CURVE()B_SPLINE_CURVE({common})B_SPLINE_CURVE_WITH_KNOTS({mults},{knots},.UNSPECIFIED.)CURVE()GEOMETRIC_REPRESENTATION_ITEM()RATIONAL_B_SPLINE_CURVE({})REPRESENTATION_ITEM(''))",
                    reals(weights)
                ))
            }
        })
    }

    fn bspline_surface_entity(&mut self, bspline: &BSplineSurface) -> Result<Emitted, String> {
        if !bspline.is_valid() {
            return Err("a B-spline surface whose control net and knots disagree".into());
        }
        if !bspline.u_knots.iter().chain(&bspline.v_knots).all(|x| x.is_finite()) {
            return Err("a B-spline surface with a knot that is not a number".into());
        }
        let mut net: Vec<String> = Vec::with_capacity(bspline.nu);
        let mut weight_rows: Vec<String> = Vec::with_capacity(bspline.nu);
        for row in 0..bspline.nu {
            let start = row.checked_mul(bspline.nv).ok_or_else(|| "a B-spline surface of impossible size".to_string())?;
            let poles = bspline.poles.get(start..start + bspline.nv).ok_or_else(|| "a B-spline surface with a short control net".to_string())?;
            let mut points = Vec::with_capacity(bspline.nv);
            for &pole in poles {
                points.push(format!("#{}", self.point(pole)?));
            }
            net.push(format!("({})", points.join(",")));
            if let Some(weights) = &bspline.weights {
                let row = weights.get(start..start + bspline.nv).ok_or_else(|| "a rational B-spline surface with short weight rows".to_string())?;
                if !row.iter().all(|x| x.is_finite()) {
                    return Err("a rational B-spline surface with a weight that is not a number".into());
                }
                weight_rows.push(reals(row));
            }
        }
        let (u_degree, v_degree) = (bspline.u_degree, bspline.v_degree);
        let net = net.join(",");
        // Periodic surfaces are stored clamped and closed, so the knots go in as they are.
        let u_closed = flag(bspline.u_closed || bspline.u_periodic);
        let v_closed = flag(bspline.v_closed || bspline.v_periodic);
        let common = format!("{u_degree},{v_degree},({net}),.UNSPECIFIED.,{u_closed},{v_closed},.U.");
        let knots =
            format!("{},{},{},{},.UNSPECIFIED.", ints(&bspline.u_mults), ints(&bspline.v_mults), reals(&bspline.u_knots), reals(&bspline.v_knots));
        let id = match &bspline.weights {
            None => self.w.shared(format!("B_SPLINE_SURFACE_WITH_KNOTS('',{common},{knots})")),
            Some(_) => self.w.shared(format!(
                "(BOUNDED_SURFACE()B_SPLINE_SURFACE({common})B_SPLINE_SURFACE_WITH_KNOTS({knots})GEOMETRIC_REPRESENTATION_ITEM()RATIONAL_B_SPLINE_SURFACE(({}))REPRESENTATION_ITEM('')SURFACE())",
                weight_rows.join(",")
            )),
        };
        Ok(Emitted { id, note: None })
    }
}

/// A ruled surface's track as the B-spline the model holds, or why the track cannot be one.
fn ruled_track(curve: &Curve) -> Result<BSplineCurve, String> {
    match curve {
        Curve::Helix(helix) => Ok(helix.bspline(helix.spans)),
        Curve::BSpline(bspline) if bspline.is_valid() => Ok(bspline.clone()),
        Curve::BSpline(_) => Err("a malformed B-spline track".into()),
        other => Err(format!("a {} track", other.kind())),
    }
}

/// The two tracks as one B-spline surface, or why they cannot be one surface: STEP has no
/// ruled-surface entity, and a ruled surface is exactly the linear blend of its tracks, a
/// B-spline of degree 1 along u and the tracks' degree along v.
fn ruled_surface(from: &Curve, to: &Curve) -> Result<BSplineSurface, String> {
    let refused = |why: String| format!("a ruled surface with {why} is not written");
    let from = ruled_track(from).map_err(refused)?;
    let to = ruled_track(to).map_err(refused)?;
    if !(from.degree == to.degree && from.knots == to.knots && from.mults == to.mults && from.periodic == to.periodic) {
        return Err("a ruled surface whose tracks are not B-splines on the same knots".into());
    }
    let weights = match (&from.weights, &to.weights) {
        (None, None) => None,
        // Equal weights on both rows: the projective blend is the affine one, `(1-u)·from+u·to`.
        (Some(a), Some(b)) if a == b => Some([a.clone(), b.clone()].concat()),
        (Some(_), Some(_)) => {
            return Err("a ruled surface whose tracks are rational with different weights is not written".into());
        }
        _ => return Err("a ruled surface whose tracks are not both rational or both non-rational".into()),
    };
    Ok(BSplineSurface {
        u_degree: 1,
        v_degree: from.degree,
        u_knots: vec![0.0, 1.0],
        u_mults: vec![2, 2],
        v_knots: from.knots.clone(),
        v_mults: from.mults.clone(),
        nu: 2,
        nv: from.poles.len(),
        poles: from.poles.iter().chain(&to.poles).copied().collect(),
        weights,
        u_periodic: false,
        v_periodic: from.periodic,
        u_closed: false,
        v_closed: from.periodic,
    })
}

/// Whether STEP's natural normal of the surface is the model's reversed. It never is, for any
/// surface this writer emits: STEP's `u` and `v` are the model's, `SURFACE_OF_REVOLUTION`
/// included, where STEP's `u` is the angle just as the model's is
/// (`solidcore/crates/solidcore-step/src/topology/swept.rs:421-430`), so both parametric normals
/// are ∂/∂u × ∂/∂v of the same parameters and coincide. The seam stays so that a surface which
/// ever disagrees has one place to say so.
fn step_flips(_surface: &Surface) -> bool {
    false
}

/// The model's `Interpolated` curve as an exact B-spline: on each span the model evaluates the
/// cubic Lagrange polynomial through the four points around it, and that polynomial is the same
/// Bézier piece here (degree 1 below four points, where the model interpolates linearly).
///
/// `Err` when the curve is malformed, or when a span's Bézier does not reproduce the model's own
/// evaluation: the edge is then left out rather than written approximately.
fn interpolated_bspline(params: &[f64], points: &[P3]) -> Result<BSplineCurve, String> {
    let count = params.len();
    if points.len() != count {
        return Err("an interpolated curve whose parameters and points disagree".into());
    }
    if count < 2 {
        return Err("an interpolated curve of fewer than two points".into());
    }
    if !params.iter().all(|x| x.is_finite()) || !params.windows(2).all(|w| w[0] < w[1]) {
        return Err("an interpolated curve whose parameters are not increasing".into());
    }
    if count < 4 {
        // A clamped linear B-spline: repeated ends, simple interior knots, so the multiplicities
        // sum to `poles + degree + 1`, which is what [`BSplineCurve::is_valid`] requires.
        let mut mults = vec![1; count];
        mults[0] = 2;
        mults[count - 1] = 2;
        return Ok(BSplineCurve { degree: 1, knots: params.to_vec(), mults, poles: points.to_vec(), weights: None, periodic: false });
    }
    let spans = count - 1;
    let mut poles: Vec<P3> = Vec::with_capacity(3 * spans + 1);
    for span in 0..spans {
        // The four points the model's evaluation uses on this span: the window it walks.
        let first = span.saturating_sub(1).min(count - 4);
        let knots: [f64; 4] = params
            .get(first..first + 4)
            .and_then(|w| <[f64; 4]>::try_from(w).ok())
            .ok_or_else(|| "an interpolated curve with a short parameter window".to_string())?;
        let window: [P3; 4] = points
            .get(first..first + 4)
            .and_then(|w| <[P3; 4]>::try_from(w).ok())
            .ok_or_else(|| "an interpolated curve with a short point window".to_string())?;
        let (start, end) = (params[span], params[span + 1]);
        let last = newton_value(&knots, &window, end);
        let is_first = poles.is_empty();
        if is_first {
            poles.push(newton_value(&knots, &window, start));
        }
        let first_control = *poles.last().ok_or_else(|| "an interpolated curve with no control point".to_string())?;
        let third = (end - start) / 3.0;
        poles.push(add(first_control, scale(newton_derivative(&knots, &window, start), third)));
        poles.push(sub(last, scale(newton_derivative(&knots, &window, end), third)));
        poles.push(last);
    }
    let mut mults = vec![3; count];
    mults[0] = 4;
    mults[spans] = 4;
    let curve = BSplineCurve { degree: 3, knots: params.to_vec(), mults, poles, weights: None, periodic: false };
    if !curve.is_valid() {
        return Err("an interpolated curve whose B-spline is malformed".into());
    }
    // What the curve is written as must be what the model evaluates, not merely near it.
    let model = Curve::Interpolated { params: params.to_vec(), points: points.to_vec() };
    let size = points.iter().fold(1.0_f64, |size, p| size.max(norm(*p)));
    for span in 0..spans {
        for fraction in [0.25, 0.5, 0.75] {
            let t = params[span] + (params[span + 1] - params[span]) * fraction;
            if !(norm(sub(curve.eval(t), model.eval(t))) <= 1e-9 * size) {
                return Err(format!("the interpolation of points {} to {} is not this cubic within 1e-9 mm", span, span + 1));
            }
        }
    }
    Ok(curve)
}

/// The Newton form's coefficients of the cubic through `points` at `knots` (divided differences).
fn newton_coefficients(knots: &[f64; 4], points: &[P3; 4]) -> [P3; 4] {
    let mut differences = *points;
    let mut coefficients = *points;
    for order in 1..4 {
        for k in (order..4).rev() {
            differences[k] = scale(sub(differences[k], differences[k - 1]), 1.0 / (knots[k] - knots[k - order]));
        }
        coefficients[order] = differences[order];
    }
    coefficients
}

fn newton_value(knots: &[f64; 4], points: &[P3; 4], t: f64) -> P3 {
    let c = newton_coefficients(knots, points);
    let mut value = c[3];
    for k in (0..3).rev() {
        value = add(c[k], scale(value, t - knots[k]));
    }
    value
}

fn newton_derivative(knots: &[f64; 4], points: &[P3; 4], t: f64) -> P3 {
    let c = newton_coefficients(knots, points);
    // P'(t) = c1 + c2 ((t - a0) + (t - a1)) + c3 ((t - a0)(t - a1) + (t - a0)(t - a2) + (t - a1)(t - a2)).
    let cross = |i: usize, j: usize| (t - knots[i]) * (t - knots[j]);
    let second = scale(c[2], (t - knots[0]) + (t - knots[1]));
    let third = scale(c[3], cross(0, 1) + cross(0, 2) + cross(1, 2));
    add(c[1], add(second, third))
}

/// A Part 21 real, as `crates/kernel`'s writer spells it: Rust's shortest round-tripping decimal,
/// given a `.` so it is a real and an `E` exponent. A value that is not finite has no Part 21
/// form: it is written `0.` and never reaches here, because every emitter refuses it first.
fn real(x: f64) -> String {
    if !x.is_finite() {
        return "0.".into();
    }
    let text = format!("{x:?}");
    match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => {
            let mantissa = if mantissa.contains('.') { mantissa.to_string() } else { format!("{mantissa}.") };
            format!("{mantissa}E{exponent}")
        }
        None if text.contains('.') => text,
        None => format!("{text}."),
    }
}

/// A Part 21 string literal: quotes doubled, backslash doubled, control characters dropped, and
/// anything above ASCII in the `\X2\`/`\X4\` escapes ISO 10303-21 defines.
fn string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('\'');
    for c in text.chars() {
        match c {
            '\'' => out.push_str("''"),
            '\\' => out.push_str("\\\\"),
            c if c.is_ascii() && !c.is_ascii_control() => out.push(c),
            c if c.is_ascii_control() => {}
            c if u32::from(c) <= 0xFFFF => {
                let _ = write!(out, "\\X2\\{:04X}\\X0\\", u32::from(c));
            }
            c => {
                let _ = write!(out, "\\X4\\{:08X}\\X0\\", u32::from(c));
            }
        }
    }
    out.push('\'');
    out
}

fn coords(p: P3) -> String {
    format!("{},{},{}", real(p[0]), real(p[1]), real(p[2]))
}

fn flag(value: bool) -> &'static str {
    if value { ".T." } else { ".F." }
}

fn refs(ids: &[u64]) -> String {
    refs_of(ids.iter().map(|id| format!("#{id}")))
}

/// A STEP list of reals, parentheses included: `(0.,1.,2.)`. Part 21 asks for the parentheses, and
/// the reader refuses a bare run of numbers where it expects a list.
fn reals(values: &[f64]) -> String {
    format!("({})", refs_of(values.iter().map(|x| real(*x))))
}

/// A STEP list of integers, parentheses included: `(2,1,2)`.
fn ints(values: &[usize]) -> String {
    format!("({})", refs_of(values.iter().map(|x| x.to_string())))
}

fn refs_of(items: impl Iterator<Item = String>) -> String {
    let mut out = String::new();
    for (index, item) in items.enumerate() {
        if index > 0 {
            out.push(',');
        }
        out.push_str(&item);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::super::brep::{BSplineCurve, BSplineCurve2d, BlendSupport, Coedge, Edge, Face, Helix, Lump, Shell, Vertex, helix_spans};
    use super::*;
    use solidcraft_kernel::measure;

    /// The box `[0, 10]^3`: six planes, twelve shared lines, eight vertices, every edge used once
    /// each way, so it is a closed solid.
    fn cube() -> Body {
        let corners = [
            [0.0, 0.0, 0.0],
            [10.0, 0.0, 0.0],
            [10.0, 10.0, 0.0],
            [0.0, 10.0, 0.0],
            [0.0, 0.0, 10.0],
            [10.0, 0.0, 10.0],
            [10.0, 10.0, 10.0],
            [0.0, 10.0, 10.0],
        ];
        let faces: [(P3, P3, [usize; 4]); 6] = [
            ([0.0, 0.0, -1.0], [1.0, 0.0, 0.0], [0, 3, 2, 1]),
            ([0.0, 0.0, 1.0], [1.0, 0.0, 0.0], [4, 5, 6, 7]),
            ([0.0, -1.0, 0.0], [1.0, 0.0, 0.0], [0, 1, 5, 4]),
            ([0.0, 1.0, 0.0], [1.0, 0.0, 0.0], [3, 7, 6, 2]),
            ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0, 4, 7, 3]),
            ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1, 2, 6, 5]),
        ];
        let mut edges: Vec<Edge> = Vec::new();
        let mut curves: Vec<Curve> = Vec::new();
        let mut surfaces: Vec<Surface> = Vec::new();
        let mut out: Vec<Face> = Vec::new();
        let mut seen: std::collections::HashMap<(usize, usize), usize> = std::collections::HashMap::new();
        for (normal, u_dir, quad) in faces {
            let mut lp = Vec::new();
            for k in 0..4 {
                let (a, b) = (quad[k], quad[(k + 1) % 4]);
                let key = (a.min(b), a.max(b));
                let edge = match seen.get(&key) {
                    Some(&edge) => edge,
                    None => {
                        let (p, q) = (corners[key.0], corners[key.1]);
                        let direction = sub(q, p);
                        let edge = edges.len();
                        edges.push(Edge { curve: curves.len(), t: [0.0, norm(direction)], vertices: [key.0, key.1], tolerance: 0.0 });
                        curves.push(Curve::Line { origin: p, dir: normalize(direction) });
                        seen.insert(key, edge);
                        edge
                    }
                };
                lp.push(Coedge { edge, forward: a == key.0 });
            }
            surfaces.push(Surface::Plane { origin: corners[quad[0]], normal, u_dir });
            out.push(Face { surface: surfaces.len() - 1, reversed: false, double_sided: false, loops: vec![lp], point_loops: Vec::new() });
        }
        Body {
            lumps: vec![Lump { shells: vec![Shell { faces: (0..out.len()).collect(), wire_edges: Vec::new() }] }],
            faces: out,
            edges,
            vertices: corners.iter().map(|&point| Vertex { point, tolerance: 0.0 }).collect(),
            curves,
            surfaces,
            transform: None,
        }
    }

    /// A body of one face on `surface`, whose one loop is the closed edge on `curve` at
    /// `[10, 0, 0]`: enough to see which entity the writer makes of the surface or the curve.
    fn one_face(surface: Surface, curve: Curve) -> Body {
        Body {
            lumps: vec![Lump { shells: vec![Shell { faces: vec![0], wire_edges: Vec::new() }] }],
            faces: vec![Face {
                surface: 0,
                reversed: false,
                double_sided: false,
                loops: vec![vec![Coedge { edge: 0, forward: true }]],
                point_loops: Vec::new(),
            }],
            edges: vec![Edge { curve: 0, t: [0.0, 1.0], vertices: [0, 0], tolerance: 0.0 }],
            vertices: vec![Vertex { point: [10.0, 0.0, 0.0], tolerance: 0.0 }],
            curves: vec![curve],
            surfaces: vec![surface],
            transform: None,
        }
    }

    fn line() -> Curve {
        Curve::Line { origin: [0.0, 0.0, 0.0], dir: [1.0, 0.0, 0.0] }
    }

    fn plane() -> Surface {
        Surface::Plane { origin: [0.0; 3], normal: [0.0, 0.0, 1.0], u_dir: [1.0, 0.0, 0.0] }
    }

    fn write(body: &Body) -> (String, Vec<String>) {
        bodies_to_step(&[("Part", body)], "part.step").expect("a body writes")
    }

    /// `a` against `b`, relatively.
    fn rel(a: f64, b: f64) -> f64 {
        (a - b).abs() / b.abs().max(1e-9)
    }

    fn faces_written(text: &str) -> usize {
        text.matches("ADVANCED_FACE(").count()
    }

    /// A clamped cubic four-point B-spline surface on the unit square.
    fn bspline_surface() -> BSplineSurface {
        BSplineSurface {
            u_degree: 3,
            v_degree: 3,
            u_knots: vec![0.0, 1.0],
            u_mults: vec![4, 4],
            v_knots: vec![0.0, 1.0],
            v_mults: vec![4, 4],
            nu: 4,
            nv: 4,
            poles: (0..16).map(|i| [f64::from(i % 4), f64::from(i / 4), 5.0]).collect(),
            weights: None,
            u_periodic: false,
            v_periodic: false,
            u_closed: false,
            v_closed: false,
        }
    }

    /// A helix about z of `radius` millimetres, `turns` turns at two millimetres a turn, in the
    /// spans its B-spline takes.
    fn helix(radius: f64, turns: f64) -> Helix {
        Helix {
            center: [0.0; 3],
            major: [radius, 0.0, 0.0],
            minor: [0.0, radius, 0.0],
            pitch: [0.0, 0.0, 2.0],
            scale: 1.0,
            growth: 0.0,
            range: [0.0, std::f64::consts::TAU * turns],
            spans: helix_spans(turns, 2160).unwrap_or(12),
        }
    }

    #[test]
    fn a_cube_is_a_closed_manifold_solid_brep() {
        let (text, warnings) = write(&cube());
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(faces_written(&text), 6);
        for entity in [
            "ISO-10303-21;",
            "FILE_DESCRIPTION(('part.step'),'2;1');",
            "FILE_SCHEMA(('AUTOMOTIVE_DESIGN'));",
            "SI_UNIT(.MILLI.,.METRE.)",
            "PRODUCT('Part','Part'",
            "PRODUCT_DEFINITION(",
            "ADVANCED_BREP_SHAPE_REPRESENTATION('Part'",
            "MANIFOLD_SOLID_BREP('Part'",
            "CLOSED_SHELL(",
            "FACE_OUTER_BOUND(",
            "EDGE_LOOP(",
            "ORIENTED_EDGE('',*,*,",
            "EDGE_CURVE(",
            "VERTEX_POINT(",
            "PLANE(",
            "LINE(",
            "CARTESIAN_POINT(",
            "END-ISO-10303-21;",
        ] {
            assert!(text.contains(entity), "{entity} missing:\n{text}");
        }
        assert!(!text.contains("OPEN_SHELL("), "{text}");
        assert!(!text.contains("PCURVE"), "a PCURVE is a correctness risk:\n{text}");
        assert_eq!(text.matches("VERTEX_POINT(").count(), 8);
        assert_eq!(text.matches("EDGE_CURVE(").count(), 12);
    }

    #[test]
    fn an_open_body_is_a_shell_based_surface_model() {
        let (text, warnings) = write(&one_face(plane(), line()));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(text.contains("SHELL_BASED_SURFACE_MODEL('Part'"));
        assert!(text.contains("MANIFOLD_SURFACE_SHAPE_REPRESENTATION('Part'"));
        assert!(text.contains("OPEN_SHELL("));
        assert!(!text.contains("MANIFOLD_SOLID_BREP("));
    }

    #[test]
    fn every_expressible_surface_kind_is_written_without_a_warning() {
        let cylinder = Surface::Cone { origin: [0.0; 3], axis: [0.0, 0.0, 1.0], ref_dir: [1.0, 0.0, 0.0], radius: 5.0, half_angle: 0.0 };
        let cone =
            Surface::Cone { origin: [0.0; 3], axis: [0.0, 0.0, 1.0], ref_dir: [1.0, 0.0, 0.0], radius: 5.0, half_angle: std::f64::consts::FRAC_PI_4 };
        let sphere = Surface::Sphere { center: [0.0; 3], axis: [0.0, 0.0, 1.0], ref_dir: [1.0, 0.0, 0.0], radius: 5.0 };
        let torus = Surface::Torus { center: [0.0; 3], axis: [0.0, 0.0, 1.0], ref_dir: [1.0, 0.0, 0.0], major: 10.0, minor: 2.0 };
        let revolution = Surface::Revolution { curve: line(), origin: [0.0; 3], axis: [0.0, 0.0, 1.0] };
        let extrusion = Surface::Extrusion { curve: line(), dir: [0.0, 0.0, 1.0] };
        let ruled = Surface::Ruled { from: Curve::Helix(helix(10.0, 1.0)), to: Curve::Helix(helix(8.0, 1.0)) };
        let table: [(Surface, &str); 8] = [
            (cylinder, "CYLINDRICAL_SURFACE("),
            (cone, "CONICAL_SURFACE("),
            (sphere, "SPHERICAL_SURFACE("),
            (torus, "TOROIDAL_SURFACE("),
            (Surface::BSpline(bspline_surface()), "B_SPLINE_SURFACE_WITH_KNOTS("),
            (revolution, "SURFACE_OF_REVOLUTION("),
            (extrusion, "SURFACE_OF_LINEAR_EXTRUSION("),
            (ruled, "B_SPLINE_SURFACE_WITH_KNOTS("),
        ];
        for (surface, entity) in table {
            let (text, warnings) = write(&one_face(surface.clone(), line()));
            assert!(warnings.is_empty(), "{entity}: {warnings:?}");
            assert_eq!(faces_written(&text), 1, "{entity}:\n{text}");
            assert!(text.contains(entity), "{entity} missing:\n{text}");
        }
        // The revolution's axis and the extrusion's vector are entities of their own.
        assert!(
            write(&one_face(Surface::Revolution { curve: line(), origin: [0.0; 3], axis: [0.0, 0.0, 1.0] }, line())).0.contains("AXIS1_PLACEMENT(")
        );
        assert!(write(&one_face(Surface::Extrusion { curve: line(), dir: [0.0, 0.0, 1.0] }, line())).0.contains("VECTOR("));
    }

    #[test]
    fn a_rational_surface_is_written_as_the_complex_entity() {
        let mut surface = bspline_surface();
        surface.weights = Some(vec![0.5; 16]);
        let (text, warnings) = write(&one_face(Surface::BSpline(surface), line()));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(text.contains("(BOUNDED_SURFACE()B_SPLINE_SURFACE("), "{text}");
        assert!(text.contains("RATIONAL_B_SPLINE_SURFACE(("), "{text}");
        assert!(text.contains("B_SPLINE_SURFACE_WITH_KNOTS("), "{text}");
    }

    #[test]
    fn a_ruled_surface_of_rational_tracks_with_different_weights_is_refused() {
        // Two rational tracks on the same knots, so only the weights differ: their projective
        // blend is not `(1-u)·from + u·to`, and the writer refuses it instead of writing a
        // surface that is not the ruled one.
        let track = |weights: [f64; 3]| {
            Curve::BSpline(BSplineCurve {
                degree: 2,
                knots: vec![0.0, 1.0],
                mults: vec![3, 3],
                poles: vec![[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
                weights: Some(weights.to_vec()),
                periodic: false,
            })
        };
        let ruled = Surface::Ruled { from: track([1.0, 1.0, 1.0]), to: track([1.0, std::f64::consts::FRAC_1_SQRT_2, 1.0]) };
        let (text, warnings) = write(&one_face(ruled, line()));
        assert_eq!(faces_written(&text), 0, "a refused ruled surface writes no face:\n{text}");
        assert!(!text.contains("B_SPLINE_SURFACE("), "{text}");
        let naming: Vec<&String> = warnings.iter().filter(|w| w.contains("ruled")).collect();
        assert_eq!(naming.len(), 1, "{warnings:?}");
        assert!(naming[0].contains("face 0 is left out") && naming[0].contains("different weights"), "{warnings:?}");
        // The same weights on both rows blend to the affine `(1-u)·from + u·to`, so they are written.
        let equal = Surface::Ruled { from: track([0.5; 3]), to: track([0.5; 3]) };
        let (text, warnings) = write(&one_face(equal, line()));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(faces_written(&text), 1, "{text}");
    }

    #[test]
    fn every_refused_surface_kind_leaves_its_face_out_and_names_the_kind() {
        let ruled = Surface::Ruled { from: line(), to: Curve::Line { origin: [0.0, 10.0, 0.0], dir: [1.0, 0.0, 0.0] } };
        let arc_sweep = Surface::ArcSweep { sections: vec![line()], weights: vec![1.0] };
        let blend = Surface::RollingBall {
            supports: Box::new([BlendSupport::Curve(line()), BlendSupport::Curve(line())]),
            spine: line(),
            range: [0.0, 1.0],
            needed: [0.0, 1.0],
            radius: 2.0,
            stored: None,
        };
        let offset = Surface::Offset { basis: Box::new(plane()), distance: 1.0 };
        let unknown = Surface::Unknown("a surface the file did not describe".into());
        let table: [(Surface, &str); 5] =
            [(ruled, "ruled"), (arc_sweep, "arc sweep"), (blend, "rolling-ball blend"), (offset, "offset"), (unknown, "unknown")];
        for (surface, kind) in table {
            let (text, warnings) = write(&one_face(surface, line()));
            assert_eq!(faces_written(&text), 0, "{kind} wrote a face:\n{text}");
            assert!(!text.contains("SHELL_BASED_SURFACE_MODEL("), "{kind}:\n{text}");
            let naming: Vec<&String> = warnings.iter().filter(|w| w.contains(kind)).collect();
            assert_eq!(naming.len(), 1, "{kind}: {warnings:?}");
            assert!(naming[0].contains("face 0 is left out"), "{kind}: {warnings:?}");
        }
    }

    #[test]
    fn a_rolling_ball_blend_is_written_as_the_stored_approximation() {
        let blend = Surface::RollingBall {
            supports: Box::new([BlendSupport::Surface(plane()), BlendSupport::Surface(plane())]),
            spine: line(),
            range: [0.0, 1.0],
            needed: [0.0, 1.0],
            radius: 2.0,
            stored: Some(Box::new(Surface::BSpline(bspline_surface()))),
        };
        let (text, warnings) = write(&one_face(blend, line()));
        assert_eq!(faces_written(&text), 1, "{text}");
        assert!(text.contains("B_SPLINE_SURFACE_WITH_KNOTS("), "{text}");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("stored approximation") && warnings[0].contains("face 0"), "{warnings:?}");
    }

    #[test]
    fn every_expressible_curve_kind_is_written_without_a_warning() {
        let circle = Curve::Ellipse { center: [0.0; 3], normal: [0.0, 0.0, 1.0], major_dir: [1.0, 0.0, 0.0], major: 5.0, minor: 5.0 };
        let ellipse = Curve::Ellipse { center: [0.0; 3], normal: [0.0, 0.0, 1.0], major_dir: [1.0, 0.0, 0.0], major: 5.0, minor: 2.0 };
        let cubic = Curve::BSpline(BSplineCurve {
            degree: 3,
            knots: vec![0.0, 1.0],
            mults: vec![4, 4],
            poles: vec![[0.0; 3], [1.0, 0.0, 0.0], [2.0, 1.0, 0.0], [3.0, 0.0, 0.0]],
            weights: None,
            periodic: false,
        });
        let rational = Curve::BSpline(BSplineCurve {
            degree: 2,
            knots: vec![0.0, 1.0],
            mults: vec![3, 3],
            poles: vec![[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]],
            weights: Some(vec![1.0, std::f64::consts::FRAC_1_SQRT_2, 1.0]),
            periodic: false,
        });
        let samples = [0.0, 0.25, 0.5, 0.75, 1.0];
        let interpolated = Curve::Interpolated { params: samples.to_vec(), points: samples.iter().map(|&t| [t, t * t, 0.0]).collect() };
        let on_plane = Curve::OnSurface {
            surface: Box::new(plane()),
            pcurve: BSplineCurve2d { degree: 1, knots: vec![0.0, 1.0], mults: vec![2, 2], poles: vec![[0.0, 0.0], [1.0, 1.0]], weights: None },
        };
        let table: [(Curve, &str); 6] = [
            (line(), "LINE("),
            (circle, "CIRCLE("),
            (ellipse, "ELLIPSE("),
            (cubic, "B_SPLINE_CURVE_WITH_KNOTS("),
            (rational, "RATIONAL_B_SPLINE_CURVE(("),
            (Curve::Helix(helix(10.0, 1.0)), "B_SPLINE_CURVE_WITH_KNOTS("),
        ];
        for (curve, entity) in table {
            let (text, warnings) = write(&one_face(plane(), curve));
            assert!(warnings.is_empty(), "{entity}: {warnings:?}");
            assert!(text.contains(entity), "{entity} missing:\n{text}");
        }
        for (curve, why) in [(interpolated, "interpolated"), (on_plane, "on a plane")] {
            let (text, warnings) = write(&one_face(plane(), curve));
            assert!(warnings.is_empty(), "{why}: {warnings:?}");
            assert_eq!(faces_written(&text), 1, "{why}:\n{text}");
            assert!(text.contains("B_SPLINE_CURVE_WITH_KNOTS("), "{why}:\n{text}");
        }
    }

    #[test]
    fn an_interpolated_curve_is_the_models_own_lagrange_polynomial() {
        let samples: Vec<f64> = (0..=6).map(|k| f64::from(k) / 6.0).collect();
        let points: Vec<P3> = samples.iter().map(|&t| [t, (t * 3.0).sin(), 0.0]).collect();
        let curve = interpolated_bspline(&samples, &points).expect("six spans convert exactly");
        assert_eq!(curve.degree, 3);
        assert_eq!(curve.poles.len(), 3 * 6 + 1);
        assert!(curve.is_valid());
        let model = Curve::Interpolated { params: samples.clone(), points: points.clone() };
        for k in 0..=600 {
            let t = f64::from(k) / 600.0;
            assert!(norm(sub(curve.eval(t), model.eval(t))) < 1e-12, "t {t}");
        }
        // Below four points the model interpolates linearly, and so does the B-spline.
        let line = interpolated_bspline(&[0.0, 1.0, 2.0], &[[0.0; 3], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]]).expect("linear");
        assert_eq!(line.degree, 1);
        assert_eq!(line.mults.iter().sum::<usize>(), line.poles.len() + line.degree + 1, "multiplicities sum to poles + degree + 1");
        assert!(line.is_valid());
        // Two points are a single linear span.
        let span = interpolated_bspline(&[0.0, 1.0], &[[0.0; 3], [1.0, 0.0, 0.0]]).expect("one span");
        assert_eq!((span.degree, span.mults.clone()), (1, vec![2, 2]));
        assert!(span.is_valid());
    }

    #[test]
    fn a_malformed_interpolation_is_refused_rather_than_written() {
        assert!(interpolated_bspline(&[0.0, 2.0, 1.0, 3.0], &[[0.0; 3]; 4]).is_err());
        assert!(interpolated_bspline(&[0.0, 1.0], &[[0.0; 3]; 3]).is_err());
        assert!(interpolated_bspline(&[0.0], &[[0.0; 3]]).is_err());
        let (text, warnings) = write(&one_face(plane(), Curve::Interpolated { params: vec![0.0, 2.0, 1.0, 3.0], points: vec![[0.0; 3]; 4] }));
        assert_eq!(faces_written(&text), 0, "{text}");
        assert_eq!(warnings.iter().filter(|w| w.contains("edge 0 is not written")).count(), 1, "{warnings:?}");
    }

    #[test]
    fn every_refused_curve_kind_leaves_its_face_out_and_names_the_kind() {
        let on_cylinder = Curve::OnSurface {
            surface: Box::new(Surface::Cone { origin: [0.0; 3], axis: [0.0, 0.0, 1.0], ref_dir: [1.0, 0.0, 0.0], radius: 5.0, half_angle: 0.0 }),
            pcurve: BSplineCurve2d { degree: 1, knots: vec![0.0, 1.0], mults: vec![2, 2], poles: vec![[0.0, 0.0], [1.0, 1.0]], weights: None },
        };
        let unknown = Curve::Unknown("a curve the file did not describe".into());
        let table: [(Curve, &str); 2] = [(on_cylinder, "cylinder"), (unknown, "unknown")];
        for (curve, kind) in table {
            let (text, warnings) = write(&one_face(plane(), curve));
            assert_eq!(faces_written(&text), 0, "{kind} wrote a face:\n{text}");
            let naming: Vec<&String> = warnings.iter().filter(|w| w.contains(kind)).collect();
            assert_eq!(naming.len(), 1, "{kind}: {warnings:?}");
            assert!(naming[0].contains("edge 0 is not written"), "{kind}: {warnings:?}");
            // One line for the edge, one for the face that uses it, and the two summaries: the
            // body lost a face, and no face could be written at all.
            assert_eq!(warnings.len(), 4, "{kind}: {warnings:?}");
            assert_eq!(warnings.iter().filter(|w| w.contains("face 0 is left out")).count(), 1, "{kind}: {warnings:?}");
        }
    }

    #[test]
    fn a_face_keeps_its_side_on_every_surface() {
        // STEP's natural normal is the model's on every surface, a surface of revolution
        // included (STEP's `u` is the angle there too), so `same_sense` is exactly the face's
        // own side and no surface turns a face over.
        let revolution = || Surface::Revolution { curve: line(), origin: [0.0; 3], axis: [0.0, 0.0, 1.0] };
        assert_eq!(same_senses(&write(&one_face(revolution(), line())).0), vec![true]);
        let mut reversed = one_face(revolution(), line());
        reversed.faces[0].reversed = true;
        assert_eq!(same_senses(&write(&reversed).0), vec![false]);
        // A plane's normal is the model's, so a face keeps its side.
        assert_eq!(same_senses(&write(&one_face(plane(), line())).0), vec![true]);
    }

    /// Each `ADVANCED_FACE`'s `same_sense`, in file order.
    fn same_senses(text: &str) -> Vec<bool> {
        text.lines().filter(|line| line.contains("=ADVANCED_FACE(")).map(|line| line.ends_with(",.T.);")).collect()
    }

    #[test]
    fn a_point_loop_is_a_vertex_loop() {
        let mut body = one_face(Surface::Sphere { center: [0.0; 3], axis: [0.0, 0.0, 1.0], ref_dir: [1.0, 0.0, 0.0], radius: 5.0 }, line());
        body.faces[0].loops.clear();
        body.faces[0].point_loops = vec![0];
        let (text, warnings) = write(&body);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(text.contains("VERTEX_LOOP("), "{text}");
        assert!(text.contains("FACE_OUTER_BOUND("), "{text}");
    }

    /// A body of one plane face with two loops, in the order the model holds them: a `[0, 1]²`
    /// square, then a `[-5, 10]²` one four times as wide.
    fn a_face_with_two_loops() -> Body {
        let small = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];
        let large = [[-5.0, -5.0, 0.0], [10.0, -5.0, 0.0], [10.0, 10.0, 0.0], [-5.0, 10.0, 0.0]];
        let corners: Vec<P3> = small.into_iter().chain(large).collect();
        let mut edges: Vec<Edge> = Vec::new();
        let mut curves: Vec<Curve> = Vec::new();
        let mut loops = Vec::new();
        for base in [0usize, 4] {
            let mut lp = Vec::new();
            for k in 0..4 {
                let (start, end) = (base + k, base + (k + 1) % 4);
                let direction = sub(corners[end], corners[start]);
                edges.push(Edge { curve: curves.len(), t: [0.0, norm(direction)], vertices: [start, end], tolerance: 0.0 });
                curves.push(Curve::Line { origin: corners[start], dir: normalize(direction) });
                lp.push(Coedge { edge: edges.len() - 1, forward: true });
            }
            loops.push(lp);
        }
        Body {
            lumps: vec![Lump { shells: vec![Shell { faces: vec![0], wire_edges: Vec::new() }] }],
            faces: vec![Face { surface: 0, reversed: false, double_sided: false, loops, point_loops: Vec::new() }],
            edges,
            vertices: corners.into_iter().map(|point| Vertex { point, tolerance: 0.0 }).collect(),
            curves,
            surfaces: vec![plane()],
            transform: None,
        }
    }

    #[test]
    fn a_faces_widest_loop_is_the_one_it_calls_its_outer_bound() {
        // The model records no outer loop and the ASM format has none either, so the writer ranks
        // them: here the second is the larger, and it is the one the file must call the outer one
        // (the reader cannot re-derive that on a B-spline face).
        let mut body = a_face_with_two_loops();
        assert_eq!(outer_loop(&body, 0), Some(1));
        let (text, warnings) = write(&body);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(text.matches("FACE_OUTER_BOUND(").count(), 1, "{text}");
        assert_eq!(text.matches("FACE_BOUND(").count(), 1, "{text}");
        // Loops are written in the model's order, so the second loop's bound comes last.
        assert!(text.find("FACE_BOUND(") < text.find("FACE_OUTER_BOUND("), "{text}");
        // A tie goes to the first loop, so the same body always writes the same text.
        let small: Vec<P3> = body.vertices[..4].iter().map(|vertex| vertex.point).collect();
        for (k, point) in small.into_iter().enumerate() {
            body.vertices[4 + k].point = point;
        }
        assert_eq!(outer_loop(&body, 0), Some(0));
    }

    #[test]
    fn a_scaled_placement_scales_the_geometry_and_a_mirror_is_refused() {
        let mut body = cube();
        body.transform = Some(Transform { m: [[2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.0, 0.0, 2.0]], t: [0.0; 3] });
        let (text, warnings) = write(&body);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(text.contains("(20.0,20.0,20.0)") || text.contains("(20.0,20.0,0.0)"), "{text}");
        assert!(text.contains("MANIFOLD_SOLID_BREP("));
        let mut mirrored = cube();
        mirrored.transform = Some(Transform { m: [[-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], t: [0.0; 3] });
        let (text, warnings) = write(&mirrored);
        assert!(!text.contains("MANIFOLD_SOLID_BREP("), "{text}");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("mirrors"), "{warnings:?}");
        let mut sheared = cube();
        sheared.transform = Some(Transform { m: [[1.0, 0.0, 0.0], [0.5, 1.0, 0.0], [0.0, 0.0, 1.0]], t: [0.0; 3] });
        let (_, warnings) = write(&sheared);
        assert!(warnings[0].contains("one rotation and one scale"), "{warnings:?}");
    }

    #[test]
    fn no_pcurve_is_written_anywhere() {
        let mut body = one_face(
            Surface::BSpline(bspline_surface()),
            Curve::BSpline(BSplineCurve {
                degree: 1,
                knots: vec![0.0, 1.0],
                mults: vec![2, 2],
                poles: vec![[0.0; 3], [1.0, 0.0, 0.0]],
                weights: None,
                periodic: false,
            }),
        );
        body.faces[0].reversed = false;
        let (text, _) = write(&body);
        assert!(!text.contains("PCURVE"));
        assert!(!text.contains("DEFINITIONAL_REPRESENTATION"));
        assert!(!write(&one_face(Surface::BSpline(bspline_surface()), line())).0.contains("PCURVE"));
    }

    #[test]
    fn knot_multiplicities_and_knots_are_written_as_part_21_lists() {
        // A bare `2,1,2` is a single number to the reader, which then reports a B-spline with no
        // multiplicities and leaves every such face out of the body.
        assert_eq!(ints(&[2, 1, 2]), "(2,1,2)");
        assert_eq!(ints(&[4, 3, 4]), "(4,3,4)");
        let knots = reals(&[0.0, 1.0, 2.0]);
        assert!(knots.starts_with("(0.") && knots.ends_with(')'), "{knots}");
        assert_eq!(knots.matches(',').count(), 2, "{knots}");
    }

    #[test]
    fn numbers_round_trip_through_their_written_form() {
        for value in [0.0, -0.0, 1.0, 0.1, -2.5e-9, 1.0e-7, 1.0e300, 123_456.789, std::f64::consts::PI] {
            let text = real(value);
            assert!(text.contains('.'), "{value}: {text}");
            // What the reader's lexer does with it: `.E` becomes `.0E`, a trailing `.` gets a `0`.
            let fixed = text.replace(".E", ".0E");
            let fixed = if fixed.ends_with('.') { format!("{fixed}0") } else { fixed };
            let parsed: f64 = fixed.parse().expect("a Part 21 real parses back");
            assert_eq!(parsed.to_bits(), value.to_bits(), "{value} written as {text}");
        }
        assert_eq!(real(10.0), "10.0");
        assert_eq!(real(1.0e-7), "1.E-7");
        assert_eq!(real(f64::INFINITY), "0.");
        assert_eq!(real(f64::NAN), "0.");
    }

    #[test]
    fn strings_are_escaped_and_names_reach_the_product() {
        assert_eq!(string("a'b"), "'a''b'");
        assert_eq!(string("a\\b"), "'a\\\\b'");
        assert!(string("Ø").starts_with("'\\X2\\"));
        let (text, warnings) = write_named(&cube(), "Bracket 'A'");
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(text.contains("PRODUCT('Bracket ''A''','Bracket ''A'''"), "{text}");
        assert!(text.contains("MANIFOLD_SOLID_BREP('Bracket ''A'''"), "{text}");
    }

    fn write_named(body: &Body, name: &str) -> (String, Vec<String>) {
        bodies_to_step(&[(name, body)], "part.step").expect("a body writes")
    }

    #[test]
    fn an_empty_body_list_is_an_error() {
        assert!(bodies_to_step(&[], "part.step").is_err());
    }

    #[test]
    fn a_body_whose_faces_are_all_left_out_is_reported_not_written() {
        let body = one_face(Surface::Unknown("unread".into()), line());
        let (text, warnings) = write(&body);
        assert!(!text.contains("MANIFOLD_SOLID_BREP("));
        assert!(!text.contains("SHELL_BASED_SURFACE_MODEL("));
        assert!(!text.contains("PRODUCT("), "a body with no geometry needs no product:\n{text}");
        assert!(warnings.iter().any(|w| w.contains("no face could be written")), "{warnings:?}");
    }

    #[test]
    fn a_file_of_two_bodies_is_one_product_holding_both_solids() {
        let cube = cube();
        let text = bodies_to_step(&[("A", &cube), ("B", &cube)], "two.step").expect("two bodies write").0;
        assert_eq!(text.matches("MANIFOLD_SOLID_BREP(").count(), 2, "{text}");
        // One product, not one per body: a STEP file's products are the parts an assembly places,
        // so a second one would make this part an assembly (the engine makes a component per
        // product below the root, `crates/engine/src/cmd/file_import.rs:1-7`).
        assert_eq!(text.matches("PRODUCT(").count(), 1, "{text}");
        assert_eq!(text.matches("PRODUCT_DEFINITION(").count(), 1, "{text}");
        assert_eq!(text.matches("SHAPE_DEFINITION_REPRESENTATION(").count(), 1, "{text}");
        assert!(text.contains("PRODUCT('two.step','two.step'"), "several bodies: the file names the product\n{text}");
        // The one representation lists both solids, and each keeps its own name in its label.
        let items = text.split("ADVANCED_BREP_SHAPE_REPRESENTATION('two.step',(").nth(1).expect("one representation");
        let items = &items[..items.find(')').expect("a closed item list")];
        assert_eq!(items.split(',').count(), 2, "both solids in the one representation: {items}");
        assert!(text.contains("MANIFOLD_SOLID_BREP('A'") && text.contains("MANIFOLD_SOLID_BREP('B'"), "{text}");
        // The second body reuses the first one's geometry instead of writing it again.
        assert_eq!(text.matches("CARTESIAN_POINT('',(10.0,10.0,10.0))").count(), 1, "{text}");
    }

    #[test]
    fn two_bodies_import_as_one_import_of_two_named_bodies() {
        // The written text through the door the file dialog uses: one product means one part, so
        // the import holds both bodies itself instead of placing them as components.
        let mut moved = cube();
        moved.transform = Some(Transform { m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], t: [50.0, 0.0, 0.0] });
        let text = bodies_to_step(&[("Bracket", &cube()), ("Boss", &moved)], "two.step").expect("two bodies write").0;
        let feature = crate::step_import_feature_named(text.as_bytes(), "two.step", crate::StepNames::default()).expect("the written STEP reads");
        assert_eq!(feature.import.tree.len(), 1, "one product, so one root");
        assert!(feature.import.tree[0].children.is_empty(), "no component below the root");
        assert_eq!(feature.import.tree[0].bodies.len(), 2, "both bodies belong to that one product");
        assert_eq!(feature.body_names, vec!["Bracket".to_string(), "Boss".to_string()]);
        assert_eq!(feature.import.bodies.len(), 2, "{:?}", feature.warnings);
        for (body, name) in feature.import.bodies.iter().zip(&feature.body_names) {
            assert!(body.closed, "{name}: {:?}", feature.warnings);
            let measured = measure(&body.body).expect("the body measures");
            assert!(rel(measured.volume, 1000.0) < 1e-9, "{name}: volume {} mm³", measured.volume);
        }
    }

    /// A hidden body becomes the `Hidden` layer, and our own STEP reader brings it in hidden: the
    /// layer lists that body's solid alone, so the shown body stays shown.
    #[test]
    fn a_hidden_body_is_a_layer_and_the_reader_brings_it_in_hidden() {
        let cube = cube();
        let (text, warnings) =
            bodies_to_step_with_hidden(&[("Shown", &cube), ("Hidden", &cube)], &[false, true], "two.step").expect("two bodies write");
        assert!(warnings.is_empty(), "{warnings:?}");
        // The layer names the hidden body's own solid, never the representation that holds both.
        let layer = text.split("PRESENTATION_LAYER_ASSIGNMENT('Hidden','',(").nth(1).expect("a Hidden layer");
        let listed = &layer[..layer.find(')').expect("a closed item list")];
        assert_eq!(listed.split(',').count(), 1, "one solid in the layer: {listed}");
        let at = text.find("MANIFOLD_SOLID_BREP('Hidden'").expect("the hidden body's solid");
        let line = &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..at];
        assert_eq!(listed, line.trim_end_matches('='), "the layer lists the hidden solid itself");
        assert!(text.contains("INVISIBILITY((#"), "{text}");
        let imported = solidcraft_kernel::step_import_shared(&text).expect("the written text reads");
        assert_eq!(imported.bodies.len(), 2, "{:?}", imported.warnings);
        let hidden: Vec<(&str, bool)> = imported.bodies.iter().map(|body| (body.name.as_str(), body.hidden)).collect();
        assert_eq!(hidden, vec![("Shown", false), ("Hidden", true)]);
        // Without a hidden body there is no layer at all, which is what every other file writes.
        let (plain, _) = write(&cube);
        assert!(!plain.contains("PRESENTATION_LAYER_ASSIGNMENT"), "{plain}");
        assert!(!plain.contains("INVISIBILITY"), "{plain}");
    }
}
