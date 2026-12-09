// SPDX-License-Identifier: MIT
//! `.f3d` and `.f3z` files read into bodies and restated as STEP, end to end: an archive built
//! in memory from the ASM fixtures ([`super::asm::testdata`]) goes through [`super::f3d_bodies`],
//! [`super::f3d_to_step`] and the STEP door, and the bodies are measured.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use solidcraft_kernel::{measure, step_import_shared, step_orientation_errors};

use super::asm::testdata::{
    HistoryBody, UNITS, blend_without_stored_blob, cone_blob, cube_blob, cylinder_blob, history_blob, revolution_blob, sphere_blob, torus_blob,
    truncated, worked_example_states,
};
use super::bindings::{F3dBindings, F3dDecision, F3dTextCandidate, ProfileCandidate, TextBinding, ThreadBinding, ThreadCandidate};
use super::brep::{Body, Surface};
use super::design::appearance::MapKind;
use super::design::writer::DesignWriter;
use super::timeline::{
    F3dCurveGeometry, F3dCurveKind, F3dFeature, F3dFeatureDefinition, F3dFeatureKind, F3dFeatureStatus, F3dHole, F3dHoleKind, F3dHolePlacement,
    F3dHolePoints, F3dHoleTermination, F3dProfileSel, F3dSketch, F3dTextAlign, F3dTextVAlign, F3dThreadSel, F3dTimeline, MAX_CONSTRAINTS, MAX_CURVES,
    MAX_FEATURES, MAX_PARAMETERS, MAX_SKETCHES, f3d_timeline, over_limit,
};
use super::timeline_report::{timeline_counts, timeline_report};
use super::{f3d_bodies, f3d_to_step, is_f3d_path};
use crate::StepNames;
use crate::safe_zip;

/// The asset folder of a real `.f3d`: every body blob sits under one, in its `Breps.BlobParts`.
const ASSET: &str = "FusionAssetName[Active]";

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs().max(1e-9)
}

/// An `.f3d` archive holding one body blob: `BREP.<guid>.smb` under the asset's
/// `Breps.BlobParts`, the entry shape a real file uses (`container.rs:166-172`), beside a design
/// segment that names no body — every real file carries one.
fn f3d_with_blob(guid: &str, blob: &[u8]) -> Vec<u8> {
    f3d_with_bodies_and_design(&[(guid, blob, false)], Some(&DesignWriter::default()))
}

/// The same for a history blob: `BREP.<guid>.smbh`.
fn f3d_with_history_blob(guid: &str, blob: &[u8]) -> Vec<u8> {
    f3d_with_bodies_and_design(&[(guid, blob, true)], Some(&DesignWriter::default()))
}

/// An `.f3d` archive holding the blobs and, where `design` names any body, the design segment
/// that names them: `Design1`'s `MetaStream.dat` and `BulkStream.dat`, the entry shape a real file
/// uses (`container.rs:161`).
fn f3d_with_bodies_and_design(blobs: &[(&str, &[u8], bool)], design: Option<&DesignWriter>) -> Vec<u8> {
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    for (guid, bytes, history) in blobs {
        let name = if *history { format!("{ASSET}/Breps.BlobParts/BREP.{guid}.smbh") } else { format!("{ASSET}/Breps.BlobParts/BREP.{guid}.smb") };
        entries.push((name, bytes.to_vec()));
    }
    if let Some(design) = design {
        let (meta, bulk) = design.streams();
        entries.push(("FusionAssetName[Active]/Design1/MetaStream.dat".to_string(), meta));
        entries.push(("FusionAssetName[Active]/Design1/BulkStream.dat".to_string(), bulk));
    }
    let refs: Vec<(&str, &[u8])> = entries.iter().map(|(name, bytes)| (name.as_str(), bytes.as_slice())).collect();
    safe_zip::write(&refs).expect("deflating the archive")
}

/// The bounding box of a body, as its size along x, y and z.
fn size(body: &Body) -> [f64; 3] {
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for vertex in &body.vertices {
        for k in 0..3 {
            lo[k] = lo[k].min(vertex.point[k]);
            hi[k] = hi[k].max(vertex.point[k]);
        }
    }
    [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]]
}

/// The height of the `(10, 10, ·)` corner of a [`history_blob`] body: the vertex farthest along
/// `x + y`. The history fixtures move that one corner, its bounding box staying 10 units tall.
fn corner_z(body: &Body) -> f64 {
    body.vertices
        .iter()
        .map(|vertex| (vertex.point[0] + vertex.point[1], vertex.point[2]))
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(f64::NAN, |(_, z)| z)
}

/// The STEP text of a single-blob `.f3d`, with what the import left out.
fn step_of(name: &str, blob: &[u8]) -> (String, Vec<String>) {
    f3d_to_step(&f3d_with_blob(name, blob), &format!("{name}.f3d")).expect("the fixture reads")
}

/// How many faces the STEP text holds.
fn faces_written(text: &str) -> usize {
    text.matches("=ADVANCED_FACE(").count()
}

#[test]
fn is_f3d_path_reads_f3d_and_f3z_in_any_case() {
    for name in ["a.f3d", "a.f3z", "a.F3D", "a.F3Z", "/tmp/Part.F3d", "no-extension-name.f3d"] {
        assert!(is_f3d_path(name), "{name}");
    }
    for name in ["a.step", "a.stp", "a.smb", "a.f3dx", "f3d", "a.f3d.bak", ""] {
        assert!(!is_f3d_path(name), "{name}");
    }
}

#[test]
fn file_name_is_the_last_component_of_a_path_on_every_platform() {
    assert_eq!(super::file_name("a/b/c.f3d"), "c.f3d");
    assert_eq!(super::file_name("C:\\dir\\c.f3d"), "c.f3d");
    assert_eq!(super::file_name("c.f3d"), "c.f3d");
    assert_eq!(super::file_name(""), "");
}

#[test]
fn a_cube_blob_is_one_closed_body_of_six_faces() {
    let zip = f3d_with_blob("cube", &cube_blob(UNITS));
    let read = f3d_bodies(&zip, "cube.f3d").expect("the cube reads");
    let [body] = &read.bodies[..] else { panic!("one body, got {}", read.bodies.len()) };
    assert_eq!(body.body.face_count(), 6);
    assert_eq!(body.body.edges.len(), 12);
    assert_eq!(body.body.vertices.len(), 8);
    assert_eq!(body.name, "Body 1", "the file names no body, so the converter numbers it");
    assert!(body.warnings.is_empty(), "{:?}", body.warnings);
    assert_eq!(read.named().len(), 1);
    // The design names no body map, so the whole blob is the model, and the import says so.
    assert!(read.warnings.iter().all(|w| w.contains("names no body map")), "{:?}", read.warnings);
}

#[test]
fn a_cube_blob_becomes_a_hundred_millimetre_cube() {
    // The fixture is a 10-unit box and the import's scale is 10 mm per unit (the header's `units`
    // does not move it, `probe_tests.rs` probe (c)): 100 mm on a side, 1e6 mm³.
    let (text, warnings) = step_of("cube", &cube_blob(UNITS));
    assert!(warnings.iter().all(|w| w.contains("names no body map")), "{warnings:?}");
    assert_eq!(faces_written(&text), 6);
    let imported = step_import_shared(&text).expect("the written STEP reads");
    assert_eq!(imported.bodies.len(), 1, "{:?}", imported.warnings);
    assert!(imported.bodies[0].closed, "{:?}", imported.warnings);
    let measured = measure(&imported.bodies[0].body).expect("the cube measures");
    assert!(rel(measured.volume, 1.0e6) < 1e-9, "volume {} mm³", measured.volume);
    assert!(rel(measured.area, 6.0e4) < 1e-9, "area {} mm²", measured.area);
}

#[test]
fn the_step_door_reads_a_f3d_file_through_its_name() {
    // The same bytes the file dialog hands over: `step_import_feature_named` sees the `.f3d`
    // extension, converts the archive to STEP text and reads that like any STEP file.
    let zip = f3d_with_blob("cube", &cube_blob(UNITS));
    let feature = crate::step_import_feature_named(&zip, "cube.f3d", StepNames::default()).expect("the door reads the cube");
    assert_eq!(feature.import.bodies.len(), 1, "{:?}", feature.warnings);
    assert!(!feature.name.trim().is_empty());
    let [body_name] = &feature.body_names[..] else { panic!("one body name, got {:?}", feature.body_names) };
    assert!(!body_name.trim().is_empty());
    let measured = measure(&feature.import.bodies[0].body).expect("the cube measures");
    assert!(rel(measured.volume, 1.0e6) < 1e-9, "volume {} mm³", measured.volume);
}

#[test]
fn the_analytic_fixtures_keep_their_exact_surface() {
    // Each fixture is a body whose every face is on an exact surface, so the STEP text holds that
    // surface's own entity and no face is left out. The cone still reports its apex edge, where
    // the curve degenerates to a point, and that is not a loss.
    let fixtures: [(&str, Vec<u8>, &str); 5] = [
        ("cylinder", cylinder_blob(UNITS), "CYLINDRICAL_SURFACE("),
        ("cone", cone_blob(UNITS), "CONICAL_SURFACE("),
        ("torus", torus_blob(UNITS), "TOROIDAL_SURFACE("),
        ("sphere", sphere_blob(UNITS), "SPHERICAL_SURFACE("),
        ("revolution", revolution_blob(UNITS), "SURFACE_OF_REVOLUTION("),
    ];
    for (name, blob, entity) in fixtures {
        let (text, warnings) = step_of(name, &blob);
        // A cone's apex edge and a closed body's seam edge are reported and are not losses; a
        // face left out would be, and no fixture may lose one.
        assert!(!warnings.iter().any(|w| w.contains("face")), "{name}: a face was left out: {warnings:?}");
        assert!(text.contains(entity), "{name}: no {entity}\n{text}");
        assert!(text.contains("ADVANCED_FACE("), "{name}: no face written\n{text}");
        assert!(text.contains("MANIFOLD_SOLID_BREP("), "{name}: no solid written\n{text}");
    }
}

#[test]
fn every_analytic_fixture_imports_as_its_analytic_volume() {
    // The six fixtures are bodies whose volume a textbook formula gives exactly, restated as STEP
    // and imported back through the door: the measured volume must be that formula, at the
    // import's 10 mm per model unit. `revolution` is the one whose side face the model holds
    // reversed, so a writer that turns a loop over, or flips a surface's normal, shows up here.
    use std::f64::consts::PI;
    let fixtures: [(&str, Vec<u8>, f64); 6] = [
        ("cube", cube_blob(UNITS), 1.0e6),
        ("cylinder", cylinder_blob(UNITS), 2000.0 * PI),
        ("cone", cone_blob(UNITS), 2000.0 * PI / 3.0),
        ("torus", torus_blob(UNITS), 3000.0 * PI * PI),
        ("sphere", sphere_blob(UNITS), 2000.0 * PI / 3.0),
        ("revolution", revolution_blob(UNITS), 2000.0 * PI),
    ];
    for (name, blob, volume) in fixtures {
        let (text, warnings) = step_of(name, &blob);
        assert!(!warnings.iter().any(|w| w.contains("face")), "{name}: a face was left out: {warnings:?}");
        let turned = step_orientation_errors(&text).expect("the written text parses");
        assert_eq!(turned, Vec::<String>::new(), "{name}: a face's loop disagrees with its same_sense");
        let file = format!("{name}.step");
        let feature = crate::step_import_feature_named(text.as_bytes(), &file, StepNames::default()).expect("the written STEP reads");
        // The kernel reports the seam edge it adds to a face that winds around its surface, which
        // a cylinder, cone and torus all need: the measured volume is what proves the shape.
        let [body] = &feature.import.bodies[..] else { panic!("{name}: one body, got {}", feature.import.bodies.len()) };
        let measured = measure(&body.body).expect("the body measures");
        assert!(rel(measured.volume, volume) < 1e-6, "{name}: volume {} mm³, analytic {volume} mm³", measured.volume);
    }
}

#[test]
fn a_blend_without_its_stored_approximation_loses_its_face_and_says_so() {
    // The same body as the cylinder fixture, its side face on a rolling-ball blend stored without
    // an approximation: nothing exact can be written for that face, so it is left out and named.
    let (cylinder, cylinder_warnings) = step_of("cylinder", &cylinder_blob(UNITS));
    let (blend, warnings) = step_of("blend", &blend_without_stored_blob(UNITS));
    assert!(cylinder_warnings.iter().all(|w| w.contains("names no body map")), "{cylinder_warnings:?}");
    assert_eq!(faces_written(&cylinder), 3, "the cylinder's two discs and its side");
    assert_eq!(faces_written(&blend), 2, "the blend face is left out, not faked\n{blend}");
    let blend_warning = warnings.iter().find(|w| w.contains("blend")).unwrap_or_else(|| panic!("{warnings:?}"));
    assert!(blend_warning.contains("left out"), "{warnings:?}");
}

#[test]
fn a_history_blob_gives_the_bodies_of_the_state_the_design_ended_in() {
    // The worked example of the plan (§3): A, B and C over four states, state 3 having moved A's
    // corner from 10 to 9 units. The blob's `body` records are the state after the last operation,
    // which is what a history blob must contribute: A as the design moved it, B and C.
    let read = f3d_bodies(&f3d_with_history_blob("states", &history_blob(&worked_example_states())), "states.f3d").expect("the history blob reads");
    assert_eq!(read.bodies.len(), 3, "the newest state holds three bodies, the states before two: {:?}", read.warnings);
    // The corner the design moved: A at 9 model units (90 mm), B at 10, C at 8.
    let heights: Vec<f64> = read.bodies.iter().map(|body| corner_z(&body.body)).collect();
    assert_eq!(heights, vec![90.0, 100.0, 80.0], "A as the design moved it, B, C");
    for body in &read.bodies {
        assert_eq!(body.body.face_count(), 6, "{}", body.name);
        assert!(body.warnings.is_empty(), "{}: {:?}", body.name, body.warnings);
    }
}

#[test]
fn a_body_only_an_older_state_holds_is_not_imported_and_is_named() {
    let zip = f3d_with_history_blob("states", &history_blob(&worked_example_states()));
    let read = f3d_bodies(&zip, "states.f3d").expect("the history blob reads");
    // A's version at 10 units, the one state 3 moved away from, is a distinct body of the blob and
    // must not come back: three bodies, not four, and no body at A's old shape.
    assert_eq!(read.bodies.len(), 3, "{:?}", read.warnings);
    assert!(read.bodies.iter().any(|body| corner_z(&body.body) == 90.0), "the state the design ended in holds A moved, and it is imported");
    let warning = read
        .warnings
        .iter()
        .find(|warning| warning.contains("older history states"))
        .unwrap_or_else(|| panic!("no warning names the body left out: {:?}", read.warnings));
    assert!(warning.contains("1 body(s)"), "{warning}");
    assert!(warning.contains("not imported"), "{warning}");
}

#[test]
fn a_plain_smb_blob_keeps_every_body_it_holds() {
    // A blob without history is unaffected: one body, no history warning.
    let read = f3d_bodies(&f3d_with_blob("cube", &cube_blob(UNITS)), "cube.f3d").expect("the cube reads");
    assert_eq!(read.bodies.len(), 1);
    assert!(read.warnings.iter().all(|w| w.contains("names no body map")), "{:?}", read.warnings);
    // Beside a history blob in the same archive it is still read whole, while the history blob
    // gives its newest state's three bodies.
    let (cube, states) = (cube_blob(UNITS), history_blob(&worked_example_states()));
    let zip = f3d_with_bodies_and_design(&[("plain", &cube, false), ("states", &states, true)], Some(&DesignWriter::default()));
    let read = f3d_bodies(&zip, "two.f3d").expect("both blobs read");
    assert_eq!(read.bodies.len(), 4, "the cube and the newest state's three: {:?}", read.warnings);
    assert_eq!(read.bodies.iter().filter(|body| body.body.face_count() == 6).count(), 4);
}

#[test]
fn a_truncated_body_blob_is_an_error() {
    let blob = cube_blob(UNITS);
    // Cut into the header: nothing after it is ASM at all.
    let headerless = truncated(&blob, blob.len() - 8);
    assert!(f3d_bodies(&f3d_with_blob("short", &headerless), "short.f3d").is_err());
    // Cut anywhere: an error or a body, never a panic.
    for cut in [1, 16, 64, blob.len() / 2] {
        let _ = f3d_bodies(&f3d_with_blob("cut", &truncated(&blob, cut)), "cut.f3d");
    }
}

#[test]
fn an_archive_entry_that_leaves_the_folder_is_an_error() {
    let zip = safe_zip::write(&[("../evil", b"x")]).expect("deflating the escape");
    let error = f3d_bodies(&zip, "evil.f3d").expect_err("an entry outside the folder is refused");
    assert!(error.contains("evil"), "{error}");
}

