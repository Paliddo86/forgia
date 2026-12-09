// SPDX-License-Identifier: MIT
// Adapted from MitCad core/f3d-file/src/container.rs (MIT), see ATTRIBUTION.md.
// Helpers of the port that the bodies-only import does not call yet: the history import
// (Step 2 of the plan) and the port's own tests use them.
#![allow(dead_code)]
//! The document inside the zip container of an `.f3d` file, trimmed to what a body import needs:
//! the ASM body blobs, the segments, the properties and the root document of an `.f3z` package.
//! Every other entry is classified and left alone.
//!
//! MitCad's own zip reader is not ported: [`crate::safe_zip`] reads the archive into memory once,
//! refusing path escapes, links and anything over the budgets in [`LIMITS`].

use crate::safe_zip::{self, Limits};

/// The budgets [`open`] reads an archive with: as many entries as a large assembly needs, and the
/// same byte ceiling the STEP path takes.
pub const LIMITS: Limits = Limits { max_entries: 20_000, max_entry_bytes: 268_435_456, max_total_bytes: 536_870_912 };

/// What an entry holds, judged by its path (MitCad container.rs:12-45). Only [`EntryKind::BodyBlob`],
/// [`EntryKind::SegmentStream`], [`EntryKind::Properties`] and [`EntryKind::NestedDocument`] are
/// read; the rest describe the file and stay unopened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    /// `Manifest.dat` of the document or of an asset folder, or an `.f3z` package's
    /// `Manifest.json`, which names its root document (MitCad :153, :159).
    Manifest,
    /// `Properties.dat`: a u32 length, then JSON (MitCad :292).
    Properties,
    /// `BulkStream.dat` / `MetaStream.dat` of a segment (MitCad :161).
    SegmentStream {
        segment: String,
        meta: bool,
    },
    /// ASM body blob `Breps.BlobParts/BREP.<guid>.smb`, `history` for `.smbh` (MitCad :166-172).
    BodyBlob {
        guid: String,
        history: bool,
    },
    /// `ProteinAssets.BlobParts`: a material or appearance.
    Material,
    Preview,
    /// `OGS.BlobFolder/OGS/DefaultScene/<name>`: display meshes and the scene (MitCad :175-181).
    DisplayMesh {
        name: String,
    },
    Image,
    DesignConfiguration,
    /// A document inside an `.f3z` package (MitCad :155).
    NestedDocument,
    Json,
    Other,
    /// `ParaMeshGeometry.BlobParts/ParaMeshGeometry.<uuid>.paramesh`: a mesh body's container.
    MeshGeometry,
}

/// Why an `.f3d`/`.f3z` was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The bytes are not an archive [`crate::safe_zip`] accepts, or one over [`LIMITS`].
    #[error("{0}")]
    Archive(String),
    /// An entry this reader needs does not hold what its format promises. It refuses rather than
    /// guesses, because a guessed property is a wrong answer nothing downstream can detect.
    #[error("`{entry}` is malformed: {reason}")]
    Malformed { entry: &'static str, reason: &'static str },
}

impl From<safe_zip::Error> for Error {
    fn from(error: safe_zip::Error) -> Error {
        Error::Archive(error.to_string())
    }
}

/// A segment: a folder holding `BulkStream.dat` and `MetaStream.dat`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    /// The asset folder holding the segment.
    pub asset: &'a str,
    /// The folder name: `Design1` (older files), `FusionDesignSegmentType1`, ...
    pub name: &'a str,
    /// The name without its trailing number: `Design`, `FusionDesignSegmentType`, ...
    pub kind: &'a str,
    pub bulk: Option<&'a str>,
    pub meta: Option<&'a str>,
}

impl Segment<'_> {
    /// The design segment holds the timeline.
    pub fn is_design(&self) -> bool {
        self.kind == "Design" || self.kind == "FusionDesignSegmentType"
    }
}

/// A body blob of the design, with its bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BodyBlob<'a> {
    /// The entry's path in the archive.
    pub entry: &'a str,
    pub guid: &'a str,
    /// `.smbh`: the blob carries ASM history.
    pub history: bool,
    pub bytes: &'a [u8],
}

