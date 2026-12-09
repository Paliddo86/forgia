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
pub mod bindings;
pub mod brep;
pub mod container;
pub mod convert;
pub mod design;
pub mod history_states;
pub mod ids;
pub mod import;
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

/// The file's own name, with no folder: what the STEP header carries as the title.
///
/// The platform's own path rules give the name (`\` separates on Windows, `/` elsewhere); a
/// path another platform wrote is cut at both, so the same file is named the same on every
/// platform. An empty path, or one that names no component, is its own name.
pub(crate) fn file_name(file: &str) -> &str {
    match std::path::Path::new(file).file_name().and_then(std::ffi::OsStr::to_str) {
        Some(name) => name.rsplit(['/', '\\']).next().unwrap_or(name),
        None => file,
    }
}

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
/// many of the blob's bodies the design's body maps do not select: the state the design ended in
/// ([`blob_state_bodies`] asked for the newest state).
fn blob_bodies(
    parsed: &asm::file::AsmFile,
    history: bool,
    entry: &str,
    file: &str,
    options: &Options,
    flags: &design::BlobFlags,
    warnings: &mut Vec<String>,
) -> (Vec<ConvertedBody>, usize) {
    blob_state_bodies(parsed, history, entry, file, options, flags, 0, warnings)
}

/// [`blob_bodies`] at one history state: the state the design ended in for `rank` zero, the state
/// before it for one, and so on back.
///
/// A plain `.smb` blob holds the saved state of each body, one record each
/// ([`convert::convert_file`]). A `.smbh` blob holds the bodies as the store
/// kept them *and* the operations that changed them, so only the state the
/// design ended in is a body of the design: the current state's bodies, which
/// [`history_states::body_sets`] tells without converting every state whole.
/// The bodies that only the older states hold are named in `warnings`, never
/// imported silently. A blob without a history holds one state and no older one.
///
/// `flags` is what the design says about the blob's bodies ([`design::BlobFlags`]): a body its body
/// maps do not select is not a body of the design, and a body it took out of the design is not
/// imported, whichever kind of blob holds it. The selection is applied to the state asked for; the
/// removal and the light bulb apply after it, to the bodies the design selected.
fn blob_state_bodies(
    parsed: &asm::file::AsmFile,
    history: bool,
    entry: &str,
    file: &str,
    options: &Options,
    flags: &design::BlobFlags,
    rank: usize,
    warnings: &mut Vec<String>,
) -> (Vec<ConvertedBody>, usize) {
    let records = convert::body_records(parsed);
    // Every body record of the blob, in save order: what a selection names and what a blob without
    // history holds.
    let all: Vec<usize> = records.iter().map(|(record, _)| *record).collect();
    if !history {
        // The one state a blob without a history holds is the newest there is.
        if rank > 0 {
            return (Vec::new(), 0);
        }
        return selected_bodies(parsed, options, flags, &all, None);
    }
    let history = match asm::history::History::parse(parsed) {
        Ok(Some(history)) => history,
        // What the blob's own history did not give is a state of the newest one only.
        Ok(None) if rank > 0 => return (Vec::new(), 0),
        Err(_) if rank > 0 => return (Vec::new(), 0),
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
    let BodySets { bodies: distinct, newest_first, ops, .. } = history_states::body_sets(parsed, &history, &top, options, None);
    let Some((_, newest)) = newest_first.get(rank) else {
        return (Vec::new(), 0);
    };
    // (Only the design's own state loses bodies to the ones before it.)
    let older_only = if rank == 0 { distinct.len().saturating_sub(newest.len()) } else { 0 };
    if older_only > 0 {
        warnings.push(format!(
            "{file}: {entry}: {older_only} body(s) hold only this blob's older history states and are not imported; only the state the design ended in is"
        ));
    }
    // The state's own index into the history: the newest state is the first, and an older one is
    // the operation whose bodies it is. The state's rank among the distinct sets is not that index,
    // because a state whose bodies repeat the state after it's is no set of its own; and a state
    // whose operation the history does not number has no view to read.
    let k = if rank == 0 {
        0
    } else {
        let Some(k) = ops.iter().position(|(_, set)| *set == rank) else {
            return (Vec::new(), 0);
        };
        k
    };
    // The state asked for, and no other: the selection and the design's removal apply to it, not to
    // the states before or after it.
    let state: Vec<usize> = newest.iter().filter_map(|&d| distinct.get(d)).map(|at| at.record).collect();
    let view = history.view(k);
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

/// The bodies the design's one history blob held at the `base_feature` its timeline starts from.
///
/// A design that starts from a body it did not build states that body as a `base_feature` with no
/// construction recipe, and the neutral model then holds only the state the design ended in. The
/// body the feature starts from is the blob's **older** history state, which is read here
/// ([`blob_state_bodies`] asked for the state before the newest). This opens the file a second time
/// and walks the blob's history again; only a file whose timeline starts from a base feature pays
/// for it, and the read is capped like every other.
///
/// `Ok(None)` where the file is not that shape, because nothing here guesses: not one body blob
/// among those the design's body maps select, and it carrying a history; not exactly two states of
/// the same bodies (two and no more, so the state before the design's own is the one the feature
/// made); every body the design took out; a body with no geometry. A doubt is never an error and
/// never a truncated import: the caller leaves the feature unsupported and says which of these it
/// found no. A file past a cap is named with the count and the feature keeps no definition: nothing
/// is truncated.
///
/// The bodies are the state's own and carry no hidden flag: the feature's STEP text writes them
/// visible.
pub(crate) fn f3d_base_feature_state_bodies(bytes: &[u8], file: &str) -> Result<Option<Vec<ConvertedBody>>, String> {
    if bytes.len() as u64 > MAX_BYTES {
        return Err(format!("the file is larger than the {} MiB we read", MAX_BYTES / (1024 * 1024)));
    }
    let doc = container::open(bytes).map_err(|e| format!("this is not a readable Fusion 360 file: {e}"))?;
    let mut visibility = design::read(&doc, file);
    let model = visibility.model().clone();
    let options = Options::default();
    // One blob the design's body maps select, and it carries the history the body is a state of.
    let selected: Vec<container::BodyBlob<'_>> = doc.body_blobs().filter(|blob| model.selects(blob.entry)).collect();
    let [blob] = selected.as_slice() else { return Ok(None) };
    if !blob.history {
        return Ok(None);
    }
    let parsed = asm::file::AsmFile::parse(blob.bytes).map_err(|e| format!("{file}: {}: the body data is not readable ({e})", blob.entry))?;
    let Some(history) = asm::history::History::parse(&parsed).map_err(|e| format!("{file}: {}: the history is not readable ({e})", blob.entry))?
    else {
        return Ok(None);
    };
    let records = convert::body_records(&parsed);
    let top: Vec<usize> = records.iter().filter(|(_, top)| *top).map(|(record, _)| *record).collect();
    let sets = history_states::body_sets(&parsed, &history, &top, &options, None);
    // The body records each of the blob's states holds, in a form two states compare by: the same
    // bodies in the same number is what makes the older state the one the feature started from.
    fn state_records(sets: &BodySets, state: &[usize]) -> Vec<usize> {
        let mut records: Vec<usize> = state.iter().filter_map(|&distinct| sets.bodies.get(distinct)).map(|at| at.record).collect();
        records.sort_unstable();
        records
    }
    // The two states that hold bodies are the newest and the one before it; every state older
    // than the one the feature closed holds none. (An empty state in between is a body taken
    // away and made again, which is not the state this feature started from.)
    let [(_, newest), (_, older), rest @ ..] = sets.newest_first.as_slice() else { return Ok(None) };
    if newest.is_empty() || older.is_empty() || rest.iter().any(|(_, bodies)| !bodies.is_empty()) {
        return Ok(None);
    }
    let (newest, older) = (state_records(&sets, newest), state_records(&sets, older));
    if newest != older {
        return Ok(None);
    }
    let most = solidcraft_kernel::IMPORT_MAX_BODIES;
    if newest.len() > most {
        return Err(format!("{file}: {}: the state holds {} bodies, and an import reads at most {most}", blob.entry, newest.len()));
    }
    let flags = visibility.for_blob(blob.entry, &parsed);
    // A state read for its bodies says nothing the newest state's warnings did not: the call takes
    // none, and the reasons this feature keeps no definition are the ones above.
    let (bodies, unselected) = blob_state_bodies(&parsed, blob.history, blob.entry, file, &options, &flags, 1, &mut Vec::new());
    // A body of the state the design's own body map does not name: the state is not the one the
    // feature captured, and a subset of it is not a body to build a history on.
    if unselected > 0 {
        return Ok(None);
    }
    // Every body of the state taken out of the design, or a body with no geometry at all: the state
    // is not a body to build a history on.
    if bodies.is_empty() {
        return Ok(None);
    }
    if bodies.iter().any(|converted| converted.body.face_count() == 0) {
        return Ok(None);
    }
    Ok(Some(bodies))
}

/// The file restated as STEP text our reader accepts, with what was left out.
///
/// A body the design hides becomes one of the file's `Hidden` layer, so our STEP reader brings it
/// in hidden, as the design shows it.
pub fn f3d_to_step(bytes: &[u8], file: &str) -> Result<(String, Vec<String>), String> {
    let read = f3d_bodies(bytes, file)?;
    let title = file_name(file);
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
