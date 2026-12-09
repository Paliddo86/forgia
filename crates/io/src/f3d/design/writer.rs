// SPDX-License-Identifier: MIT
// Adapted from MitCad core/f3d-decode/src/writer.rs (MIT), see ATTRIBUTION.md.
// A writer of synthetic design streams (`MetaStream.dat` and `BulkStream.dat`), built object by
// object from the layouts `stream` reads: the tests of this module and of the `.f3d` import are
// made with it. Not a writer of real designs, and not built outside the tests.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::appearance;
use super::classes;

/// `str8`: u32 length, then bytes.
fn s8(s: &str) -> Vec<u8> {
    let mut v = (s.len() as u32).to_le_bytes().to_vec();
    v.extend(s.as_bytes());
    v
}

/// `str16`: u32 character count, then UTF-16LE.
fn s16(s: &str) -> Vec<u8> {
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut v = (units.len() as u32).to_le_bytes().to_vec();
    v.extend(units.iter().flat_map(|u| u.to_le_bytes()));
    v
}

/// A reference of a design to an object of it: `01 id 00 00`.
fn reference(id: u64) -> Vec<u8> {
    let mut v = vec![1];
    v.extend(id.to_le_bytes());
    v.extend([0, 0]);
    v
}

/// Object id, class index, main body, sub-chunk body.
type WriterObject = (u64, usize, Vec<u8>, Option<Vec<u8>>);

/// A synthetic design: its class table and its objects.
#[derive(Default)]
pub struct DesignWriter {
    /// GUID, parent GUID, class version.
    classes: Vec<(String, String, u32)>,
    objects: Vec<WriterObject>,
}

impl DesignWriter {
    /// Adds a class; returns its index.
    pub fn class(&mut self, guid: &str, parent: &str, version: u32) -> usize {
        self.classes.push((guid.into(), parent.into(), version));
        self.classes.len() - 1
    }

    /// The index of a class added before.
    fn class_index(&self, guid: &str) -> usize {
        self.classes.iter().position(|c| c.0 == guid).unwrap_or_else(|| panic!("class {guid} not added"))
    }

    /// Adds an object of a class (added before) with its body after the header.
    pub fn obj(&mut self, id: u64, guid: &str, body: Vec<u8>) {
        let c = self.class_index(guid);
        self.objects.push((id, c, body, None));
    }

    /// Adds what a design holds when it places `bodies` in its blobs: each body record, its
    /// browser node, and the modern body map of each blob.
    ///
    /// A body is `(entity, blob, selector, out of the design, light bulb)`; the blob is the entry's
    /// file name (`BREP.<guid>.smb`). The map records are written last, since a map's blob name
    /// ends the record and the map's record ends the stream.
    pub fn naming_bodies(&mut self, bodies: &[(u64, &str, u64, u8, u8)]) {
        self.bodies_and_nodes(bodies);
        let mut blobs: Vec<&str> = bodies.iter().map(|(_, blob, _, _, _)| *blob).collect();
        blobs.dedup();
        for (i, blob) in blobs.iter().enumerate() {
            let pairs: Vec<(u64, u64)> =
                bodies.iter().filter(|(_, b, _, _, _)| b == blob).map(|(entity, _, selector, _, _)| (*selector, *entity)).collect();
            self.map(1000 + i as u64, appearance::MapKind::Modern, Some(blob), &pairs);
        }
    }

    /// The body records and browser nodes of `bodies` ([`DesignWriter::naming_bodies`]'s tuple),
    /// for a test that writes the body maps itself.
    pub fn bodies_and_nodes(&mut self, bodies: &[(u64, &str, u64, u8, u8)]) {
        self.ensure_class(classes::BODY, 2);
        self.ensure_class(classes::BODY_RECORD, 2);
        for (entity, _, _, _, _) in bodies {
            self.obj(*entity, classes::BODY, vec![0; 8]);
        }
        for (entity, _, _, out, bulb) in bodies {
            let mut node = s16("9c1f5b3e-0000-4000-8000-000000000001");
            node.extend([*out, *bulb]);
            node.extend(reference(*entity));
            self.obj(entity + 1, classes::BODY_RECORD, node);
        }
    }

