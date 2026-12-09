// SPDX-License-Identifier: MIT
// Adapted from MitCad core/asm/src/testdata.rs (MIT), see ATTRIBUTION.md.
//! Small ASM bodies written by our own writer, for the `.f3d` tests: no
//! `.f3d` file is needed and none is committed. Model units are centimetres,
//! as in `.f3d` files.
//!
//! **Test-only.** Lane C1 registers this file in `crates/io/src/f3d/asm/mod.rs`,
//! in the sorted `mod` list (after `pub mod geom;`, before `pub mod token;`):
//!
//! ```text
//! #[cfg(test)]
//! #[path = "testdata.rs"]
//! pub mod testdata;
//! ```
//!
//! It uses `super::{file, geom, writer}` only.
//!
//! The fixtures: [`cube_blob`] (boxes), [`cylinder_blob`], [`cone_blob`],
//! [`torus_blob`], [`sphere_blob`], [`revolution_blob`] and
//! [`blend_without_stored_blob`] (one body each, on that kind of surface),
//! [`truncated`] (the same blobs cut short) and [`history_blob`] (an `.smbh`
//! with a history section).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::geom::P3;
use super::writer::Writer;

/// The fixtures' header scale: 10 millimetres per model unit.
pub const UNITS: f64 = 10.0;

/// The record places of an entity of a box body: the body, the lump and the
/// shell, then its 6 faces, 6 loops, 24 coedges, 12 edges, 8 vertices, 8
/// points, 12 curves and 6 surfaces. Places number the records a body writes
/// in order, so a writer can be given the record index of each.
const FACE0: usize = 4;
const LOOP0: usize = FACE0 + 6;
const COEDGE0: usize = LOOP0 + 6;
const EDGE0: usize = COEDGE0 + 24;
const VERTEX0: usize = EDGE0 + 12;
const POINT0: usize = VERTEX0 + 8;
const CURVE0: usize = POINT0 + 8;
const SURFACE0: usize = CURVE0 + 12;

/// The place of a box body's last record (its sixth surface, at the places
/// `SURFACE0..SURFACE0 + 6`), so the number of records it writes.
const BOX_RECORDS: usize = SURFACE0 + 5;

/// The place of the point of corner 6, the one a box's version moves.
const CORNER_POINT: usize = POINT0 + 6;

/// The box's edges, as pairs of corners.
const EDGES: [(usize, usize); 12] = [(0, 1), (1, 2), (2, 3), (3, 0), (4, 5), (5, 6), (6, 7), (7, 4), (0, 4), (1, 5), (2, 6), (3, 7)];

/// The box's faces as cycles of corners, counter-clockwise seen from outside,
/// with the normal and the origin of the face's plane.
const FACES: [([usize; 4], P3, P3); 6] = [
    ([0, 3, 2, 1], [0.0, 0.0, -1.0], [0.0, 0.0, 0.0]),
    ([4, 5, 6, 7], [0.0, 0.0, 1.0], [0.0, 0.0, 10.0]),
    ([0, 1, 5, 4], [0.0, -1.0, 0.0], [0.0, 0.0, 0.0]),
    ([1, 2, 6, 5], [1.0, 0.0, 0.0], [10.0, 0.0, 0.0]),
    ([2, 3, 7, 6], [0.0, 1.0, 0.0], [0.0, 10.0, 0.0]),
    ([3, 0, 4, 7], [-1.0, 0.0, 0.0], [0.0, 0.0, 0.0]),
];

