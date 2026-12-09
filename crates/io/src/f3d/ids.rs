// SPDX-License-Identifier: MIT
// Adapted from MitCad core/asm/src/ids.rs (MIT), see ATTRIBUTION.md.
// Helpers of the port that the bodies-only import does not call yet: the history import
// (Step 2 of the plan) and the port's own tests use them.
#![allow(dead_code)]
//! Maps and sets keyed by record and entity indices, with a quick hash, and
//! the vector helpers the neutral B-rep model works with.
//!
//! Reading a large design looks up every entity it walks in the history
//! state's view and in sets of entities seen (MitCad mitcad#119: with the
//! standard library's keyed hash, hashing took about a third of the time of
//! finding the inputs and converting the bodies of a design of 15 000 and
//! 23 000 faces). The keys are indices into the file's own records, so a
//! keyed hash protects against nothing here. Nothing may depend on the order
//! of the entries (it differs from the standard library's, which differs from
//! run to run).
//!
//! The vector helpers are here rather than in a crate of their own because
//! the port has no `mitcad-vec3`: points, directions and offsets stay plain
//! `[f64; 3]` arrays and the arithmetic is free functions. The order of the
//! floating-point operations is part of the contract (callers compare results
//! with the file's stored values), so every function is the plain component
//! expression: no fused steps, no iterator sums.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};

/// A point, a direction or an offset.
pub type P3 = [f64; 3];

/// `a + b`.
pub fn add(a: P3, b: P3) -> P3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// `a - b`.
pub fn sub(a: P3, b: P3) -> P3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// `a * s`, every component multiplied.
pub fn scale(a: P3, s: f64) -> P3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

/// The dot product, summed from the first component to the last.
pub fn dot(a: P3, b: P3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// The cross product.
pub fn cross(a: P3, b: P3) -> P3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// The length: `dot(a, a).sqrt()`.
pub fn norm(a: P3) -> f64 {
    dot(a, a).sqrt()
}

/// The distance between two points: the length of `a - b`.
pub fn distance(a: P3, b: P3) -> f64 {
    norm(sub(a, b))
}

/// The unit vector along `v` with a cut-off of the caller's: `None` unless
/// the length is finite and greater than `min`.
pub fn unit_above(v: P3, min: f64) -> Option<P3> {
    let n = norm(v);
    (n > min && n.is_finite()).then(|| scale(v, 1.0 / n))
}

/// A multiplicative hash of integers (the one Rust's own compiler uses for
/// its maps): one rotation, one exclusive or and one multiplication a word.
#[derive(Default, Clone, Copy)]
pub struct IdHasher(u64);

const SEED: u64 = 0x51_7c_c1_b7_27_22_0a_95;

impl IdHasher {
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(SEED);
    }
}

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        for word in words {
            self.add(u64::from_le_bytes(*word));
        }
        if !rest.is_empty() {
            let mut word = [0u8; 8];
            word[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(word));
        }
    }

    fn write_u8(&mut self, i: u8) {
        self.add(u64::from(i));
    }

    fn write_u32(&mut self, i: u32) {
        self.add(u64::from(i));
    }

    fn write_u64(&mut self, i: u64) {
        self.add(i);
    }

    fn write_usize(&mut self, i: usize) {
        self.add(i as u64);
    }
}

/// The hasher's builder.
pub type IdBuild = BuildHasherDefault<IdHasher>;

/// A map keyed by indices.
pub type IdMap<V> = HashMap<usize, V, IdBuild>;

/// A set of indices.
pub type IdSet = HashSet<usize, IdBuild>;

/// A history state's view of a blob: entity -> the record holding its data
/// at the state (`None`: the entity does not exist then); entities not in it
/// are as stored (`asm::history::History::view`).
pub type View = IdMap<Option<usize>>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_and_sets_of_indices() {
        let mut map: IdMap<usize> = IdMap::default();
        let mut set = IdSet::default();
        for i in 0..10_000 {
            map.insert(i * 7, i);
            set.insert(i * 3);
        }
        assert_eq!(map.len(), 10_000);
        assert_eq!(map.get(&(7 * 1234)), Some(&1234));
        assert!(!map.contains_key(&5));
        assert!(set.contains(&9) && !set.contains(&10));
    }

    #[test]
    fn neighbouring_indices_spread() {
        // Consecutive keys differ in the low bits a table indexes by.
        let low = |i: usize| {
            let mut h = IdHasher::default();
            h.write_usize(i);
            h.finish() & 0xff
        };
        let distinct: HashSet<u64> = (0..64).map(low).collect();
        assert!(distinct.len() > 48);
    }

    #[test]
    fn the_vector_arithmetic_is_the_plain_component_expression() {
        let a = [0.1, -2.3, 4.7];
        let b = [-1.9, 0.3, 5.1];
        assert_eq!(add(a, b), [a[0] + b[0], a[1] + b[1], a[2] + b[2]]);
        assert_eq!(sub(a, b), [a[0] - b[0], a[1] - b[1], a[2] - b[2]]);
        assert_eq!(scale(a, 0.3), [a[0] * 0.3, a[1] * 0.3, a[2] * 0.3]);
        assert_eq!(dot(a, b), a[0] * b[0] + a[1] * b[1] + a[2] * b[2]);
        assert_eq!(norm(a), (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt());
        assert_eq!(distance(a, b), norm(sub(a, b)));
        assert_eq!(cross([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]), [0.0, 0.0, 1.0]);
    }

    #[test]
    fn a_unit_vector_has_length_one_and_a_short_one_has_none() {
        let u = unit_above([0.1, -2.3, 4.7], 0.0);
        assert!(u.is_some_and(|u| (norm(u) - 1.0).abs() < 1e-15));
        assert_eq!(unit_above([0.0; 3], 0.0), None);
        assert_eq!(unit_above([f64::INFINITY, 0.0, 0.0], 0.0), None);
        assert_eq!(unit_above([0.5, 0.0, 0.0], 1.0), None);
    }
}
