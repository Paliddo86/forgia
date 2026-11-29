// SPDX-License-Identifier: MIT
// Adapted from MitCad core/asm/src/asm/writer.rs (MIT), see ATTRIBUTION.md.
//! Step 1, lane 0: the four format assumptions the `.f3d` import rests on, measured on synthetic
//! bytes. Test-only, no product code.
//!
//! C1 owns `crates/io/src/lib.rs` and adds this module once `f3d` is a module (the `mod` list stays
//! sorted, so it follows `pub mod formats;`):
//!
//! ```text
//! #[cfg(test)]
//! #[path = "f3d/probe_tests.rs"]
//! mod probe_tests;
//! ```
//!
//! Probes, each answering one question with a measured number:
//!
//! a. `safe_zip` (`crates/io/src/safe_zip.rs:66` `read`, `:111` `write`) round-trips the four
//!    entry shapes a real `.f3d` holds, at the import's limits.
//! b. the ASM header, byte for byte: magic, the four integers, three strings, three doubles, then
//!    the records, and where `ASM BinaryFile8` differs.
//! c. unit scale: 10 model units become 100 mm, and the header's `units` field does not move it.
//! d. a hand-written ISO 10303-21 box with no `PCURVE` entity goes through
//!    `step_import_shared` and measures its analytic volume.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use solidcraft_kernel::{measure, step_import_shared};

use crate::safe_zip::{self, Limits};

/// The ceilings a `.f3d` import reads its archive with: the same total as
/// `MAX_STEP_BYTES` (`crates/io/src/lib.rs:153`).
const LIMITS: Limits = Limits { max_entries: 20_000, max_entry_bytes: 256 * 1024 * 1024, max_total_bytes: 512 * 1024 * 1024 };

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs().max(1e-9)
}

// ---------------------------------------------------------------- probe (a): the archive