#[test]
fn bytes_that_are_not_an_archive_are_an_error() {
    assert!(f3d_bodies(b"ISO-10303-21;\n", "not.f3d").is_err());
    assert!(f3d_bodies(b"", "empty.f3d").is_err());
    // A zip holding no body blob at all is refused with a readable reason, never an empty body.
    let empty = safe_zip::write(&[("Properties.dat", &[2u8, 0, 0, 0, b'{', b'}'])]).expect("deflating");
    let error = f3d_bodies(&empty, "nobody.f3d").expect_err("no body blob is not a body");
    assert!(error.contains("no solid bodies"), "{error}");
}

#[test]
fn a_body_the_design_hides_is_imported_hidden() {
    // The design's light bulb for the body is off (the browser node's byte; a record laid out
    // for the version-19 bulb byte is read too, `f3d::design::appearance`). The body is imported
    // — the design hides it, it does not delete it — and the STEP text carries the design's layer
    // so our own reader brings it in hidden.
    let mut design = DesignWriter::default();
    design.naming_bodies(&[(248, "BREP.cube.smb", 0, 0, 0)]);
    let blob = cube_blob(UNITS);
    let zip = f3d_with_bodies_and_design(&[("cube", &blob, false)], Some(&design));
    let read = f3d_bodies(&zip, "hidden.f3d").expect("the design reads");
    let [body] = &read.bodies[..] else { panic!("one body, got {}", read.bodies.len()) };
    assert!(body.hidden, "the design's light bulb is off: {:?}", read.warnings);
    assert_eq!(body.body.face_count(), 6);
    assert!(read.warnings.iter().any(|w| w == "1 body(s) are hidden in the design"), "{:?}", read.warnings);
    assert!(!read.warnings.iter().any(|w| w.contains("visibility is known for")), "the design names the only body: {:?}", read.warnings);
    let (text, warnings) = f3d_to_step(&zip, "hidden.f3d").expect("the design reads");
    assert!(text.contains("PRESENTATION_LAYER_ASSIGNMENT('Hidden','',("), "{text}");
    assert!(text.contains("INVISIBILITY((#"), "{text}");
    // The import says what it did to the design's light bulb, and reports nothing else.
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("1 body(s) are hidden in the design"), "{warnings:?}");
    let imported = step_import_shared(&text).expect("the written STEP reads");
    assert_eq!(imported.bodies.len(), 1, "{:?}", imported.warnings);
    assert!(imported.bodies[0].hidden, "the reader brings the body in hidden");
}

#[test]
fn a_body_the_design_removed_is_not_imported_and_is_named() {
    // Two blobs, one body each; the design's browser node says it took the first out of the
    // design while its blob still holds it. Only the second is imported, and the warning says
    // the body the design removed is missing rather than the blob reading as empty.
    let mut design = DesignWriter::default();
    design.naming_bodies(&[(248, "BREP.gone.smb", 0, 1, 1), (250, "BREP.stays.smb", 0, 0, 1)]);
    let (gone, stays) = (cube_blob(UNITS), cube_blob(UNITS));
    let zip = f3d_with_bodies_and_design(&[("gone", &gone, false), ("stays", &stays, false)], Some(&design));
    let read = f3d_bodies(&zip, "removed.f3d").expect("the design reads");
    assert_eq!(read.bodies.len(), 1, "the body the design removed is not imported: {:?}", read.warnings);
    assert!(!read.bodies[0].hidden);
    assert!(read.warnings.iter().any(|w| w == "1 body(s) the design removed are not imported"), "{:?}", read.warnings);
    assert!(!read.warnings.iter().any(|w| w.contains("no solid body")), "a removal is not an empty blob: {:?}", read.warnings);
    let (text, _) = f3d_to_step(&zip, "removed.f3d").expect("the design reads");
    assert!(
        !text.contains("PRESENTATION_LAYER_ASSIGNMENT"),
        "no body of this file is hidden
{text}"
    );
}

#[test]
fn a_file_without_a_design_says_so_and_shows_every_body() {
    let blob = cube_blob(UNITS);
    let zip = f3d_with_bodies_and_design(&[("cube", &blob, false)], None);
    let read = f3d_bodies(&zip, "plain.f3d").expect("the body reads");
    assert_eq!(read.bodies.len(), 1);
    assert!(!read.bodies[0].hidden, "a design that says nothing hides nothing");
    let warning = read
        .warnings
        .iter()
        .find(|warning| warning.contains("no design segment"))
        .unwrap_or_else(|| panic!("no warning says the design says nothing: {:?}", read.warnings));
    assert!(warning.contains("every body is imported shown"), "{warning}");
    let (text, _) = f3d_to_step(&zip, "plain.f3d").expect("the body reads");
    assert!(!text.contains("PRESENTATION_LAYER_ASSIGNMENT"), "{text}");
    assert!(!text.contains("INVISIBILITY"), "{text}");
}

#[test]
fn a_history_blob_takes_the_designs_flags_on_the_state_it_ended_in() {
    // The same history blob as the tests above, the design naming its three bodies: the first is
    // hidden, the third was removed. The newest state is the one the flags land on, and the body
    // only the older states hold stays out of the import either way.
    // The worked example's bodies carry no key, so the design names them by the keys the map
    // gives: A 7, B 9, C 11, the way a real design names its bodies.
    let blob = with_body_keys(&history_blob(&worked_example_states()), &[7, 9, 11]);
    let mut design = DesignWriter::default();
    design.naming_bodies(&[(248, "BREP.states.smbh", 7, 0, 0), (250, "BREP.states.smbh", 9, 0, 1), (252, "BREP.states.smbh", 11, 1, 1)]);
    let zip = f3d_with_bodies_and_design(&[("states", &blob, true)], Some(&design));
    let read = f3d_bodies(&zip, "states.f3d").expect("the history blob reads");
    assert_eq!(read.bodies.len(), 2, "the removed body and the older state's are both out: {:?}", read.warnings);
    assert_eq!(read.bodies.iter().filter(|body| body.hidden).count(), 1, "{:?}", read.warnings);
    // A sits at the height the design moved it to and is the hidden one; B is shown; C is gone.
    let shown: Vec<f64> = read.bodies.iter().filter(|body| !body.hidden).map(|body| corner_z(&body.body)).collect();
    let hidden: Vec<f64> = read.bodies.iter().filter(|body| body.hidden).map(|body| corner_z(&body.body)).collect();
    assert_eq!(hidden, vec![90.0], "the design hid the first body of the newest state");
    assert_eq!(shown, vec![100.0], "the body the design left alone is shown");
    assert!(read.warnings.iter().any(|w| w == "1 body(s) the design removed are not imported"), "{:?}", read.warnings);
    assert!(read.warnings.iter().any(|w| w == "1 body(s) are hidden in the design"), "{:?}", read.warnings);
    assert!(read.warnings.iter().any(|w| w.contains("older history states")), "the older state's body is still named: {:?}", read.warnings);
}

/// An ASM blob of `keys.len()` box bodies, each body record carrying the key at its place: the
/// body map names a body by that key (`super::design::visibility`), and the box is what the
/// conversion and the selection are measured on.
fn keyed_bodies(keys: &[i32]) -> Vec<u8> {
    let state: Vec<HistoryBody> = keys.iter().enumerate().map(|(k, _)| HistoryBody { id: k as u32 + 1, top: 10.0 - 2.0 * k as f64 }).collect();
    with_body_keys(&history_blob(&[state]), keys)
}

/// `blob` with its body records' key field set to `keys`, in record order: the field after the
/// record's attribute, which the fixtures write as `-1` (no key).
fn with_body_keys(blob: &[u8], keys: &[i32]) -> Vec<u8> {
    // `body` written as a bare identifier, its attribute pointer, and its key.
    const HEAD: [u8; 11] = [0x0d, 0x04, b'b', b'o', b'd', b'y', 0x0c, 0xff, 0xff, 0xff, 0xff];
    const KEY: [u8; 5] = [0x04, 0xff, 0xff, 0xff, 0xff];
    let mut out = blob.to_vec();
    let mut patched = 0;
    for at in 0..blob.len().saturating_sub(HEAD.len() + KEY.len()) {
        if blob[at..at + HEAD.len()] != HEAD || blob[at + HEAD.len()..at + HEAD.len() + KEY.len()] != KEY {
            continue;
        }
        let key = keys.get(patched).copied().unwrap_or(-1);
        let value = at + HEAD.len() + 1;
        out[value..value + 4].copy_from_slice(&key.to_le_bytes());
        patched += 1;
    }
    assert_eq!(patched, keys.len(), "the blob holds {patched} body records, not {}", keys.len());
    out
}

/// The design that names `bodies` in `blobs` through maps of the given families: each map is the
/// blob's basename, its family, and its `(selector, entity)` pairs.
fn design_for(bodies: &[(u64, &str, u64, u8, u8)], maps: &[(&str, MapKind, &[(u64, u64)])]) -> DesignWriter {
    let mut design = DesignWriter::default();
    design.bodies_and_nodes(bodies);
    for (k, (blob, kind, pairs)) in maps.iter().enumerate() {
        design.map(1000 + k as u64, *kind, Some(blob), pairs);
    }
    design
}

/// A modern body map that names a body selects the model: its `.smbh` is imported, and the `.smb`
/// snapshot beside it — a cache of the same design, not its bodies — is not.
#[test]
fn the_modern_map_selects_the_model_body_and_the_snapshot_is_not_imported() {
    let (modern, snapshot) = (keyed_bodies(&[4566]), keyed_bodies(&[3, 9]));
    let design = design_for(
        &[(248, "BREP.modern.smbh", 4566, 0, 1), (250, "BREP.snap.smb", 3, 0, 1)],
        &[("BREP.modern.smbh", MapKind::Modern, &[(4566, 248)]), ("BREP.snap.smb", MapKind::Snapshot, &[(3, 250)])],
    );
    let zip = f3d_with_bodies_and_design(&[("modern", &modern, true), ("snap", &snapshot, false)], Some(&design));
    let read = f3d_bodies(&zip, "sample.f3d").expect("the file reads");
    assert_eq!(read.bodies.len(), 1, "one model body, not the snapshot's two: {:?}", read.warnings);
    let warning = read.warnings.iter().find(|w| w.contains("do not select")).unwrap_or_else(|| panic!("{:?}", read.warnings));
    assert!(warning.contains("1 blob(s)"), "{warning}");
}

/// With no modern map, the snapshot map selects the model: its `.smb` bodies, the ones its
/// selectors name.
#[test]
fn the_snapshot_map_selects_the_model_without_a_modern_map() {
    let snapshot = keyed_bodies(&[3, 9]);
    let design = design_for(&[(248, "BREP.snap.smb", 3, 0, 1)], &[("BREP.snap.smb", MapKind::Snapshot, &[(3, 248)])]);
    let zip = f3d_with_bodies_and_design(&[("snap", &snapshot, false)], Some(&design));
    let read = f3d_bodies(&zip, "snapshot.f3d").expect("the file reads");
    assert_eq!(read.bodies.len(), 1, "{:?}", read.warnings);
    let warning = read.warnings.iter().find(|w| w.contains("do not select")).unwrap_or_else(|| panic!("{:?}", read.warnings));
    assert!(warning.contains("1 body(s)"), "{warning}");
}

/// A modern map with no pair and a `.smbh` basename names no body, so the snapshot maps select the
/// model: the `.smb` bodies are imported.
#[test]
fn an_empty_modern_map_with_a_basename_leaves_the_snapshot_the_model() {
    let snapshot = keyed_bodies(&[3, 9]);
    let design = design_for(
        &[(248, "BREP.snap.smb", 3, 0, 1)],
        &[("BREP.modern.smbh", MapKind::Modern, &[]), ("BREP.snap.smb", MapKind::Snapshot, &[(3, 248)])],
    );
    let zip = f3d_with_bodies_and_design(&[("snap", &snapshot, false)], Some(&design));
    let read = f3d_bodies(&zip, "snapshot.f3d").expect("the file reads");
    assert_eq!(read.bodies.len(), 1, "{:?}", read.warnings);
}

/// A modern map with no pair and no basename selects an empty model: a design without a body
/// imports none, and does not fall back to every blob.
#[test]
fn an_empty_modern_map_with_no_basename_imports_no_body() {
    let snapshot = keyed_bodies(&[3, 9]);
    let mut design = DesignWriter::default();
    design.bodies_and_nodes(&[(248, "BREP.snap.smb", 3, 0, 1)]);
    design.map(1000, MapKind::Modern, None, &[]);
    let zip = f3d_with_bodies_and_design(&[("snap", &snapshot, false)], Some(&design));
    let error = f3d_bodies(&zip, "bodyless.f3d").expect_err("the design selects no body");
    assert!(error.contains("select no body"), "{error}");
    assert!(!error.contains("do not select"), "no blob was imported, so none was skipped: {error}");
}

/// A design that names no body map has no partition: every blob is the model, and it says so.
#[test]
fn a_design_without_a_body_map_imports_every_blob_and_says_so() {
    let (a, b) = (keyed_bodies(&[1]), keyed_bodies(&[1, 2]));
    let zip = f3d_with_bodies_and_design(&[("a", &a, false), ("b", &b, false)], Some(&DesignWriter::default()));
    let read = f3d_bodies(&zip, "two.f3d").expect("both blobs read");
    assert_eq!(read.bodies.len(), 3, "{:?}", read.warnings);
    assert!(read.warnings.iter().any(|w| w.contains("names no body map")), "{:?}", read.warnings);
}

/// A modern map that names a blob the file does not hold imports no body, names the blob it could
/// not find, and does not fall back to every blob.
#[test]
fn a_map_that_names_an_absent_blob_imports_no_body() {
    let present = keyed_bodies(&[3, 9]);
    let design = design_for(&[(248, "BREP.missing.smbh", 4566, 0, 1)], &[("BREP.missing.smbh", MapKind::Modern, &[(4566, 248)])]);
    let zip = f3d_with_bodies_and_design(&[("snap", &present, false)], Some(&design));
    let error = f3d_bodies(&zip, "absent.f3d").expect_err("the design names a blob the file does not hold");
    assert!(error.contains("BREP.missing.smbh"), "{error}");
    assert!(error.contains("does not hold"), "{error}");
}

/// Two selectors pick their own two bodies of a `.smbh`'s newest state, by key: the third body of
/// the state is not a body of the design and is not imported.
#[test]
fn two_selectors_pick_their_two_bodies_of_a_history_blob() {
    let modern = keyed_bodies(&[7, 9, 11]);
    let design = design_for(
        &[(248, "BREP.modern.smbh", 7, 0, 1), (250, "BREP.modern.smbh", 9, 0, 1)],
        &[("BREP.modern.smbh", MapKind::Modern, &[(7, 248), (9, 250)])],
    );
    let zip = f3d_with_bodies_and_design(&[("modern", &modern, true)], Some(&design));
    let read = f3d_bodies(&zip, "two.f3d").expect("the file reads");
    assert_eq!(read.bodies.len(), 2, "the two the map names: {:?}", read.warnings);
    let warning = read.warnings.iter().find(|w| w.contains("do not select")).unwrap_or_else(|| panic!("{:?}", read.warnings));
    assert!(warning.contains("1 body(s)"), "{warning}");
}

/// A selector no body key carries names nothing: the import warns and invents no body.
#[test]
fn a_selector_no_body_key_carries_imports_no_body() {
    let modern = keyed_bodies(&[7, 9]);
    let design = design_for(&[(248, "BREP.modern.smbh", 5, 0, 1)], &[("BREP.modern.smbh", MapKind::Modern, &[(5, 248)])]);
    let zip = f3d_with_bodies_and_design(&[("modern", &modern, true)], Some(&design));
    let error = f3d_bodies(&zip, "unresolved.f3d").expect_err("the selector names no body");
    assert!(error.contains("selector 5 names no body"), "{error}");
    assert!(error.contains("no body is guessed"), "{error}");
}

/// A `.smbh` whose map names every body it ended with imports that state whole: the selection is
/// the newest state's bodies, not the records of the states before it.
#[test]
fn a_history_blob_whose_map_names_every_body_imports_its_newest_state_whole() {
    let modern = keyed_bodies(&[7, 9, 11]);
    let design = design_for(
        &[(248, "BREP.modern.smbh", 7, 0, 1), (250, "BREP.modern.smbh", 9, 0, 1), (252, "BREP.modern.smbh", 11, 0, 1)],
        &[("BREP.modern.smbh", MapKind::Modern, &[(7, 248), (9, 250), (11, 252)])],
    );
    let zip = f3d_with_bodies_and_design(&[("modern", &modern, true)], Some(&design));
    let read = f3d_bodies(&zip, "whole.f3d").expect("the file reads");
    assert_eq!(read.bodies.len(), 3, "{:?}", read.warnings);
    assert!(!read.warnings.iter().any(|w| w.contains("do not select")), "every body is selected: {:?}", read.warnings);
}

