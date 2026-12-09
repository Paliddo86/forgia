// SPDX-License-Identifier: MIT
// Adapted from MitCad core/f3d-design/src/appearance.rs (MIT), see ATTRIBUTION.md.
//! Which blob holds a body and what the design says about it: the body map (entity -> blob and
//! selector), the browser node (out of the design, light bulb) and the record's own light bulb.
//!
//! Only the part a body import acts on is ported. MitCad's appearance model — assets, physical
//! materials, faces' own looks, names, folders — is not: none of it changes whether a body is
//! imported, hidden or skipped.
//!
//! The two map families are read apart, never merged: the modern family names the `.smbh` set the
//! design's model bodies are in, the snapshot family names the `.smb` set it falls back to. Which
//! one selects the model is [`super::visibility`]'s decision.
//!
//! The layouts, verified in MitCad against the display scene its files keep
//! (`docs/f3d-appearances.md`):
//!
//! ```text
//! body map … u32 n | n × (u64 selector, u64 entity) | ref | 0–4 × u8 0 |
//!          str16 `BREP.<guid>.smbh` (or `.smb`, or nothing) to the record's end
//! node     str16 node GUID (lower case) | u8 out | u8 light bulb | ref body
//! ```

use std::collections::HashMap;

use super::classes;
use super::stream::{Segment, header_end, is_guid, str16_at, u32_at, u64_at};

/// The bodies of the design (`classes::BODY`); the body map's entities and the node's reference
/// name these.
const BODY_CLASS: &str = classes::BODY;

/// The design's two body map families: they have the same layout and different meanings, and a
/// design can carry both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MapKind {
    /// `74CA4562-…`: the map of the history blob, whose basename is `BREP.<guid>.smbh`.
    Modern,
    /// `40DCC3F41D-…`: the map of the snapshot blob, whose basename is `BREP.<guid>.smb`.
    Snapshot,
}

impl MapKind {
    /// Both families, the modern one first: it selects the model set where it names a body.
    pub const ALL: [MapKind; 2] = [MapKind::Modern, MapKind::Snapshot];

    /// The class GUID the family's records carry.
    pub fn class(self) -> &'static str {
        match self {
            MapKind::Modern => "74CA4562-59F8-4C97-8AD1-F8297C21F9AA",
            MapKind::Snapshot => "40DCC3F41D-E94F-B3B1-3E95-9B6ABE572C",
        }
    }
}

/// What a body map record says: the pairs it names and the blob they are in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BodyMap {
    /// `(body_selector, entity_suffix)` per body, in the record's order.
    pub pairs: Vec<(u64, u64)>,
    /// The blob's basename (`BREP.<guid>.smbh` or `.smb`); `None` for the empty basename a map
    /// with no pair stores, which names no blob at all.
    pub blob: Option<String>,
}

/// The class version whose light bulb [`light_bulb`] reads: the layout was checked on it only.
pub const LIGHT_BULB_VERSION: u32 = 19;

/// A GUID as these records write it: lower case.
fn is_lower_guid(s: &str) -> bool {
    is_guid(s.as_bytes()) && !s.chars().any(|c| c.is_ascii_uppercase())
}

/// The body map pairs of a map record: `(selector, entity)` per body, and the blob they name.
///
/// The basename ends the record, so it is found from the end: the last `str16` that reaches the
/// record's end and starts `BREP.`, else the empty basename a map with no pair stores (a zero
/// character count in the record's last four bytes). The pairs start at the first `u32 n` after
/// the header whose pairs a reference follows, up to four zero bytes before the basename.
pub fn body_map(seg: &Segment, d: &[u8]) -> Option<BodyMap> {
    let (name_at, blob) = basename(d)?;
    let header = header_end(d)?;
    // A map with no pair and no basename is a short record: its reserved zeros, its zero pair
    // count, its tail reference and its zero character count are all it holds. A longer frame of
    // the family is not a map and must not read as one that selects nothing.
    if blob.is_none() && name_at.saturating_sub(header) > 28 {
        return None;
    }
    for q in header..name_at.min(header + 40) {
        let Some(n) = u32_at(d, q).map(|n| n as usize) else { continue };
        let Some(after) = 16usize.checked_mul(n).and_then(|pairs| q.checked_add(4)?.checked_add(pairs)) else { continue };
        // A reference, then up to four zero bytes before the basename.
        let Some(end) = tail_end(seg, d, after) else { continue };
        if end > name_at || name_at - end > 4 || d[end..name_at].iter().any(|&b| b != 0) {
            continue;
        }
        let mut pairs = Vec::with_capacity(n.min(d.len() / 16));
        for k in 0..n {
            pairs.push((u64_at(d, q + 4 + 16 * k)?, u64_at(d, q + 12 + 16 * k)?));
        }
        return Some(BodyMap { pairs, blob });
    }
    None
}

