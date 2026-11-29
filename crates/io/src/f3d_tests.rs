// SPDX-License-Identifier: MIT
//! `.f3d` and `.f3z` files read into bodies and restated as STEP, end to end: an archive built
//! in memory from the ASM fixtures ([`super::asm::testdata`]) goes through [`super::f3d_bodies`],
//! [`super::f3d_to_step`] and the STEP door, and the bodies are measured.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use solidcraft_kernel::{measure, step_import_shared, step_orientation_errors};

use super::asm::testdata::{
    UNITS, blend_without_stored_blob, cone_blob, cube_blob, cylinder_blob, history_blob, revolution_blob, sphere_blob, torus_blob, truncated,
    worked_example_states,
};
use super::brep::Body;
use super::{f3d_bodies, f3d_to_step, is_f3d_path};
use crate::StepNames;
use crate::safe_zip;

/// The asset folder of a real `.f3d`: every body blob sits under one, in its `Breps.BlobParts`.
const ASSET: &str = "FusionAssetName[Active]";

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs().max(1e-9)
}

/// An `.f3d` archive holding one body blob: `BREP.<guid>.smb` under the asset's
/// `Breps.BlobParts`, the entry shape a real file uses (`container.rs:166-172`).
fn f3d_with_blob(guid: &str, blob: &[u8]) -> Vec<u8> {
    let entry = format!("{ASSET}/Breps.BlobParts/BREP.{guid}.smb");
    safe_zip::write(&[(entry.as_str(), blob)]).expect("deflating one body blob")
}

/// The same for a history blob: `BREP.<guid>.smbh`.
fn f3d_with_history_blob(guid: &str, blob: &[u8]) -> Vec<u8> {
    let entry = format!("{ASSET}/Breps.BlobParts/BREP.{guid}.smbh");
    safe_zip::write(&[(entry.as_str(), blob)]).expect("deflating one history blob")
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
fn a_cube_blob_is_one_closed_body_of_six_faces() {
    let zip = f3d_with_blob("cube", &cube_blob(UNITS));
    let read = f3d_bodies(&zip, "cube.f3d").expect("the cube reads");
    assert!(read.warnings.is_empty(), "{:?}", read.warnings);
    let [body] = &read.bodies[..] else { panic!("one body, got {}", read.bodies.len()) };
    assert_eq!(body.body.face_count(), 6);
    assert_eq!(body.body.edges.len(), 12);
    assert_eq!(body.body.vertices.len(), 8);
    assert_eq!(body.name, "Body 1", "the file names no body, so the converter numbers it");
    assert!(body.warnings.is_empty(), "{:?}", body.warnings);
    assert_eq!(read.named().len(), 1);
}

#[test]
fn a_cube_blob_becomes_a_hundred_millimetre_cube() {
    // The fixture is a 10-unit box and the import's scale is 10 mm per unit (the header's `units`
    // does not move it, `probe_tests.rs` probe (c)): 100 mm on a side, 1e6 mm³.
    let (text, warnings) = step_of("cube", &cube_blob(UNITS));
    assert!(warnings.is_empty(), "{warnings:?}");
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
    assert!(cylinder_warnings.is_empty(), "{cylinder_warnings:?}");
    assert_eq!(faces_written(&cylinder), 3, "the cylinder's two discs and its side");
    assert_eq!(faces_written(&blend), 2, "the blend face is left out, not faked\n{blend}");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("blend"), "{warnings:?}");
    assert!(warnings[0].contains("left out"), "{warnings:?}");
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
    assert!(read.warnings.is_empty(), "{:?}", read.warnings);
    // Beside a history blob in the same archive it is still read whole, while the history blob
    // gives its newest state's three bodies.
    let plain = format!("{ASSET}/Breps.BlobParts/BREP.plain.smb");
    let history = format!("{ASSET}/Breps.BlobParts/BREP.states.smbh");
    let zip = safe_zip::write(&[(plain.as_str(), &cube_blob(UNITS)), (history.as_str(), &history_blob(&worked_example_states()))])
        .expect("deflating two body blobs");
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
        let newest = super::blob_bodies(&parsed, blob.history, blob.entry, &path, &options, &mut blob_warnings);
        println!(
            "  blob {} ({}): {} bytes, {} body record(s) ({} top-level), {states} history state(s): every record = {} body(s), newest state = {} body(s)",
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