#[test]
#[ignore = "reads a real .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn a_real_file_reads_as_bodies_and_measures() {
    // Files from Fusion vary more than any synthetic fixture can, so a real one is read on demand:
    // `SOLIDCRAFT_F3D=part.f3d cargo test -p solidcraft-io -- --ignored a_real_file`.
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { panic!("set SOLIDCRAFT_F3D to a .f3d file") };
    let bytes = std::fs::read(&path).expect("the file reads");
    println!("\n=== {path} ({} bytes) ===", bytes.len());

    let read = f3d_bodies(&bytes, &path).expect("the file reads as bodies");
    println!("bodies: {}", read.bodies.len());
    println!("system: {:?}", read.system);
    // Per blob: what the file holds, what every record of it converts to (the bodies-only import's
    // way), and what the newest history state gives (this import's way). Where the two differ, the
    // history explains it; where they agree, the blob's records are the state the design ended in.
    let doc = super::container::open(&bytes).expect("the archive reads");
    let options = super::convert::Options::default();
    for blob in doc.body_blobs() {
        let parsed = super::asm::file::AsmFile::parse(blob.bytes).expect("a body blob of the file parses");
        let records = super::convert::body_records(&parsed);
        let top_level = records.iter().filter(|(_, top)| *top).count();
        let states = super::asm::history::History::parse(&parsed).ok().flatten().map_or(0, |history| history.states.len());
        let mut blob_warnings = Vec::new();
        let flags = super::design::BlobFlags::default();
        let (newest, unselected) = super::blob_bodies(&parsed, blob.history, blob.entry, &path, &options, &flags, &mut blob_warnings);
        println!(
            "  blob {} ({}): {} bytes, {} body record(s) ({} top-level), {states} history state(s): every record = {} body(s), newest state = {} body(s), {unselected} unselected",
            blob.entry,
            if blob.history { "history" } else { "plain" },
            blob.bytes.len(),
            records.len(),
            top_level,
            records.len(),
            newest.len()
        );
        for warning in &blob_warnings {
            println!("      - {warning}");
        }
    }
    for body in &read.bodies {
        println!(
            "  {:20} faces={:4} edges={:5} verts={:5} warnings={}",
            body.name,
            body.body.face_count(),
            body.body.edges.len(),
            body.body.vertices.len(),
            body.warnings.len()
        );
        for warning in &body.warnings {
            println!("      - {warning}");
        }
    }
    for warning in &read.warnings {
        println!("  file: {warning}");
    }

    // Which loop is the outer one is not recorded in the neutral model, and the writer assumes the
    // first; a real file tells us whether that holds.
    for body in &read.bodies {
        let multi: Vec<_> = body.body.faces.iter().enumerate().filter(|(_, f)| f.loops.len() > 1).collect();
        if multi.is_empty() {
            continue;
        }
        println!("  {} faces with more than one loop:", body.name);
        for (index, face) in multi {
            let kind = body.body.surfaces.get(face.surface).map_or("?", |s| s.kind());
            let mut spans = Vec::new();
            for lp in &face.loops {
                let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
                let mut n = 0;
                for co in lp {
                    let Some(edge) = body.body.edges.get(co.edge) else { continue };
                    for v in edge.vertices {
                        if let Some(vertex) = body.body.vertices.get(v) {
                            n += 1;
                            for k in 0..3 {
                                lo[k] = lo[k].min(vertex.point[k]);
                                hi[k] = hi[k].max(vertex.point[k]);
                            }
                        }
                    }
                }
                let size = [hi[0] - lo[0], hi[1] - lo[1], hi[2] - lo[2]];
                spans.push(format!("{} coedges {n} verts span ({:.2},{:.2},{:.2})", lp.len(), size[0], size[1], size[2]));
            }
            println!("    face {index:3} {kind:10} loops={} | {}", face.loops.len(), spans.join(" || "));
        }
    }

    // The part's real size is the one thing a synthetic fixture cannot tell us: print each closed
    // body's bounding box so a dimension the user knows can be checked against it.
    for body in &read.bodies {
        if body.body.vertices.is_empty() {
            continue;
        }
        let [x, y, z] = size(&body.body);
        println!("  {:8} bbox {x:.3} x {y:.3} x {z:.3} mm", body.name);
    }

    let (text, warnings) = f3d_to_step(&bytes, &path).expect("restated as STEP");
    println!("step text: {} bytes, {} warning(s)", text.len(), warnings.len());
    for warning in &warnings {
        println!("  {warning}");
    }

    let feature = crate::step_import_feature_named(text.as_bytes(), "real.step", StepNames::default()).expect("the STEP reads");
    println!("imported bodies: {}", feature.import.bodies.len());
    // One product is one part: the import's root holds every body, and a component below it (what
    // the engine makes per product, `cmd/file_import.rs:1-7`) is what would tie them with joints.
    let below: usize = feature.import.tree.iter().map(|node| node.children.len()).sum();
    println!("step tree: {} root(s), {below} component(s) below them", feature.import.tree.len());
    for body in &feature.import.bodies {
        match measure(&body.body) {
            Ok(m) => println!("  {:20} volume={} mm³ area={} mm² closed={}", body.name, m.volume, m.area, body.closed),
            Err(e) => println!("  {:20} does not measure: {e:?}", body.name),
        }
    }
    for warning in &feature.warnings {
        println!("  import: {warning}");
    }
}

#[test]
#[ignore = "reads a real .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn a_real_file_visibility_probe() {
    // What the design says about a real file's bodies, printed and not asserted: which segment is
    // its design, how many body records it holds, and how many of the imported bodies it names.
    // A file the port cannot read says so here (no design segment, no body map, `selector ... names
    // no body`), and the import then shows every body: this test is the measurement, not a verdict.
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { panic!("set SOLIDCRAFT_F3D to a .f3d file") };
    let bytes = std::fs::read(&path).expect("the file reads");
    println!("\n=== {path} ({} bytes) ===", bytes.len());
    let doc = super::container::open(&bytes).expect("the archive reads");
    for segment in doc.segments() {
        let size = |path: Option<&str>| doc.bytes_at(path.unwrap_or_default()).map_or(0, |bytes| bytes.len());
        println!(
            "segment: {} ({}{}) meta {} B, bulk {} B",
            segment.name,
            segment.kind,
            if segment.is_design() { ", the design" } else { "" },
            size(segment.meta),
            size(segment.bulk)
        );
    }
    let mut visibility = super::design::read(&doc, &path);
    let options = super::convert::Options::default();
    let (mut records, mut mapped) = (0usize, 0usize);
    for blob in doc.body_blobs() {
        let parsed = match super::asm::file::AsmFile::parse(blob.bytes) {
            Ok(parsed) => parsed,
            Err(error) => {
                println!("  blob {} ({} bytes): does not parse ({error})", blob.entry, blob.bytes.len());
                continue;
            }
        };
        let flags = visibility.for_blob(blob.entry, &parsed);
        let mut warnings = Vec::new();
        let (imported, unselected) = super::blob_bodies(&parsed, blob.history, blob.entry, &path, &options, &flags, &mut warnings);
        let here = imported.iter().filter(|body| flags.of(body.record).known()).count();
        println!(
            "  blob {} ({} bytes, {}): {} body record(s), {} imported, {here} with a flag, {unselected} not selected",
            blob.entry,
            blob.bytes.len(),
            if blob.history { "history" } else { "plain" },
            super::convert::body_records(&parsed).len(),
            imported.len()
        );
        records += imported.len();
        mapped += here;
    }
    println!(
        "body maps: {} modern ({} pair(s)), {} snapshot ({} pair(s))",
        visibility.stats.modern_maps, visibility.stats.modern_pairs, visibility.stats.snapshot_maps, visibility.stats.snapshot_pairs
    );
    // Per map record: whether it reads as a map at all, and what it names. A family this port reads
    // no map from is where a real file's body selection is lost.
    if let Some(segment) = doc.segments().into_iter().find(|segment| segment.is_design())
        && let (Some(meta), Some(bulk)) = (segment.meta, segment.bulk)
        && let (Some(meta), Some(bulk)) = (doc.bytes_at(meta), doc.bytes_at(bulk))
        && let Ok(seg) = super::design::stream::Segment::parse(meta, bulk)
    {
        for kind in super::design::appearance::MapKind::ALL {
            for object in seg.objects_of(kind.class()) {
                let data = seg.data(object);
                let read = match super::design::appearance::body_map(&seg, data) {
                    Some(map) => format!("{:?} pair(s), blob {:?}", map.pairs, map.blob),
                    None => "not a map".to_string(),
                };
                println!("  map record {} of {kind:?}: {} bytes: {read}", object.id, data.len());
            }
        }
    }
    match visibility.model() {
        super::design::ModelSet::Selected(blobs) => {
            println!("model set: {} blob(s)", blobs.len());
            for blob in blobs {
                println!("  {}: selector(s) {:?}", blob.blob, blob.selectors);
            }
        }
        other => println!("model set: {other:?}"),
    }
    println!("BODY_RECORD objects: {} ({} node(s) read)", visibility.stats.node_records, visibility.stats.nodes);
    println!(
        "body map records: {}; BODY objects: {} ({} in a body map)",
        visibility.stats.map_records, visibility.stats.body_records, visibility.stats.mapped
    );
    println!("bodies imported: {records}");
    println!("mapped to imported records: {mapped}/{records}");
    let hidden = visibility.looks.iter().filter(|look| look.hidden == Some(true)).count();
    let removed = visibility.looks.iter().filter(|look| look.removed == Some(true)).count();
    println!("hidden: {hidden}, removed: {removed}");
    println!("(blob, record, hidden, removed):");
    for look in &visibility.looks {
        println!("  ({}, {}, {:?}, {:?})", look.blob, look.record, look.hidden, look.removed);
    }
    for warning in &visibility.warnings {
        println!("  design: {warning}");
    }
    let read = f3d_bodies(&bytes, &path).expect("the file reads as bodies");
    println!("bodies as the import takes them: {}", read.bodies.len());
    for body in &read.bodies {
        println!("  {:20} hidden={} bbox {:?} mm", body.name, body.hidden, size(&body.body));
    }
    for warning in &read.warnings {
        println!("  file: {warning}");
    }
}

/// A `.f3d` whose bytes are not one reads as an error, never as a panic: an empty file, noise, and
/// a real archive cut short.
#[test]
fn hostile_and_truncated_bytes_are_errors_not_panics() {
    let empty = f3d_timeline(&[], "empty.f3d");
    assert!(empty.is_err(), "an empty file is not a design: {empty:?}");

    let noise: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    let random = f3d_timeline(&noise, "noise.f3d");
    assert!(random.is_err(), "noise is not a design: {random:?}");

    let archive = f3d_with_blob("hostile", &cube_blob(UNITS));
    for cut in [16, 64, 128, archive.len() / 2] {
        let truncated = f3d_timeline(&archive[..cut], "truncated.f3d");
        assert!(truncated.is_err(), "{cut} of {} bytes is not a whole archive: {truncated:?}", archive.len());
    }
}

/// A history past a cap is refused with the count, not cut down to the cap.
#[test]
fn a_history_past_the_limits_is_refused_not_truncated() {
    assert!(over_limit(MAX_FEATURES, MAX_FEATURES, "big.f3d", "features").is_ok());
    let error = over_limit(MAX_FEATURES + 1, MAX_FEATURES, "big.f3d", "features").expect_err("past the cap");
    assert!(error.contains(&(MAX_FEATURES + 1).to_string()), "{error}");
    assert!(error.contains(&format!("at most {MAX_FEATURES}")), "{error}");
    for (max, what) in
        [(MAX_PARAMETERS, "parameters"), (MAX_SKETCHES, "sketches"), (MAX_CURVES, "sketch curves"), (MAX_CONSTRAINTS, "sketch constraints")]
    {
        assert!(over_limit(max, max, "big.f3d", what).is_ok());
        assert!(over_limit(max + 1, max, "big.f3d", what).is_err(), "{what} past {max}");
    }
}

/// A real `.f3d` named by `SOLIDCRAFT_F3D` — a small part whose whole history this import maps —
/// decodes as a neutral timeline: the features, sketches and parameters it holds, every one of
/// them decoded and none unsupported.
///
/// The test skips when its own variable is unset, and reads no other file's variable: the counts
/// below belong to this part alone.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn a_real_history_decodes_as_a_neutral_timeline() {
    // `SOLIDCRAFT_F3D=portachiavi.f3d cargo test -p solidcraft-io -- --ignored a_real_history`.
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    println!("\n=== {path} ({} bytes) ===", bytes.len());
    print!("{}", timeline_report(&timeline, &path));

    let counts = timeline_counts(&timeline);
    assert_eq!(counts.features, 8, "{}", timeline_report(&timeline, &path));
    assert_eq!(counts.of(F3dFeatureKind::Sketch), 4);
    assert_eq!(counts.of(F3dFeatureKind::Extrude), 4);
    assert_eq!(counts.unsupported, 0, "{}", timeline_report(&timeline, &path));
    assert_eq!(counts.dropped, 0, "{}", timeline_report(&timeline, &path));
    assert_eq!(timeline.sketches.len(), 4);
    assert_eq!(timeline.parameters.len(), 11);
    // The timeline is the file's construction order, and every feature keeps the file's name: the
    // sketches and the extrudes are named with the number Fusion gives them.
    let ordinals: Vec<u64> = timeline.features.iter().map(|feature| feature.ordinal).collect();
    assert_eq!(ordinals, [0, 1, 2, 3, 4, 5, 6, 7], "the timeline is in construction order");
    let names: Vec<&str> = timeline.features.iter().map(|feature| feature.name.as_str()).collect();
    assert_eq!(names, ["Sketch 1", "Extrude 1", "Sketch 2", "Extrude 2", "Sketch 3", "Extrude 3", "Sketch 4", "Extrude 4"]);
    // Each extrude consumes the sketch before it and the extrude behind that one.
    for (position, feature) in timeline.features.iter().enumerate().filter(|(_, feature)| feature.kind == F3dFeatureKind::Extrude) {
        assert!(feature.inputs.iter().any(|input| input.starts_with("Sketch")), "extrude {position} consumes its sketch: {:?}", feature.inputs);
    }
}

/// A real `.f3d` named by `SOLIDCRAFT_F3D_UNMAPPED` — a part whose timeline holds items this
/// import does not map: every one is named with its reason, and the ones it does map still decode.
///
/// A variable of its own, because these counts are this file's: a part with every feature mapped
/// (the other ignored test's) cannot satisfy them.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D_UNMAPPED, which is not in the repository"]
fn a_real_history_names_the_features_it_cannot_map() {
    // The plan measured this file at 23 timeline items. The design's own timeline list holds 19
    // records, 15 of which the codec decodes as features and 4 not at all, so 19 is what the file
    // states and what this test asserts; the plan's 23 counts four items the file does not list.
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D_UNMAPPED") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    println!("\n=== {path} ({} bytes) ===", bytes.len());
    print!("{}", timeline_report(&timeline, &path));

    let counts = timeline_counts(&timeline);
    assert_eq!(counts.features, 19, "{}", timeline_report(&timeline, &path));
    assert_eq!(counts.decoded, 15, "{}", timeline_report(&timeline, &path));
    assert_eq!(counts.of(F3dFeatureKind::Sketch), 4);
    assert_eq!(counts.of(F3dFeatureKind::Extrude), 8);
    assert_eq!(counts.of(F3dFeatureKind::Fillet), 2);
    assert_eq!(counts.of(F3dFeatureKind::Chamfer), 1);
    assert_eq!(counts.unsupported, 4, "{}", timeline_report(&timeline, &path));
    for feature in &timeline.features {
        match &feature.status {
            F3dFeatureStatus::Unsupported { reason } => {
                println!("unsupported: {} ({}) — {reason}", feature.name, feature.kind.as_str());
                assert!(!reason.trim().is_empty(), "{} says why it is unsupported", feature.name);
            }
            F3dFeatureStatus::Decoded => {}
            F3dFeatureStatus::Dropped { reason } => panic!("{} was dropped: {reason}", feature.name),
        }
    }
}

/// The body the file's own body map selects, measured: [`f3d_bodies`] reads it as this import's own
/// B-rep, and the STEP text it becomes is the one route to the kernel that the import already takes.
fn f3d_reference_bodies(bytes: &[u8], path: &str) -> Vec<crate::F3dMetric> {
    let read = f3d_bodies(bytes, path).expect("the file reads as bodies");
    assert_eq!(read.bodies.len(), 1, "one body for the reference, not {}", read.bodies.len());
    f3d_step_bodies(bytes, path)
}

