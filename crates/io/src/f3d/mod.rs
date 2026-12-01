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
//! The readers are adapted from MitCad's MIT-licensed `core/asm`, `core/f3d-decode` and
//! `core/f3d-design` (see `ATTRIBUTION.md`).

pub mod asm;
pub mod brep;
pub mod container;
pub mod convert;
pub mod design;
pub mod history_states;
pub mod ids;
pub mod rebuild;
pub mod step_out;
pub mod timeline;
pub mod timeline_report;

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
    /// The design's light bulb for this body is off ([`design`]).
    pub hidden: bool,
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
    ///
    /// The import writes its text through [`F3dBodies::named_hidden`], which carries the design's
    /// light bulb too; this is the pairs-only form.
    #[allow(dead_code)]
    pub fn named(&self) -> Vec<(&str, &Body)> {
        self.bodies.iter().map(|b| (b.name.as_str(), &b.body)).collect()
    }

    /// The bodies as `(name, geometry, hidden)`, for
    /// [`step_out::bodies_to_step_with_hidden`].
    pub fn named_hidden(&self) -> Vec<(&str, &Body, bool)> {
        self.bodies.iter().map(|b| (b.name.as_str(), &b.body, b.hidden)).collect()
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

    // What the design says about its bodies, read once: which body blobs are its model bodies,
    // and among those which body is hidden, which it took out.
    let mut visibility = design::read(&doc, file);
    let model = visibility.model().clone();
    let options = Options::default();
    let mut bodies = Vec::new();
    let mut seen = 0usize;
    // Blobs the design's body maps do not select, and bodies of the blobs they select that they do
    // not name: neither is a body of the design, and neither is read.
    let (mut skipped_blobs, mut unselected) = (0usize, 0usize);
    // How many bodies the design removed (not imported), hides, and says anything about.
    let (mut removed, mut hidden, mut known) = (0usize, 0usize, 0usize);
    for blob in doc.body_blobs() {
        if !model.selects(blob.entry) {
            skipped_blobs += 1;
            continue;
        }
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
        let flags = visibility.for_blob(blob.entry, &parsed);
        removed += flags.removed();
        let (converted, blob_unselected) = blob_bodies(&parsed, blob.history, blob.entry, file, &options, &flags, &mut warnings);
        unselected += blob_unselected;
        if converted.is_empty() {
            // A blob whose every selected body the design took out, or selects none of, is not a
            // blob without a body: the design already says why.
            if flags.removed() == 0 && flags.selection().is_none_or(|selected| !selected.is_empty()) {
                warnings.push(format!("{file}: {}: no solid body in this blob", blob.entry));
            }
            continue;
        }
        for ConvertedBody { record, body, issues, skipped_faces, unknown_edges, degenerate_edges, stored_blends, .. } in converted {
            seen += 1;
            let body_flags = flags.of(record);
            if body_flags.known() {
                known += 1;
            }
            let is_hidden = body_flags.hidden.unwrap_or(false);
            if is_hidden {
                hidden += 1;
            }
            let mut body_warnings = issues;
            body_warnings.extend(geometry_warnings(skipped_faces, unknown_edges, degenerate_edges));
            body_warnings.extend(
                stored_blends.iter().map(|blend| format!("a blend face is the file's stored approximation, accurate to {:.4} mm", blend.fit_mm)),
            );
            let fallback = format!("Body {seen}");
            bodies.push(F3dBody { name: name.clone().unwrap_or(fallback), body, hidden: is_hidden, warnings: body_warnings });
        }
    }
    // What the body maps kept out, in one line: the whole blobs they do not select and the bodies
    // of the blobs they do select that they do not name.
    if let design::ModelSet::Selected(blobs) = &model {
        let absent: Vec<&str> = blobs
            .iter()
            .map(|blob| blob.blob.as_str())
            .filter(|name| !doc.body_blobs().any(|blob| blob.entry.rsplit('/').next() == Some(name)))
            .collect();
        if !absent.is_empty() {
            warnings.push(format!("{file}: the design's body maps name {absent:?}, which this file does not hold"));
        }
    }
    if !matches!(model, design::ModelSet::Empty) && (skipped_blobs > 0 || unselected > 0) {
        warnings.push(format!(
            "{file}: the design's body maps select the model bodies; {skipped_blobs} blob(s) and {unselected} body(s) they do not select are not imported"
        ));
    }
    // What the design said, where it did not say it for every body: a body it does not name is
    // imported shown, never hidden on a guess.
    if removed > 0 {
        warnings.push(format!("{removed} body(s) the design removed are not imported"));
    }
    if hidden > 0 {
        warnings.push(format!("{hidden} body(s) are hidden in the design"));
    }
    if known < bodies.len() && visibility.stats.body_records > 0 {
        warnings.push(format!("visibility is known for {known} of {} bodies; the others are imported shown", bodies.len()));
    }
    warnings.extend(std::mem::take(&mut visibility.warnings));
    if bodies.is_empty() {
        return Err(format!(
            "there are no solid bodies in this Fusion 360 file{}{}",
            if warnings.is_empty() { "" } else { ": " },
            warnings.join("; ")
        ));
    }
    Ok(F3dBodies { bodies, warnings, system })
}