/// Where a design stream names a blob (`BREP.<guid>.smb` in UTF-16).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlobRef<'a> {
    pub blob: &'a str,
    /// The nearest strings before the reference (newest last), without GUIDs and blob names.
    /// A component's `.smb`/`.smbh` pair follows the component's name, so the last one is usually
    /// the component (or a feature such as `CreateComponent`) — a heuristic until the design
    /// stream is decoded (MitCad :364-399, :89-101).
    pub context: Vec<String>,
}

/// An opened `.f3d` or `.f3z`, every entry already in memory.
#[derive(Debug)]
pub struct F3dFile {
    files: Vec<safe_zip::File>,
    /// Index of the root `Properties.dat` in `files`; [`open`] has already checked it.
    properties: Option<usize>,
}

/// The last part of an entry path.
fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// The asset folder of a nested entry (`FusionAssetName[Active]`, `Animation`), if any.
fn asset_of(path: &str) -> Option<&str> {
    path.split_once('/').map(|(asset, _)| asset)
}

/// The segment folder of `<asset>/<segment>/<stream>`.
fn segment_of(path: &str) -> Option<&str> {
    path.split('/').nth(1)
}

/// `BREP.<guid>.smb`/`.smbh`: the blob's GUID and whether it carries ASM history (MitCad :169-171).
fn blob_guid(file: &str) -> (&str, bool) {
    let stem = file.trim_end_matches(".smbh").trim_end_matches(".smb");
    (stem.strip_prefix("BREP.").unwrap_or(stem), file.ends_with(".smbh"))
}

/// What `name` is: its asset folder, if any, and its [`EntryKind`]. MitCad `classify` (:138-193)
/// with the line anchors kept.
pub fn classify(name: &str) -> (Option<String>, EntryKind) {
    if name.ends_with('/') {
        return (name.split('/').next().filter(|_| name.matches('/').count() > 1).map(String::from), EntryKind::Directory);
    }
    let parts: Vec<&str> = name.split('/').collect();
    let file = file_name(name);
    let asset = asset_of(name).map(String::from);
    let kind = if parts.len() == 1 {
        match file {
            // MitCad :153, :159 — an `.f3z` package's `Manifest.json` names its root document.
            "Manifest.dat" | "Manifest.json" => EntryKind::Manifest,
            "Properties.dat" => EntryKind::Properties,
            f if f.ends_with(".f3d") => EntryKind::NestedDocument, // :155
            f if f.ends_with(".json") => EntryKind::Json,
            _ => EntryKind::Other,
        }
    } else if parts.len() == 2 && file == "Manifest.dat" {
        EntryKind::Manifest
    } else if parts.len() == 3 && (file == "BulkStream.dat" || file == "MetaStream.dat") {
        // :161
        EntryKind::SegmentStream { segment: segment_of(name).unwrap_or_default().to_string(), meta: file == "MetaStream.dat" }
    } else if parts.contains(&"Breps.BlobParts") && (file.ends_with(".smb") || file.ends_with(".smbh")) {
        let (guid, history) = blob_guid(file); // :166-172
        EntryKind::BodyBlob { guid: guid.to_string(), history }
    } else if parts.contains(&"ProteinAssets.BlobParts") {
        EntryKind::Material
    } else if parts.contains(&"Previews") {
        EntryKind::Preview
    } else if parts.contains(&"OGS.BlobFolder") {
        EntryKind::DisplayMesh { name: file.to_string() } // :175-181
    } else if parts.contains(&"Images.BlobParts") {
        EntryKind::Image
    } else if parts.contains(&"DesignConfigurationTable.BlobParts") {
        EntryKind::DesignConfiguration
    } else if parts.contains(&"ParaMeshGeometry.BlobParts") && file.ends_with(".paramesh") {
        EntryKind::MeshGeometry
    } else if file.ends_with(".json") {
        EntryKind::Json
    } else {
        EntryKind::Other
    };
    (asset, kind)
}

/// The JSON of `Properties.dat`: a u32 little-endian length, then that many bytes of JSON
/// (MitCad :292-302). A length of zero is a file that carries no properties, not a malformed one
/// (real files have the four zero bytes); anything else short of its prefix is an error.
fn parse_properties(data: &[u8]) -> Result<Option<&str>, &'static str> {
    let prefix = data.get(..4).ok_or("shorter than its length prefix")?;
    let length = u32::from_le_bytes([prefix[0], prefix[1], prefix[2], prefix[3]]) as usize;
    let payload = data.get(4..).ok_or("shorter than its length prefix")?;
    let json = payload.get(..length).ok_or("fewer bytes than its length prefix claims")?;
    let text = std::str::from_utf8(json).map_err(|_| "not UTF-8")?;
    if text.is_empty() {
        return Ok(None);
    }
    Ok(Some(text))
}