/// Every body the file's own body map selects, measured the same way: the STEP text the import
/// writes is restated by the kernel, which is where `closed` comes from. A file of several bodies
/// (an assembly-like part) reads through here; [`f3d_reference_bodies`] is the one-body case.
fn f3d_step_bodies(bytes: &[u8], path: &str) -> Vec<crate::F3dMetric> {
    let (text, _warnings) = f3d_to_step(bytes, path).expect("the file restates as STEP");
    let feature = crate::step_import_feature_named(text.as_bytes(), "reference.step", StepNames::default()).expect("the STEP text reads");
    feature.import.bodies.iter().map(|body| crate::F3dMetric::of(&body.name, &body.body, body.closed).expect("the reference body measures")).collect()
}

/// A history of one square sketch and one extrude, in file order, and the body it makes: ten
/// millimetres square, swept ten millimetres.
fn square_history() -> (super::timeline::F3dTimeline, crate::F3dMetric) {
    use super::timeline::{
        F3dCurve, F3dCurveGeometry, F3dCurveKind, F3dExtrude, F3dFeature, F3dFeatureDefinition, F3dFeatureKind, F3dFeatureStatus, F3dLoop,
        F3dLoopCurve, F3dOperation, F3dPlane, F3dProfileSel, F3dSketch, F3dTermination, F3dTimeline,
    };
    let corners = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
    let curves = (0..4)
        .map(|i| F3dCurve {
            id: format!("c{i}"),
            kind: F3dCurveKind::Line,
            construction: false,
            geometry: Some(F3dCurveGeometry::Line { start: corners[i], end: corners[(i + 1) % 4] }),
        })
        .collect();
    let chain = F3dLoop { curves: (0..4).map(|i| F3dLoopCurve { curve: format!("c{i}"), reversed: false }).collect() };
    let id = "f3d:model:sketch#f3d%3Atest@1".to_string();
    let sketch = F3dSketch {
        id: id.clone(),
        name: "Sketch 1".into(),
        plane: Some(F3dPlane { origin: [0.0, 0.0, 0.0], normal: [0.0, 0.0, 1.0], u_axis: [1.0, 0.0, 0.0] }),
        curves,
        profiles: vec![chain],
        constraints: Vec::new(),
        profile_count: 1,
    };
    let feature = |name: &str, ordinal: u64, kind, definition| F3dFeature {
        name: name.to_string(),
        ordinal,
        kind,
        inputs: Vec::new(),
        outputs: Vec::new(),
        status: F3dFeatureStatus::Decoded,
        definition,
    };
    let features = vec![
        feature("Sketch 1", 0, F3dFeatureKind::Sketch, F3dFeatureDefinition::Sketch { sketch: id.clone() }),
        feature(
            "Extrude 1",
            1,
            F3dFeatureKind::Extrude,
            F3dFeatureDefinition::Extrude(F3dExtrude {
                sketch: id,
                profile: F3dProfileSel::All,
                termination: F3dTermination::Blind { distance: 10.0 },
                holes: 0,
                reversed: false,
                operation: F3dOperation::NewBody,
            }),
        ),
    ];
    let timeline = F3dTimeline { parameters: Vec::new(), sketches: vec![sketch], features, warnings: Vec::new(), notes: Vec::new() };
    let reference = crate::F3dMetric {
        name: "Body 1".into(),
        volume: 1000.0,
        area: 600.0,
        bbox_min: [0.0, 0.0, 0.0],
        bbox_max: [10.0, 10.0, 10.0],
        centroid: [5.0, 5.0, 5.0],
        faces: 6,
        closed: true,
    };
    (timeline, reference)
}

/// A profile the file states by the curves its region runs on is swept by exactly those curves,
/// even where its sketch draws one chain: a sketch is swept whole only where the file selects it
/// whole or by position, never because one chain made the selection look like the whole sketch. The
/// sides the file states for those curves come over with them, by the names the rebuild gave them.
#[test]
fn f3d_native_a_curve_profile_sweeps_the_curves_it_names() {
    use super::timeline::{F3dCurveSide, F3dProfileSel, F3dSidedCurve};
    let (mut timeline, reference) = square_history();
    let set = |timeline: &mut super::timeline::F3dTimeline, profile: F3dProfileSel| {
        let super::timeline::F3dFeatureDefinition::Extrude(extrude) = &mut timeline.features[1].definition else {
            panic!("the second feature sweeps a profile")
        };
        extrude.profile = profile;
    };
    let sides = vec![F3dSidedCurve { curve: "c0".into(), side: F3dCurveSide::Right }, F3dSidedCurve { curve: "c2".into(), side: F3dCurveSide::Both }];

    set(
        &mut timeline,
        F3dProfileSel::Curves {
            loops: vec![vec!["c0".into(), "c1".into(), "c2".into(), "c3".into()], vec!["c0".into()]],
            sides: vec![sides, Vec::new()],
        },
    );
    let native = crate::f3d_native_design(&timeline, std::slice::from_ref(&reference)).expect("the square is swept by its own curves");
    assert!(rel(native.bodies[0].volume, 1000.0) < 1e-9, "{:?}", native.bodies[0]);
    let solidcraft_doc::FeatureKind::Extrude { profiles, .. } = &native.doc.features[1].kind else { panic!("the second feature is the extrude") };
    assert_eq!(
        profiles,
        &solidcraft_doc::ProfileSel::Curves {
            loops: vec![vec!["c1".into(), "c2".into(), "c3".into(), "c4".into()], vec!["c1".into()]],
            sides: vec![
                vec![
                    solidcraft_doc::SidedCurve { curve: "c1".into(), side: solidcraft_doc::CurveSide::Right },
                    solidcraft_doc::SidedCurve { curve: "c3".into(), side: solidcraft_doc::CurveSide::Both },
                ],
                Vec::new(),
            ],
        },
        "the curves are kept and not widened to the whole sketch, and their sides come over"
    );

    // A curve the sketch does not draw is refused, by the name the file gives it.
    set(&mut timeline, F3dProfileSel::Curves { loops: vec![vec!["c9".to_string()]], sides: Vec::new() });
    let refusal =
        crate::f3d_native_design(&timeline, std::slice::from_ref(&reference)).expect_err("a curve the sketch does not draw cannot be swept");
    assert!(refusal.reasons.iter().any(|reason| reason.contains("does not draw (c9)")), "{:?}", refusal.reasons);
}

/// A history is rebuilt whole or not at all: a feature this import cannot make, and a body that
/// does not measure up to the file's, both refuse it with what each feature came to — and neither
/// hands a partly rebuilt design on, which is the dead native prefix this import must never make.
#[test]
fn f3d_native_never_leaves_a_dead_prefix() {
    use super::timeline::{F3dFeature, F3dFeatureDefinition, F3dFeatureKind, F3dFeatureStatus};
    let (timeline, reference) = square_history();

    // The history it can make, to the body it should be: taken whole.
    let native = crate::f3d_native_design(&timeline, std::slice::from_ref(&reference)).expect("a square and its extrude rebuild");
    assert_eq!(native.features.len(), 2);
    assert!(native.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)), "{:?}", native.features);
    assert!(rel(native.bodies[0].volume, 1000.0) < 1e-9, "{:?}", native.bodies[0]);
    assert_eq!(native.bodies[0].faces, 6);

    // A family without a rebuild refuses the whole history, with the prefix it did build reported.
    let mut unbuildable = timeline.clone();
    unbuildable.features.push(F3dFeature {
        name: "Fillet 1".into(),
        ordinal: 2,
        kind: F3dFeatureKind::Fillet,
        inputs: Vec::new(),
        outputs: Vec::new(),
        status: F3dFeatureStatus::Unsupported { reason: "no neutral definition".into() },
        definition: F3dFeatureDefinition::None,
    });
    let refusal = crate::f3d_native_design(&unbuildable, std::slice::from_ref(&reference)).expect_err("a fillet is not rebuilt here");
    let report = refusal.report();
    assert!(report.contains("Extrude 1 — built"), "{report}");
    assert!(report.contains("Fillet 1 — not built: this import has no rebuild for fillet yet"), "{report}");
    assert!(refusal.reasons.iter().any(|reason| reason.contains("no rebuild for fillet")), "{report}");
    // What did build is measured, and stays inside the refusal: no design comes back with it.
    let extrude = refusal.features.iter().find(|feature| feature.name == "Extrude 1").expect("the extrude is reported");
    assert!(matches!(extrude.status, crate::F3dRebuiltStatus::Built));
    assert!(extrude.body.as_ref().is_some_and(|body| rel(body.volume, 1000.0) < 1e-9), "{:?}", extrude.body);

    // A body that differs from the file's refuses it too, and says on what.
    let wrong = crate::F3dMetric { volume: 1200.0, ..reference.clone() };
    let refusal = crate::f3d_native_design(&timeline, &[wrong]).expect_err("a body that does not measure up is refused");
    assert!(refusal.reasons.iter().any(|reason| reason.contains("volume is")), "{:?}", refusal.reasons);
    assert_eq!(refusal.features.len(), 2, "every feature is reported: {}", refusal.report());
    assert!(refusal.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)), "{}", refusal.report());
}

/// What each feature of a history came to, whether the history was taken or refused.
fn f3d_features_of(timeline: &super::timeline::F3dTimeline, reference: &[crate::F3dMetric]) -> Vec<crate::F3dRebuiltFeature> {
    match crate::f3d_native_design(timeline, reference) {
        Ok(native) => native.features,
        Err(refusal) => refusal.features,
    }
}

/// A history of one square sketch that states a text as well, and one extrude that sweeps the
/// profile the file states: the loop the text is drawn into, once a user says which one it is. The
/// text is one letter, so the profile it draws is one region and the body it makes is one body.
fn text_history() -> (super::timeline::F3dTimeline, crate::F3dMetric) {
    let (mut timeline, reference) = square_history();
    timeline.sketches[0].curves.push(text_curve("t1", "I"));
    (timeline, reference)
}

/// One text of a sketch, as the file states it: `words` set five millimetres high, two millimetres
/// along the sketch's u axis and three along its v, in a font family no computer has — so the letters
/// are the built-in font's, and the test says the same thing everywhere.
fn text_curve(id: &str, words: &str) -> super::timeline::F3dCurve {
    use super::timeline::{F3dCurve, F3dFontWeight, F3dTextPlacement};
    F3dCurve {
        id: id.to_string(),
        kind: F3dCurveKind::Text,
        construction: false,
        geometry: Some(F3dCurveGeometry::Text {
            text: words.to_string(),
            font_family: "F3d No Such Face".to_string(),
            font_weight: F3dFontWeight::Regular,
            height: 5.0,
            width_factor: None,
            placement: Some(F3dTextPlacement { anchor: [2.0, 3.0], rotation: 0.0 }),
            horizontal_alignment: Some(F3dTextAlign::Left),
            vertical_alignment: Some(F3dTextVAlign::Bottom),
        }),
    }
}

/// The answer that says the text of the square's sketch draws the square's own loop.
fn square_text_binding(timeline: &super::timeline::F3dTimeline) -> super::bindings::F3dBindings {
    super::bindings::F3dBindings {
        texts: vec![super::bindings::TextBinding {
            sketch: timeline.sketches[0].id.clone(),
            text: "t1".to_string(),
            profile: (0..4).map(|i| format!("c{i}")).collect(),
        }],
        threads: Vec::new(),
    }
}

/// A history with no text in it asks nothing: the questions a refusal states are the ones the file
/// itself leaves open, and a history of lines leaves none.
#[test]
fn f3d_a_history_with_no_text_asks_nothing() {
    let (timeline, reference) = square_history();
    let wrong = crate::F3dMetric { volume: 1200.0, ..reference.clone() };
    let refusal = crate::f3d_native_design(&timeline, &[wrong]).expect_err("a body that does not measure up is refused");
    assert!(refusal.needs.is_empty(), "{:?}", refusal.needs);
}

/// A text the file states and no binding answers is a question, never a guess: the refusal states the
/// text as the file states it and the loops of its sketch, each with the box its curves bound, and the
/// sketch stops for the same reason it always has.
#[test]
fn f3d_a_text_with_no_binding_is_a_question() {
    let (timeline, reference) = text_history();
    let refusal = crate::f3d_native_design(&timeline, std::slice::from_ref(&reference)).expect_err("a text with no profile stops the sketch");
    assert!(refusal.reasons.iter().any(|reason| reason.contains("a text curve has no geometry this import draws")), "{:?}", refusal.reasons);
    assert_eq!(
        refusal.needs,
        vec![F3dDecision::TextProfile {
            sketch: timeline.sketches[0].id.clone(),
            text: F3dTextCandidate {
                id: "t1".to_string(),
                text: "I".to_string(),
                font: "F3d No Such Face".to_string(),
                height: 5.0,
                angle: 0.0,
                bold: false,
                horizontal_alignment: Some(F3dTextAlign::Left),
                vertical_alignment: Some(F3dTextVAlign::Bottom),
                frame: None,
            },
            profiles: vec![ProfileCandidate { curves: (0..4).map(|i| format!("c{i}")).collect(), bbox: Some([0.0, 0.0, 10.0, 10.0]) }],
        }]
    );
}

/// A binding that says which loop a text draws is taken: the letters become a text link of the
/// sketch, set in the words, font, height and style the file states, and the profile the extrude
/// sweeps is those letters as regions — never the plain curves that bound them.
#[test]
fn f3d_a_bound_text_is_drawn_and_swept_as_its_letters() {
    use solidcraft_doc::sketch::{LinkSource, TextVerticalAlign};
    let (timeline, reference) = text_history();
    let bindings = square_text_binding(&timeline);
    // The letters are the part now, not the square: measured once with the square as the reference,
    // which the letters cannot be, and then checked against itself.
    let refusal =
        super::bindings::f3d_native_design_with(&timeline, std::slice::from_ref(&reference), &bindings).expect_err("the letters are not the square");
    assert!(refusal.needs.is_empty(), "an answered text asks nothing: {:?}", refusal.needs);
    let letters = refusal
        .features
        .iter()
        .find(|feature| feature.name == "Extrude 1")
        .and_then(|feature| feature.body.clone())
        .expect("the letters sweep a body");
    let native = super::bindings::f3d_native_design_with(&timeline, std::slice::from_ref(&letters), &bindings).expect("the letters rebuild");

    let solidcraft_doc::FeatureKind::Sketch { sketch, .. } = &native.doc.features[0].kind else { panic!("the first feature is the sketch") };
    let link = sketch.links.iter().find(|link| matches!(&link.source, LinkSource::Text { .. })).expect("the text is a link of the sketch");
    match &link.source {
        LinkSource::Text { text, at, height, angle, font, style, .. } => {
            assert_eq!(text, "I");
            assert_eq!(font.as_deref(), Some("F3d No Such Face"));
            assert!((height - 5.0).abs() < 1e-12, "{height}");
            assert!((at.x - 2.0).abs() < 1e-12 && (at.y - 3.0).abs() < 1e-12, "{at:?}");
            assert!(*angle == 0.0, "{angle}");
            assert_eq!(style.vertical_align, TextVerticalAlign::Bottom);
            assert!(!style.bold && !style.italic);
        }
        other => panic!("a text, not {other:?}"),
    }
    let solidcraft_doc::FeatureKind::Extrude { profiles, .. } = &native.doc.features[1].kind else { panic!("the second feature is the extrude") };
    assert_eq!(
        profiles,
        &solidcraft_doc::ProfileSel::TextRegions { links: vec![link.id.clone()] },
        "the letters are the profile, not the curves that bound them"
    );
}

/// A binding that does not reproduce the file is refused like any other difference, and a text a
/// binding answers is never asked about again: the question comes once. What the file states in a
/// weight this import does not draw is refused by name rather than approximated.
#[test]
fn f3d_a_failed_binding_is_refused_and_never_asks_again() {
    use super::timeline::F3dFontWeight;
    let (timeline, reference) = text_history();
    let bindings = square_text_binding(&timeline);
    let refusal = super::bindings::f3d_native_design_with(&timeline, std::slice::from_ref(&reference), &bindings)
        .expect_err("the letters the binding makes are not the square");
    assert!(refusal.needs.is_empty(), "a binding that answers is not asked again: {:?}", refusal.needs);
    assert!(refusal.reasons.iter().any(|reason| reason.contains("its volume is")), "{:?}", refusal.reasons);

    // A medium weight is no regular and no bold: the file states what this import does not draw.
    let (mut medium, reference) = text_history();
    let Some(F3dCurveGeometry::Text { font_weight, .. }) = &mut medium.sketches[0].curves[4].geometry else { panic!("the fifth curve is the text") };
    *font_weight = F3dFontWeight::Medium;
    let refusal =
        super::bindings::f3d_native_design_with(&medium, std::slice::from_ref(&reference), &bindings).expect_err("a medium weight is not drawn");
    assert!(refusal.needs.is_empty(), "{:?}", refusal.needs);
    assert!(refusal.reasons.iter().any(|reason| reason.contains("weight 500")), "{:?}", refusal.reasons);
}