/// `a - b`.
fn minus(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// The corners of a 10 × 10 × 10-unit box at the origin, its corner 6 (the
/// top +x +y one) at height `top`. Every face stays planar whatever `top`
/// is: the faces that meet at corner 6 run along x = 10 and y = 10.
fn corners(top: f64) -> [P3; 8] {
    [
        [0.0, 0.0, 0.0],
        [10.0, 0.0, 0.0],
        [10.0, 10.0, 0.0],
        [0.0, 10.0, 0.0],
        [0.0, 0.0, 10.0],
        [10.0, 0.0, 10.0],
        [10.0, 10.0, top],
        [0.0, 10.0, 10.0],
    ]
}

/// A 10 × 10 × 10-unit solid box at the origin: one body, 6 planar faces, 12
/// edges, 8 vertices. `units`: millimetres per model unit in the header (10:
/// centimetres, so the box is 100 mm on a side).
pub fn cube_blob(units: f64) -> Vec<u8> {
    let mut w = Writer::with_units(2, 2, units);
    w.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
    write_box(&mut w, 10.0, &|place| place as i32);
    w.finish()
}

/// A cylinder of radius 1 and height 2 on the XY plane. As in ASM, the side
/// face has no seam: it is bounded by the two circles only.
pub fn cylinder_blob(units: f64) -> Vec<u8> {
    use std::f64::consts::TAU;
    // 0 asmheader, 1 body, 2 lump, 3 shell, faces 4 bottom 5 top 6 side,
    // loops 7 8 9 10, coedges 11..15, edges 15 16, vertices 17 18, points
    // 19 20, circles 21 22, planes 23 24, cylinder 25.
    let mut w = Writer::with_units(2, 2, units);
    w.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
    w.record("body").head().ptr(2).ptr(-1).ptr(-1).end();
    w.record("lump").head().ptr(-1).ptr(3).ptr(1).end();
    w.record("shell").head().ptr(-1).ptr(-1).ptr(4).ptr(-1).ptr(2).end();
    for (next, lp, surface) in [(5, 7, 23), (6, 8, 24), (-1, 9, 25)] {
        w.record("face").head().ptr(next).ptr(lp).ptr(3).ptr(-1).ptr(surface).bool(false).bool(false).end();
    }
    w.record("loop").head().ptr(-1).ptr(11).ptr(4).end();
    w.record("loop").head().ptr(-1).ptr(12).ptr(5).end();
    w.record("loop").head().ptr(10).ptr(13).ptr(6).end();
    w.record("loop").head().ptr(-1).ptr(14).ptr(6).end();
    // Coedges: next, previous, partner, edge, reversed, loop, curve, pcurve.
    // The bottom face looks down, so it runs the bottom circle backwards.
    for (id, partner, edge, reversed, lp) in [(11, 13, 15, true, 7), (12, 14, 16, false, 8), (13, 11, 15, false, 9), (14, 12, 16, true, 10)] {
        w.record("coedge").head().ptr(id).ptr(id).ptr(partner).ptr(edge).bool(reversed).ptr(lp).int(0).ptr(-1).end();
    }
    for (v, curve, coedge) in [(17, 21, 11), (18, 22, 12)] {
        w.record("edge").head().ptr(v).dbl(0.0).ptr(v).dbl(TAU).ptr(coedge).ptr(curve).bool(false).str("convex").end();
    }
    w.record("vertex").head().ptr(15).int(0).ptr(19).end();
    w.record("vertex").head().ptr(16).int(0).ptr(20).end();
    w.record("point").head().pos([1.0, 0.0, 0.0]).end();
    w.record("point").head().pos([1.0, 0.0, 2.0]).end();
    write_circles_and_planes(&mut w);
    // A cone with sin 0 and cos 1: a cylinder whose normal points away from
    // the axis.
    w.record("cone-surface").head().pos([0.0; 3]).vec([0.0, 0.0, 1.0]).vec([1.0, 0.0, 0.0]).dbl(1.0);
    w.bool(false).bool(false).dbl(0.0).dbl(1.0).dbl(1.0);
    w.bool(false).bool(false).bool(false).bool(false).bool(false).end();
    w.finish()
}

/// The two circles and the two planes of a body on the XY plane from z = 0 to
/// z = 2, as records 21 to 24: the bottom circle and the top one, then the
/// bottom plane (its normal down) and the top one.
fn write_circles_and_planes(w: &mut Writer) {
    for z in [0.0, 2.0] {
        w.record("ellipse-curve").head().pos([0.0, 0.0, z]).vec([0.0, 0.0, 1.0]).vec([1.0, 0.0, 0.0]).dbl(1.0);
        w.bool(false).bool(false).end();
    }
    for (z, nz) in [(0.0, -1.0), (2.0, 1.0)] {
        w.record("plane-surface").head().pos([0.0, 0.0, z]).vec([0.0, 0.0, nz]).vec([1.0, 0.0, 0.0]);
        w.bool(false).bool(false).bool(false).bool(false).bool(false).end();
    }
}

/// A cone of base radius 1 and height 2 on the XY plane, apex up. As in ASM,
/// the side face is bounded by the base circle and by a loop with one
/// curve-less edge at the apex.
pub fn cone_blob(units: f64) -> Vec<u8> {
    use std::f64::consts::TAU;
    // 0 asmheader, 1 body, 2 lump, 3 shell, faces 4 bottom 5 side, loops
    // 6 7 8, coedges 9 10 11, edges 12 base 13 apex, vertices 14 15, points
    // 16 17, circle 18, plane 19, cone 20.
    let mut w = Writer::with_units(2, 2, units);
    w.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
    w.record("body").head().ptr(2).ptr(-1).ptr(-1).end();
    w.record("lump").head().ptr(-1).ptr(3).ptr(1).end();
    w.record("shell").head().ptr(-1).ptr(-1).ptr(4).ptr(-1).ptr(2).end();
    for (next, lp, surface) in [(5, 6, 19), (-1, 7, 20)] {
        w.record("face").head().ptr(next).ptr(lp).ptr(3).ptr(-1).ptr(surface).bool(false).bool(false).end();
    }
    w.record("loop").head().ptr(-1).ptr(9).ptr(4).end();
    w.record("loop").head().ptr(8).ptr(10).ptr(5).end();
    w.record("loop").head().ptr(-1).ptr(11).ptr(5).end();
    for (id, partner, edge, reversed, lp) in [(9, 10, 12, true, 6), (10, 9, 12, false, 7), (11, -1, 13, false, 8)] {
        w.record("coedge").head().ptr(id).ptr(id).ptr(partner).ptr(edge).bool(reversed).ptr(lp).int(0).ptr(-1).end();
    }
    // The base circle; the apex edge has no curve.
    for (v0, v1, end, coedge, curve) in [(14, 14, TAU, 9, 18), (15, 15, 1.0, 11, -1)] {
        w.record("edge").head().ptr(v0).dbl(0.0).ptr(v1).dbl(end).ptr(coedge).ptr(curve).bool(false).str("unknown").end();
    }
    w.record("vertex").head().ptr(12).int(0).ptr(16).end();
    w.record("vertex").head().ptr(13).int(0).ptr(17).end();
    w.record("point").head().pos([1.0, 0.0, 0.0]).end();
    w.record("point").head().pos([0.0, 0.0, 2.0]).end();
    w.record("ellipse-curve").head().pos([0.0; 3]).vec([0.0, 0.0, 1.0]).vec([1.0, 0.0, 0.0]).dbl(1.0);
    w.bool(false).bool(false).end();
    w.record("plane-surface").head().pos([0.0; 3]).vec([0.0, 0.0, -1.0]).vec([1.0, 0.0, 0.0]);
    w.bool(false).bool(false).bool(false).bool(false).bool(false).end();
    // The radius shrinks by 0.5 per unit of height: sin/cos = -0.5.
    let (sin, cos) = (-1.0 / 5f64.sqrt(), 2.0 / 5f64.sqrt());
    w.record("cone-surface").head().pos([0.0; 3]).vec([0.0, 0.0, 1.0]).vec([1.0, 0.0, 0.0]).dbl(1.0);
    w.bool(false).bool(false).dbl(sin).dbl(cos).dbl(1.0);
    w.bool(false).bool(false).bool(false).bool(false).bool(false).end();
    w.finish()
}

/// The y ≥ 0 half of a torus of major radius 3 and minor radius 1 about the z
/// axis, cut at u = 0 and u = π: one face on the torus surface, closed by the
/// two discs of its ends (analytic volume π² · 3 · 1² ≈ 29.609).
pub fn torus_blob(units: f64) -> Vec<u8> {
    use std::f64::consts::TAU;
    // 0 asmheader, 1 body, 2 lump, 3 shell, faces 4 disc at u = 0, 5 disc at
    // u = π, 6 the torus, loops 7 8 9 10, coedges 11 12 13 14, edges 15 16,
    // vertices 17 18, points 19 20, circles 21 22, planes 23 24, torus 25.
    let mut w = Writer::with_units(2, 2, units);
    w.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
    w.record("body").head().ptr(2).ptr(-1).ptr(-1).end();
    w.record("lump").head().ptr(-1).ptr(3).ptr(1).end();
    w.record("shell").head().ptr(-1).ptr(-1).ptr(4).ptr(-1).ptr(2).end();
    for (next, lp, surface) in [(5, 7, 23), (6, 8, 24), (-1, 9, 25)] {
        w.record("face").head().ptr(next).ptr(lp).ptr(3).ptr(-1).ptr(surface).bool(false).bool(false).end();
    }
    w.record("loop").head().ptr(-1).ptr(11).ptr(4).end();
    w.record("loop").head().ptr(-1).ptr(12).ptr(5).end();
    w.record("loop").head().ptr(10).ptr(13).ptr(6).end();
    w.record("loop").head().ptr(-1).ptr(14).ptr(6).end();
    // Coedges: next, previous, partner, edge, reversed, loop, curve, pcurve.
    // The solid lies at y > 0, so both discs look down -y and the skin's outward
    // normal is the torus's own, about which every loop here runs counter-clockwise:
    // the circle's parameter v goes with the disc at u = 0 and against the skin there,
    // and the other way round at u = pi.
    for (id, partner, edge, reversed, lp) in [(11, 13, 15, false, 7), (12, 14, 16, true, 8), (13, 11, 15, true, 9), (14, 12, 16, false, 10)] {
        w.record("coedge").head().ptr(id).ptr(id).ptr(partner).ptr(edge).bool(reversed).ptr(lp).int(0).ptr(-1).end();
    }
    for (v, curve, coedge) in [(17, 21, 11), (18, 22, 12)] {
        w.record("edge").head().ptr(v).dbl(0.0).ptr(v).dbl(TAU).ptr(coedge).ptr(curve).bool(false).str("convex").end();
    }
    w.record("vertex").head().ptr(15).int(0).ptr(19).end();
    w.record("vertex").head().ptr(16).int(0).ptr(20).end();
    w.record("point").head().pos([3.0, 0.0, 1.0]).end();
    w.record("point").head().pos([-3.0, 0.0, 1.0]).end();
    // The tube circles at the two ends: centers (∓3, 0, 0) in the plane the
    // u = 0 and u = π sections cut, major axis z.
    for (center, normal) in [([3.0, 0.0, 0.0], [0.0, -1.0, 0.0]), ([-3.0, 0.0, 0.0], [0.0, 1.0, 0.0])] {
        w.record("ellipse-curve").head().pos(center).vec(normal).vec([0.0, 0.0, 1.0]).dbl(1.0);
        w.bool(false).bool(false).end();
    }
    // The caps of the two sections: both lie in y = 0 with the material above them, so
    // each plane's own normal looks down.
    for center in [[3.0, 0.0, 0.0], [-3.0, 0.0, 0.0]] {
        w.record("plane-surface").head().pos(center).vec([0.0, -1.0, 0.0]).vec([0.0, 0.0, 1.0]);
        w.bool(false).bool(false).bool(false).bool(false).bool(false).end();
    }
    w.record("torus-surface").head().pos([0.0; 3]).vec([0.0, 0.0, 1.0]).dbl(3.0).dbl(1.0).vec([1.0, 0.0, 0.0]);
    w.bool(false).bool(false).bool(false).bool(false).bool(false).end();
    w.finish()
}

/// The z ≥ 0 hemisphere of radius 1 about the origin, closed by the disc of
/// its equator: one face on the sphere surface (analytic volume 2π/3 ≈
/// 2.094).
pub fn sphere_blob(units: f64) -> Vec<u8> {
    use std::f64::consts::TAU;
    // 0 asmheader, 1 body, 2 lump, 3 shell, faces 4 hemisphere 5 equator
    // disc, loops 6 7, coedges 8 9, edge 10, vertex 11, point 12, circle 13,
    // plane 14, sphere 15.
    let mut w = Writer::with_units(2, 2, units);
    w.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
    w.record("body").head().ptr(2).ptr(-1).ptr(-1).end();
    w.record("lump").head().ptr(-1).ptr(3).ptr(1).end();
    w.record("shell").head().ptr(-1).ptr(-1).ptr(4).ptr(-1).ptr(2).end();
    for (next, lp, surface) in [(5, 6, 15), (-1, 7, 14)] {
        w.record("face").head().ptr(next).ptr(lp).ptr(3).ptr(-1).ptr(surface).bool(false).bool(false).end();
    }
    w.record("loop").head().ptr(-1).ptr(8).ptr(4).end();
    w.record("loop").head().ptr(-1).ptr(9).ptr(5).end();
    for (id, partner, reversed, lp) in [(8, 9, false, 6), (9, 8, true, 7)] {
        w.record("coedge").head().ptr(id).ptr(id).ptr(partner).ptr(10).bool(reversed).ptr(lp).int(0).ptr(-1).end();
    }
    w.record("edge").head().ptr(11).dbl(0.0).ptr(11).dbl(TAU).ptr(8).ptr(13).bool(false).str("convex").end();
    w.record("vertex").head().ptr(10).int(0).ptr(12).end();
    w.record("point").head().pos([1.0, 0.0, 0.0]).end();
    w.record("ellipse-curve").head().pos([0.0; 3]).vec([0.0, 0.0, 1.0]).vec([1.0, 0.0, 0.0]).dbl(1.0);
    w.bool(false).bool(false).end();
    w.record("plane-surface").head().pos([0.0; 3]).vec([0.0, 0.0, -1.0]).vec([1.0, 0.0, 0.0]);
    w.bool(false).bool(false).bool(false).bool(false).bool(false).end();
    w.record("sphere-surface").head().pos([0.0; 3]).dbl(1.0).vec([1.0, 0.0, 0.0]).vec([0.0, 0.0, 1.0]);
    w.bool(false).bool(false).bool(false).bool(false).bool(false).end();
    w.finish()
}

/// The cylinder of [`cylinder_blob`] with its side on a `rot_spl_sur`: the
/// straight line (1, 0, 0) + t (0, 0, 1) revolved about the z axis, stored
/// without an approximation, so the face decodes to a
/// `brep::Surface::Revolution`.
pub fn revolution_blob(units: f64) -> Vec<u8> {
    use std::f64::consts::TAU;
    // The records of [`cylinder_blob`], its cone 25 replaced by the spline
    // surface.
    let mut w = Writer::with_units(2, 2, units);
    w.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
    w.record("body").head().ptr(2).ptr(-1).ptr(-1).end();
    w.record("lump").head().ptr(-1).ptr(3).ptr(1).end();
    w.record("shell").head().ptr(-1).ptr(-1).ptr(4).ptr(-1).ptr(2).end();
    // A `rot_spl_sur`'s own normal runs ∂profile × ∂angle, against the side the loops
    // below run about, so the side face's sense flag says it runs against its surface.
    // The two discs look down and up as their planes do.
    for (next, lp, surface, reversed) in [(5, 7, 23, false), (6, 8, 24, false), (-1, 9, 25, true)] {
        w.record("face").head().ptr(next).ptr(lp).ptr(3).ptr(-1).ptr(surface).bool(reversed).bool(false).end();
    }
    w.record("loop").head().ptr(-1).ptr(11).ptr(4).end();
    w.record("loop").head().ptr(-1).ptr(12).ptr(5).end();
    w.record("loop").head().ptr(10).ptr(13).ptr(6).end();
    w.record("loop").head().ptr(-1).ptr(14).ptr(6).end();
    for (id, partner, edge, reversed, lp) in [(11, 13, 15, true, 7), (12, 14, 16, false, 8), (13, 11, 15, false, 9), (14, 12, 16, true, 10)] {
        w.record("coedge").head().ptr(id).ptr(id).ptr(partner).ptr(edge).bool(reversed).ptr(lp).int(0).ptr(-1).end();
    }
    for (v, curve, coedge) in [(17, 21, 11), (18, 22, 12)] {
        w.record("edge").head().ptr(v).dbl(0.0).ptr(v).dbl(TAU).ptr(coedge).ptr(curve).bool(false).str("convex").end();
    }
    w.record("vertex").head().ptr(15).int(0).ptr(19).end();
    w.record("vertex").head().ptr(16).int(0).ptr(20).end();
    w.record("point").head().pos([1.0, 0.0, 0.0]).end();
    w.record("point").head().pos([1.0, 0.0, 2.0]).end();
    write_circles_and_planes(&mut w);
    // The subtype: a revision, the profile curve with its parameter interval,
    // the revolution's root and axis, and no B-spline (the layout's optional
    // approximation the reader looks for and does not find).
    w.record("spline-surface").head().bool(false).sub_start().ident("rot_spl_sur").int(22502);
    w.ident("straight").pos([1.0, 0.0, 0.0]).vec([0.0, 0.0, 1.0]);
    w.bool(true).dbl(0.0).bool(true).dbl(2.0);
    w.pos([0.0; 3]).vec([0.0, 0.0, 1.0]);
    w.sub_end();
    // The record's u and v ranges.
    w.bool(true).dbl(0.0).bool(true).dbl(TAU);
    w.bool(true).dbl(0.0).bool(true).dbl(2.0);
    w.bool(false).bool(false).bool(false).end();
    w.finish()
}

/// The cylinder of [`cylinder_blob`] with its side on an `rb_blend_spl_sur`
/// stored without an approximation (tail form 2): the face decodes to a
/// `brep::Surface::RollingBall` whose stored approximation is `None`, so the
/// import leaves it out and warns.
pub fn blend_without_stored_blob(units: f64) -> Vec<u8> {
    use std::f64::consts::TAU;
    // The records of [`cylinder_blob`], its cone 25 replaced by the spline
    // surface.
    let mut w = Writer::with_units(2, 2, units);
    w.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
    w.record("body").head().ptr(2).ptr(-1).ptr(-1).end();
    w.record("lump").head().ptr(-1).ptr(3).ptr(1).end();
    w.record("shell").head().ptr(-1).ptr(-1).ptr(4).ptr(-1).ptr(2).end();
    for (next, lp, surface) in [(5, 7, 23), (6, 8, 24), (-1, 9, 25)] {
        w.record("face").head().ptr(next).ptr(lp).ptr(3).ptr(-1).ptr(surface).bool(false).bool(false).end();
    }
    w.record("loop").head().ptr(-1).ptr(11).ptr(4).end();
    w.record("loop").head().ptr(-1).ptr(12).ptr(5).end();
    w.record("loop").head().ptr(10).ptr(13).ptr(6).end();
    w.record("loop").head().ptr(-1).ptr(14).ptr(6).end();
    for (id, partner, edge, reversed, lp) in [(11, 13, 15, true, 7), (12, 14, 16, false, 8), (13, 11, 15, false, 9), (14, 12, 16, true, 10)] {
        w.record("coedge").head().ptr(id).ptr(id).ptr(partner).ptr(edge).bool(reversed).ptr(lp).int(0).ptr(-1).end();
    }
    for (v, curve, coedge) in [(17, 21, 11), (18, 22, 12)] {
        w.record("edge").head().ptr(v).dbl(0.0).ptr(v).dbl(TAU).ptr(coedge).ptr(curve).bool(false).str("convex").end();
    }
    w.record("vertex").head().ptr(15).int(0).ptr(19).end();
    w.record("vertex").head().ptr(16).int(0).ptr(20).end();
    w.record("point").head().pos([1.0, 0.0, 0.0]).end();
    w.record("point").head().pos([1.0, 0.0, 2.0]).end();
    write_circles_and_planes(&mut w);
    // The rolling ball: two plane supports (the faces of the cylinder), each
    // with its ranges, no support curve and no contact track; the spine it
    // rolls along; the two offsets; the radius selector; its ranges; the
    // shape fields; and a tail of form 2 (no approximation, no summary).
    w.record("spline-surface").head().bool(false).sub_start().ident("rb_blend_spl_sur").int(22502);
    for (root, normal) in [([0.0, 0.0, 0.0], [0.0, 0.0, -1.0]), ([0.0, 0.0, 2.0], [0.0, 0.0, 1.0])] {
        w.str("blend_support_surface");
        w.ident("plane").pos(root).vec(normal).vec([1.0, 0.0, 0.0]).bool(false);
        w.bool(true).dbl(0.0).bool(true).dbl(2.0);
        w.bool(true).dbl(0.0).bool(true).dbl(2.0);
        w.ident("null_curve").ident("nullbs");
        w.pos(root);
        w.ident("nullbs");
    }
    w.ident("straight").pos([0.0; 3]).vec([0.0, 0.0, 2.0]);
    w.bool(true).dbl(0.0).bool(true).dbl(1.0);
    w.dbl(1.0).dbl(-1.0).en(-1);
    w.bool(true).dbl(0.0).bool(true).dbl(TAU);
    w.bool(true).dbl(0.0).bool(true).dbl(2.0);
    w.int(1).dbl(0.0).dbl(0.0).int(0);
    w.en(2);
    w.bool(true).dbl(0.0).bool(true).dbl(TAU);
    w.bool(true).dbl(0.0).bool(true).dbl(2.0);
    w.sub_end();
    // The record's u and v ranges.
    w.bool(true).dbl(0.0).bool(true).dbl(TAU);
    w.bool(true).dbl(0.0).bool(true).dbl(2.0);
    w.bool(false).bool(false).bool(false).end();
    w.finish()
}

/// `blob` without its last `n` bytes: the parser keeps what it read and
/// reports the truncation (`AsmFile::truncated`), and never panics. Cutting
/// into the header, or past the end, gives data that is not ASM at all
/// (`AsmError::NotAsm` or `AsmError::Header`).
pub fn truncated(blob: &[u8], n: usize) -> Vec<u8> {
    blob[..blob.len().saturating_sub(n)].to_vec()
}

/// Writes a box body's record, whose pointers `refer` gives by place (2 is
/// its lump).
fn write_box_body(w: &mut Writer, refer: &dyn Fn(usize) -> i32) {
    w.record("body").head().ptr(refer(2)).ptr(-1).ptr(-1).end();
}

/// Writes the 84 records of a box body's shape: its lump, shell, 6 faces, 6
/// loops, 24 coedges, 12 edges, 8 vertices, 8 points, 12 curves (one per
/// edge) and 6 plane surfaces. `refer` gives the record index of each place
/// (1 is the body).
fn write_box_parts(w: &mut Writer, top: f64, refer: &dyn Fn(usize) -> i32) {
    let c = corners(top);
    let p = |place: usize| refer(place);
    w.record("lump").head().ptr(-1).ptr(p(3)).ptr(p(1)).end();
    w.record("shell").head().ptr(-1).ptr(-1).ptr(p(FACE0)).ptr(-1).ptr(p(2)).end();
    for i in 0..FACES.len() {
        let next = if i + 1 < FACES.len() { p(FACE0 + i + 1) } else { -1 };
        w.record("face").head().ptr(next).ptr(p(LOOP0 + i)).ptr(p(3)).ptr(-1).ptr(p(SURFACE0 + i));
        w.bool(false).bool(false).end();
    }
    for i in 0..FACES.len() {
        w.record("loop").head().ptr(-1).ptr(p(COEDGE0 + 4 * i)).ptr(p(FACE0 + i)).end();
    }
    // The sides of every face as (face, side, edge, reversed).
    let mut sides: Vec<(usize, usize, usize, bool)> = Vec::new();
    for (f, (cycle, ..)) in FACES.iter().enumerate() {
        for k in 0..4 {
            let (a, b) = (cycle[k], cycle[(k + 1) % 4]);
            let (edge, reversed) = EDGES
                .iter()
                .enumerate()
                .find_map(|(e, &(x, y))| {
                    if (x, y) == (a, b) {
                        Some((e, false))
                    } else if (x, y) == (b, a) {
                        Some((e, true))
                    } else {
                        None
                    }
                })
                .expect("every side of a box face is an edge");
            sides.push((f, k, edge, reversed));
        }
    }
    for &(f, k, edge, reversed) in &sides {
        let base = COEDGE0 + 4 * f;
        let next = base + (k + 1) % 4;
        let prev = base + (k + 3) % 4;
        let partner =
            sides.iter().position(|&(f2, _, e2, _)| e2 == edge && f2 != f).map(|s| COEDGE0 + s).expect("every edge of a box is on two faces");
        w.record("coedge").head().ptr(p(next)).ptr(p(prev)).ptr(p(partner)).ptr(p(EDGE0 + edge));
        w.bool(reversed).ptr(p(LOOP0 + f)).int(0).ptr(-1).end();
    }
    for (edge, &(a, b)) in EDGES.iter().enumerate() {
        let coedge = sides.iter().position(|&(_, _, e2, _)| e2 == edge).expect("every edge of a box has a coedge");
        w.record("edge").head().ptr(p(VERTEX0 + a)).dbl(0.0).ptr(p(VERTEX0 + b)).dbl(1.0);
        w.ptr(p(COEDGE0 + coedge)).ptr(p(CURVE0 + edge)).bool(false).str("unknown").end();
    }
    for vertex in 0..c.len() {
        let edge = EDGES.iter().position(|&(a, b)| a == vertex || b == vertex).expect("every corner of a box has an edge");
        w.record("vertex").head().ptr(p(EDGE0 + edge)).int(0).ptr(p(POINT0 + vertex)).end();
    }
    for &corner in &c {
        w.record("point").head().pos(corner).end();
    }
    for &(a, b) in &EDGES {
        w.record("straight-curve").head().pos(c[a]).vec(minus(c[b], c[a])).bool(false).bool(false).end();
    }
    for &(_, normal, origin) in &FACES {
        let u = if normal[0] != 0.0 { [0.0, 1.0, 0.0] } else { [1.0, 0.0, 0.0] };
        w.record("plane-surface").head().pos(origin).vec(normal).vec(u);
        w.bool(false).bool(false).bool(false).bool(false).bool(false).end();
    }
}

/// A box body's [`BOX_RECORDS`] records, its place `k` written as the record
/// index `refer(k)`.
fn write_box(w: &mut Writer, top: f64, refer: &dyn Fn(usize) -> i32) {
    write_box_body(w, refer);
    write_box_parts(w, top, refer);
}

/// A body of a [`history_blob`] state: `id` keeps it the same body from state
/// to state, so a state that holds the same `id` at another `top` holds
/// another version of it. The body is the box of [`cube_blob`] with its
/// corner (10, 10, ·) at height `top`; the corner is the one thing a version
/// moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HistoryBody {
    pub id: u32,
    pub top: f64,
}