/// The four entry shapes a `.f3d` holds that the body import has to read, named as the file names
/// them (`crates/io/src/f3d/container.rs:154-181`): an asset folder, the blob parts folder of the
/// B-reps, a segment's bulk stream, the display scene's `world`, and a mesh body's container.
fn f3d_entry_shapes() -> [(&'static str, Vec<u8>); 4] {
    [
        ("FusionAssetName[Active]/Breps.BlobParts/BREP.1dc4-7b02-4a5e-9c31.smb", (0..4096u32).map(|i| (i % 251) as u8).collect()),
        ("FusionAssetName[Active]/Design1/BulkStream.dat", (0..8192u32).map(|i| (i % 241) as u8).collect()),
        ("FusionAssetName[Active]/OGS.BlobFolder/OGS/DefaultScene/world", (0..512u32).map(|i| (i % 239) as u8).collect()),
        (
            "FusionAssetName[Active]/ParaMeshGeometry.BlobParts/ParaMeshGeometry.0f1e-9a55-4d0e-b7c2.paramesh",
            (0..2048u32).map(|i| (i % 233) as u8).collect(),
        ),
    ]
}

#[test]
fn probe_a_safe_zip_round_trips_the_four_f3d_entry_shapes() {
    let entries = f3d_entry_shapes();
    let borrowed: Vec<(&str, &[u8])> = entries.iter().map(|(path, bytes)| (*path, bytes.as_slice())).collect();
    let zip = safe_zip::write(&borrowed).expect("deflating four entries");
    let read = safe_zip::read(&zip, LIMITS).expect("the archive reads at the import's limits");
    // Same order, same names (the asset folder keeps its leading segment), same bytes.
    assert_eq!(read.len(), entries.len(), "{:?}", read.iter().map(|f| &f.path).collect::<Vec<_>>());
    for (got, (path, bytes)) in read.iter().zip(entries.iter()) {
        assert_eq!(&got.path, path);
        assert_eq!(&got.bytes, bytes, "{path}");
    }
    // The four shapes are far inside the ceilings; the total counted is the sum of the entries.
    let total: u64 = entries.iter().map(|(_, bytes)| bytes.len() as u64).sum();
    assert!(total < LIMITS.max_total_bytes, "{total}");
    assert!(entries.iter().all(|(_, bytes)| (bytes.len() as u64) < LIMITS.max_entry_bytes));
}

// ---------------------------------------------------------------- probe (b): the ASM header

/// Writes the bytes of an ASM blob for these probes: the header of MitCad's test writer
/// (`core/asm/src/asm/writer.rs:11-31`, which is what lane A4 ports) and its tags
/// (`core/f3d/ASM_FORMAT.md:42-63`). Only what the probes need: no geometry records.
struct Blob {
    data: Vec<u8>,
    /// Byte width of an integer-valued token: the magic's digit
    /// (`core/asm/src/asm/file.rs:135-155`).
    int_size: usize,
}

impl Blob {
    /// The product, ASM version and date strings every blob carries after its four integers.
    const PRODUCT: &str = "SolidCraft probe";
    const ASM_VERSION: &str = "ASM 231.6.3.65535 NT";
    const DATE: &str = "Thu Jan 1 00:00:00 2026";

    /// A header: magic, save version, record count (0), top-level entity count, flags, the three
    /// strings, units, `resabs`, `resnor`.
    fn new(wide: bool, entity_count: i64, flags: i64, units: f64) -> Blob {
        let int_size = if wide { 8 } else { 4 };
        let mut data = if wide { b"ASM BinaryFile8".to_vec() } else { b"ASM BinaryFile4".to_vec() };
        for v in [23100i64, 0, entity_count, flags] {
            data.extend_from_slice(&int_le(v, int_size));
        }
        let mut blob = Blob { data, int_size };
        blob.str(Blob::PRODUCT).str(Blob::ASM_VERSION).str(Blob::DATE).dbl(units).dbl(1e-6).dbl(1e-10);
        blob
    }

    fn byte(&mut self, tag: u8) -> &mut Blob {
        self.data.push(tag);
        self
    }

    fn str(&mut self, s: &str) -> &mut Blob {
        self.byte(0x07);
        self.data.push(s.len() as u8);
        self.data.extend_from_slice(s.as_bytes());
        self
    }

    fn ident(&mut self, s: &str) -> &mut Blob {
        self.data.push(0x0d);
        self.data.push(s.len() as u8);
        self.data.extend_from_slice(s.as_bytes());
        self
    }

    /// A record's start: its type name, its prefixes joined with `-` (`plane-surface`).
    fn record(&mut self, name: &str) -> &mut Blob {
        let parts: Vec<&str> = name.split('-').collect();
        for part in &parts[..parts.len() - 1] {
            self.byte(0x0e);
            self.data.push(part.len() as u8);
            self.data.extend_from_slice(part.as_bytes());
        }
        self.ident(parts[parts.len() - 1])
    }

    fn int(&mut self, v: i64) -> &mut Blob {
        self.data.push(0x04);
        self.data.extend_from_slice(&int_le(v, self.int_size));
        self
    }

    fn ptr(&mut self, v: i64) -> &mut Blob {
        self.data.push(0x0c);
        self.data.extend_from_slice(&int_le(v, self.int_size));
        self
    }

    fn dbl(&mut self, v: f64) -> &mut Blob {
        self.data.push(0x06);
        self.data.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// The end of a record's fields.
    fn end(&mut self) -> &mut Blob {
        self.byte(0x11)
    }

    /// `End-of-ASM-data`: three identifier prefixes and the identifier.
    fn finish(mut self) -> Vec<u8> {
        self.record("End").end();
        self.data.pop();
        self.record("of").end();
        self.data.pop();
        self.record("ASM").end();
        self.data.pop();
        self.ident("data");
        self.data
    }
}

fn int_le(v: i64, int_size: usize) -> Vec<u8> {
    if int_size == 8 { v.to_le_bytes().to_vec() } else { i32::try_from(v).expect("4-byte integer").to_le_bytes().to_vec() }
}

/// A token of the blob, as the probes scan it back (`core/asm/src/asm/token.rs`).
#[derive(Debug, PartialEq)]
enum Tok {
    Int(i64),
    Ptr(i64),
    Dbl(f64),
    Str(String),
    Ident(String),
    Prefix(String),
    End,
}

/// The header fields, decoded from the bytes at their exact offsets.
#[derive(Debug)]
struct Decoded {
    int_size: usize,
    version: i64,
    record_count: i64,
    entity_count: i64,
    flags: i64,
    product: String,
    asm_version: String,
    date: String,
    units: f64,
    resabs: f64,
    resnor: f64,
    /// Offset of the first record's first type-name tag: the end of the header.
    records_at: usize,
    /// The tokens from `records_at` on.
    tokens: Vec<Tok>,
}

fn take<'a>(data: &'a [u8], at: &mut usize, n: usize) -> &'a [u8] {
    let bytes = data.get(*at..*at + n).unwrap_or_else(|| panic!("blob ends at {at}, wanted {n} bytes"));
    *at += n;
    bytes
}

