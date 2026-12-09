// SPDX-License-Identifier: MIT
// Adapted from MitCad core/asm/src/asm/mod.rs (MIT), see ATTRIBUTION.md.
//! ASM binary files, the `.smb`/`.smbh` body blobs of an `.f3d` file: header,
//! records, and the geometry records and subtype objects they carry.

pub mod file;
pub mod geom;
pub mod history;

#[cfg(test)]
#[path = "testdata.rs"]
pub mod testdata;

#[cfg(test)]
#[path = "writer.rs"]
pub mod writer;

pub mod token;

pub use token::Token;