/// Every text the file states is a question of its own: two texts of one sketch ask twice, each with
/// the text it names and the loops of that sketch.
#[test]
fn f3d_every_text_is_a_question_of_its_own() {
    let (mut timeline, reference) = text_history();
    timeline.sketches[0].curves.push(text_curve("t2", "AB"));
    let refusal = crate::f3d_native_design(&timeline, std::slice::from_ref(&reference)).expect_err("both texts stop the sketch");
    let asked: Vec<&str> = refusal
        .needs
        .iter()
        .filter_map(|decision| match decision {
            F3dDecision::TextProfile { text, .. } => Some(text.id.as_str()),
            F3dDecision::ThreadOnHole { .. } => None,
        })
        .collect();
    assert_eq!(asked, vec!["t1", "t2"]);
    assert!(
        refusal.needs.iter().all(|decision| matches!(decision, F3dDecision::TextProfile { profiles, .. } if profiles.len() == 1)),
        "{:?}",
        refusal.needs
    );
}

/// A thread the file keeps beside a hole is a question, not a thread the hole states: the hole asks
/// with the candidates the file states beside it, and a hole an answer names is never asked again —
/// even when the rebuild then refuses the answer. A hole the file states a thread on states it, and
/// one the file states no thread beside asks nothing.
#[test]
fn f3d_a_thread_beside_a_hole_is_a_question_until_it_is_bound() {
    let candidate = ThreadCandidate { designation: "M6x1".to_string(), class: Some("6H".to_string()), depth: Some(7.4), modeled: false };
    let candidate_binding = ThreadBinding {
        hole: "Hole 1".to_string(),
        designation: "M6x1".to_string(),
        class: Some("6H".to_string()),
        depth: Some(7.4),
        modeled: false,
    };
    let history = |thread: F3dThreadSel, candidates: Vec<ThreadCandidate>| F3dTimeline {
        parameters: Vec::new(),
        sketches: Vec::new(),
        features: vec![F3dFeature {
            name: "Hole 1".to_string(),
            ordinal: 0,
            kind: F3dFeatureKind::Hole,
            inputs: Vec::new(),
            outputs: Vec::new(),
            status: F3dFeatureStatus::Decoded,
            definition: F3dFeatureDefinition::Hole(F3dHole {
                sketch: "sketch".to_string(),
                points: F3dHolePoints::AtPlacement,
                termination: F3dHoleTermination::ThroughAll,
                diameter: Some(5.035),
                kind: F3dHoleKind::Simple,
                placement: F3dHolePlacement::Directed { position: [0.0, 0.0, 10.0], direction: [0.0, 0.0, -1.0] },
                thread_candidates: candidates,
                thread,
            }),
        }],
        warnings: Vec::new(),
        notes: Vec::new(),
    };
    let beside = history(F3dThreadSel::None, vec![candidate.clone()]);
    assert_eq!(
        super::bindings::thread_decisions(&beside, &F3dBindings::default()),
        vec![F3dDecision::ThreadOnHole { hole: "Hole 1".to_string(), candidates: vec![candidate.clone()] }]
    );
    let answered = F3dBindings { texts: Vec::new(), threads: vec![candidate_binding] };
    assert!(super::bindings::thread_decisions(&beside, &answered).is_empty(), "a hole a binding names is never asked again");
    let stated = history(
        F3dThreadSel::Threaded(super::timeline::F3dThread {
            designation: "M6x1".to_string(),
            class: Some("6H".to_string()),
            modeled: false,
            hand: super::timeline::F3dThreadHand::Right,
            depth: None,
        }),
        vec![candidate.clone()],
    );
    assert!(super::bindings::thread_decisions(&stated, &F3dBindings::default()).is_empty(), "a hole that states its thread asks nothing");
    let bare = history(F3dThreadSel::None, Vec::new());
    assert!(super::bindings::thread_decisions(&bare, &F3dBindings::default()).is_empty(), "a hole the file states no thread beside asks nothing");
}

/// A copy of `timeline` with one parameter's expression stated again, and its number with it.
fn f3d_with_parameter(timeline: &super::timeline::F3dTimeline, name: &str, expression: &str) -> super::timeline::F3dTimeline {
    let mut changed = timeline.clone();
    let mut found = 0;
    for parameter in &mut changed.parameters {
        if parameter.name == name {
            parameter.expression = expression.to_string();
            parameter.value = expression.strip_suffix(" mm").and_then(|value| value.parse().ok());
            found += 1;
        }
    }
    assert_eq!(found, 1, "{name} is one parameter of the file");
    changed
}

/// The part whose history this import maps, rebuilt and measured against the body the file's
/// own body map selects.
///
/// The plan's checkpoint for it is 8 of 8 features native, 12.197,543 mm³ and 61 faces. **That is
/// not what this rebuild reaches**: `Sketch 3` closes (its region is the annulus the arcs and the
/// two projected splines bound, 40,796850 mm², with the duplicate spline marked construction), so
/// `Extrude 3` joins it exactly (13362,424 mm³, 46 faces), but `Extrude 4` cuts a multi-chain
/// sketch (`Sketch 4`) whose profile selection this import has not restated: it takes the outer
/// chain, cuts the body away, and the history is refused whole. What is asserted here is what it
/// comes to either way, so that a rebuild that gets further shows here.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_native_portachiavi() {
    // `SOLIDCRAFT_F3D=portachiavi.f3d cargo test -p solidcraft-io -- --ignored f3d_native_portachiavi`.
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    let reference = f3d_reference_bodies(&bytes, &path);
    let reference = &reference[0];
    println!("\n=== {path} ===");
    println!(
        "file body: {:.3} mm³, {:.3} mm², {} faces, closed {}, box {:?}…{:?}",
        reference.volume, reference.area, reference.faces, reference.closed, reference.bbox_min, reference.bbox_max
    );
    match crate::f3d_native_design(&timeline, std::slice::from_ref(reference)) {
        Ok(native) => {
            for feature in &native.features {
                println!(
                    "  {} ({}) {}{:?}",
                    feature.name,
                    feature.kind,
                    match &feature.body {
                        Some(body) => format!("{:.3} mm³, ", body.volume),
                        None => String::new(),
                    },
                    feature.status
                );
            }
            println!("rebuilt body: {:.3} mm³, {} faces, closed {}", native.bodies[0].volume, native.bodies[0].faces, native.bodies[0].closed);
            // The plan's checkpoint, for the day the union takes the join.
            assert!(rel(native.bodies[0].volume, 12197.543) <= 1e-3, "{:?}", native.bodies[0]);
            assert_eq!(native.bodies[0].faces, 61);
            assert!(native.bodies[0].closed);
            assert_eq!(native.features.len(), 8);
        }
        Err(refusal) => {
            print!("{}", refusal.report());
            let bodies: Vec<(String, crate::F3dMetric)> =
                refusal.features.iter().filter_map(|feature| Some((feature.name.clone(), feature.body.clone()?))).collect();
            for (name, body) in &bodies {
                println!("  {name}: {:.3} mm³, {} faces, closed {}", body.volume, body.faces, body.closed);
            }
            // The history stops at the cut of the fourth extrude; the three before it are the ones
            // the plan measured: a 50 mm square, 8 mm thick, cut by the second extrude, then the
            // annulus of the third joined on.
            let extrude = |name: &str| refusal.features.iter().find(|feature| feature.name == name).and_then(|feature| feature.body.clone());
            let first = extrude("Extrude 1").expect("the first extrude built");
            let second = extrude("Extrude 2").expect("the second extrude built");
            let third = extrude("Extrude 3").expect("the third extrude built");
            assert!(rel(first.volume, 20000.0) < 1e-9, "{first:?}");
            assert_eq!(first.faces, 6);
            assert!(rel(second.volume, 13036.050) < 1e-6, "{second:?}");
            assert_eq!(second.faces, 42);
            assert!(second.closed);
            assert!(rel(third.volume, 13362.424) < 1e-6, "{third:?}");
            assert_eq!(third.faces, 46);
            assert!(third.closed);
            // The history is refused whole because its cut leaves no body at all — and the design
            // falls back to importing the file's body. The reason moves as the rebuild learns, so it
            // is printed above and asserted only for what it says today: the fourth extrude's cut
            // takes the body away.
            assert!(!refusal.reasons.is_empty(), "the refusal says why: {}", refusal.report());
            assert!(refusal.reasons.iter().any(|reason| reason.contains("0 bodies")), "{:?}", refusal.reasons);
            assert!(
                refusal.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)),
                "every feature built before the body map was checked: {}",
                refusal.report()
            );
        }
    }
}

/// A design whose history holds a text entity — `Cubo Orbita.f3d`: a cube, then one sketch and one
/// extrude per face, and five of those sketches state a text as well. Here the text is the part's
/// own geometry: its glyph outlines are the profile the cuts sweep, and the file's body measures
/// 25,850.709 mm³ in 150 faces, where a cube cut by the sketches' outlines alone would lose a
/// millimetre layer per face.
///
/// The file never says which profile a text is, so the history stops and states the five texts it
/// leaves open, one question per sketch. Answered — each text drawing the loop its own sketch's
/// profile names — the history builds, but not into the file's part: 25,177.863 mm³ against the
/// file's 25,850.709, because the text is declared 20 mm high and the ink that renders is 1,822 mm²
/// where the body removed 1,149. The declared size is not the one that cut this body, so this case
/// stays open and the test says nothing about what the answers build.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_a_text_entity_stops_the_history() {
    // `SOLIDCRAFT_F3D="Cubo Orbita.f3d" cargo test -p solidcraft-io -- --ignored --nocapture f3d_a_text_entity_stops_the_history`.
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    // The variable names one file at a time, and the batch that runs the other tests hands it
    // portachiavi: a file with no text entity in it is one this test says nothing about.
    let holds_a_text = timeline.sketches.iter().any(|sketch| sketch.curves.iter().any(|curve| curve.kind == F3dCurveKind::Text));
    if !holds_a_text {
        println!("{path} holds no text entity: this test reads Cubo Orbita.f3d");
        return;
    }

    // What the file's own body map selects: the body the history has to rebuild into.
    let reference = f3d_step_bodies(&bytes, &path);
    for body in &reference {
        println!("file body: {:.3} mm³, {}, {} faces, closed {}", body.volume, body.area, body.faces, body.closed);
    }
    let file = reference.iter().max_by(|a, b| a.volume.total_cmp(&b.volume)).expect("the file's body map names a body");
    assert!(rel(file.volume, 25850.709) <= 1e-5, "{file:?}");
    assert_eq!(file.faces, 150, "{file:?}");
    assert!(file.closed, "{file:?}");

    // Without an answer the history stops, and the refusal states every text the file leaves open:
    // one question per sketch, each with the loops of its sketch.
    let refusal = crate::f3d_native_design(&timeline, &reference).expect_err("a text with no profile stops the history");
    print!("{}", refusal.report());
    assert_eq!(refusal.needs.len(), 5, "{:?}", refusal.needs);
    for decision in &refusal.needs {
        let F3dDecision::TextProfile { text, profiles, .. } = decision else { panic!("a text asks which profile it is: {decision:?}") };
        assert!(!profiles.is_empty(), "the loops of the sketch the text {:?} is in: {decision:?}", text.text);
    }

    // What the answers build is deliberately not asserted: measured, each text drawing the loop its
    // sketch's own profile names builds 25,177.863 mm³ in 114 faces against the file's 25,850.709, and
    // the font draws 1,822.1 mm² of ink where the body removed 1,149.3, so the size the file declares
    // for these letters is not the one that cut this body. The case stays open.
}

/// A part cut by the letters of a text — `text-small-cut.f3d`, and the same part whose text names a
/// font family `text-small-cut-arial.f3d`: a plate, then the text's letters cut into it.
///
/// The file states the text and the loop its profile names, and never that the one is the other: the
/// reader asks which loop the letters are, the binding answers with the loop the file states, and the
/// letters SolidCraft draws cut the part the file's body measures. Without the answer the history
/// stops on that one question.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_native_a_bound_text_cuts_its_letters() {
    // `SOLIDCRAFT_F3D="text-small-cut.f3d" cargo test -p solidcraft-io -- --ignored --nocapture f3d_native_a_bound_text_cuts_its_letters`.
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    // What the file's own body map selects: the body the history has to rebuild into.
    let reference = f3d_step_bodies(&bytes, &path);
    for body in &reference {
        println!("file body: {:.3} mm³, {:.3} mm², {} faces, closed {}", body.volume, body.area, body.faces, body.closed);
    }
    // The two files of the plan: the same part, its letters set in the font the file names and in the
    // one it names with `arial`.
    let arial = path.to_lowercase().contains("arial");
    let expected = if arial { 8975.050 } else { 8973.805 };
    let file = reference.iter().max_by(|a, b| a.volume.total_cmp(&b.volume)).expect("the file's body map names a body");
    assert!(rel(file.volume, expected) <= 1e-5, "{file:?}");
    assert_eq!(file.faces, 22, "{file:?}");
    assert!(file.closed, "{file:?}");

    // No answer: the reader states the text and the loops of its sketch, and the history stops there.
    let refusal = crate::f3d_native_design(&timeline, &reference).expect_err("a text with no profile stops the history");
    assert_eq!(refusal.needs.len(), 1, "{:?}", refusal.needs);
    let F3dDecision::TextProfile { sketch, text, profiles } = &refusal.needs[0] else { panic!("a text asks which profile it is") };
    println!(
        "text {:?} in {sketch}: font {:?}, height {}, angle {}, bold {}, align {:?}/{:?}, frame {:?}, {} candidate loop(s)",
        text.text,
        text.font,
        text.height,
        text.angle,
        text.bold,
        text.horizontal_alignment,
        text.vertical_alignment,
        text.frame,
        profiles.len()
    );
    for profile in profiles {
        println!("  loop {:?} at {:?}", profile.curves, profile.bbox);
    }
    assert_eq!(profiles.len(), 1, "the file's own profile list holds one loop for the text");

    // The answer: the loop the file's own profile names is the one the letters are drawn into.
    let bindings = F3dBindings {
        texts: vec![TextBinding { sketch: sketch.clone(), text: text.id.clone(), profile: profiles[0].curves.clone() }],
        threads: Vec::new(),
    };
    match super::bindings::f3d_native_design_with(&timeline, &reference, &bindings) {
        Ok(native) => {
            for warning in &native.warnings {
                println!("warning: {warning}");
            }
            let body = native.bodies.iter().max_by(|a, b| a.volume.total_cmp(&b.volume)).expect("the history ends with a body");
            println!("rebuilt body: {:.3} mm³, {:.3} mm², {} faces, closed {}", body.volume, body.area, body.faces, body.closed);
            println!("centre of mass: {:?}", body.centroid);
            // The letters are set in the font the file names, and what is left between the two parts is
            // the font face drawing the glyph, not where the letters stand: the rebuild's own tolerance
            // is what holds them together (a thousandth of the volume, a hundredth of a millimetre).
            body.check_against(file).expect("the letters cut the file's part");
            assert_eq!(body.faces, 22, "{body:?}");
            assert!(body.closed, "{body:?}");
        }
        Err(refusal) => {
            print!("{}", refusal.report());
            for feature in &refusal.features {
                if let Some(body) = &feature.body {
                    println!(
                        "  {}: {:.3} mm³, {} faces, closed {}, box {:?}…{:?}, centre {:?}",
                        feature.name, body.volume, body.faces, body.closed, body.bbox_min, body.bbox_max, body.centroid
                    );
                }
            }
            panic!("the letters the binding names do not cut the file's part: {:?}", refusal.reasons);
        }
    }
}