/// The bodies one body blob contributes, with what was left out of them in `warnings`, and how
/// many of the blob's bodies the design's body maps do not select.
///
/// A plain `.smb` blob holds the saved state of each body, one record each
/// ([`convert::convert_file`]). A `.smbh` blob holds the bodies as the store
/// kept them *and* the operations that changed them, so only the state the
/// design ended in is a body of the design: the current state's bodies, which
/// [`history_states::body_sets`] tells without converting every state whole.
/// The bodies that only the older states hold are named in `warnings`, never
/// imported silently.
///
/// `flags` is what the design says about the blob's bodies ([`design::BlobFlags`]): a body its body
/// maps do not select is not a body of the design, and a body it took out of the design is not
/// imported, whichever kind of blob holds it. The selection is applied to the state the history
/// blob ended in, since that is the design's model; the removal and the light bulb apply after it,
/// to the bodies the design selected.
fn blob_bodies(
    parsed: &asm::file::AsmFile,
    history: bool,
    entry: &str,
    file: &str,
    options: &Options,
    flags: &design::BlobFlags,
    warnings: &mut Vec<String>,
) -> (Vec<ConvertedBody>, usize) {
    let records = convert::body_records(parsed);
    // Every body record of the blob, in save order: what a selection names and what a blob without
    // history holds.
    let all: Vec<usize> = records.iter().map(|(record, _)| *record).collect();
    if !history {
        return selected_bodies(parsed, options, flags, &all, None);
    }
    let history = match asm::history::History::parse(parsed) {
        Ok(Some(history)) => history,
        Ok(None) => {
            warnings
                .push(format!("{file}: {entry}: the blob is named as carrying a history but has none, so every body record it holds is imported"));
            return selected_bodies(parsed, options, flags, &all, None);
        }
        Err(e) => {
            warnings.push(format!("{file}: {entry}: the history is not readable ({e}), so every body record the blob holds is imported"));
            return selected_bodies(parsed, options, flags, &all, None);
        }
    };
    // A history blob partitions on its top-level bodies; the bodies a state does not hold are its
    // older states' and are not imported.
    let top: Vec<usize> = records.iter().filter(|(_, top)| *top).map(|(record, _)| *record).collect();
    let BodySets { bodies: distinct, newest_first, .. } = history_states::body_sets(parsed, &history, &top, options, None);
    let Some((_, newest)) = newest_first.first() else {
        return (Vec::new(), 0);
    };
    let older_only = distinct.len().saturating_sub(newest.len());
    if older_only > 0 {
        warnings.push(format!(
            "{file}: {entry}: {older_only} body(s) hold only this blob's older history states and are not imported; only the state the design ended in is"
        ));
    }
    // The state the design ended in, and no other: the selection and the design's removal apply to
    // it, not to the states before it.
    let state: Vec<usize> = newest.iter().filter_map(|&d| distinct.get(d)).map(|at| at.record).collect();
    let view = history.view(0);
    selected_bodies(parsed, options, flags, &state, Some(&view))
}

/// The bodies of `records` the design selected, converted: the records its body maps name, or every
/// record where it names no map, less the bodies it took out of the design. `unselected` is how many
/// of `records` the maps do not name — bodies of the blob that are not bodies of the design.
fn selected_bodies(
    parsed: &asm::file::AsmFile,
    options: &Options,
    flags: &design::BlobFlags,
    records: &[usize],
    view: Option<&ids::View>,
) -> (Vec<ConvertedBody>, usize) {
    let chosen: Vec<usize> = match flags.selection() {
        None => records.to_vec(),
        Some(selected) => records.iter().copied().filter(|record| selected.contains(record)).collect(),
    };
    let unselected = records.len().saturating_sub(chosen.len());
    let bodies = chosen
        .into_iter()
        .filter(|record| flags.of(*record).removed != Some(true))
        .map(|record| convert::convert_body_at(parsed, record, options, view))
        .collect();
    (bodies, unselected)
}

/// The file restated as STEP text our reader accepts, with what was left out.
///
/// A body the design hides becomes one of the file's `Hidden` layer, so our STEP reader brings it
/// in hidden, as the design shows it.
pub fn f3d_to_step(bytes: &[u8], file: &str) -> Result<(String, Vec<String>), String> {
    let read = f3d_bodies(bytes, file)?;
    let title = file.rsplit('/').next().unwrap_or(file);
    let named = read.named_hidden();
    let bodies: Vec<(&str, &Body)> = named.iter().map(|(name, body, _)| (*name, *body)).collect();
    let hidden: Vec<bool> = named.iter().map(|(_, _, hidden)| *hidden).collect();
    let (text, omitted) = step_out::bodies_to_step_with_hidden(&bodies, &hidden, title)?;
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