    /// A body map record of `kind`: the blob it names (`None`: an empty basename, which names no
    /// blob) and its `(selector, entity)` pairs, in the map's order.
    pub fn map(&mut self, id: u64, kind: appearance::MapKind, blob: Option<&str>, pairs: &[(u64, u64)]) {
        let class = self.ensure_class(kind.class(), 2);
        let mut body = (pairs.len() as u32).to_le_bytes().to_vec();
        for (selector, entity) in pairs {
            body.extend(selector.to_le_bytes());
            body.extend(entity.to_le_bytes());
        }
        // The tail: the body container reference — the first body's browser node, or, for a map
        // with no pair, any object of the segment, since the parser only needs a reference there.
        let tail = pairs.first().map_or_else(|| self.objects.first().map_or(0, |(id, ..)| *id), |(_, entity)| entity + 1);
        body.extend(reference(tail));
        body.extend(s16(blob.unwrap_or_default()));
        self.objects.push((id, class, body, None));
    }

    /// The index of `guid` in the class table, added when it is not there yet.
    fn ensure_class(&mut self, guid: &str, version: u32) -> usize {
        match self.classes.iter().position(|c| c.0 == guid) {
            Some(index) => index,
            None => {
                self.classes.push((guid.into(), String::new(), version));
                self.classes.len() - 1
            }
        }
    }

    /// The MetaStream and the BulkStream.
    pub fn streams(&self) -> (Vec<u8>, Vec<u8>) {
        let mut bulk = Vec::new();
        let mut index = Vec::new();
        let mut subs = Vec::new();
        for (id, class, body, sub) in &self.objects {
            index.push((*id, bulk.len() as u64));
            bulk.extend(s8(&(256 + class).to_string()));
            bulk.extend(id.to_le_bytes());
            bulk.extend(s8(""));
            bulk.extend(body);
            if let Some(sub) = sub {
                subs.push((*id, bulk.len() as u64));
                bulk.extend(s8(&(256 + class).to_string()));
                bulk.extend(id.to_le_bytes());
                bulk.extend(sub);
            }
        }
        let u32b = |v: u32| v.to_le_bytes().to_vec();
        let mut m = s8("Design");
        m.extend(u32b(0));
        m.extend(s16("00000000-0000-0000-0000-000000000000"));
        // Header form A: the writer's 2.0 build in the low 16 bits.
        m.extend(u32b(0x0800_0000 | 20981));
        m.extend(u32b(5));
        m.extend(s8("Design"));
        m.extend(s8(""));
        m.extend(u32b(1));
        m.extend(u32b(0));
        m.extend(u32b(self.classes.len() as u32));
        for (i, (guid, parent, version)) in self.classes.iter().enumerate() {
            m.extend(s8(guid));
            m.extend(s8(parent));
            m.extend(u32b(*version));
            m.extend(s8("Design"));
            let ids: Vec<u64> = self.objects.iter().filter(|o| o.1 == i).map(|o| o.0).collect();
            m.extend(u32b(ids.len() as u32));
            for id in ids {
                m.extend(id.to_le_bytes());
            }
        }
        m.extend(u32b(0)); // named roots
        for list in [&index, &subs] {
            m.extend(u32b(list.len() as u32));
            for (id, off) in list.iter() {
                m.extend(id.to_le_bytes());
                m.extend(off.to_le_bytes());
            }
        }
        let next = self.objects.iter().map(|o| o.0).max().unwrap_or(0) + 1;
        m.extend(next.to_le_bytes());
        m.extend(u32b(0)); // external documents
        (m, bulk)
    }
}