/// Where a map's tail reference ends at `p`. It is the same `01 id …` envelope a reference has,
/// read without asking that the id is one of this segment's objects: a real design's map names a
/// `Body` container the primary record index does not always list, and the tail only has to say
/// where the basename starts.
fn tail_end(seg: &Segment, d: &[u8], p: usize) -> Option<usize> {
    if let Some(reference) = seg.ref_at(d, p) {
        return Some(reference.end);
    }
    (d.get(p) == Some(&1) && d.get(p + 9..p + 11) == Some(&[0, 0][..])).then_some(p + 11)
}

/// Where a map record's basename starts, and what it says: its name, or `None` for the empty
/// basename (the record's last four bytes are its zero character count).
fn basename(d: &[u8]) -> Option<(usize, Option<String>)> {
    for p in (0..d.len().saturating_sub(8)).rev() {
        if let Some((s, e)) = str16_at(d, p)
            && e == d.len()
            && s.starts_with("BREP.")
        {
            return Some((p, Some(s)));
        }
    }
    let empty = d.len().checked_sub(4)?;
    (u32_at(d, empty)? == 0).then_some((empty, None))
}

/// The browser node of each body: body entity -> (out of the design, light bulb on).
///
/// A node whose `out` is 1 is a body the file took out of the design (a removal) that its blob
/// still holds; MitCad checked 2 077 nodes this way against the scene a file keeps, every `out`=1
/// body (922) missing from it. The first node of a body wins.
pub fn body_nodes(seg: &Segment) -> HashMap<u64, (bool, bool)> {
    let mut out = HashMap::new();
    for o in seg.objects_of(classes::BODY_RECORD) {
        let d = seg.data(o);
        let Some(start) = header_end(d) else { continue };
        let found = (start..start.saturating_add(24).min(d.len())).find_map(|p| {
            let (_, e) = str16_at(d, p).filter(|(s, _)| is_guid(s.as_bytes()))?;
            let (gone, bulb) = (*d.get(e)?, *d.get(e + 1)?);
            let r = seg.ref_at(d, e + 2)?;
            (gone <= 1 && bulb <= 1 && seg.guid_of(r.id) == Some(BODY_CLASS)).then_some((r.id, (gone == 1, bulb == 1)))
        });
        if let Some((body, flags)) = found {
            out.entry(body).or_insert(flags);
        }
    }
    out
}

