// SPDX-License-Identifier: MIT
// Adapted from MitCad core/f3d-design/src/appearance.rs (the body map's records, MIT), see
// ATTRIBUTION.md.
//! What the design says about the file's bodies: which of its blobs are the model at all (its body
//! maps) and, among those bodies, which it hides (a light bulb off) or took out of the design (a
//! removal) while its blob still holds it.
//!
//! **The model set.** The design's two body map families select the document model's bodies; the
//! bodies a blob holds beside them are not bodies of the design (spec `74CA4562-…`,
//! `40DCC3F41D-…`; cadmpeg §2):
//!
//! - a modern map that names a body selects the model: its `.smbh` blobs, and the snapshot maps
//!   add no body beside it;
//! - a modern map with no pair and an empty basename selects an empty model set: a design without
//!   a body is not a design whose every blob is a body;
//! - with no such modern map, a snapshot map that names a body selects the model: its `.smb` blobs;
//! - a design that carries maps and selects no body imports none;
//! - a design that carries no body map has no partition: every blob is the model, and the import
//!   says so.
//!
//! **The selector.** A map names a body by its *selector*: the body record whose header carries
//! that number as its key ([`body_key`]); where the map names one body and the blob holds one,
//! that body. The format's next rule — the zero-based ordinal among the blob's body records that
//! are not sketch regions — needs the sketch-region detector, which this port does not have: a
//! selector neither rule resolves is named in a warning and left out, never guessed.
//!
//! Among the selected bodies, [`BodyFlags`] says what the design hides or removed. Nothing else is
//! inferred: a body the design does not name is imported shown.

use std::collections::HashMap;

use super::appearance;
use super::appearance::MapKind;
use super::classes;
use super::stream::Segment;
use crate::f3d::asm::Token;
use crate::f3d::asm::file::AsmFile;
use crate::f3d::convert;

/// What the design says about one body. `None` is **unknown**, which is not "shown" and not
/// "kept": the import shows and keeps what it does not know, and warns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BodyFlags {
    /// The body's light bulb is off in the design.
    pub hidden: Option<bool>,
    /// The file took the body out of the design while its blob still holds it.
    pub removed: Option<bool>,
}

impl BodyFlags {
    /// Whether the design says anything about this body at all.
    pub fn known(&self) -> bool {
        self.hidden.is_some() || self.removed.is_some()
    }
}

/// One body the design places in a blob, with what it says about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BodyLook {
    /// The blob's entry name, as the body map writes it (`BREP.<guid>.smb`).
    pub blob: String,
    /// The selector the body map gives the body.
    pub selector: u64,
    /// The body's ASM record in the blob (the selector resolved).
    pub record: u64,
    pub hidden: Option<bool>,
    pub removed: Option<bool>,
}

/// What the design stream gave, for the import's report and the probe.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Browser node records (`classes::BODY_RECORD`) the design holds.
    pub node_records: usize,
    /// Nodes read from them (a body's `out` and light bulb, where its record is laid out so).
    pub nodes: usize,
    /// Body map records of either family the design holds.
    pub map_records: usize,
    /// Body map records of the modern family ([`MapKind::Modern`]) the design holds.
    pub modern_maps: usize,
    /// Body records the modern maps name.
    pub modern_pairs: usize,
    /// Body map records of the snapshot family ([`MapKind::Snapshot`]) the design holds.
    pub snapshot_maps: usize,
    /// Body records the snapshot maps name.
    pub snapshot_pairs: usize,
    /// Body records (`classes::BODY`) the design holds.
    pub body_records: usize,
    /// Body records the body maps place in a blob.
    pub mapped: usize,
    /// Bodies whose selector named a body of their blob.
    pub resolved: usize,
}

/// One blob the design's body maps select, and the bodies they name in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectedBlob {
    /// The blob's basename as the map writes it (`BREP.<guid>.smbh`, `BREP.<guid>.smb`).
    pub blob: String,
    /// The selectors the maps give, one per body, in the map's order.
    pub selectors: Vec<u64>,
}