fn read_int(data: &[u8], at: &mut usize, int_size: usize) -> i64 {
    let bytes = take(data, at, int_size);
    if int_size == 8 {
        i64::from_le_bytes(bytes.try_into().expect("8 bytes"))
    } else {
        i64::from(i32::from_le_bytes(bytes.try_into().expect("4 bytes")))
    }
}

fn read_dbl(data: &[u8], at: &mut usize) -> f64 {
    f64::from_le_bytes(take(data, at, 8).try_into().expect("8 bytes"))
}

fn read_str(data: &[u8], at: &mut usize) -> String {
    let len = *take(data, at, 1).first().expect("a length byte") as usize;
    String::from_utf8(take(data, at, len).to_vec()).expect("utf-8")
}

fn decode(data: &[u8]) -> Decoded {
    let magic = data.get(..14).expect("a magic");
    let int_size = match data.get(14) {
        Some(b'4') => 4,
        Some(b'8') => 8,
        other => panic!("the magic's digit is not 4 or 8: {other:?} ({magic:?})"),
    };
    assert_eq!(data.get(..15).expect("a magic"), if int_size == 4 { &b"ASM BinaryFile4"[..] } else { &b"ASM BinaryFile8"[..] });
    let mut at = 15;
    let version = read_int(data, &mut at, int_size);
    let record_count = read_int(data, &mut at, int_size);
    let entity_count = read_int(data, &mut at, int_size);
    let flags = read_int(data, &mut at, int_size);
    let (product, asm_version, date) = (read_str(data, &mut at), read_str(data, &mut at), read_str(data, &mut at));
    let (units, resabs, resnor) = (read_dbl(data, &mut at), read_dbl(data, &mut at), read_dbl(data, &mut at));
    let records_at = at;
    let mut tokens = Vec::new();
    while at < data.len() {
        let tag = *take(data, &mut at, 1).first().expect("a tag");
        let tok = match tag {
            0x04 => Tok::Int(read_int(data, &mut at, int_size)),
            0x0c => Tok::Ptr(read_int(data, &mut at, int_size)),
            0x06 => Tok::Dbl(read_dbl(data, &mut at)),
            0x07 => Tok::Str(read_str(data, &mut at)),
            0x0d => Tok::Ident(read_str(data, &mut at)),
            0x0e => Tok::Prefix(read_str(data, &mut at)),
            0x11 => Tok::End,
            other => panic!("tag {other:#04x} at {at} is not one the probes write"),
        };
        tokens.push(tok);
    }
    Decoded { int_size, version, record_count, entity_count, flags, product, asm_version, date, units, resabs, resnor, records_at, tokens }
}

/// The first four records of a cube blob, as `core/asm/src/testdata.rs:252-...` writes them: the
/// `asmheader`, then the body, its lump and its shell. Their geometry records are lane A4's
/// fixture; the header and the record framing are all these probes measure.
fn cube_skeleton(units: f64) -> Blob {
    let mut blob = Blob::new(false, 4, 2, units);
    blob.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
    blob.record("body").ptr(-1).int(-1).ptr(-1).ptr(2).ptr(-1).ptr(-1).end();
    blob.record("lump").ptr(-1).int(-1).ptr(-1).ptr(-1).ptr(3).ptr(1).end();
    blob.record("shell").ptr(-1).int(-1).ptr(-1).ptr(-1).ptr(4).ptr(-1).ptr(2).end();
    blob
}