/// A body record's own light bulb: after its browser node GUID, `f64 volume (cm³) | f64 | u32 |
/// u32 1 | u8 0 | u32 | u8 1 | u8 light bulb` (1 on, 0 off).
///
/// Read only for a record of class version [`LIGHT_BULB_VERSION`] (the caller checks); `None`
/// when the record is not laid out so, which is not "on".
pub fn light_bulb(d: &[u8]) -> Option<bool> {
    (0..d.len().saturating_sub(4)).find_map(|p| {
        if u32_at(d, p)? != 36 {
            return None;
        }
        let (_, e) = str16_at(d, p).filter(|(s, _)| is_lower_guid(s))?;
        let tail = d.get(e + 16..e + 31)?;
        if u32_at(tail, 4)? != 1 || tail[8] != 0 || tail[13] != 1 {
            return None;
        }
        match tail[14] {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::super::writer::DesignWriter;
    use super::*;

    /// A `str16` (u32 character count, then UTF-16LE).
    fn s16(s: &str) -> Vec<u8> {
        let units: Vec<u16> = s.encode_utf16().collect();
        let mut v = (units.len() as u32).to_le_bytes().to_vec();
        v.extend(units.iter().flat_map(|u| u.to_le_bytes()));
        v
    }

    /// A reference of this segment to an object of it: `01 id 00 00`.
    fn reference(id: u64) -> Vec<u8> {
        let mut v = vec![1];
        v.extend(id.to_le_bytes());
        v.extend([0, 0]);
        v
    }

    /// The body record, the browser node and the body map MitCad's fixture gives: selector 0
    /// names entity 248 in `BREP.x.smb`, the node says the body is out of the design with its
    /// light bulb on.
    fn fixture(node: [u8; 2]) -> DesignWriter {
        let mut w = DesignWriter::default();
        w.class(classes::BODY, "", 2);
        w.class(classes::BODY_RECORD, "", 2);
        w.class(MapKind::Modern.class(), "", 2);
        w.obj(248, classes::BODY, vec![0; 8]);
        let mut node_body = s16("9c1f5b3e-0000-4000-8000-000000000001");
        node_body.extend(node);
        node_body.extend(reference(248));
        w.obj(249, classes::BODY_RECORD, node_body);
        // The map record last: its blob's name ends the record, and the record the stream.
        let mut map = 1u32.to_le_bytes().to_vec();
        map.extend(0u64.to_le_bytes());
        map.extend(248u64.to_le_bytes());
        map.extend(reference(249));
        map.extend(s16("BREP.x.smb"));
        w.obj(250, MapKind::Modern.class(), map);
        w
    }

    /// The node's `out | light bulb | ref body` reads as MitCad's fixture says.
    #[test]
    fn reads_a_body_map_and_a_browser_node() {
        for (node, expected) in [([0, 1], (false, true)), ([1, 0], (true, false))] {
            let (meta, bulk) = fixture(node).streams();
            let seg = Segment::parse(&meta, &bulk).expect("the written streams parse");
            assert_eq!(body_nodes(&seg).get(&248).copied(), Some(expected));
            let object = seg.objects_of(MapKind::Modern.class()).next().expect("the map record");
            let map = body_map(&seg, seg.data(object)).expect("the map reads");
            assert_eq!(map.pairs, vec![(0, 248)]);
            assert_eq!(map.blob.as_deref(), Some("BREP.x.smb"));
        }
    }

    /// A map with no pair and an empty basename names no blob: it is a map that selects no body,
    /// not a record that is no map.
    #[test]
    fn reads_a_map_that_names_no_blob() {
        let mut w = DesignWriter::default();
        w.class(classes::BODY, "", 2);
        w.class(MapKind::Modern.class(), "", 2);
        w.obj(248, classes::BODY, vec![0; 8]);
        let mut map = 0u32.to_le_bytes().to_vec();
        map.extend(reference(248));
        map.extend(s16(""));
        w.obj(250, MapKind::Modern.class(), map);
        let (meta, bulk) = w.streams();
        let seg = Segment::parse(&meta, &bulk).expect("the written streams parse");
        let object = seg.objects_of(MapKind::Modern.class()).next().expect("the map record");
        let map = body_map(&seg, seg.data(object)).expect("the map reads");
        assert!(map.pairs.is_empty());
        assert_eq!(map.blob, None);
    }

    /// A record that is not laid out as the map is gives no pairs, never invented ones.
    #[test]
    fn a_record_that_names_no_blob_gives_no_map() {
        let (meta, bulk) = fixture([0, 1]).streams();
        let seg = Segment::parse(&meta, &bulk).expect("the written streams parse");
        let object = seg.objects_of(classes::BODY).next().expect("the body record");
        assert_eq!(body_map(&seg, seg.data(object)), None);
        assert_eq!(body_map(&seg, &[]), None);
        // A record of zeros has no reference before its empty basename: not a map either.
        assert_eq!(body_map(&seg, &[0; 32]), None);
    }

    /// The light bulb byte of a version-19 body record, and `None` for any other layout.
    #[test]
    fn reads_a_version_nineteen_light_bulb() {
        // What follows the browser node's GUID: `f64 volume | f64 | u32 | u32 1 | u8 0 | u32 |
        // u8 1 | u8 bulb`.
        let tail = |bulb: u8| {
            let mut d = 2.5f64.to_le_bytes().to_vec();
            d.extend(0.0f64.to_le_bytes());
            d.extend(0u32.to_le_bytes());
            d.extend(1u32.to_le_bytes());
            d.push(0);
            d.extend(0u32.to_le_bytes());
            d.push(1);
            d.push(bulb);
            d
        };
        let record = |guid: &str, bulb: u8| {
            let mut d = s16(guid);
            d.extend(tail(bulb));
            d
        };
        let guid = "9c1f5b3e-0000-4000-8000-000000000001";
        assert_eq!(light_bulb(&record(guid, 0)), Some(false));
        assert_eq!(light_bulb(&record(guid, 1)), Some(true));
        assert_eq!(light_bulb(&record(guid, 2)), None);
        // One byte short of the bulb: not that layout.
        let mut short = record(guid, 1);
        short.pop();
        assert_eq!(light_bulb(&short), None);
        // An upper-case GUID is not the node GUID this layout starts with.
        assert_eq!(light_bulb(&record("9C1F5B3E-0000-4000-8000-000000000001", 1)), None);
    }
}