/// Which blobs of the file the design's body maps select as the model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ModelSet {
    /// The design names no body map: every body blob of the file is the model, as before this
    /// module existed, and the import warns that the design said nothing about a set.
    #[default]
    All,
    /// The body maps select no body of the file.
    Empty,
    /// The blobs the body maps select, each with the selectors it names there.
    Selected(Vec<SelectedBlob>),
}

impl ModelSet {
    /// Whether the body maps select this archive entry's bodies: every entry when the design
    /// names no map.
    pub fn selects(&self, entry: &str) -> bool {
        let name = entry.rsplit('/').next().unwrap_or(entry);
        match self {
            ModelSet::All => true,
            ModelSet::Empty => false,
            ModelSet::Selected(blobs) => blobs.iter().any(|blob| blob.blob == name),
        }
    }
}

/// One body map record the design holds.
struct MapRecord {
    kind: MapKind,
    /// The blob's basename; `None` when the record names no blob (an empty basename).
    blob: Option<String>,
    /// The selectors it names, in the record's order.
    selectors: Vec<u64>,
}

/// The model set the design's body maps select ([`ModelSet`]): the modern maps first, the
/// snapshot maps where the modern ones name no body, and the empty set where the maps name no
/// body at all. The one case with no map is every blob, and it is said.
fn select_maps(maps: &[MapRecord], file: &str, warnings: &mut Vec<String>) -> ModelSet {
    let named = |kind: MapKind| -> Vec<SelectedBlob> {
        maps.iter()
            .filter(|map| map.kind == kind && !map.selectors.is_empty())
            .filter_map(|map| map.blob.as_ref().map(|blob| SelectedBlob { blob: blob.clone(), selectors: map.selectors.clone() }))
            .collect()
    };
    let modern = named(MapKind::Modern);
    if !modern.is_empty() {
        return ModelSet::Selected(modern);
    }
    // A modern map with no pair and no basename is a design that names its model set and it is
    // empty, not a design without a map.
    if maps.iter().any(|map| map.kind == MapKind::Modern && map.selectors.is_empty() && map.blob.is_none()) {
        warnings.push(format!("{file}: {SELECTS_NOBODY}"));
        return ModelSet::Empty;
    }
    let snapshot = named(MapKind::Snapshot);
    if !snapshot.is_empty() {
        return ModelSet::Selected(snapshot);
    }
    if maps.is_empty() {
        warnings.push(format!("{file}: the design names no body map, so every body blob of the file is imported"));
        return ModelSet::All;
    }
    warnings.push(format!("{file}: {SELECTS_NOBODY}"));
    ModelSet::Empty
}

/// What the import says when the design's maps name no body: the same line whichever map family
/// said it.
const SELECTS_NOBODY: &str = "the design's body maps select no body, so no body is imported";

/// The design's body records, with the light bulb each one's own layout gives.
struct DesignBody {
    entity: u64,
    /// The record's own bulb byte, read only for a version-[`appearance::LIGHT_BULB_VERSION`]
    /// record (its layout was checked there only).
    bulb: Option<bool>,
    /// The browser node's `(out of the design, bulb on)`.
    node: Option<(bool, bool)>,
}

impl DesignBody {
    /// The design's light bulb is off: its own bulb byte where the record is laid out for one,
    /// else the browser node's, which reads it whether it is on.
    fn hidden(&self) -> Option<bool> {
        self.bulb.or(self.node.map(|(_, on)| on)).map(|on| !on)
    }

    fn removed(&self) -> Option<bool> {
        self.node.map(|(gone, _)| gone)
    }
}

/// The design's record of which bodies it shows: its body maps and browser nodes.
pub struct Visual {
    /// The file the design came from, as the warnings name it.
    file: String,
    /// The design's body records.
    bodies: Vec<DesignBody>,
    /// The blob each body record's body is in, with its selector there: entity -> (blob,
    /// selector).
    maps: HashMap<u64, (String, u64)>,
    /// Which blobs the body maps select as the model.
    model: ModelSet,
    /// What the design gave.
    pub stats: Stats,
    /// What the design does not say, one line each.
    pub warnings: Vec<String>,
    /// The bodies whose flags the import resolved, one per body of a blob read.
    pub looks: Vec<BodyLook>,
}