/// A UTF-16LE string as the blob names appear in a stream.
fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect()
}

/// Every offset at which `needle` starts in `hay`.
fn find_all(hay: &[u8], needle: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    if needle.is_empty() || hay.len() < needle.len() {
        return out;
    }
    let first = needle[0];
    let mut i = 0;
    while i + needle.len() <= hay.len() {
        if hay[i] == first && hay.get(i..i + needle.len()) == Some(needle) {
            out.push(i);
            i += needle.len();
        } else {
            i += 1;
        }
    }
    out
}

/// UTF-16LE runs of printable ASCII (at least two characters) ending before `end`, scanning back
/// at most `window` bytes (MitCad :103-126).
fn utf16_strings_before(data: &[u8], end: usize, window: usize) -> Vec<String> {
    let end = end.min(data.len());
    let start = end.saturating_sub(window) & !1;
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut i = start + (end - start) % 2;
    while i + 1 < end {
        let (lo, hi) = (data[i], data[i + 1]);
        if hi == 0 && (0x20..0x7f).contains(&lo) {
            cur.push(lo as char);
        } else if !cur.is_empty() {
            if cur.len() >= 2 {
                out.push(std::mem::take(&mut cur));
            }
            cur.clear();
        }
        i += 2;
    }
    if cur.len() >= 2 {
        out.push(cur);
    }
    out
}

fn is_guid_like(s: &str) -> bool {
    let core = s.trim_end_matches('$');
    core.len() >= 32 && core.chars().all(|c| c.is_ascii_hexdigit() || c == '-')
}

/// An `.f3d` or `.f3z` in memory. The root `Properties.dat` is refused here if it is malformed, so
/// [`F3dFile::properties`] never has to guess at one.
pub fn open(bytes: &[u8]) -> Result<F3dFile, Error> {
    let files = safe_zip::read(bytes, LIMITS)?;
    let properties = match files.iter().enumerate().find(|(_, file)| file.path == "Properties.dat") {
        Some((index, file)) => {
            parse_properties(&file.bytes).map_err(|reason| Error::Malformed { entry: "Properties.dat", reason })?;
            Some(index)
        }
        None => None,
    };
    Ok(F3dFile { files, properties })
}

impl F3dFile {
    /// The bytes of the entry at `path`, if the archive holds one.
    fn entry(&self, path: &str) -> Option<&safe_zip::File> {
        self.files.iter().find(|file| file.path == path)
    }

    /// The bytes of the entry at `path`, if the archive holds one (a design segment's
    /// `MetaStream.dat` and `BulkStream.dat` are read this way).
    pub fn bytes_at(&self, path: &str) -> Option<&[u8]> {
        self.entry(path).map(|file| file.bytes.as_slice())
    }

    /// The JSON of the root `Properties.dat` (a u32 length, then JSON), if the file has one.
    pub fn properties(&self) -> Option<&str> {
        parse_properties(&self.files.get(self.properties?)?.bytes).ok().flatten()
    }