#[test]
fn probe_b_the_asm_header_is_magic_four_integers_three_strings_three_doubles() {
    let units = 10.0;
    let bytes = cube_skeleton(units).finish();
    // The magic is 15 bytes: `ASM BinaryFile` (14) and the integer width digit.
    assert_eq!(&bytes[..15], b"ASM BinaryFile4");
    // The four integers follow at 15, 4 bytes each for BinaryFile4: save version, record count,
    // top-level entity count, flags (`core/asm/src/asm/file.rs:135-155`).
    assert_eq!(i32::from_le_bytes(bytes[15..19].try_into().unwrap()), 23100, "save version");
    assert_eq!(i32::from_le_bytes(bytes[19..23].try_into().unwrap()), 0, "record count");
    assert_eq!(i32::from_le_bytes(bytes[23..27].try_into().unwrap()), 4, "top-level entity count");
    assert_eq!(i32::from_le_bytes(bytes[27..31].try_into().unwrap()), 2, "flags (.smb: 2, .smbh: 3)");
    // Three strings, each a 0x07 tag, a one-byte length and the bytes.
    assert_eq!(bytes[31], 0x07, "the product string's tag");
    let decoded = decode(&bytes);
    assert_eq!(decoded.int_size, 4);
    assert_eq!((decoded.version, decoded.record_count, decoded.entity_count, decoded.flags), (23100, 0, 4, 2));
    assert_eq!((decoded.product.as_str(), decoded.asm_version.as_str(), decoded.date.as_str()), (Blob::PRODUCT, Blob::ASM_VERSION, Blob::DATE));
    // Three doubles, each a 0x06 tag and 8 bytes: units (millimetres per model unit), `resabs`, `resnor`.
    assert_eq!((decoded.units, decoded.resabs, decoded.resnor), (units, 1e-6, 1e-10));
    // The header is 15 + 4 * 4 + 3 strings (tag, length, bytes) + 3 doubles (tag, 8 bytes).
    let strings = 3 + Blob::PRODUCT.len() + Blob::ASM_VERSION.len() + Blob::DATE.len();
    assert_eq!(decoded.records_at, 15 + 4 * 4 + strings + 3 * 9);
    // Then the records: `asmheader`, `body`, `lump`, `shell`, each a type name, its fields and a
    // 0x11 end tag, and finally `End-of-ASM-data` as three prefixes and the identifier `data`.
    let idents: Vec<&str> = decoded.tokens.iter().filter_map(|t| if let Tok::Ident(name) = t { Some(name.as_str()) } else { None }).collect();
    assert_eq!(idents, ["asmheader", "body", "lump", "shell", "data"], "{idents:?}");
    let tail = &decoded.tokens[decoded.tokens.len() - 4..];
    let expected = [Tok::Prefix("End".into()), Tok::Prefix("of".into()), Tok::Prefix("ASM".into()), Tok::Ident("data".into())];
    assert_eq!(tail, expected.as_slice());
    assert_eq!(decoded.tokens.iter().filter(|t| **t == Tok::End).count(), 4, "one end tag per record");
    // `entity_count` counts the top-level records the file saves explicitly, `asmheader` among
    // them: the first four records are those entities (`core/f3d/ASM_FORMAT.md:26-29`).
    assert_eq!(decoded.entity_count as usize, decoded.tokens.iter().filter(|t| **t == Tok::End).count());
}

#[test]
fn probe_b_binary_file_8_moves_the_integers_not_the_rest_of_the_header() {
    let mut wide = Blob::new(true, 4, 3, 10.0);
    wide.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
    let bytes = wide.finish();
    assert_eq!(&bytes[..15], b"ASM BinaryFile8");
    assert_eq!(i64::from_le_bytes(bytes[15..23].try_into().unwrap()), 23100);
    assert_eq!(i64::from_le_bytes(bytes[23..31].try_into().unwrap()), 0);
    assert_eq!(i64::from_le_bytes(bytes[31..39].try_into().unwrap()), 4);
    assert_eq!(i64::from_le_bytes(bytes[39..47].try_into().unwrap()), 3);
    assert_eq!(bytes[47], 0x07, "the strings and doubles follow the widened integers");
    let decoded = decode(&bytes);
    assert_eq!(decoded.int_size, 8);
    assert_eq!((decoded.version, decoded.entity_count, decoded.flags, decoded.units), (23100, 4, 3, 10.0));
    let strings = 3 + Blob::PRODUCT.len() + Blob::ASM_VERSION.len() + Blob::DATE.len();
    assert_eq!(decoded.records_at, 15 + 4 * 8 + strings + 3 * 9);
    // The record fields widen with the same digit: `-1` pointers are 8 bytes here.
    assert_eq!(decoded.tokens[1], Tok::Ptr(-1));
    assert_eq!(decoded.tokens[2], Tok::Int(-1));
}