/// What the design says about the bodies of one blob ([`Visual::for_blob`]).
#[derive(Clone, Debug, Default)]
pub struct BlobFlags {
    records: Vec<(usize, BodyFlags)>,
    /// The records the design's body maps select; `None` when the design names no map, where every
    /// body record of a blob is the model.
    selected: Option<Vec<usize>>,
}

impl BlobFlags {
    /// What the design says about the body at this ASM record; `None`/`None` (unknown) where it
    /// says nothing.
    pub fn of(&self, record: usize) -> BodyFlags {
        self.records.iter().find(|(r, _)| *r == record).map_or_else(BodyFlags::default, |(_, flags)| *flags)
    }

    /// How many bodies of this blob the design took out.
    pub fn removed(&self) -> usize {
        self.records.iter().filter(|(_, flags)| flags.removed == Some(true)).count()
    }

    /// The records the design's body maps select, where they select the model at all: `None` when
    /// the design names no body map.
    pub fn selection(&self) -> Option<&[usize]> {
        self.selected.as_deref()
    }
}

impl Visual {
    /// A design that says nothing about any body, with the reason in the warnings: the import
    /// then shows every body.
    pub(crate) fn unknown(file: &str, reason: &str) -> Visual {
        Visual {
            file: file.to_string(),
            bodies: Vec::new(),
            maps: HashMap::new(),
            model: ModelSet::All,
            stats: Stats::default(),
            warnings: vec![format!("{reason}; the design carries no visibility for its bodies, so every body is imported shown")],
            looks: Vec::new(),
        }
    }

    /// The design's own records of its bodies, from its streams.
    pub(crate) fn read(seg: &Segment, file: &str) -> Visual {
        // The two map families, read apart: entity -> (blob, selector) for the flags, and the
        // records the model set is chosen from.
        let mut maps: HashMap<u64, (String, u64)> = HashMap::new();
        let mut records: Vec<MapRecord> = Vec::new();
        let mut stats = Stats::default();
        for kind in MapKind::ALL {
            for object in seg.objects_of(kind.class()) {
                stats.map_records += 1;
                match kind {
                    MapKind::Modern => stats.modern_maps += 1,
                    MapKind::Snapshot => stats.snapshot_maps += 1,
                }
                let Some(map) = appearance::body_map(seg, seg.data(object)) else { continue };
                match kind {
                    MapKind::Modern => stats.modern_pairs += map.pairs.len(),
                    MapKind::Snapshot => stats.snapshot_pairs += map.pairs.len(),
                }
                if let Some(blob) = &map.blob {
                    for (selector, entity) in &map.pairs {
                        maps.entry(*entity).or_insert_with(|| (blob.clone(), *selector));
                    }
                }
                records.push(MapRecord { kind, blob: map.blob, selectors: map.pairs.iter().map(|(selector, _)| *selector).collect() });
            }
        }
        let mut warnings = Vec::new();
        let model = select_maps(&records, file, &mut warnings);
        let nodes = appearance::body_nodes(seg);
        let mut bodies = Vec::new();
        for object in seg.objects_of(classes::BODY) {
            let bulb = seg
                .version(object)
                .filter(|&version| version == appearance::LIGHT_BULB_VERSION)
                .and_then(|_| appearance::light_bulb(seg.data(object)));
            bodies.push(DesignBody { entity: object.id, bulb, node: nodes.get(&object.id).copied() });
        }
        let mapped = bodies.iter().filter(|body| maps.contains_key(&body.entity)).count();
        stats.node_records = seg.objects_of(classes::BODY_RECORD).count();
        stats.nodes = nodes.len();
        stats.body_records = bodies.len();
        stats.mapped = mapped;
        Visual { file: file.to_string(), stats, bodies, maps, model, warnings, looks: Vec::new() }
    }

    /// Which blobs the design's body maps select as the model.
    pub fn model(&self) -> &ModelSet {
        &self.model
    }

