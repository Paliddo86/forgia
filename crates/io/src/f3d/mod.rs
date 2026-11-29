// SPDX-License-Identifier: MIT
//! Fusion 360 `.f3d` and `.f3z` files, as bodies for our own kernel.
//!
//! A `.f3d` file is a zip container. The bodies inside it are ASM binary B-rep
//! blobs (`BREP.<guid>.smb`, and `.smbh` when the file carries a history). This
//! module reads the container ([`container`]), parses the blobs ([`asm`]),
//! converts them into an exact neutral B-rep in millimetres ([`brep`],
//! [`convert`]) and restates that B-rep as ISO 10303-21 text ([`step_out`]),
//! which [`crate::step_import_feature_named`] then reads like any STEP file.
//!
//! The text route is deliberate: our STEP reader computes a face's pcurves from
//! its three-dimensional edges, so the writer emits none, and the geometry
//! reaches the kernel through one path that is already tested.
//!
//! What the format cannot express is **left out, never faked**: a face on a
//! surface with no exact STEP entity is omitted and named in the warnings, so a
//! body whose blend or offset face is dropped arrives open and says so.
//!
//! The readers are adapted from MitCad's MIT-licensed `core/asm` and
//! `core/f3d-file` (see `ATTRIBUTION.md`).

pub mod asm;
pub mod brep;
pub mod container;
pub mod convert;
pub mod history_states;
pub mod ids;
pub mod step_out;

#[cfg(test)]
#[path = "../f3d_tests.rs"]
mod tests;

use std::fmt::Write as _;

use brep::Body;
use convert::{ConvertedBody, Options};
use history_states::BodySets;

/// Largest `.f3d` file we read, as a byte count. The same ceiling the STEP path
/// takes ([`crate::limits`]).
const MAX_BYTES: u64 = 512 * 1024 * 1024;

/// Is this a Fusion 360 file name (`.f3d` or `.f3z`, any case)?
pub fn is_f3d_path(file: &str) -> bool {
    // A name without a dot has no extension: `f3d` is not `something.f3d`.
    let Some((_, ext)) = file.rsplit_once('.') else { return false };
    ext.eq_ignore_ascii_case("f3d") || ext.eq_ignore_ascii_case("f3z")
}

/// One body read from the file.
#[derive(Debug)]
pub struct F3dBody {
    /// The name the file gives it where the container carries one, else
    /// `Body <n>`.
    pub name: String,
    /// Exact geometry in millimetres, never a mesh.
    pub body: Body,
    /// What could not be brought over for this body, one line each.
    pub warnings: Vec<String>,
}

/// Everything the file gave up, before it becomes STEP text.
#[derive(Debug)]
pub struct F3dBodies {
    pub bodies: Vec<F3dBody>,
    /// What could not be brought over at all: unreadable entries, bodies with
    /// no geometry, and every face or edge the conversion left out.
    pub warnings: Vec<String>,
    /// The program the file names, where `Properties.dat` says.
    pub system: Option<String>,
}

impl F3dBodies {
    /// The bodies as `(name, geometry)` pairs, for [`step_out::bodies_to_step`].
    pub fn named(&self) -> Vec<(&str, &Body)> {
        self.bodies.iter().map(|b| (b.name.as_str(), &b.body)).collect()
    }
}

/// Read a `.f3d` or `.f3z` file into its bodies, with everything left out.
///
/// Nothing is read from disk: the bytes are the whole input, so this is the
/// same code on native and on the web.
pub fn f3d_bodies(bytes: &[u8], file: &str) -> Result<F3dBodies, String> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("the file is larger than the {} MiB we read", MAX_BYTES / (1024 * 1024)));
    }
    let mut warnings = Vec::new();
    let doc = container::open(bytes).map_err(|e| format!("this is not a readable Fusion 360 file: {e}"))?;
    let system = doc.properties().map(producer_of).filter(|s| !s.is_empty());
    if let Some(root) = doc.root_document() {
        // A `.f3z` package holds its design in a nested `.f3d`; the rest of the
        // package is referenced data we are not importing yet.
        warnings.push(format!("the design comes from {root} inside the package; other documents are not imported"));
    }
    let names = doc.blob_references();

    let options = Options::default();
    let mut bodies = Vec::new();
    let mut seen = 0usize;
    for blob in doc.body_blobs() {
        let name = names
            .iter()
            .find(|reference| reference.blob.ends_with(blob.guid))
            .and_then(|reference| reference.context.last().cloned())
            .filter(|n| !n.trim().is_empty());
        let parsed = match asm::file::AsmFile::parse(blob.bytes) {
            Ok(parsed) => parsed,
            Err(e) => {
                warnings.push(format!("{file}: {}: the body data is not readable ({e})", blob.entry));
                continue;
            }
        };
        let converted = blob_bodies(&parsed, blob.history, blob.entry, file, &options, &mut warnings);
        if converted.is_empty() {
            warnings.push(format!("{file}: {}: no solid body in this blob", blob.entry));
            continue;
        }
        for ConvertedBody { body, issues, skipped_faces, unknown_edges, degenerate_edges, stored_blends, .. } in converted {
            seen += 1;
            let mut body_warnings = issues;
            body_warnings.extend(geometry_warnings(skipped_faces, unknown_edges, degenerate_edges));
            body_warnings.extend(
                stored_blends.iter().map(|blend| format!("a blend face is the file's stored approximation, accurate to {:.4} mm", blend.fit_mm)),
            );
            let fallback = format!("Body {seen}");
            bodies.push(F3dBody { name: name.clone().unwrap_or(fallback), body, warnings: body_warnings });
        }
    }
    if bodies.is_empty() {
        return Err(format!(
            "there are no solid bodies in this Fusion 360 file{}{}",
            if warnings.is_empty() { "" } else { ": " },
            warnings.join("; ")
        ));
    }
    Ok(F3dBodies { bodies, warnings, system })
}