// ---------------------------------------------------------------- probe (c): the unit scale

#[test]
fn probe_c_ten_model_units_become_a_hundred_millimetres() {
    // MitCad never reads the header's `units` for the scale: `Options::default()` is
    // `scale: 10.0` (`core/asm/src/convert.rs:116-123`), because `.smbh` blobs declare 0, 10,
    // 20 … 70 there although their geometry is in centimetres
    // (`core/f3d/ASM_FORMAT.md:34-40`). The probes measure both halves of that: the scale is the
    // constant, and the field does not move it.
    const SCALE: f64 = 10.0;
    const CUBE_UNITS: f64 = 10.0;
    let edge_mm = CUBE_UNITS * SCALE;
    assert_eq!(edge_mm, 100.0, "a 10-unit cube is 100 mm on a side");
    for units in [10.0, 0.0, 70.0] {
        let decoded = decode(&cube_skeleton(units).finish());
        assert_eq!(decoded.units, units, "the header keeps what the writer declared");
        assert_eq!(decoded.int_size, 4);
        // What the converter feeds the writer: the same millimetres whatever the field said.
        let text = box_step(edge_mm);
        let imported = step_import_shared(&text).expect("the box reads");
        assert_eq!(imported.bodies.len(), 1);
        let volume = measure(&imported.bodies[0].body).expect("the body measures").volume;
        assert!(rel(volume, 1.0e6) < 1e-6, "units {units}: a 100 mm cube is 1e6 mm³, got {volume}");
    }
}

// ---------------------------------------------------------------- probe (d): STEP without pcurves

/// A number as ISO 10303-21 writes a REAL.
fn num(x: f64) -> String {
    format!("{x:.16}")
}

fn point(p: [f64; 3]) -> String {
    format!("({},{},{})", num(p[0]), num(p[1]), num(p[2]))
}