/// A parameter drives the feature the file gives it to: `d3` is the distance of `Extrude 1`, so
/// changing it changes what that extrude sweeps, and putting it back gives the same body to the
/// last bit.
///
/// A sketch's own dimension drives its sketch: `d1` is the 50 mm the square is wide, so 80 mm
/// widens the body it sizes, and the file's own value brings it back.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_native_parameters_drive_the_features_they_name() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    let reference = f3d_reference_bodies(&bytes, &path);
    let volume = |features: &[crate::F3dRebuiltFeature], name: &str| -> f64 {
        features.iter().find(|feature| feature.name == name).and_then(|feature| feature.body.clone()).unwrap_or_else(|| panic!("{name} built")).volume
    };
    let base = f3d_features_of(&timeline, &reference);
    let thick = f3d_with_parameter(&timeline, "d3", "20 mm");
    let thicker = f3d_features_of(&thick, &reference);
    assert!(rel(volume(&base, "Extrude 1"), 20000.0) < 1e-9);
    assert!(rel(volume(&thicker, "Extrude 1"), 50000.0) < 1e-9, "d3 8→20 sweeps 20 mm");
    assert!(rel(volume(&thicker, "Extrude 2"), 43036.050) < 1e-6);

    // Back to the file's own expression: the same bodies, to the last bit.
    let restored = f3d_features_of(&timeline, &reference);
    assert!(rel(volume(&restored, "Extrude 1"), volume(&base, "Extrude 1")) < 1e-9);
    assert!(rel(volume(&restored, "Extrude 2"), volume(&base, "Extrude 2")) < 1e-9);

    // A sketch dimension reaches the body through its sketch: 50 mm wide and 8 mm thick, 80 mm wide
    // is fifty more millimetres of it, and the file's own value states the body the file has.
    let wide = f3d_with_parameter(&timeline, "d1", "80 mm");
    let widened = f3d_features_of(&wide, &reference);
    assert!(rel(volume(&widened, "Extrude 1"), 32000.0) < 1e-9, "d1 50→80 widens the square: {:.3}", volume(&widened, "Extrude 1"));
    let narrow = f3d_with_parameter(&timeline, "d1", "50 mm");
    let narrowed = f3d_features_of(&narrow, &reference);
    assert!(rel(volume(&narrowed, "Extrude 1"), 20000.0) < 1e-9, "{:.3}", volume(&narrowed, "Extrude 1"));
}

/// The sketch dimension the file states sizes the body it draws: `larghezza` is the 50 mm the
/// rectangle is wide and `spessore` the 8 mm it is extruded, so 80 mm wide sweeps 80 by 60 by 8, and
/// the file's own value gives the body back, closed, in six faces.
///
/// The test reads the file its own variable names, and says nothing about one whose rectangle it
/// does not recognise.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D_PARAMS, which is not in the repository"]
fn f3d_native_a_sketch_dimension_drives_the_body_it_sizes() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D_PARAMS") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    if !timeline.parameters.iter().any(|parameter| parameter.name == "larghezza") {
        println!("{}: no `larghezza` parameter, so this is not the file whose rectangle this test measures", path);
        return;
    }
    let reference = f3d_reference_bodies(&bytes, &path);
    let body = |timeline: &super::timeline::F3dTimeline| -> crate::F3dMetric {
        f3d_features_of(timeline, &reference)
            .into_iter()
            .find(|feature| feature.name == "Estrusione 1")
            .and_then(|feature| feature.body)
            .expect("Estrusione 1 built")
    };
    let base = body(&timeline);
    assert!(rel(base.volume, 24000.0) < 1e-9, "{base:?}");
    assert_eq!(base.faces, 6);
    assert!(base.closed);
    // Fifty millimetres wide and sixty high, extruded eight: thirty millimetres more of width is
    // three fifths more of the body.
    let wide = f3d_with_parameter(&timeline, "larghezza", "80 mm");
    let widened = body(&wide);
    assert!(rel(widened.volume, 38400.0) < 1e-9, "{widened:?}");
    // The file's own value again: the body the file has.
    let back = f3d_with_parameter(&timeline, "larghezza", "50 mm");
    let restored = body(&back);
    assert!(rel(restored.volume, 24000.0) < 1e-9, "{restored:?}");
    assert_eq!(restored.faces, 6);
    assert!(restored.closed);
}

/// A profile turned a full turn about a line in its own plane sweeps the ring between the radii it
/// spans: the square drawn twenty to thirty millimetres from the axis, ten deep, becomes the two
/// cylinders and the two annuli between them. The design it leaves states the file's axis and a
/// full turn of it, and the timeline keeps its order.
#[test]
fn f3d_native_a_revolve_turns_its_profile_a_full_turn() {
    use super::timeline::{F3dCurveGeometry, F3dFeature, F3dFeatureDefinition, F3dOperation, F3dProfileSel, F3dRevolve};
    let (mut timeline, _) = square_history();
    // The square, drawn twenty to thirty millimetres from the axis instead of on its corner.
    let corners = [[20.0, 25.0], [30.0, 25.0], [30.0, 35.0], [20.0, 35.0]];
    for (i, curve) in timeline.sketches[0].curves.iter_mut().enumerate() {
        curve.geometry = Some(F3dCurveGeometry::Line { start: corners[i], end: corners[(i + 1) % 4] });
    }
    timeline.features[1] = F3dFeature {
        name: "Revolve 1".to_string(),
        ordinal: 1,
        kind: F3dFeatureKind::Revolve,
        inputs: Vec::new(),
        outputs: Vec::new(),
        status: F3dFeatureStatus::Decoded,
        definition: F3dFeatureDefinition::Revolve(F3dRevolve {
            sketch: timeline.sketches[0].id.clone(),
            profile: F3dProfileSel::All,
            angle: std::f64::consts::TAU,
            axis_origin: [0.0; 3],
            axis_direction: [0.0, 1.0, 0.0],
            operation: F3dOperation::NewBody,
        }),
    };
    // Pappus: the hundred square millimetres at a centroid radius of twenty-five, turned around.
    let ring = 5000.0 * std::f64::consts::PI;
    let reference = crate::F3dMetric {
        name: "Body 1".into(),
        volume: ring,
        area: 2000.0 * std::f64::consts::PI,
        bbox_min: [-30.0, 25.0, -30.0],
        bbox_max: [30.0, 35.0, 30.0],
        centroid: [0.0, 30.0, 0.0],
        faces: 4,
        closed: true,
    };
    let native = crate::f3d_native_design(&timeline, std::slice::from_ref(&reference)).expect("the square turns about the axis beside it");
    assert!(rel(native.bodies[0].volume, ring) < 1e-6, "{:?}", native.bodies[0]);
    assert_eq!(native.bodies[0].faces, 4);
    assert!(native.bodies[0].closed);
    assert_eq!(native.features.len(), 2);
    assert!(native.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)), "{:?}", native.features);
    assert_eq!(native.features[1].name, "Revolve 1", "the turn keeps the file's order");

    let solidcraft_doc::FeatureKind::Revolve { axis, angle, profiles, operation, .. } = &native.doc.features[1].kind else {
        panic!("the second feature is the revolution")
    };
    assert_eq!(angle, &solidcraft_doc::Expr::from("360 deg"), "a full turn, in the degrees a design states it in");
    assert_eq!(profiles, &solidcraft_doc::ProfileSel::All);
    assert_eq!(operation, &solidcraft_doc::Operation::NewBody);
    let solidcraft_doc::AxisRef::Line { origin, dir } = axis else { panic!("the axis is the file's own line, not {axis:?}") };
    assert_eq!(origin, &solidcraft_doc::point_expr(solidcraft_kernel::api::record::Vec3::new(0.0, 0.0, 0.0)));
    assert_eq!(dir, &solidcraft_doc::Dir(solidcraft_kernel::api::record::Vec3::new(0.0, 1.0, 0.0)));
}

/// An edge of a body the history built is rounded where the point the file gives falls on it: the
/// ten-millimetre cube loses the quarter-round's share of one edge, `(1 - π/4) r²` times its ten
/// millimetres, and gains the round's face. The design states the point the file gives, the stated
/// radius, and the plain round this rebuild makes: exact fit, rolling corner, mitred turn, and the
/// picked edge alone.
#[test]
fn f3d_native_a_fillet_rounds_the_edge_its_points_name() {
    use super::timeline::{F3dEdgeSel, F3dFeature, F3dFeatureDefinition, F3dFillet, F3dFilletStyle};
    let (mut timeline, _) = square_history();
    let radius = 0.5;
    timeline.features.push(F3dFeature {
        name: "Fillet 1".to_string(),
        ordinal: 2,
        kind: F3dFeatureKind::Fillet,
        inputs: Vec::new(),
        outputs: Vec::new(),
        status: F3dFeatureStatus::Decoded,
        definition: F3dFeatureDefinition::Fillet(F3dFillet {
            edges: F3dEdgeSel::Points(vec![[5.0, 0.0, 10.0]]),
            radii: vec![radius],
            style: F3dFilletStyle::Constant,
        }),
    });
    let volume = 1000.0 - 10.0 * radius * radius * (1.0 - std::f64::consts::PI / 4.0);
    let reference = crate::F3dMetric {
        name: "Body 1".into(),
        volume,
        area: 600.0,
        bbox_min: [0.0, 0.0, 0.0],
        bbox_max: [10.0, 10.0, 10.0],
        centroid: [5.0, 5.0, 5.0],
        faces: 7,
        closed: true,
    };
    let native = crate::f3d_native_design(&timeline, std::slice::from_ref(&reference)).expect("the cube rounds its named edge");
    assert!(rel(native.bodies[0].volume, volume) < 1e-6, "{:?}", native.bodies[0]);
    assert_eq!(native.bodies[0].faces, 7, "the round is one face beside the six the cube had");
    assert!(native.bodies[0].closed);
    assert!(native.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)), "{:?}", native.features);

    let solidcraft_doc::FeatureKind::Fillet { edges, radius: stated, body, style, fit, corner, setbacks, turn, tangent_chain, edge_radii, faces: _ } =
        &native.doc.features[2].kind
    else {
        panic!("the third feature is the fillet")
    };
    assert_eq!(edges, &vec![solidcraft_doc::Position(solidcraft_kernel::api::record::Vec3::new(5.0, 0.0, 10.0))], "the file's own point");
    assert_eq!(stated, &solidcraft_doc::Expr::from("0.5 mm"));
    assert_eq!(body, &None, "the fillet rounds the body the history has");
    assert_eq!(style, &solidcraft_doc::FilletStyle::Constant);
    assert_eq!(fit, &solidcraft_doc::FilletFit::Exact);
    assert_eq!(corner, &solidcraft_doc::FilletCorner::Rolling);
    assert!(setbacks.is_empty());
    assert_eq!(turn, &solidcraft_doc::FilletTurn::Mitre);
    assert!(!tangent_chain, "only the picked edge, not its chain");
    assert!(edge_radii.is_empty(), "one radius for every edge is the fillet's own");
}

/// A fillet whose edges the decode could not restate as points is refused by name: the reason the
/// selection carries is the reason the history gives.
#[test]
fn f3d_native_a_fillet_the_decode_cannot_state_says_why() {
    use super::timeline::{F3dEdgeSel, F3dFeature, F3dFeatureDefinition, F3dFillet, F3dFilletStyle};
    let (mut timeline, reference) = square_history();
    timeline.features.push(F3dFeature {
        name: "Fillet 1".to_string(),
        ordinal: 2,
        kind: F3dFeatureKind::Fillet,
        inputs: Vec::new(),
        outputs: Vec::new(),
        status: F3dFeatureStatus::Decoded,
        definition: F3dFeatureDefinition::Fillet(F3dFillet {
            edges: F3dEdgeSel::Unresolved { reason: "5 of its edges are stated as native references, not historical ones".to_string() },
            radii: Vec::new(),
            style: F3dFilletStyle::Constant,
        }),
    });
    let refusal = crate::f3d_native_design(&timeline, std::slice::from_ref(&reference)).expect_err("a fillet with unmapped edges is refused");
    assert!(
        refusal.reasons.iter().any(|reason| reason.contains("Fillet 1: 5 of its edges are stated as native references")),
        "{:?}",
        refusal.reasons
    );
}

/// The corpus' two revolutions: a rectangle drawn thirty to sixty millimetres from the axis, forty
/// millimetres deep, turned a full turn — the ring of 339,292.007 mm³ in four faces, closed.
///
/// `revolve.f3d` is that ring and nothing else, so its history is rebuilt whole. `revolve-cut.f3d`
/// turns the same ring and then cuts it with an extrude that ends at a face of the turn: the cut
/// reaches the ring face the file names in the revolution's input state, so the whole history
/// rebuilds into the file's body of 335,405.360 mm³ in five faces.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_native_revolve() {
    // `SOLIDCRAFT_F3D=revolve.f3d cargo test -p solidcraft-io -- --ignored f3d_native_revolve`.
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    // The variable names one file at a time, and the batch that runs the other tests hands it
    // portachiavi: a file with no revolution in it is one this test says nothing about.
    if !timeline.features.iter().any(|feature| matches!(feature.kind, F3dFeatureKind::Revolve)) {
        println!("{path} holds no revolution: this test reads revolve.f3d and revolve-cut.f3d");
        return;
    }
    let reference = f3d_reference_bodies(&bytes, &path);
    let reference = &reference[0];
    println!("\n=== {path} ===");
    println!("file body: {:.3} mm³, {:.3} mm², {} faces, closed {}", reference.volume, reference.area, reference.faces, reference.closed);
    let features = f3d_features_of(&timeline, std::slice::from_ref(reference));
    for feature in &features {
        println!(
            "  {} ({}) {}{:?}",
            feature.name,
            feature.kind,
            match &feature.body {
                Some(body) => format!("{:.3} mm³, {} faces, ", body.volume, body.faces),
                None => String::new(),
            },
            feature.status
        );
    }
    // The turn itself, whatever follows it: the ring the file draws, thirty to sixty millimetres
    // about the axis and forty deep, in four faces.
    let turn = features.iter().find(|feature| feature.kind == "revolve").expect("the file turns a profile");
    let turn = turn.body.as_ref().expect("the revolution builds");
    assert!(rel(turn.volume, 339292.007) < 1e-6, "{turn:?}");
    assert_eq!(turn.faces, 4, "{turn:?}");
    assert!(turn.closed, "{turn:?}");
    assert_eq!(turn.bbox_min, [-60.0, -60.0, 25.0], "{turn:?}");
    assert_eq!(turn.bbox_max, [60.0, 60.0, 65.0], "{turn:?}");
    assert_eq!(features.iter().map(|feature| feature.kind.as_str()).take(2).collect::<Vec<_>>(), ["sketch", "revolve"]);

    if timeline.features.iter().any(|feature| matches!(feature.kind, F3dFeatureKind::Extrude)) {
        // The cut reaches the ring face the file names in the revolution's input state, so the
        // history rebuilds whole into the file's body, one face more than the ring alone.
        let native = crate::f3d_native_design(&timeline, std::slice::from_ref(reference)).expect("the cut ends at a face of the turn");
        assert!(rel(native.bodies[0].volume, 335405.360) < 1e-6, "{:?}", native.bodies[0]);
        assert_eq!(native.bodies[0].faces, 5);
        assert!(native.bodies[0].closed);
        assert_eq!(native.features.len(), 4);
        let cut = native.features.last().expect("the cut is the last feature");
        assert_eq!(cut.kind, "extrude");
        assert!(cut.body.is_some(), "{:?}", cut.status);
        return;
    }
    let native = crate::f3d_native_design(&timeline, std::slice::from_ref(reference)).expect("a ring turned about the file's axis");
    assert_eq!(native.features.len(), 2);
    assert!(rel(native.bodies[0].volume, 339292.007) < 1e-6, "{:?}", native.bodies[0]);
    assert_eq!(native.bodies[0].faces, 4);
    assert!(native.bodies[0].closed);
}

/// A design that starts from a body it did not build — `base-feature.f3d`: `Lavorazione di base 1`
/// states the body it starts from as a `base_feature` and the file's timeline then draws a sketch
/// and extrudes it on top. The body at that feature is the body blob's **older** history state: the
/// twenty-millimetre square slab of 4,000.000 mm³ in six faces, closed, from z zero to ten. The
/// extrude on top of it is the file's own, and ends in the design's body of 3,748.673 mm³ in eight
/// faces, closed.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_native_base_feature() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    // The variable names one file at a time, and the batch hands it the corpus: a file that starts
    // from a body of its own is one this test says nothing about.
    if !timeline.features.iter().any(|feature| matches!(feature.kind, F3dFeatureKind::BaseFeature)) {
        println!("{path} holds no base_feature: this test reads base-feature.f3d");
        return;
    }
    let reference = f3d_reference_bodies(&bytes, &path);
    let reference = &reference[0];
    println!("\n=== {path} ===");
    print!("{}", timeline_report(&timeline, &path));
    assert_eq!(timeline_counts(&timeline).of(F3dFeatureKind::BaseFeature), 1);
    println!("file body: {:.4} mm³, {} faces, closed {}", reference.volume, reference.faces, reference.closed);
    let native = crate::f3d_native_design(&timeline, std::slice::from_ref(reference)).expect("the history starts from the body the file starts from");
    for feature in &native.features {
        println!(
            "  {} ({}) {}{:?}",
            feature.name,
            feature.kind,
            match &feature.body {
                Some(body) => format!("{:.4} mm³, {} faces, closed {}, ", body.volume, body.faces, body.closed),
                None => String::new(),
            },
            feature.status
        );
    }
    assert_eq!(native.features.len(), 3);
    assert_eq!(native.features.iter().map(|feature| feature.kind.as_str()).collect::<Vec<_>>(), ["base_feature", "sketch", "extrude"]);
    let base = native.features[0].body.as_ref().expect("the state the feature starts from is a body");
    println!("base body: {base:?}");
    assert!(rel(base.volume, 4000.0) < 1e-6, "{base:?}");
    assert_eq!(base.faces, 6, "{base:?}");
    assert!(base.closed, "{base:?}");
    assert_eq!(base.bbox_min, [0.0, 0.0, 0.0], "{base:?}");
    assert_eq!(base.bbox_max, [20.0, 20.0, 10.0], "{base:?}");
    let end = &native.bodies[0];
    println!("rebuilt body: {end:?}");
    assert!(rel(end.volume, 3748.6726) < 1e-6, "{end:?}");
    assert_eq!(end.faces, 8, "{end:?}");
    assert!(end.closed, "{end:?}");
    assert!(native.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)), "{:?}", native.features);
}