/// An `.smbh`-shaped blob: the body records live, then a history section with
/// a `Begin-of-ASM-History-Data` record, one `delta_state` per state (newest
/// first) and `End-of-ASM-History-Section`, then a copy of every record an
/// operation replaced.
///
/// `states` is oldest first and every state lists the bodies it holds, by
/// [`HistoryBody::id`]. A body is created by the state it first appears in; a
/// state holding its `id` at another `top` changed it. A state that repeated
/// the one before it is written with no bulletins, so rolling it back changes
/// no body, and it takes no copy.
///
/// A state may not drop a body: ASM's history brings one back only through a
/// copy its deletion bulletin names, and [`AsmFile::view`]-style rollback
/// keeps the body records of the file's top-level entities, so a deleted body
/// would never return (the corpus has no example of how its records are
/// numbered). The builder stops with a message rather than write a file that
/// says otherwise.
pub fn history_blob(states: &[Vec<HistoryBody>]) -> Vec<u8> {
    assert!(!states.is_empty(), "history_blob writes at least one state");
    // The bodies, in the order they first appear.
    let mut ids: Vec<u32> = Vec::new();
    for (s, state) in states.iter().enumerate() {
        for (k, body) in state.iter().enumerate() {
            assert!(!state[..k].iter().any(|o| o.id == body.id), "state {s} holds body {} twice", body.id);
            if !ids.contains(&body.id) {
                ids.push(body.id);
            }
        }
    }
    for (s, pair) in states.windows(2).enumerate() {
        for body in &pair[0] {
            assert!(
                pair[1].iter().any(|o| o.id == body.id),
                "state {} drops body {}: ASM's history cannot bring a deleted body back",
                s + 1,
                body.id
            );
        }
    }
    let top_in = |state: &[HistoryBody], id: u32| state.iter().find(|b| b.id == id).map(|b| b.top);
    let n = ids.len();
    // The live records: the bodies first (they are the file's top-level
    // entities), then a block of BOX_RECORDS - 1 records each. The history
    // section follows them, and the copies follow its end marker.
    let body_record = |i: usize| 1 + i;
    let parts_base = |i: usize| 1 + n + i * (BOX_RECORDS - 1);
    let section_start = 1 + n * BOX_RECORDS;
    let section_len = 1 + states.len();
    let copy_start = section_start + section_len;
    // A pointer numbers the live records as they are, and the copies as if
    // the history section were not there.
    let pointer = |record: usize| if record < section_start { record as i32 } else { (record - section_len) as i32 };

    let mut w = Writer::with_units(1 + n as i32, 2, UNITS);
    w.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
    // A body's pointer to its lump (place 2) and its parts' every other place.
    for i in 0..n {
        let refer = |place: usize| if place == 1 { body_record(i) as i32 } else { (parts_base(i) + place - 2) as i32 };
        write_box_body(&mut w, &refer);
    }
    for (i, id) in ids.iter().enumerate() {
        // A body's live records hold the newest version of it.
        let top = states.iter().rev().find_map(|s| top_in(s, *id)).expect("a body is a body of some state");
        let refer = |place: usize| if place == 1 { body_record(i) as i32 } else { (parts_base(i) + place - 2) as i32 };
        write_box_parts(&mut w, top, &refer);
    }
    // The stream: the number of the current state and its index, then the
    // oldest state's index.
    let count = states.len() as i32;
    w.record("Begin-of-ASM-History-Data").ident("history_stream").int(count).int(count).int(0).int(count).ptr(-1).ptr(0).ptr(count - 1).ptr(-1).end();
    // One copy for each corner an operation moved: the point as it was
    // before it, after the section.
    let mut corner_copies: Vec<f64> = Vec::new();
    for j in 0..states.len() {
        let i = states.len() - 1 - j;
        let mut bulletins: Vec<(i32, i32)> = Vec::new();
        for (b, id) in ids.iter().enumerate() {
            let before = i.checked_sub(1).and_then(|older| top_in(&states[older], *id));
            match (before, top_in(&states[i], *id)) {
                // Created: every record of the body, which the live file holds.
                (None, Some(_)) => {
                    for place in 1..=BOX_RECORDS {
                        let record = if place == 1 { body_record(b) } else { parts_base(b) + place - 2 };
                        bulletins.push((-1, pointer(record)));
                    }
                }
                // Moved: the copy holds the corner before the operation.
                (Some(before), Some(after)) if before != after => {
                    let copy = copy_start + corner_copies.len();
                    corner_copies.push(before);
                    bulletins.push((pointer(copy), pointer(parts_base(b) + CORNER_POINT - 2)));
                }
                _ => {}
            }
        }
        let newer = if j == 0 { -1 } else { (j - 1) as i32 };
        let older = if j + 1 < states.len() { (j + 1) as i32 } else { -1 };
        w.record("delta_state").int((i + 1) as i32).int(1).int(0).ptr(newer).ptr(older).ptr(j as i32).ptr(-1).ptr(0);
        w.bool(false);
        if bulletins.is_empty() {
            // No bulletin board at all.
            w.int(0).int(0).end();
        } else {
            w.int(1).ptr(0).int(bulletins.len() as i32);
            for (before, after) in &bulletins {
                w.int(1).ptr(*before).ptr(*after);
            }
            w.int(0).int(0).int(0).end();
        }
    }
    w.record("End-of-ASM-History-Section");
    for top in corner_copies {
        w.record("point").head().pos([10.0, 10.0, top]).end();
    }
    w.finish()
}