    /// What the design says about the bodies of the blob at `entry`, resolved against the ASM file
    /// read from it: the bodies its body maps select there, and what it says about them.
    pub fn for_blob(&mut self, entry: &str, parsed: &AsmFile) -> BlobFlags {
        let name = entry.rsplit('/').next().unwrap_or(entry);
        let mut flags = BlobFlags::default();
        let selectors: Vec<u64> = match &self.model {
            // No map: the blob's bodies are its own, and the design names none of them.
            ModelSet::All => return flags,
            ModelSet::Empty => Vec::new(),
            ModelSet::Selected(blobs) => blobs.iter().filter(|blob| blob.blob == name).flat_map(|blob| blob.selectors.iter().copied()).collect(),
        };
        let records = convert::body_records(parsed);
        let keys: Vec<Option<i64>> = records.iter().map(|(record, _)| body_key(parsed, *record)).collect();
        // The format's structural rule: a map that names one body in a blob of one body names it.
        let single = selectors.len() == 1 && records.len() == 1;
        let mut selected: Vec<usize> = Vec::new();
        for selector in selectors {
            let body = self.bodies.iter().find(|body| {
                self.maps.get(&body.entity).is_some_and(|(blob, at)| *at == selector && blob.rsplit('/').next().unwrap_or(blob) == name)
            });
            let Some(body) = body else {
                self.warnings.push(format!("{}: selector {selector} names no body of {name}", self.file));
                continue;
            };
            let Some(record) = resolve(selector, &records, &keys, single) else {
                self.warnings.push(format!(
                    "{}: body {}: selector {selector} names no body of {name} by its key, and the ordinal rule needs the sketch-region detector this import does not have; no body is guessed",
                    self.file, body.entity
                ));
                continue;
            };
            if selected.contains(&record) {
                continue;
            }
            let look = BodyLook {
                blob: name.to_string(),
                selector,
                record: u64::try_from(record).unwrap_or(u64::MAX),
                hidden: body.hidden(),
                removed: body.removed(),
            };
            flags.records.push((record, BodyFlags { hidden: look.hidden, removed: look.removed }));
            selected.push(record);
            self.stats.resolved += 1;
            self.looks.push(look);
        }
        selected.sort_unstable();
        flags.selected = Some(selected);
        flags
    }
}

/// The key a body's record carries in its header's second field, which the design's body map
/// names the body by (`None` for `-1`; MitCad `f3d-names` `NamedState::body_key`).
fn body_key(file: &AsmFile, record: usize) -> Option<i64> {
    let start = file.records.get(record)?.fields.start;
    match file.tokens.get(start.checked_add(1)?)? {
        Token::Int(key) | Token::Ptr(key) if *key >= 0 => Some(*key),
        _ => None,
    }
}

