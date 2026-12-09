// SPDX-License-Identifier: MIT
// Adapted from MitCad core/f3d-decode/src/classes.rs (MIT), see ATTRIBUTION.md.
//! The class GUIDs of the design stream that a body's visibility is recorded in.
//!
//! MitCad's whole table (562 lines: bodies, sketches, features, joints) is not ported: a body
//! import reads a browser node and the body it names. The body map's own classes and the light
//! bulb's version are [`super::appearance`]'s, since they only that reader uses.

/// A body's browser node (`appearance::body_nodes`): `str16 node GUID | u8 out | u8 light bulb |
/// ref body`. The record a body input refers to.
pub const BODY_RECORD: &str = "D26351F0-5940-4D23-AA20-2C35475A6D9E";

/// A body of the design: its object id is the body's design entity, which holds its name, its
/// folder, its appearance and its light bulb.
pub const BODY: &str = "D3937028-C20C-4E65-B010-94AD418A5C20";