/// A file whose body map names more than one body: the history makes them all, and each body the map
/// names is checked against the one body closest to it in volume — `multi-body.f3d`'s two bodies.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_native_a_design_of_more_than_one_body() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    let reference = f3d_step_bodies(&bytes, &path);
    // The variable names one file at a time, and the batch hands it files of one body: those are
    // ones this test says nothing about.
    if reference.len() < 2 {
        println!("{path} names {} body(ies): this test reads a file whose body map names more than one", reference.len());
        return;
    }
    println!("\n=== {path} ===");
    for body in &reference {
        println!("file body {}: {:.3} mm³, {} faces, closed {}", body.name, body.volume, body.faces, body.closed);
    }
    let native = crate::f3d_native_design(&timeline, &reference).expect("a design of two bodies rebuilds whole");
    assert_eq!(native.bodies.len(), reference.len(), "{:?}", native.bodies);
    for (built, named) in native.bodies.iter().zip(&reference) {
        println!("rebuilt {}: {:.3} mm³, {} faces, closed {}", built.name, built.volume, built.faces, built.closed);
        assert_eq!(built.name, named.name);
        assert!(rel(built.volume, named.volume) <= 1e-3, "{built:?}");
        assert_eq!(built.faces, named.faces, "{built:?}");
        assert_eq!(built.closed, named.closed, "{built:?}");
    }
}

/// The threaded hole of `battuta_pomello_carmelo.f3d` restated as STEP: a body whose faces include
/// the ruled surfaces between a thread's helices, which the writer leaves out no more — the helix
/// goes in as the model's own degree-7 B-spline in v, and the ruled face as the linear blend of
/// its tracks in u.
///
/// The native B-rep's volume is not measurable in this crate (no `volume()` on `brep::Body`), so
/// this test proves the restated body is `measurable + 8 faces + closed + nothing left out`, not
/// that its volume equals the native body's.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_a_threaded_hole_restates_as_step() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let read = f3d_bodies(&bytes, &path).expect("the file reads as bodies");
    // The variable names one file at a time, and the batch hands it the corpus: a file without a
    // thread's ruled surfaces is one this test says nothing about.
    if !read.bodies.iter().any(|body| body.body.surfaces.iter().any(|surface| matches!(surface, Surface::Ruled { .. }))) {
        println!("{path} holds no ruled surface: this test reads battuta_pomello_carmelo.f3d");
        return;
    }
    println!("\n=== {path} ===");
    let (text, warnings) = f3d_to_step(&bytes, &path).expect("the design restates as STEP");
    println!("step text: {} bytes, {} warning(s)", text.len(), warnings.len());
    for warning in &warnings {
        println!("  {warning}");
    }
    let feature = crate::step_import_feature_named(text.as_bytes(), "threaded.step", StepNames::default()).expect("the STEP text reads");
    assert_eq!(feature.import.bodies.len(), 1, "one body restated, not {}", feature.import.bodies.len());
    let body = &feature.import.bodies[0];
    let metric = crate::F3dMetric::of(&body.name, &body.body, body.closed).expect("the restated body measures");
    println!(
        "step body: {:.3} mm³, {:.3} mm², {} faces, closed {}, bbox {:?}…{:?}",
        metric.volume, metric.area, metric.faces, metric.closed, metric.bbox_min, metric.bbox_max
    );
    assert_eq!(metric.faces, 8, "the file's body is eight faces: {metric:?}");
    assert!(metric.closed, "the restated body is closed: {metric:?}");
    assert!(metric.volume > 0.0, "the restated body encloses something: {metric:?}");
    // A literal match on "left out" would catch the import's own summary, "the file was imported
    // with what follows left out:" about older history states and unselected blobs, not geometry;
    // what this test refuses is a face or an edge left out.
    let geometry_left_out: Vec<&String> = warnings
        .iter()
        .filter(|warning| {
            (warning.contains("face") && warning.contains("left out"))
                || (warning.contains("edge") && warning.contains("left out"))
                || warning.contains("faces left out")
                || warning.contains("is not written")
                || warning.contains("left out, so the body arrives open")
        })
        .collect();
    assert!(geometry_left_out.is_empty(), "nothing geometric is left out: {geometry_left_out:?}");
}

/// A file whose history this import does not rebuild opens as its body, with the report saying
/// why — never as a native design with a dead body behind it.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D_UNMAPPED, which is not in the repository"]
fn f3d_sample_falls_back_with_report() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D_UNMAPPED") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    let reference = f3d_reference_bodies(&bytes, &path);
    println!("\n=== {path} ===");
    // The body the plan measured for this file: what the import opens instead of a rebuild.
    assert!(rel(reference[0].volume, 3347.424) < 1e-4, "{:?}", reference[0]);
    let refusal = crate::f3d_native_design(&timeline, &reference).expect_err("this history is not rebuilt");
    let report = refusal.report();
    print!("{report}");
    assert!(!refusal.reasons.is_empty(), "the report says why: {report}");
    assert!(!report.trim().is_empty(), "the fallback is declared, never silent");
}

/// A real `.f3d` whose zip entries are Zstandard-compressed (method 93) — the class of file the
/// container reader refused whole — reads like any other: its timeline decodes, and the bodies its
/// own body map selects measure and are closed.
///
/// A variable of its own: these counts belong to this file alone. The file's timeline holds twelve
/// items, ten of them decoded: one item (record 10493) has no neutral definition, and the twelfth
/// feature is one the design suppresses, which reads as dropped rather than lost.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D_GADGET, which is not in the repository"]
fn f3d_gadget_reads_a_zstandard_archive() {
    // `SOLIDCRAFT_F3D_GADGET=portachiavi_gadget.f3d cargo test -p solidcraft-io -- --ignored f3d_gadget`.
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D_GADGET") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    println!("\n=== {path} ({} bytes) ===", bytes.len());

    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    print!("{}", timeline_report(&timeline, &path));
    let counts = timeline_counts(&timeline);
    assert_eq!(counts.features, 12, "{}", timeline_report(&timeline, &path));
    assert_eq!(counts.decoded, 10, "{}", timeline_report(&timeline, &path));
    assert_eq!(counts.unsupported, 1, "{}", timeline_report(&timeline, &path));
    assert_eq!(timeline.sketches.len(), 5);
    assert_eq!(timeline.parameters.len(), 11);

    let bodies = f3d_step_bodies(&bytes, &path);
    for body in &bodies {
        println!("file body: {:.3} mm³, {:.3} mm², {} faces, closed {}", body.volume, body.area, body.faces, body.closed);
    }
    assert_eq!(bodies.len(), 17, "the file's body map selects its bodies");
    // The part itself is the largest of them, and the file's own body map is what measured it.
    let part = bodies.iter().max_by(|a, b| a.volume.total_cmp(&b.volume)).expect("the file selects bodies");
    assert!(rel(part.volume, 13257.606) < 1e-6, "{part:?}");
    assert_eq!(part.faces, 380);
    assert!(part.closed, "the part is a closed skin: {part:?}");
    assert!(bodies.iter().all(|body| body.closed), "every body is closed: {:?}", bodies.iter().map(|b| (b.volume, b.closed)).collect::<Vec<_>>());
}

/// The hole of `battuta_pomello_carmelo.f3d` states a through-all extent — the file's
/// `extent_control = 1` — beside a nominal `HoleDepth`, which is what a through-all hole states. The
/// rebuild drills it, and refuses the bore it cuts — 1,287.41 mm³ in five faces — against the file's
/// own body, 1,241.963 mm³ in eight, because the file's thread is modelled in that body's geometry
/// with no thread parameters in the neutral model. The refusal is the shape, not a missing rebuild.
///
/// The variable names one file at a time, and the batch hands it the corpus: a file whose history
/// holds no hole is one this test says nothing about.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_native_a_hole_runs_through_all_and_the_thread_it_lacks_is_refused() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    if !timeline.features.iter().any(|feature| feature.kind == super::timeline::F3dFeatureKind::Hole) {
        println!("{path} holds no hole: this test reads battuta_pomello_carmelo.f3d");
        return;
    }
    println!("\n=== {path} ===");
    let reference = f3d_reference_bodies(&bytes, &path);
    assert_eq!(reference.len(), 1, "the file's body map names one body: {reference:?}");
    let file = &reference[0];
    println!("file body: {:.3} mm³, {} faces, closed {}", file.volume, file.faces, file.closed);
    assert!(rel(file.volume, 1241.963089) < 1e-4, "the file's body is the one measured for it: {file:?}");
    assert_eq!(file.faces, 8, "{file:?}");
    assert!(file.closed, "{file:?}");
    let refusal = crate::f3d_native_design(&timeline, &reference).expect_err("the bore it cuts is not the file's threaded body");
    print!("{}", refusal.report());
    // The hole builds: no feature is left unbuilt, so what the refusal states is the body's shape.
    assert!(
        refusal.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)),
        "every feature builds: {}",
        refusal.report()
    );
    let hole = refusal.features.iter().find(|feature| feature.kind == "hole").expect("the history names the hole it built");
    assert_eq!(hole.name, "Foratura 1", "{}", hole.name);
    let body = hole.body.as_ref().expect("a hole that builds leaves the body it drilled");
    println!("rebuilt body: {:.3} mm³, {} faces, closed {}", body.volume, body.faces, body.closed);
    assert!(rel(body.volume, 1287.41) < 1e-4, "the drilled body is the one measured for it: {body:?}");
    assert_eq!(body.faces, 5, "{body:?}");
    assert!(body.closed, "{body:?}");
    let reason = refusal.reasons.join("; ");
    assert!(reason.contains("against the file's 1241.963"), "{reason}");
    assert!(reason.contains("its centre of mass is"), "{reason}");
    assert!(reason.contains("it has 5 face(s) against the file's 8"), "{reason}");
}

/// A hole the file places on a point of a face, with no sketch and no profile filter, drills where
/// that directed placement states: `hole-plain-d6-blind.f3d` rebuilds into its own body, 7813.365
/// mm³ in eight faces, closed.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_a_hole_placed_on_a_point_of_a_face_drills_there() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    // The variable names one file at a time, and the batch hands it the corpus: a file that places
    // no hole on a point of a face is one this test says nothing about.
    let placed = timeline.features.iter().any(|feature| match &feature.definition {
        F3dFeatureDefinition::Hole(hole) => hole.points == F3dHolePoints::AtPlacement,
        _ => false,
    });
    if !placed {
        println!("{path} places no hole on a point of a face: this test reads hole-plain-d6-blind.f3d");
        return;
    }
    println!("\n=== {path} ===");
    let reference = f3d_reference_bodies(&bytes, &path);
    let file = &reference[0];
    println!("file body: {:.3} mm³, {} faces, closed {}", file.volume, file.faces, file.closed);
    let native = crate::f3d_native_design(&timeline, &reference).expect("a hole at the placement the file states rebuilds");
    assert!(
        native.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)),
        "every feature builds: {:?}",
        native.features.iter().map(|feature| (&feature.name, &feature.status)).collect::<Vec<_>>()
    );
    assert_eq!(native.bodies.len(), 1, "the history ends in one body: {:?}", native.bodies);
    let body = &native.bodies[0];
    println!("rebuilt body: {:.3} mm³, {} faces, closed {}", body.volume, body.faces, body.closed);
    assert!(rel(body.volume, 7813.365) <= 1e-5, "the drilled body is the one measured for it: {body:?}");
    assert_eq!(body.faces, 8, "{body:?}");
    assert!(body.closed, "{body:?}");
}

/// A hole whose thread the file keeps beside it — `thread-cosmetic-M6-through.f3d`: the file drills
/// a plain 5.035 mm bore through a 30 × 20 × 10 mm block, and states the thread it cuts as `M6x1`,
/// class `6H`, 7.40 mm deep, in a `Thread` scope of its own (`design-parameter-scope#56288`, record
/// 422, class tag 334, beside the hole's `d9` `ThreadOffset` and `d10` `ThreadDepth`). That scope is
/// no timeline item and the hole's own `specification` states none
/// (`vendor/cadmpeg/cadmpeg-codec-f3d/src/design/feature_project.rs:702-707`), so the hole carries
/// the thread as a candidate and states none of its own: the rebuild stops on that one question, and
/// the same history with the thread a user confirms states it and rebuilds into the file's body,
/// 7800.892 mm³ in seven faces, closed — a cosmetic thread takes no material away.
///
/// The variable names one file at a time, and the batch hands it the corpus: a file whose bore is
/// not a 5.035 mm through bore is one this test says nothing about.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_a_cosmetic_thread_is_bound_to_its_hole_by_the_user() {
    // `SOLIDCRAFT_F3D="thread-cosmetic-M6-through.f3d" cargo test -p solidcraft-io -- --ignored --nocapture f3d_a_cosmetic_thread`.
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    let hole = timeline.features.iter().find_map(|feature| match &feature.definition {
        F3dFeatureDefinition::Hole(hole) => Some((feature.name.as_str(), hole)),
        _ => None,
    });
    let Some((name, hole)) = hole else {
        println!("{path} holds no hole: this test reads thread-cosmetic-M6-through.f3d");
        return;
    };
    let tap_bore =
        hole.termination == super::timeline::F3dHoleTermination::ThroughAll && hole.diameter.is_some_and(|diameter| (diameter - 5.035).abs() < 1e-9);
    if !tap_bore {
        println!("{path} drills no 5.035 mm through bore: this test reads thread-cosmetic-M6-through.f3d");
        return;
    }
    println!("\n=== {path} ===");
    assert_eq!(name, "Foratura 1", "the hole the file drills");
    assert_eq!(hole.thread, super::timeline::F3dThreadSel::None, "the hole states no thread of its own");
    let [candidate] = hole.thread_candidates.as_slice() else {
        panic!("the file states one thread beside the hole: {:?}", hole.thread_candidates);
    };
    println!("thread beside the hole: {candidate:?}");
    assert_eq!(candidate.designation, "M6x1", "the designation the scope states");
    assert_eq!(candidate.class.as_deref(), Some("6H"), "the class the extended prefix states");
    assert!(candidate.depth.is_some_and(|depth| rel(depth, 7.4) < 1e-9), "the `d10` `ThreadDepth` it states: {candidate:?}");
    assert!(!candidate.modeled, "the thread is cosmetic: {candidate:?}");
    let reference = f3d_reference_bodies(&bytes, &path);
    let file = &reference[0];
    println!("file body: {:.3} mm³, {} faces, closed {}", file.volume, file.faces, file.closed);
    // No answer: the hole asks which thread it carries, and nothing else is asked.
    let refusal = crate::f3d_native_design(&timeline, &reference).expect_err("a hole whose thread the file keeps beside it stops the rebuild");
    assert_eq!(refusal.needs, vec![F3dDecision::ThreadOnHole { hole: "Foratura 1".to_string(), candidates: vec![candidate.clone()] }]);
    // The answer a user confirms: the hole states the thread, and the bore stays the file's own.
    let binding = ThreadBinding {
        hole: "Foratura 1".to_string(),
        designation: "M6x1".to_string(),
        class: Some("6H".to_string()),
        depth: Some(7.4),
        modeled: false,
    };
    let bindings = F3dBindings { texts: Vec::new(), threads: vec![binding.clone()] };
    let native = super::bindings::f3d_native_design_with(&timeline, &reference, &bindings).expect("a hole with the thread a user confirms rebuilds");
    assert!(
        native.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)),
        "every feature builds: {:?}",
        native.features.iter().map(|feature| (&feature.name, &feature.status)).collect::<Vec<_>>()
    );
    assert_eq!(native.bodies.len(), 1, "the history ends in one body: {:?}", native.bodies);
    let body = &native.bodies[0];
    println!("rebuilt body: {:.3} mm³, {} faces, closed {}", body.volume, body.faces, body.closed);
    assert!(rel(body.volume, 7800.892) <= 1e-5, "the drilled body is the one measured for it: {body:?}");
    assert_eq!(body.faces, 7, "{body:?}");
    assert!(body.closed, "{body:?}");
    let stated = native.doc.features.iter().find_map(|feature| match &feature.kind {
        solidcraft_doc::FeatureKind::Hole { thread, thread_class, modeled, .. } => Some((thread.clone(), thread_class.clone(), *modeled)),
        _ => None,
    });
    assert_eq!(stated, Some((Some("M6x1".to_string()), Some("6H".to_string()), false)), "the hole states the thread a user confirmed");
    // The same answer with the thread modelled: a bound thread is the bore's own statement, cosmetic,
    // so a binding that asks for geometry asks for a thread this rebuild does not cut.
    let modelled = F3dBindings { texts: Vec::new(), threads: vec![ThreadBinding { modeled: true, ..binding.clone() }] };
    let err = super::bindings::f3d_native_design_with(&timeline, &reference, &modelled).expect_err("a modelled thread is geometry, not a binding");
    assert!(err.reasons.iter().any(|reason| reason.contains("cosmetic")), "{:?}", err.reasons);
}