    /// The ASM body blobs, in the archive's order: the entry name, its GUID, whether it carries
    /// ASM history, and its bytes.
    pub fn body_blobs(&self) -> impl Iterator<Item = BodyBlob<'_>> {
        self.files.iter().filter_map(|file| {
            let EntryKind::BodyBlob { history, .. } = classify(&file.path).1 else { return None };
            let (guid, _) = blob_guid(file_name(&file.path));
            Some(BodyBlob { entry: &file.path, guid, history, bytes: &file.bytes })
        })
    }

    /// The segments, one per asset and folder name, in the archive's order (MitCad :304-336).
    pub fn segments(&self) -> Vec<Segment<'_>> {
        let mut out: Vec<Segment> = Vec::new();
        for file in &self.files {
            let EntryKind::SegmentStream { meta, .. } = classify(&file.path).1 else { continue };
            let (Some(asset), Some(name)) = (asset_of(&file.path), segment_of(&file.path)) else { continue };
            let index = match out.iter().position(|segment| segment.asset == asset && segment.name == name) {
                Some(index) => index,
                None => {
                    let index = out.len();
                    out.push(Segment { asset, name, kind: name.trim_end_matches(|c: char| c.is_ascii_digit()), bulk: None, meta: None });
                    index
                }
            };
            let Some(segment) = out.get_mut(index) else { continue };
            if meta {
                segment.meta = Some(&file.path);
            } else {
                segment.bulk = Some(&file.path);
            }
        }
        out
    }

    /// The documents of an `.f3z` package with their bytes, in the archive's order (empty for an
    /// `.f3d`; MitCad :269-275).
    pub fn documents(&self) -> Vec<(&str, &[u8])> {
        self.files
            .iter()
            .filter(|file| classify(&file.path).1 == EntryKind::NestedDocument)
            .map(|file| (file.path.as_str(), file.bytes.as_slice()))
            .collect()
    }

    /// The document `Manifest.json` names as the root of an `.f3z` package (MitCad :278-285).
    pub fn root_document(&self) -> Option<&str> {
        let manifest = self.entry("Manifest.json")?;
        let json = std::str::from_utf8(&manifest.bytes).ok()?;
        let key = "\"root\"";
        let rest = json.get(json.find(key)? + key.len()..)?;
        let start = rest.find('"')? + 1;
        let end = start + rest.get(start..)?.find('"')?;
        rest.get(start..end)
    }

    /// Every place a design segment's streams name a body blob, with the strings just before it
    /// (MitCad :364-399). The context is a heuristic: see [`BlobRef`].
    pub fn blob_references(&self) -> Vec<BlobRef<'_>> {
        let blobs: Vec<&str> = self.body_blobs().map(|blob| blob.entry).collect();
        let mut out = Vec::new();
        for segment in self.segments().into_iter().filter(|segment| segment.is_design()) {
            for stream in [segment.bulk, segment.meta].into_iter().flatten() {
                let Some(data) = self.entry(stream).map(|file| file.bytes.as_slice()) else { continue };
                for &blob in &blobs {
                    let needle = utf16(file_name(blob));
                    // The name followed by anything but `h`, so that `.smb` does not also match `.smbh` (:372-381).
                    for offset in find_all(data, &needle) {
                        let after = offset + needle.len();
                        if data.get(after..after + 2) == Some(&[b'h', 0][..]) {
                            continue;
                        }
                        let mut context: Vec<String> =
                            utf16_strings_before(data, offset, 4096).into_iter().filter(|s| !is_guid_like(s) && !s.starts_with("BREP.")).collect();
                        let keep = context.len().saturating_sub(3);
                        context.drain(..keep);
                        out.push(BlobRef { blob, context });
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// The entry shapes a real `.f3d` holds, at the line anchors MitCad observed them (container.rs:155-181).
    #[test]
    fn classifies_the_entry_shapes_of_a_real_file() {
        let (asset, kind) = classify("FusionAssetName[Active]/Breps.BlobParts/BREP.1dc4-x.smb");
        assert_eq!(asset.as_deref(), Some("FusionAssetName[Active]"));
        assert_eq!(kind, EntryKind::BodyBlob { guid: "1dc4-x".into(), history: false });
        assert_eq!(
            classify("FusionAssetName[Active]/Breps.BlobParts/BREP.1dc4-x.smbh").1,
            EntryKind::BodyBlob { guid: "1dc4-x".into(), history: true }
        );
        assert_eq!(classify("A/Design1/BulkStream.dat").1, EntryKind::SegmentStream { segment: "Design1".into(), meta: false });
        assert_eq!(
            classify("A/FusionDesignSegmentType1/MetaStream.dat").1,
            EntryKind::SegmentStream { segment: "FusionDesignSegmentType1".into(), meta: true }
        );
        assert_eq!(classify("A/OGS.BlobFolder/OGS/DefaultScene/world").1, EntryKind::DisplayMesh { name: "world".into() });
        assert_eq!(classify("A/ParaMeshGeometry.BlobParts/ParaMeshGeometry.0f1e.paramesh").1, EntryKind::MeshGeometry);
        assert_eq!(classify("A/ProteinAssets.BlobParts/PA.0001.protein").1, EntryKind::Material);
        assert_eq!(classify("Properties.dat").1, EntryKind::Properties);
        assert_eq!(classify("Manifest.dat").1, EntryKind::Manifest);
        assert_eq!(classify("Manifest.json").1, EntryKind::Manifest);
        assert_eq!(classify("0c99.f3d").1, EntryKind::NestedDocument);
    }

    /// An `.f3z` package names its root document in `Manifest.json`; the document's bytes come with it.
    #[test]
    fn reads_the_root_document_of_a_package() {
        let manifest = br#"{"root":"x.f3d"}"#;
        let zip = safe_zip::write(&[("Manifest.json", &manifest[..]), ("x.f3d", b"inner")]).unwrap();
        let file = open(&zip).unwrap();
        assert_eq!(file.root_document(), Some("x.f3d"));
        assert_eq!(file.documents(), vec![("x.f3d", &b"inner"[..])]);
    }

    /// An archive whose entry leaves the folder is refused, not unwrapped somewhere else.
    #[test]
    fn refuses_an_entry_that_leaves_the_folder() {
        let zip = safe_zip::write(&[("../evil", b"x")]).unwrap();
        assert!(matches!(open(&zip), Err(Error::Archive(_))), "{:?}", open(&zip));
    }

    /// `Properties.dat` is a u32 length and that many bytes of JSON; a lying prefix is refused.
    #[test]
    fn reads_properties_and_refuses_a_malformed_one() {
        let ok = safe_zip::write(&[("Properties.dat", &[2, 0, 0, 0, b'{', b'}'])]).unwrap();
        assert_eq!(open(&ok).unwrap().properties(), Some("{}"));
        let too_long = safe_zip::write(&[("Properties.dat", &[9, 0, 0, 0, b'{', b'}'])]).unwrap();
        assert_eq!(open(&too_long).unwrap_err(), Error::Malformed { entry: "Properties.dat", reason: "fewer bytes than its length prefix claims" });
        let not_text = safe_zip::write(&[("Properties.dat", &[2, 0, 0, 0, 0xff, 0xfe])]).unwrap();
        assert!(matches!(open(&not_text), Err(Error::Malformed { .. })));
        let short = safe_zip::write(&[("Properties.dat", &[1, 0])]).unwrap();
        assert!(matches!(open(&short), Err(Error::Malformed { .. })));
        let absent = safe_zip::write(&[("other.dat", b"x")]).unwrap();
        assert_eq!(open(&absent).unwrap().properties(), None);
        // A file that carries no properties: four zero bytes (real `Sample.f3d`).
        let empty = safe_zip::write(&[("Properties.dat", &[0, 0, 0, 0])]).unwrap();
        assert_eq!(open(&empty).unwrap().properties(), None);
    }

    /// A design stream naming one blob's `.smb` and `.smbh` under its component's name
    /// (MitCad container.rs:436-462).
    #[test]
    fn finds_the_blobs_and_where_a_stream_names_them() {
        let mut bulk = vec![0u8; 4];
        bulk.extend(utf16("Bracket"));
        bulk.extend([0u8; 4]);
        bulk.extend(utf16("BREP.abc.smb"));
        bulk.extend(utf16("BREP.abc.smbh"));
        let zip = safe_zip::write(&[
            ("A/Design1/BulkStream.dat", bulk.as_slice()),
            ("A/Design1/MetaStream.dat", b"Design"),
            ("A/Breps.BlobParts/BREP.abc.smb", b"x"),
            ("A/Breps.BlobParts/BREP.abc.smbh", b"y"),
        ])
        .unwrap();
        let file = open(&zip).unwrap();
        let segments = file.segments();
        assert_eq!(segments.len(), 1);
        assert!(segments.first().is_some_and(|segment| segment.is_design() && segment.kind == "Design"));
        let blobs: Vec<(&str, bool, usize)> = file.body_blobs().map(|blob| (blob.guid, blob.history, blob.bytes.len())).collect();
        assert_eq!(blobs, vec![("abc", false, 1), ("abc", true, 1)]);
        let refs = file.blob_references();
        assert_eq!(refs.len(), 2);
        assert_eq!(refs.first().map(|r| (r.blob, r.context.clone())), Some(("A/Breps.BlobParts/BREP.abc.smb", vec!["Bracket".to_string()])));
        assert!(refs.last().is_some_and(|r| r.blob.ends_with(".smbh") && r.context == ["Bracket"]));
    }

    /// A blob that is not a zip at all is refused with a readable message, never a panic.
    #[test]
    fn refuses_bytes_that_are_not_a_zip() {
        assert!(matches!(open(b"not a zip"), Err(Error::Archive(_))));
        assert!(!open(b"").unwrap_err().to_string().is_empty());
    }
}