/// The bodies one body blob contributes, with what was left out of them in `warnings`.
///
/// A plain `.smb` blob holds the saved state of each body, one record each
/// ([`convert::convert_file`]). A `.smbh` blob holds the bodies as the store
/// kept them *and* the operations that changed them, so only the state the
/// design ended in is a body of the design: the current state's bodies, which
/// [`history_states::body_sets`] tells without converting every state whole.
/// The bodies that only the older states hold are named in `warnings`, never
/// imported silently.
fn blob_bodies(
    parsed: &asm::file::AsmFile,
    history: bool,
    entry: &str,
    file: &str,
    options: &Options,
    warnings: &mut Vec<String>,
) -> Vec<ConvertedBody> {
    if !history {
        return convert::convert_file(parsed, options);
    }
    let history = match asm::history::History::parse(parsed) {
        Ok(Some(history)) => history,
        Ok(None) => {
            warnings
                .push(format!("{file}: {entry}: the blob is named as carrying a history but has none, so every body record it holds is imported"));
            return convert::convert_file(parsed, options);
        }
        Err(e) => {
            warnings.push(format!("{file}: {entry}: the history is not readable ({e}), so every body record the blob holds is imported"));
            return convert::convert_file(parsed, options);
        }
    };
    let records: Vec<usize> = convert::body_records(parsed).into_iter().filter(|(_, top)| *top).map(|(record, _)| record).collect();
    let BodySets { bodies: distinct, newest_first, .. } = history_states::body_sets(parsed, &history, &records, options, None);
    let Some((_, newest)) = newest_first.first() else {
        return Vec::new();
    };
    let older_only = distinct.len().saturating_sub(newest.len());
    if older_only > 0 {
        warnings.push(format!(
            "{file}: {entry}: {older_only} body(s) hold only this blob's older history states and are not imported; only the state the design ended in is"
        ));
    }
    // The current state: no operation undone, so the view has nothing to say.
    let view = history.view(0);
    newest.iter().filter_map(|&d| distinct.get(d)).map(|at| convert::convert_body_at(parsed, at.record, options, Some(&view))).collect()
}

/// The file restated as STEP text our reader accepts, with what was left out.
pub fn f3d_to_step(bytes: &[u8], file: &str) -> Result<(String, Vec<String>), String> {
    let read = f3d_bodies(bytes, file)?;
    let title = file.rsplit('/').next().unwrap_or(file);
    let (text, omitted) = step_out::bodies_to_step(&read.named(), title)?;
    let mut warnings = Vec::new();
    if let Some(name) = &read.system {
        warnings.push(format!("read from {file}, written by {name}"));
    }
    warnings.extend(read.warnings);
    for body in &read.bodies {
        warnings.extend(body.warnings.iter().map(|w| format!("{}: {w}", body.name)));
    }
    warnings.extend(omitted);
    if warnings.is_empty() {
        return Ok((text, warnings));
    }
    let mut summary = String::new();
    let _ = writeln!(summary, "the file was imported with what follows left out:");
    for warning in &warnings {
        let _ = writeln!(summary, "- {warning}");
    }
    Ok((text, vec![summary]))
}

/// The program a `Properties.dat` payload names, where it says one.
fn producer_of(properties: &str) -> String {
    // The payload is a JSON object with the producing program among its
    // strings; the exact key varies between file versions.
    for key in ["product", "productName", "application", "producer", "ProductName"] {
        let needle = format!("\"{key}\"");
        let Some(at) = properties.find(&needle) else { continue };
        let rest = &properties[at + needle.len()..];
        let Some(colon) = rest.find(':') else { continue };
        let value = rest[colon + 1..].trim_start();
        let Some(value) = value.strip_prefix('"') else { continue };
        let Some(end) = value.find('"') else { continue };
        return value[..end].to_string();
    }
    "Fusion 360".to_string()
}

/// What was left out of a body because the format or the converter could not
/// express it, counted the way the converter counts.
fn geometry_warnings(skipped_faces: usize, unknown_edges: usize, degenerate_edges: usize) -> Vec<String> {
    let mut warnings = Vec::new();
    if skipped_faces > 0 {
        warnings.push(format!(
            "{skipped_faces} face(s) are on a surface this import cannot express exactly, so they are left out and the body is open there"
        ));
    }
    if unknown_edges > 0 {
        warnings.push(format!("{unknown_edges} edge(s) are on a curve this import cannot express exactly, so they are left out"));
    }
    if degenerate_edges > 0 {
        warnings.push(format!("{degenerate_edges} edge(s) are degenerate (a cone apex or a sphere pole) and carry no curve, so they are left out"));
    }
    warnings
}