/// A hole `hole-plain-d8-through.f3d` states in a scope whose tail is 99 bytes: the plain Hole tail
/// the file writes with one member and no Thread, which the codec did not admit — the scope was
/// dropped and the timeline item stayed unknown. The tail is admitted now, with the preceding-history
/// offset measured at 42 in this file's own bytes, and what the item states reaches the neutral model:
/// an 8 mm bore, through all, placed on a point of the face. The rebuild drills it into the file's own
/// body, 7497.345 mm³ in seven faces, closed.
///
/// The variable names one file at a time, and the batch hands it the corpus: a file whose hole is not
/// an 8 mm through bore placed on a point of a face is one this test says nothing about.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_a_hole_whose_scope_tail_is_99_bytes_drills_the_file_body() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    let hole = timeline.features.iter().find_map(|feature| match &feature.definition {
        F3dFeatureDefinition::Hole(hole)
            if hole.points == F3dHolePoints::AtPlacement
                && hole.termination == F3dHoleTermination::ThroughAll
                && hole.diameter.is_some_and(|diameter| rel(diameter, 8.0) < 1e-9) =>
        {
            Some((feature.name.as_str(), hole))
        }
        _ => None,
    });
    let Some((name, hole)) = hole else {
        println!("{path} drills no 8 mm through bore at a placement: this test reads hole-plain-d8-through.f3d");
        return;
    };
    println!("\n=== {path} ===");
    // What the hole states, now that its scope is read: no sketch and no profile filter select it, so
    // its placement is where it starts, and the bore is plain — the file states no thread on it.
    assert_eq!(name, "Foratura 1", "the hole the file drills");
    assert!(hole.sketch.is_empty(), "the file selects no sketch for it: {}", hole.sketch);
    assert!(
        matches!(hole.kind, F3dHoleKind::Drilled { tip_angle } if (tip_angle - 118.0).abs() < 1e-9),
        "the bore is a drilled one: {:?}",
        hole.kind
    );
    assert_eq!(hole.thread, super::timeline::F3dThreadSel::None, "the file states no thread on the hole itself");
    match &hole.placement {
        super::timeline::F3dHolePlacement::Directed { position, direction } => {
            assert!(position.iter().zip([0.0, 0.0, 10.0]).all(|(stated, expected)| (stated - expected).abs() < 1e-9), "{position:?}");
            assert!(direction.iter().zip([0.0, 0.0, -1.0]).all(|(stated, expected)| (stated - expected).abs() < 1e-9), "{direction:?}");
        }
        super::timeline::F3dHolePlacement::Unresolved { reason } => panic!("the hole states where it starts: {reason}"),
    }
    let reference = f3d_reference_bodies(&bytes, &path);
    assert_eq!(reference.len(), 1, "the file's body map names one body: {reference:?}");
    let file = &reference[0];
    println!("file body: {:.3} mm³, {} faces, closed {}", file.volume, file.faces, file.closed);
    assert!(rel(file.volume, 7497.345) <= 1e-5, "the file's body is the one measured for it: {file:?}");
    assert_eq!(file.faces, 7, "{file:?}");
    assert!(file.closed, "{file:?}");
    let native = crate::f3d_native_design(&timeline, &reference).expect("a plain through bore rebuilds");
    assert!(
        native.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)),
        "every feature builds: {:?}",
        native.features.iter().map(|feature| (&feature.name, &feature.status)).collect::<Vec<_>>()
    );
    assert_eq!(native.bodies.len(), 1, "the history ends in one body: {:?}", native.bodies);
    let body = &native.bodies[0];
    println!("rebuilt body: {:.3} mm³, {} faces, closed {}", body.volume, body.faces, body.closed);
    assert!(rel(body.volume, 7497.345) <= 1e-5, "the drilled body is the one measured for it: {body:?}");
    assert_eq!(body.faces, 7, "{body:?}");
    assert!(body.closed, "{body:?}");
}

/// Whether the chains an extrude names sit one inside the other, as the rebuild's own polygon
/// reading tells it: the guard for a file whose two selected chains are one region and its hole.
fn two_chains_nest(source: &F3dSketch, indices: &[u32]) -> bool {
    let geometry: std::collections::HashMap<&str, &F3dCurveGeometry> =
        source.curves.iter().filter_map(|curve| Some((curve.id.as_str(), curve.geometry.as_ref()?))).collect();
    let (Some(first), Some(second)) = (source.profiles.get(indices[0] as usize), source.profiles.get(indices[1] as usize)) else {
        return false;
    };
    let (first, second) = (super::rebuild::polygon_of(first, &geometry), super::rebuild::polygon_of(second, &geometry));
    super::rebuild::contains(&first, &second) || super::rebuild::contains(&second, &first)
}

/// `text-small-first-sketch.f3d` states one extrude over two chains that are one region and its hole,
/// and our region finder reads them so: the rebuild states that region once, and the inner chain
/// cuts the bore instead of adding a second solid on top. The history rebuilds into its own body,
/// 8738.050 mm³ in 21 faces, closed.
///
/// The variable names one file at a time, and the batch hands it the corpus: a file with no extrude
/// selecting two nested chains is one this test says nothing about.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_native_a_selected_hole_cuts_its_region_instead_of_adding_a_body() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    let nested = timeline.features.iter().any(|feature| {
        let F3dFeatureDefinition::Extrude(extrude) = &feature.definition else { return false };
        let F3dProfileSel::Indices(indices) = &extrude.profile else { return false };
        let Some(source) = timeline.sketches.iter().find(|sketch| sketch.id == extrude.sketch) else { return false };
        indices.len() == 2 && two_chains_nest(source, indices)
    });
    if !nested {
        println!("{path} selects no two nested chains: this test reads text-small-first-sketch.f3d");
        return;
    }
    println!("\n=== {path} ===");
    let reference = f3d_reference_bodies(&bytes, &path);
    let file = &reference[0];
    println!("file body: {:.3} mm³, {} faces, closed {}", file.volume, file.faces, file.closed);
    let native = crate::f3d_native_design(&timeline, &reference).expect("a region and its selected hole rebuild as one body");
    assert!(
        native.features.iter().all(|feature| matches!(feature.status, crate::F3dRebuiltStatus::Built)),
        "every feature builds: {:?}",
        native.features.iter().map(|feature| (&feature.name, &feature.status)).collect::<Vec<_>>()
    );
    assert_eq!(native.bodies.len(), 1, "the history ends in one body: {:?}", native.bodies);
    let body = &native.bodies[0];
    println!("rebuilt body: {:.3} mm³, {} faces, closed {}", body.volume, body.faces, body.closed);
    assert!(rel(body.volume, 8738.050) <= 1e-5, "the ring is the body the file measures: {body:?}");
    assert_eq!(body.faces, 21, "{body:?}");
    assert!(body.closed, "{body:?}");
}

/// A thread the file models as geometry, not as a cosmetic thread, restated as STEP. The hole's
/// wall is a band on a cylinder whose loop climbs the thread's turns and comes back down, so the
/// loop winds round its surface and back and its net turn is none. The writer cuts every edge of
/// such a face where it crosses the meridian its loop starts on, so no piece runs more than one
/// turn, the reader counts the loop's own turns — none — and takes the face as it stands:
/// `thread-modeled-M6-blind.f3d` restates as 12 faces and `thread-modeled-M8-through.f3d` as 10,
/// each closed, which is what each file's own body holds.
///
/// The variable names one file at a time, and the batch hands it the corpus: a file whose thread
/// is not modelled geometry is one this test says nothing about.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_a_modelled_thread_restates_as_step() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let read = f3d_bodies(&bytes, &path).expect("the file reads as bodies");
    // A helix of two turns or more is a thread's groove modelled as geometry; a cosmetic thread
    // states its thread and leaves the wall plain.
    let modelled = read.bodies.iter().any(|body| {
        body.body.curves.iter().any(|curve| match curve {
            super::brep::Curve::Helix(helix) => (helix.range[1] - helix.range[0]).abs() >= 2.0 * std::f64::consts::TAU,
            _ => false,
        })
    });
    if !modelled {
        println!("{path} models no thread as geometry: this test reads thread-modeled-M6-blind.f3d and thread-modeled-M8-through.f3d");
        return;
    }
    println!("\n=== {path} ===");
    let faces: usize = read.bodies.iter().map(|body| body.body.faces.len()).sum();
    println!("file body: {faces} faces");
    let (text, warnings) = f3d_to_step(&bytes, &path).expect("the design restates as STEP");
    println!("step text: {} bytes, {} warning(s)", text.len(), warnings.len());
    assert_eq!(text.matches("CLOSED_SHELL(").count(), 1, "the file's one shell arrives closed");
    assert_eq!(text.matches("ADVANCED_FACE(").count(), faces, "every face of the file is written");
    let feature = crate::step_import_feature_named(text.as_bytes(), "threaded.step", StepNames::default()).expect("the STEP text reads");
    assert_eq!(feature.import.bodies.len(), 1, "{:?}", feature.warnings);
    let body = &feature.import.bodies[0];
    let metric = crate::F3dMetric::of(&body.name, &body.body, body.closed).expect("the restated body measures");
    println!("step body: {:.3} mm³, {:.3} mm², {} faces, closed {}", metric.volume, metric.area, metric.faces, metric.closed);
    assert_eq!(metric.faces, faces, "the restated body holds every face of the file's: {metric:?}");
    assert!(metric.closed, "the restated body is closed: {metric:?}");
    assert!(metric.volume > 0.0, "the restated body encloses something: {metric:?}");
    // What the import refuses of the geometry, never the file's own summary of what it did not
    // read: a face or an edge left out, or a solid come in as surfaces.
    let refused: Vec<&String> =
        feature.warnings.iter().filter(|warning| warning.contains("left out") || warning.contains("imported as surfaces")).collect();
    assert!(refused.is_empty(), "no face is refused: {refused:?}");
}

/// A file whose history does not read — this archive carries the design segment but no manifest:
/// the bodies are the file, the import keeps the text it measured them as for the fallback, and
/// says the history was not read. Nothing of the file is a question.
#[test]
fn f3d_import_keeps_the_text_it_measured_and_says_a_history_it_could_not_read() {
    let archive = f3d_with_blob("cube", &cube_blob(UNITS));
    let out = super::import::f3d_import(&archive, "cube.f3d", &F3dBindings::default()).expect("the file reads");
    assert!(out.design.is_none(), "a file whose history does not read has none to rebuild");
    let said = out.warnings.iter().find(|w| w.contains("the file's history did not read")).unwrap_or_else(|| panic!("{:?}", out.warnings));
    assert!(said.contains("the file's bodies are imported instead"), "{said}");
    assert!(out.needs.is_empty(), "a history that was not read asks nothing: {:?}", out.needs);
    // The text is the one the import measured, and the fallback reads it as the file's body.
    let feature = crate::step_import_feature_named(out.step.as_bytes(), "cube.step", StepNames::default()).expect("the restated text reads");
    let [body] = &feature.import.bodies[..] else { panic!("one body, got {}", feature.import.bodies.len()) };
    assert!(body.closed, "{:?}", feature.warnings);
}

/// A body that did not come back closed is not a body to measure a history against: the import
/// stops before the rebuild, says which body it was, and asks nothing — a file whose geometry is
/// not all there must not ask a user about a history that was never rebuilt.
#[test]
fn f3d_import_does_not_measure_a_history_against_a_body_that_did_not_close() {
    let archive = f3d_with_blob("blend", &blend_without_stored_blob(UNITS));
    let out = super::import::f3d_import(&archive, "blend.f3d", &F3dBindings::default()).expect("the file reads");
    assert!(out.design.is_none());
    let said = out.warnings.iter().find(|w| w.contains("did not restate as closed STEP")).unwrap_or_else(|| panic!("{:?}", out.warnings));
    assert!(said.contains("is open"), "{said}");
    assert!(out.needs.is_empty(), "{:?}", out.needs);
    // The bodies still come over: the file's faces are the import's, less the one it cannot write.
    let feature = crate::step_import_feature_named(out.step.as_bytes(), "blend.step", StepNames::default()).expect("the restated text reads");
    assert_eq!(feature.import.bodies.len(), 1);
    assert!(!feature.import.bodies[0].closed);
}

/// A real `.f3d` named by `SOLIDCRAFT_F3D`: its history rebuilt as the design where the rebuild
/// builds the file's own body, and the text for the fallback kept from the same reading.
///
/// Two parts of the corpus say what this test means: `hole-plain-d6-blind.f3d` (7813.365 mm³, 8
/// faces) rebuilds without a question, and `text-small-cut.f3d` (8974.231 mm³, 22 faces with the
/// answer) stops on the text it leaves open until its binding is handed back. A file of another
/// shape is one this test says nothing about.
#[test]
#[ignore = "reads the .f3d named by SOLIDCRAFT_F3D, which is not in the repository"]
fn f3d_import_rebuilds_a_real_part_and_answers_the_text_it_leaves_open() {
    let Ok(path) = std::env::var("SOLIDCRAFT_F3D") else { return };
    let bytes = std::fs::read(&path).expect("the file reads");
    let timeline = f3d_timeline(&bytes, &path).expect("the file decodes as a timeline");
    let placed = timeline
        .features
        .iter()
        .any(|feature| matches!(&feature.definition, F3dFeatureDefinition::Hole(hole) if hole.points == F3dHolePoints::AtPlacement));
    let text = timeline.sketches.iter().flat_map(|sketch| &sketch.curves).find(|curve| curve.kind == F3dCurveKind::Text);
    println!("\n=== {path} ===");
    if placed {
        let out = super::import::f3d_import(&bytes, &path, &F3dBindings::default()).expect("the file reads");
        let design = out.design.unwrap_or_else(|| panic!("the history rebuilds: {:?}", out.warnings));
        let body = &design.bodies[0];
        println!("rebuilt body: {:.3} mm³, {} faces, closed {}", body.volume, body.faces, body.closed);
        assert!(rel(body.volume, 7813.365) <= 1e-5, "{body:?}");
        assert_eq!(body.faces, 8, "{body:?}");
        assert!(body.closed);
        assert!(out.needs.is_empty(), "{:?}", out.needs);
        return;
    }
    let Some(text) = text else {
        println!("{path} holds neither a hole at a placement nor a text: this test reads hole-plain-d6-blind.f3d and text-small-cut.f3d");
        return;
    };
    // Without the answer the history stops on the text, and the question arrives whole.
    let out = super::import::f3d_import(&bytes, &path, &F3dBindings::default()).expect("the file reads");
    assert!(out.design.is_none(), "a text with no stated profile stops the history");
    let [F3dDecision::TextProfile { sketch, text: asked, profiles }] = &out.needs[..] else {
        panic!("one text asks which profile it is: {:?}", out.needs)
    };
    assert_eq!(asked.id, text.id);
    assert!(!profiles.is_empty(), "{:?}", out.needs);
    // The answer is the loop the file's own profile names, and the part it cuts is the file's.
    let bindings = F3dBindings {
        texts: vec![TextBinding { sketch: sketch.clone(), text: asked.id.clone(), profile: profiles[0].curves.clone() }],
        threads: Vec::new(),
    };
    let out = super::import::f3d_import(&bytes, &path, &bindings).expect("the file reads");
    let design = out.design.unwrap_or_else(|| panic!("the answered history rebuilds: {:?}", out.warnings));
    let body = design.bodies.iter().max_by(|a, b| a.volume.total_cmp(&b.volume)).expect("the history ends with a body");
    println!("rebuilt body: {:.3} mm³, {} faces, closed {}", body.volume, body.faces, body.closed);
    assert!(rel(body.volume, 8974.231) <= 1e-5, "{body:?}");
    assert_eq!(body.faces, 22, "{body:?}");
    assert!(body.closed);
    assert!(out.needs.is_empty(), "an answered text is not asked again: {:?}", out.needs);
}