/// The record a selector names in a blob: the body record whose key it is, else the blob's only
/// body where the map names one — the format's ordinal rule needs the sketch-region detector this
/// port does not have, so nothing else is tried.
fn resolve(selector: u64, records: &[(usize, bool)], keys: &[Option<i64>], single: bool) -> Option<usize> {
    let keyed: Vec<usize> = (0..keys.len()).filter(|&k| keys[k] == i64::try_from(selector).ok() && keys[k].is_some()).collect();
    match keyed[..] {
        [k] => Some(records[k].0),
        // Two records with one key: the design could name either, so it names neither.
        [] if single => records.first().map(|(record, _)| *record),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::super::writer::DesignWriter;
    use super::*;
    use crate::f3d::asm::writer::Writer;

    /// An `.smb` blob whose top-level bodies are `keys.len()` body records, the header's second
    /// field of each the key at that place (`None`: `-1`).
    fn blob(keys: &[Option<i32>]) -> Vec<u8> {
        let mut w = Writer::with_units(keys.len() as i32 + 1, 2, 10.0);
        w.record("asmheader").ptr(-1).int(-1).str("231.6.3.65535").end();
        for key in keys {
            w.record("body").ptr(-1).int(key.unwrap_or(-1)).ptr(-1).ptr(-1).ptr(-1).end();
        }
        w.finish()
    }

    /// The design's flags for the blob, with the segment still alive to borrow from.
    fn flags_of(w: &DesignWriter, entry: &str, bytes: &[u8]) -> (BlobFlags, Visual) {
        let (meta, bulk) = w.streams();
        let seg = Segment::parse(&meta, &bulk).expect("the written streams parse");
        let mut visual = Visual::read(&seg, "test.f3d");
        let parsed = AsmFile::parse(bytes).expect("the written blob parses");
        let flags = visual.for_blob(entry, &parsed);
        (flags, visual)
    }

    /// A design that puts `bodies` in `blob` through a map of `kind`.
    fn naming(bodies: &[(u64, &str, u64, u8, u8)]) -> DesignWriter {
        let mut w = DesignWriter::default();
        w.naming_bodies(bodies);
        w
    }

    /// The selector names the body record that carries it as its key, and that body is the model.
    #[test]
    fn a_selector_names_the_record_whose_key_it_is() {
        let w = naming(&[(248, "BREP.x.smb", 7, 0, 0)]);
        let (flags, visual) = flags_of(&w, "A/Breps.BlobParts/BREP.x.smb", &blob(&[Some(3), Some(7)]));
        // The second body record is record 2, and it carries the selector.
        assert_eq!(flags.of(2), BodyFlags { hidden: Some(true), removed: Some(false) });
        assert!(!flags.of(1).known());
        assert_eq!(flags.selection(), Some(&[2usize][..]));
        assert_eq!(visual.stats.resolved, 1);
        assert_eq!(visual.stats.mapped, 1);
        assert_eq!(visual.stats.body_records, 1);
        assert_eq!(visual.stats.node_records, 1);
        assert_eq!(visual.stats.nodes, 1);
        assert_eq!(visual.stats.map_records, 1);
        assert_eq!(visual.stats.modern_maps, 1);
        assert_eq!(visual.stats.modern_pairs, 1);
        assert_eq!(visual.stats.snapshot_maps, 0);
        assert_eq!(visual.looks, vec![BodyLook { blob: "BREP.x.smb".into(), selector: 7, record: 2, hidden: Some(true), removed: Some(false) }]);
        assert!(visual.warnings.is_empty(), "{:?}", visual.warnings);
    }

    /// A selector no body key carries is named and left out: the format's ordinal rule needs the
    /// sketch-region detector this port does not have, so no body is guessed.
    #[test]
    fn a_selector_without_a_key_is_not_guessed() {
        // Three bodies without a key, the design naming two of them: neither selector resolves,
        // and no body of the blob is imported from them.
        let w = naming(&[(248, "BREP.x.smb", 0, 0, 1), (250, "BREP.x.smb", 1, 1, 0)]);
        let (flags, visual) = flags_of(&w, "A/Breps.BlobParts/BREP.x.smb", &blob(&[None, None, None]));
        assert!(!flags.of(1).known());
        assert!(!flags.of(2).known());
        assert_eq!(flags.selection(), Some(&[][..]));
        assert_eq!(visual.stats.resolved, 0);
        assert_eq!(visual.warnings.len(), 2, "{:?}", visual.warnings);
        assert!(visual.warnings[0].contains("selector 0 names no body"), "{:?}", visual.warnings);
    }

    /// A blob of one body whose selector matches no key is that body: the one place the format's
    /// structural rule applies without the sketch-region detector.
    #[test]
    fn a_blob_of_one_body_takes_its_only_body() {
        let w = naming(&[(248, "BREP.x.smb", 5, 0, 1)]);
        let (flags, visual) = flags_of(&w, "A/Breps.BlobParts/BREP.x.smb", &blob(&[None]));
        assert_eq!(flags.of(1), BodyFlags { hidden: Some(false), removed: Some(false) });
        assert_eq!(flags.selection(), Some(&[1usize][..]));
        assert_eq!(visual.stats.resolved, 1);
        assert!(visual.warnings.is_empty(), "{:?}", visual.warnings);
    }

    /// Two selectors pick their own two bodies out of three, by key.
    #[test]
    fn two_selectors_pick_their_two_bodies() {
        let mut w = DesignWriter::default();
        w.bodies_and_nodes(&[(248, "BREP.x.smb", 7, 0, 1), (250, "BREP.x.smb", 9, 0, 1)]);
        w.map(1000, MapKind::Modern, Some("BREP.x.smb"), &[(7, 248), (9, 250)]);
        let (flags, visual) = flags_of(&w, "A/Breps.BlobParts/BREP.x.smb", &blob(&[Some(7), Some(9), Some(11)]));
        assert_eq!(flags.selection(), Some(&[1usize, 2][..]));
        assert_eq!(flags.of(1), BodyFlags { hidden: Some(false), removed: Some(false) });
        assert_eq!(flags.of(2), BodyFlags { hidden: Some(false), removed: Some(false) });
        assert!(!flags.of(3).known());
        assert_eq!(visual.stats.resolved, 2);
        assert!(visual.warnings.is_empty(), "{:?}", visual.warnings);
    }

    /// A design body the blob does not hold is unknown, and said: nothing is shown or skipped on
    /// a guess, and the other bodies keep their own flags.
    #[test]
    fn a_selector_that_names_no_body_is_unknown_and_warned() {
        // Two bodies, one selector. The selector matches no key, and the blob holds no single
        // body, so it names nothing.
        let w = naming(&[(248, "BREP.x.smb", 9, 1, 0)]);
        let (flags, visual) = flags_of(&w, "A/Breps.BlobParts/BREP.x.smb", &blob(&[None, None]));
        assert!(!flags.of(1).known());
        assert_eq!(flags.selection(), Some(&[][..]));
        assert_eq!(visual.stats.resolved, 0);
        assert_eq!(visual.warnings.len(), 1, "{:?}", visual.warnings);
        assert!(visual.warnings[0].contains("selector 9 names no body"), "{:?}", visual.warnings);
        assert!(visual.warnings[0].contains("no body is guessed"), "{:?}", visual.warnings);
    }

    /// A blob the design's maps do not name has no flags: its bodies are not the model.
    #[test]
    fn a_blob_the_design_does_not_name_has_no_flags() {
        let w = naming(&[(248, "BREP.other.smb", 0, 0, 0)]);
        let (flags, visual) = flags_of(&w, "A/Breps.BlobParts/BREP.x.smb", &blob(&[None]));
        assert!(!flags.of(1).known());
        assert_eq!(flags.selection(), Some(&[][..]));
        assert_eq!(visual.stats.resolved, 0);
        assert!(visual.warnings.is_empty(), "{:?}", visual.warnings);
    }

    /// The modern maps select the model, and the snapshot maps name no body beside them.
    #[test]
    fn the_modern_maps_select_the_model_and_the_snapshot_maps_add_nothing() {
        let mut w = DesignWriter::default();
        w.bodies_and_nodes(&[(248, "BREP.modern.smbh", 4566, 0, 1), (250, "BREP.snap.smb", 3, 0, 1)]);
        w.map(1000, MapKind::Modern, Some("BREP.modern.smbh"), &[(4566, 248)]);
        w.map(1001, MapKind::Snapshot, Some("BREP.snap.smb"), &[(3, 250)]);
        let (meta, bulk) = w.streams();
        let seg = Segment::parse(&meta, &bulk).expect("the written streams parse");
        let visual = Visual::read(&seg, "test.f3d");
        assert_eq!(*visual.model(), ModelSet::Selected(vec![SelectedBlob { blob: "BREP.modern.smbh".into(), selectors: vec![4566] }]));
        assert!(visual.model().selects("A/Breps.BlobParts/BREP.modern.smbh"));
        assert!(!visual.model().selects("A/Breps.BlobParts/BREP.snap.smb"));
        assert_eq!(visual.stats.modern_maps, 1);
        assert_eq!(visual.stats.modern_pairs, 1);
        assert_eq!(visual.stats.snapshot_maps, 1);
        assert_eq!(visual.stats.snapshot_pairs, 1);
        assert!(visual.warnings.is_empty(), "{:?}", visual.warnings);
    }

    /// With no modern map the snapshot maps select the model `.smb` set.
    #[test]
    fn the_snapshot_maps_select_the_model_without_a_modern_map() {
        let mut w = DesignWriter::default();
        w.bodies_and_nodes(&[(248, "BREP.snap.smb", 3, 0, 1)]);
        w.map(1001, MapKind::Snapshot, Some("BREP.snap.smb"), &[(3, 248)]);
        let (meta, bulk) = w.streams();
        let seg = Segment::parse(&meta, &bulk).expect("the written streams parse");
        let visual = Visual::read(&seg, "test.f3d");
        assert_eq!(*visual.model(), ModelSet::Selected(vec![SelectedBlob { blob: "BREP.snap.smb".into(), selectors: vec![3] }]));
        assert!(visual.warnings.is_empty(), "{:?}", visual.warnings);
    }

    /// A modern map with no pair and a `.smbh` basename names no body, so the snapshot maps select
    /// the model.
    #[test]
    fn an_empty_modern_map_with_a_basename_leaves_the_snapshot_maps_the_model() {
        let mut w = DesignWriter::default();
        w.bodies_and_nodes(&[(248, "BREP.snap.smb", 3, 0, 1)]);
        w.map(1000, MapKind::Modern, Some("BREP.modern.smbh"), &[]);
        w.map(1001, MapKind::Snapshot, Some("BREP.snap.smb"), &[(3, 248)]);
        let (meta, bulk) = w.streams();
        let seg = Segment::parse(&meta, &bulk).expect("the written streams parse");
        let visual = Visual::read(&seg, "test.f3d");
        assert_eq!(*visual.model(), ModelSet::Selected(vec![SelectedBlob { blob: "BREP.snap.smb".into(), selectors: vec![3] }]));
        assert!(visual.warnings.is_empty(), "{:?}", visual.warnings);
    }

    /// A modern map with no pair and no basename selects nothing: a design without a body is not
    /// a design whose every blob is a body.
    #[test]
    fn an_empty_modern_map_with_no_basename_selects_no_body() {
        let mut w = DesignWriter::default();
        w.bodies_and_nodes(&[(248, "BREP.snap.smb", 3, 0, 1)]);
        w.map(1000, MapKind::Modern, None, &[]);
        w.map(1001, MapKind::Snapshot, Some("BREP.snap.smb"), &[(3, 248)]);
        let (meta, bulk) = w.streams();
        let seg = Segment::parse(&meta, &bulk).expect("the written streams parse");
        let visual = Visual::read(&seg, "test.f3d");
        assert_eq!(*visual.model(), ModelSet::Empty);
        assert_eq!(visual.warnings.len(), 1, "{:?}", visual.warnings);
        assert!(visual.warnings[0].contains("select no body"), "{:?}", visual.warnings);
    }

    /// A design with maps that select no body imports none, and says so.
    #[test]
    fn maps_that_select_no_body_select_nothing_and_say_so() {
        let mut w = DesignWriter::default();
        w.class(classes::BODY, "", 2);
        w.obj(1, classes::BODY, vec![0; 8]);
        w.map(1000, MapKind::Modern, None, &[]);
        let (meta, bulk) = w.streams();
        let seg = Segment::parse(&meta, &bulk).expect("the written streams parse");
        let visual = Visual::read(&seg, "test.f3d");
        assert_eq!(*visual.model(), ModelSet::Empty);
        assert_eq!(visual.warnings.len(), 1, "{:?}", visual.warnings);
        assert!(visual.warnings[0].contains("select no body"), "{:?}", visual.warnings);
    }

    /// A design with no body map at all is every blob, and the import says it has no partition.
    #[test]
    fn a_design_without_a_map_selects_every_blob_and_says_so() {
        let w = DesignWriter::default();
        let (meta, bulk) = w.streams();
        let seg = Segment::parse(&meta, &bulk).expect("the written streams parse");
        let visual = Visual::read(&seg, "test.f3d");
        assert_eq!(*visual.model(), ModelSet::All);
        assert!(visual.model().selects("A/Breps.BlobParts/BREP.any.smb"));
        assert_eq!(visual.warnings.len(), 1, "{:?}", visual.warnings);
        assert!(visual.warnings[0].contains("names no body map"), "{:?}", visual.warnings);
    }

    /// A design that names nothing at all says so, and gives no flags.
    #[test]
    fn a_design_without_bodies_says_nothing() {
        let visual = Visual::unknown("test.f3d", "test.f3d: the document holds no design segment");
        assert_eq!(visual.stats, Stats::default());
        assert_eq!(*visual.model(), ModelSet::All);
        assert_eq!(visual.warnings.len(), 1);
        assert!(visual.warnings[0].contains("every body is imported shown"), "{:?}", visual.warnings);
    }
}