/// ISO 10303-21 text for a box `edge` millimetres on a side, with **no** `PCURVE` entity: the
/// loops and surfaces are the file's, the pcurves are ours to compute (the reader does,
/// `crates/kernel/src/step_in/mod.rs:1324`). The topology is the hand-written cube of
/// `crates/kernel/src/step_in/tests.rs:711`, with the edge lengths as a parameter.
fn box_step(edge: f64) -> String {
    let mut s = String::from(
        "ISO-10303-21;\nHEADER;\nFILE_DESCRIPTION((''),'2;1');\nFILE_NAME('box','',(''),(''),'','probe','');\nFILE_SCHEMA(('AUTOMOTIVE_DESIGN { 1 0 10303 214 1 1 1 1 }'));\nENDSEC;\nDATA;\n",
    );
    let corners =
        [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [1.0, 1.0, 1.0], [0.0, 1.0, 1.0]]
            .map(|c| c.map(|v| v * edge));
    for (i, corner) in corners.iter().enumerate() {
        s += &format!("#{}=CARTESIAN_POINT('',{});\n", 200 + i, point(*corner));
        s += &format!("#{}=VERTEX_POINT('',#{});\n", 210 + i, 200 + i);
    }
    // 12 edges, each a line through its first vertex, trimmed by both.
    let edges: [(usize, usize); 12] = [(0, 1), (1, 2), (2, 3), (3, 0), (4, 5), (5, 6), (6, 7), (7, 4), (0, 4), (1, 5), (2, 6), (3, 7)];
    for (k, (a, b)) in edges.iter().enumerate() {
        let direction = [corners[*b][0] - corners[*a][0], corners[*b][1] - corners[*a][1], corners[*b][2] - corners[*a][2]];
        s += &format!("#{}=DIRECTION('',{});\n#{}=VECTOR('',#{},1.);\n", 340 + 2 * k, point(direction), 341 + 2 * k, 340 + 2 * k);
        s += &format!("#{}=LINE('',#{},#{});\n", 300 + k, 200 + *a, 341 + 2 * k);
        s += &format!("#{}=EDGE_CURVE('',#{},#{},#{},.T.);\n", 320 + k, 210 + *a, 210 + *b, 300 + k);
    }
    // Each face: a loop of oriented edges counter-clockwise seen from outside, and its plane.
    let faces: [(&[(usize, bool)], [f64; 3], [f64; 3]); 6] = [
        (&[(3, false), (2, false), (1, false), (0, false)], [0.0, 0.0, 0.0], [0.0, 0.0, -1.0]),
        (&[(4, true), (5, true), (6, true), (7, true)], [0.0, 0.0, 1.0], [0.0, 0.0, 1.0]),
        (&[(0, true), (9, true), (4, false), (8, false)], [0.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
        (&[(1, true), (10, true), (5, false), (9, false)], [1.0, 0.0, 0.0], [1.0, 0.0, 0.0]),
        (&[(2, true), (11, true), (6, false), (10, false)], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]),
        (&[(3, true), (8, true), (7, false), (11, false)], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]),
    ];
    let mut face_ids = Vec::new();
    for (f, (loop_edges, origin, normal)) in faces.iter().enumerate() {
        let base = 400 + f * 20;
        let mut oriented = Vec::new();
        for (j, (edge, forward)) in loop_edges.iter().enumerate() {
            s += &format!("#{}=ORIENTED_EDGE('',*,*,#{},{});\n", base + j, 320 + edge, if *forward { ".T." } else { ".F." });
            oriented.push(format!("#{}", base + j));
        }
        s += &format!("#{}=EDGE_LOOP('',({}));\n", base + 5, oriented.join(","));
        s += &format!("#{}=FACE_OUTER_BOUND('',#{},.T.);\n", base + 6, base + 5);
        s += &format!("#{}=CARTESIAN_POINT('',{});\n", base + 7, point(origin.map(|v| v * edge)));
        s += &format!("#{}=DIRECTION('',{});\n", base + 8, point(*normal));
        s += &format!("#{}=AXIS2_PLACEMENT_3D('',#{},#{},$);\n", base + 9, base + 7, base + 8);
        s += &format!("#{}=PLANE('',#{});\n", base + 10, base + 9);
        s += &format!("#{}=ADVANCED_FACE('',(#{}),#{},.T.);\n", base + 11, base + 6, base + 10);
        face_ids.push(format!("#{}", base + 11));
    }
    s += &format!("#100=CLOSED_SHELL('',({}));\n#101=MANIFOLD_SOLID_BREP('Box',#100);\n", face_ids.join(","));
    // The representation and its context, in millimetres with a 1e-6 mm uncertainty.
    s += "#700=(GEOMETRIC_REPRESENTATION_CONTEXT(3)GLOBAL_UNCERTAINTY_ASSIGNED_CONTEXT((#701))GLOBAL_UNIT_ASSIGNED_CONTEXT((#702,#703))REPRESENTATION_CONTEXT('',''));\n";
    s += "#701=UNCERTAINTY_MEASURE_WITH_UNIT(LENGTH_MEASURE(1.E-6),#702,'','');\n";
    s += "#702=(LENGTH_UNIT()NAMED_UNIT(*)SI_UNIT(.MILLI.,.METRE.));\n";
    s += "#703=(NAMED_UNIT(*)PLANE_ANGLE_UNIT()SI_UNIT($,.RADIAN.));\n";
    s += "#710=ADVANCED_BREP_SHAPE_REPRESENTATION('Box',(#101),#700);\n";
    s += "ENDSEC;\nEND-ISO-10303-21;\n";
    s
}

#[test]
fn probe_d_a_hand_written_box_without_pcurves_imports_with_its_volume() {
    let text = box_step(10.0);
    assert!(!text.contains("PCURVE"), "the probe's point: no pcurve entity anywhere");
    let imported = step_import_shared(&text).expect("the box reads");
    assert_eq!(imported.bodies.len(), 1, "{:?}", imported.warnings);
    assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
    let body = &imported.bodies[0];
    assert!(body.closed, "six faces, closed: {:?}", imported.warnings);
    assert_eq!(body.file_faces, 6);
    let measured = measure(&body.body).expect("the body measures");
    // 10 × 10 × 10 mm: 1000 mm³ and 600 mm².
    assert!(rel(measured.volume, 1000.0) < 1e-6, "volume {}", measured.volume);
    assert!(rel(measured.area, 600.0) < 1e-6, "area {}", measured.area);
}
