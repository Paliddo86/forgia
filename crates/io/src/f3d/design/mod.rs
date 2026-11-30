// SPDX-License-Identifier: MIT
// Adapted from MitCad core/f3d-decode and core/f3d-design (MIT), see ATTRIBUTION.md.
//! The design segment of an `.f3d` document, read for the one thing a body import needs from it:
//! which of the file's bodies the design shows, which it hides, and which it took out.
//!
//! The design's streams are the object database of [`stream`] (class table, objects, references);
//! [`appearance`] reads what those objects say about a body, and [`visibility`] turns a body
//! map's selector into a record of the ASM blob that holds the body.
//!
//! A design whose streams are missing or unreadable leaves the import as it was before this
//! module existed: every body imported, shown, with a warning saying the design said nothing.
//! That is the answer for the files whose visibility this port cannot read — it is never a guess.

pub mod appearance;
pub mod classes;
pub mod stream;
pub mod visibility;

#[cfg(test)]
#[path = "writer.rs"]
pub mod writer;

pub use visibility::{BlobFlags, ModelSet, Visual};

use super::container::F3dFile;

/// The document's design, read from the first segment that is one (MitCad `Design1`, newer
/// `FusionDesignSegmentType1`).
///
/// An `.f3z` package is read as its root document only: the design of a nested document is not
/// reached from here, and the warnings say so.
pub fn read(doc: &F3dFile, file: &str) -> Visual {
    let segment = match doc.segments().into_iter().find(|segment| segment.is_design()) {
        Some(segment) => segment,
        None => return Visual::unknown(file, &format!("{file}: the document holds no design segment")),
    };
    let named = |what: &str| format!("{file}: the design segment `{}` holds no {what}", segment.name);
    let (Some(meta), Some(bulk)) = (segment.meta, segment.bulk) else {
        return Visual::unknown(file, &format!("{file}: the design segment `{}` is incomplete", segment.name));
    };
    let Some(meta) = doc.bytes_at(meta) else {
        return Visual::unknown(file, &named("MetaStream.dat"));
    };
    let Some(bulk) = doc.bytes_at(bulk) else {
        return Visual::unknown(file, &named("BulkStream.dat"));
    };
    match stream::Segment::parse(meta, bulk) {
        Ok(parsed) => Visual::read(&parsed, file),
        Err(error) => Visual::unknown(file, &format!("{file}: the design segment `{}` does not read ({error})", segment.name)),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::super::container;
    use super::visibility::Stats;
    use super::*;
    use crate::safe_zip;

    /// A design segment with nothing in it but its streams reads, and says that it selects no body
    /// set: every blob of the file is the model.
    #[test]
    fn a_design_segment_without_bodies_imports_every_blob_and_says_so() {
        let (meta, bulk) = writer::DesignWriter::default().streams();
        let zip = safe_zip::write(&[("A/Design1/MetaStream.dat", meta.as_slice()), ("A/Design1/BulkStream.dat", bulk.as_slice())]).unwrap();
        let doc = container::open(&zip).unwrap();
        let visual = read(&doc, "empty.f3d");
        assert_eq!(visual.stats, Stats::default());
        assert_eq!(*visual.model(), ModelSet::All);
        assert_eq!(visual.warnings.len(), 1, "{:?}", visual.warnings);
        assert!(visual.warnings[0].contains("names no body map"), "{:?}", visual.warnings);
    }

    /// A document with no design segment reads as "the design says nothing", with its reason,
    /// never as an error.
    #[test]
    fn a_document_without_a_design_segment_says_so() {
        let zip = safe_zip::write(&[("A/Breps.BlobParts/BREP.x.smb", b"x")]).unwrap();
        let doc = container::open(&zip).unwrap();
        let visual = read(&doc, "plain.f3d");
        assert_eq!(visual.warnings.len(), 1, "{:?}", visual.warnings);
        assert!(visual.warnings[0].contains("no design segment"), "{:?}", visual.warnings);
        assert!(visual.warnings[0].contains("every body is imported shown"), "{:?}", visual.warnings);
    }

    /// A segment whose streams do not parse leaves the bodies imported, with the reason.
    #[test]
    fn an_unreadable_design_segment_says_so() {
        let zip = safe_zip::write(&[("A/Design1/MetaStream.dat", &b"not a metadstream"[..]), ("A/Design1/BulkStream.dat", b"")]).unwrap();
        let doc = container::open(&zip).unwrap();
        let visual = read(&doc, "broken.f3d");
        assert_eq!(visual.warnings.len(), 1, "{:?}", visual.warnings);
        assert!(visual.warnings[0].contains("does not read"), "{:?}", visual.warnings);
    }
}