/// The states of the plan's worked example (§3): 3 bodies and 4 states. State
/// 1 holds A, state 2 A and B, state 3 A moved and B, state 4 A moved, B and
/// C.
pub fn worked_example_states() -> Vec<Vec<HistoryBody>> {
    let body = |id: u32, top: f64| HistoryBody { id, top };
    vec![vec![body(1, 10.0)], vec![body(1, 10.0), body(2, 10.0)], vec![body(1, 9.0), body(2, 10.0)], vec![body(1, 9.0), body(2, 10.0), body(3, 8.0)]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::f3d::asm::file::AsmFile;
    use crate::f3d::asm::geom::{AsmCurve, AsmSurface, SplineGeom, curve_record, surface_record};
    use crate::f3d::asm::token::Token;

    fn parse(blob: &[u8]) -> AsmFile {
        let file = AsmFile::parse(blob).expect("a fixture parses");
        assert!(file.complete, "a fixture is complete: {:?}", file.truncated);
        assert!(file.truncated.is_none());
        file
    }

    #[test]
    fn every_fixture_holds_one_top_level_body() {
        for blob in [
            cube_blob(UNITS),
            cylinder_blob(UNITS),
            cone_blob(UNITS),
            torus_blob(UNITS),
            sphere_blob(UNITS),
            revolution_blob(UNITS),
            blend_without_stored_blob(UNITS),
        ] {
            let file = parse(&blob);
            assert_eq!(file.header.units, UNITS);
            assert_eq!(file.header.entity_count, 2);
            assert_eq!(file.top_level(), 1..2);
            assert_eq!(file.records[1].type_name, "body");
            assert!(file.history_section.is_none());
        }
    }

    #[test]
    fn the_cube_is_a_box_of_ten_units() {
        let file = parse(&cube_blob(UNITS));
        assert_eq!(file.type_counts().get("face"), Some(&6));
        assert_eq!(file.type_counts().get("edge"), Some(&12));
        assert_eq!(file.type_counts().get("vertex"), Some(&8));
        // The surfaces are at records 80..86, the curves at 68..80.
        assert_eq!(
            surface_record(&file, 80).expect("a plane"),
            AsmSurface::Plane { root: [0.0; 3], normal: [0.0, 0.0, -1.0], u_dir: [1.0, 0.0, 0.0] }
        );
        assert_eq!(curve_record(&file, 68).expect("a line"), AsmCurve::Straight { root: [0.0; 3], dir: [10.0, 0.0, 0.0] });
    }

    #[test]
    fn the_cylinder_is_a_cone_surface_of_null_half_angle() {
        let file = parse(&cylinder_blob(UNITS));
        assert_eq!(
            surface_record(&file, 25).expect("a cylinder"),
            AsmSurface::Cone { center: [0.0; 3], normal: [0.0, 0.0, 1.0], major: [1.0, 0.0, 0.0], ratio: 1.0, sin: 0.0, cos: 1.0 }
        );
    }

    #[test]
    fn the_cone_is_a_cone_surface() {
        let file = parse(&cone_blob(UNITS));
        let AsmSurface::Cone { sin, cos, .. } = surface_record(&file, 20).expect("a cone") else { panic!("not a cone") };
        assert!((sin + 1.0 / 5f64.sqrt()).abs() < 1e-12, "sin {sin}");
        assert!((cos - 2.0 / 5f64.sqrt()).abs() < 1e-12);
    }

    #[test]
    fn the_torus_and_the_sphere_are_their_analytic_surfaces() {
        let torus = parse(&torus_blob(UNITS));
        assert_eq!(
            surface_record(&torus, 25).expect("a torus"),
            AsmSurface::Torus { center: [0.0; 3], normal: [0.0, 0.0, 1.0], major: 3.0, minor: 1.0, u_dir: [1.0, 0.0, 0.0] }
        );
        let sphere = parse(&sphere_blob(UNITS));
        assert_eq!(
            surface_record(&sphere, 15).expect("a sphere"),
            AsmSurface::Sphere { center: [0.0; 3], radius: 1.0, u_dir: [1.0, 0.0, 0.0], pole: [0.0, 0.0, 1.0] }
        );
    }

    #[test]
    fn the_revolution_face_is_stored_without_an_approximation() {
        let file = parse(&revolution_blob(UNITS));
        let AsmSurface::Spline { subtype, geom, .. } = surface_record(&file, 25).expect("a spline surface") else { panic!("not a spline") };
        assert_eq!(subtype, "rot_spl_sur");
        let SplineGeom::Revolution { curve, root, axis, approx } = geom else { panic!("not a revolution") };
        assert_eq!(*curve, AsmCurve::Straight { root: [1.0, 0.0, 0.0], dir: [0.0, 0.0, 1.0] });
        assert_eq!((root, axis), ([0.0, 0.0, 0.0], [0.0, 0.0, 1.0]));
        assert!(approx.is_none());
    }

    #[test]
    fn the_blend_face_is_stored_without_an_approximation() {
        let file = parse(&blend_without_stored_blob(UNITS));
        let AsmSurface::Spline { subtype, geom, ranges, .. } = surface_record(&file, 25).expect("a spline surface") else { panic!("not a spline") };
        assert_eq!(subtype, "rb_blend_spl_sur");
        let SplineGeom::RollingBall(ball) = geom else { panic!("not a rolling ball") };
        assert!(ball.approx.is_none());
        assert_eq!(ball.offsets, [1.0, -1.0]);
        assert_eq!(ball.v_range, [0.0, 2.0]);
        let tau = std::f64::consts::TAU;
        assert_eq!(ranges, [[Some(0.0), Some(tau)], [Some(0.0), Some(2.0)]]);
    }

    #[test]
    fn a_truncated_fixture_is_reported_and_never_panics() {
        let blob = cube_blob(UNITS);
        for n in [1, 8, 64, 256] {
            let cut = truncated(&blob, n);
            let file = AsmFile::parse(&cut).expect("the header still reads");
            assert!(!file.complete, "{n} bytes off is not the end of the data");
            assert!(file.truncated.is_some(), "{n} bytes off");
        }
        // The whole blob cut away, or cut into the header: not ASM at all.
        assert!(AsmFile::parse(&truncated(&blob, blob.len())).is_err());
        assert!(AsmFile::parse(&truncated(&blob, blob.len() - 4)).is_err());
        assert!(truncated(&blob, blob.len() + 8).is_empty());
    }

    #[test]
    fn the_history_fixture_holds_four_states_and_three_bodies() {
        let file = parse(&history_blob(&worked_example_states()));
        assert_eq!(file.header.flags, 2, "the history bit");
        assert_eq!(file.header.entity_count, 4);
        assert_eq!(file.top_level(), 1..4);
        for record in file.top_level() {
            assert_eq!(file.records[record].type_name, "body");
        }
        let section = file.history_section.clone().expect("a history section");
        assert_eq!(file.records[section.start].type_name, "Begin-of-ASM-History-Data");
        // The states, newest first: 4, 3, 2, 1.
        let mut numbers = Vec::new();
        for record in section.clone().skip(1) {
            assert_eq!(file.records[record].type_name, "delta_state");
            match file.fields(record).first() {
                Some(Token::Int(v)) => numbers.push(*v),
                other => panic!("a delta state starts with its number, not {other:?}"),
            }
        }
        assert_eq!(numbers, vec![4, 3, 2, 1]);
        // Every pointer resolves: live entities to their records, copies past
        // the section.
        for record in section.clone() {
            for token in file.fields(record) {
                if let Token::Ptr(p) = token
                    && *p >= 0
                {
                    assert!(file.record_of(*p).is_some(), "pointer {p} of record {record}");
                }
            }
        }
        // The operation of state 3 moved the corner: its bulletin pairs the
        // copy (the first record after the section) with the live point.
        assert_eq!(file.records[section.end].type_name, "point");
        let pointers: Vec<i64> = section
            .clone()
            .flat_map(|record| file.fields(record).to_vec())
            .filter_map(|t| if let Token::Ptr(p) = t { Some(p) } else { None })
            .collect();
        let copy = (section.end - section.len()) as i64;
        assert!(pointers.contains(&copy), "{pointers:?}");
        assert!(pointers.contains(&68), "the live corner of body 1: {pointers:?}");
        assert_eq!(file.record_of(copy), Some(section.end));
    }
}
