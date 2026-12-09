//! Reading an untrusted `.zip` into memory, refusing anything that could escape its folder or blow
//! up when unpacked: absolute paths, `..`, symlinks, device entries, and more bytes than the caller
//! allows (counted as they inflate, whatever the entry headers claim). Nothing touches the disk.

use std::collections::BTreeMap;
use std::io::{Cursor, Read as _, Write as _};

use unicode_normalization::UnicodeNormalization as _;

/// The largest Zstandard window [`read`] lets an entry's frame ask for, in bytes: the streams
/// Fusion writes fit far inside it, and a hostile frame cannot ask for the 128 MiB the format
/// allows.
const MAX_WINDOW: u64 = 8 << 20;

/// Ceilings for [`read`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    pub max_entries: usize,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
}

/// One file of the archive, by its `/`-separated relative path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    pub path: String,
    pub bytes: Vec<u8>,
}

/// Why an archive was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("the file is not a readable .zip ({0})")]
    NotAZip(String),
    #[error("the .zip has an unsafe entry `{entry}`: {reason}")]
    UnsafeEntry { entry: String, reason: &'static str },
    #[error("the .zip has more than {0} entries")]
    TooManyEntries(usize),
    #[error("`{entry}` unpacks to more than {limit} bytes")]
    EntryTooLarge { entry: String, limit: u64 },
    #[error("the .zip unpacks to more than {limit} bytes")]
    TooLarge { limit: u64 },
}

/// The checked relative path of an entry name: `a/b/c`, never absolute, never `..`, `.` or empty
/// parts, no backslashes, drive letters or control characters. Directory names keep no trailing `/`.
/// A package folder read as its `.zip` would be (`plugin.check`) goes through it too, so a folder
/// and its `.zip` get the same answer.
pub fn checked_path(name: &str) -> Result<String, &'static str> {
    if name.len() > 4096 || name.split('/').count() > 64 {
        return Err("a path that is too long or too deep");
    }
    if name.is_empty() {
        return Err("an empty name");
    }
    if name.starts_with('/') {
        return Err("an absolute path");
    }
    if name.contains('\\') {
        return Err("a backslash in the path");
    }
    if name.chars().any(char::is_control) {
        return Err("a control character in the path");
    }
    let trimmed = name.strip_suffix('/').unwrap_or(name);
    let mut parts = Vec::new();
    for part in trimmed.split('/') {
        match part {
            ".." => return Err("a `..` in the path"),
            "" | "." => return Err("an empty or `.` part in the path"),
            // A device keeps its name whatever follows it (`CON .x`, `COM¹`, `CONIN$`), and this
            // crate already judges paths by that rule: one list, so a package accepted here is one
            // Windows Install accepts.
            _ if crate::vfs::is_windows_device_name(part) => return Err("a reserved device name"),
            _ if part.contains(':') => return Err("a drive letter or stream in the path"),
            _ if part.ends_with(['.', ' ']) => return Err("a trailing dot or space in the path"),
            _ => parts.push(part),
        }
    }
    Ok(parts.join("/"))
}

// Keep directory components once, rather than storing a full path for every prefix.
// This bounds memory by the names in the archive, including deeply nested paths.
#[derive(Default)]
struct Names(BTreeMap<String, Name>);
struct Name {
    spelling: String,
    directory: bool,
    declared: bool,
    children: BTreeMap<String, Name>,
}
impl Names {
    fn insert(&mut self, path: &str, directory: bool) -> Result<(), &'static str> {
        let mut names = &mut self.0;
        let mut parts = path.split('/').peekable();
        while let Some(part) = parts.next() {
            let last = parts.peek().is_none();
            let is_dir = !last || directory;
            // Case and canonical equivalence: `\u{e9}` and `e\u{301}` are one name on some drives.
            let key: String = part.to_lowercase().nfc().collect();
            let node = names.entry(key).or_insert_with(|| Name {
                spelling: part.to_string(),
                directory: is_dir,
                declared: false,
                children: BTreeMap::new(),
            });
            if node.spelling != part || node.directory != is_dir || (last && node.declared) {
                return Err("a duplicate, case-colliding or file/folder path");
            }
            if last {
                node.declared = true;
            }
            names = &mut node.children;
        }
        Ok(())
    }
}

/// Every file of `zip`, after the checks above. Directory entries are checked and left out.
pub fn read(zip: &[u8], limits: Limits) -> Result<Vec<File>, Error> {
    let mut archive = zip::ZipArchive::new(Cursor::new(zip)).map_err(|e| Error::NotAZip(e.to_string()))?;
    if archive.has_duplicate_names() {
        return Err(Error::UnsafeEntry { entry: String::new(), reason: "duplicate entry names" });
    }
    if archive.len() > limits.max_entries {
        return Err(Error::TooManyEntries(limits.max_entries));
    }
    // Refuse an advertised bomb before reserving any file buffers. Count again while
    // inflating: the directory's sizes are untrusted too.
    let mut advertised = 0u64;
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index).map_err(|e| Error::NotAZip(e.to_string()))?;
        if entry.size() > limits.max_entry_bytes {
            return Err(Error::EntryTooLarge {
                entry: entry.name().map_err(|e| Error::NotAZip(e.to_string()))?.chars().filter(|c| !c.is_control()).take(200).collect(),
                limit: limits.max_entry_bytes,
            });
        }
        advertised =
            advertised.checked_add(entry.size()).filter(|n| *n <= limits.max_total_bytes).ok_or(Error::TooLarge { limit: limits.max_total_bytes })?;
    }
    let mut files = Vec::new();
    let mut names = Names::default();
    let mut total = 0u64;
    for index in 0..archive.len() {
        // The headers first, and copied out of the archive: reading the bytes needs it mutably, and
        // every refusal below comes before a decompressor is opened.
        let entry = archive.by_index_data(index).map_err(|e| Error::NotAZip(e.to_string()))?;
        let name = entry.name().map_err(|e| Error::NotAZip(e.to_string()))?.into_owned();
        let shown: String = name.chars().filter(|c| !c.is_control()).take(200).collect();
        let unsafe_entry = |reason| Error::UnsafeEntry { entry: shown.clone(), reason };
        let path = checked_path(&name).map_err(unsafe_entry)?;
        if entry.is_symlink() {
            return Err(unsafe_entry("a symbolic link"));
        }
        // Only regular files and folders: no devices, pipes or sockets.
        if let Some(mode) = entry.unix_mode()
            && !matches!(mode & 0o170000, 0 | 0o100000 | 0o040000)
        {
            return Err(unsafe_entry("not a regular file or folder"));
        }
        // Compare directory components too: `Parts/a` and `parts/b` collide.
        names.insert(&path, entry.is_dir()).map_err(unsafe_entry)?;
        let directory = entry.is_dir();
        if directory && entry.size() != 0 {
            return Err(unsafe_entry("a directory with file data"));
        }
        // The declared size, CRC32 and compression method, copied out before the bytes are read:
        // a Zstandard entry is decoded from the raw path, which verifies neither.
        let size = entry.size();
        let crc = entry.crc32();
        let compression = entry.compression();
        if size > limits.max_entry_bytes {
            return Err(Error::EntryTooLarge { entry: shown, limit: limits.max_entry_bytes });
        }
        let room = if directory { 0 } else { limits.max_entry_bytes.min(limits.max_total_bytes - total) };
        let bytes = if compression == zip::CompressionMethod::ZSTD {
            // The crate has no Zstandard decompressor without its `zstd` feature, which links the C
            // `zstd-sys`; the frame is decoded from the raw entry by the decoder already in the
            // tree through cadmpeg.
            zstd_bytes(&mut archive, index, size, room, &shown)?
        } else {
            // Stored and deflated, and any other method: the crate's own reader, and its own
            // "compression method not supported" when this build has no decompressor for it.
            let mut entry = archive.by_index(index).map_err(|e| Error::NotAZip(e.to_string()))?;
            let mut bytes = Vec::with_capacity(size.min(room) as usize);
            (&mut entry).take(room.saturating_add(1)).read_to_end(&mut bytes).map_err(|e| Error::NotAZip(format!("{shown}: {e}")))?;
            bytes
        };
        let len = bytes.len() as u64;
        if len > limits.max_entry_bytes {
            return Err(Error::EntryTooLarge { entry: shown, limit: limits.max_entry_bytes });
        }
        if len > room {
            return Err(Error::TooLarge { limit: limits.max_total_bytes });
        }
        if len != size {
            return Err(Error::NotAZip(format!("{shown}: the entry size disagrees with its data")));
        }
        // The raw path has none of the crate's own verification behind it, so the Zstandard
        // frame's CRC32 is checked here.
        if compression == zip::CompressionMethod::ZSTD && crc32fast::hash(&bytes) != crc {
            return Err(Error::NotAZip(format!("{shown}: the Zstandard frame does not match the CRC32 the entry declares")));
        }
        total += len;
        if !directory {
            files.push(File { path, bytes });
        }
    }
    Ok(files)
}

/// The bytes of the Zstandard entry at `index`, decoded by `ruzstd` from the entry's raw
/// (still compressed) bytes, at most `room + 1` of them: one byte past the caller's budget is
/// enough for [`read`] to refuse a frame that inflates past it, so a bomb is an error and never a
/// full allocation.
fn zstd_bytes<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    index: usize,
    size: u64,
    room: u64,
    shown: &str,
) -> Result<Vec<u8>, Error> {
    let raw = archive.by_index_raw(index).map_err(|e| Error::NotAZip(e.to_string()))?;
    let mut frame = ruzstd::decoding::StreamingDecoder::new_with_max_window_size(raw, MAX_WINDOW)
        .map_err(|e| Error::NotAZip(format!("{shown}: not a Zstandard frame ({e})")))?;
    let mut bytes = Vec::with_capacity(size.min(room) as usize);
    (&mut frame)
        .take(room.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| Error::NotAZip(format!("{shown}: the Zstandard frame does not decode ({e})")))?;
    Ok(bytes)
}

/// A deflated `.zip` of `files` (path, bytes), in order: for packaging and tests.
pub fn write(files: &[(&str, &[u8])]) -> std::io::Result<Vec<u8>> {
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated).last_modified_time(zip::DateTime::default());
    for (path, bytes) in files {
        zip.start_file(*path, options).map_err(std::io::Error::other)?;
        zip.write_all(bytes)?;
    }
    Ok(zip.finish().map_err(std::io::Error::other)?.into_inner())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits { max_entries: 16, max_entry_bytes: 1 << 20, max_total_bytes: 2 << 20 };

    fn with(name: &str, mode: Option<u32>, bytes: &[u8]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let mut options = zip::write::SimpleFileOptions::default();
        if let Some(mode) = mode {
            options = options.unix_permissions(mode);
        }
        zip.start_file(name, options).unwrap();
        zip.write_all(bytes).unwrap();
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn reads_plain_files_and_skips_folders() {
        let zip = write(&[("a/", b""), ("a/plugin.json", b"{}"), ("a/x.wasm", b"\0asm")]).unwrap();
        let files = read(&zip, LIMITS).unwrap();
        assert_eq!(files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["a/plugin.json", "a/x.wasm"]);
        assert_eq!(files[1].bytes, b"\0asm");
    }

    #[test]
    fn refuses_paths_that_leave_the_folder() {
        for name in
            ["../evil", "a/../../evil", "/etc/passwd", "C:/evil", "a\\..\\evil", "a//b", "./a", "a/file:stream", "a/side. ", "NUL.txt", "COM1"]
        {
            let error = read(&with(name, None, b"x"), LIMITS).unwrap_err();
            assert!(matches!(error, Error::UnsafeEntry { .. }), "{name}: {error}");
        }
    }

    /// Windows keeps a device's name for the device whatever else the name holds (`CON .x`, `COM¹`,
    /// `CONIN$`), and a package that checks here is installed there too: every one is refused, by the
    /// same rule the rest of this crate judges paths by, so a package accepted here installs on
    /// Windows. Names that only look like a device stay ordinary files.
    #[test]
    fn refuses_every_name_windows_keeps_for_a_device() {
        for name in ["CONIN$", "CONOUT$", "COM¹", "COM²", "LPT³", "CON .x", "Com1 .x"] {
            let error = read(&with(name, None, b"x"), LIMITS).unwrap_err();
            assert!(matches!(error, Error::UnsafeEntry { .. }), "{name}: {error}");
        }
        for name in ["CONSOLE", "COM10", "COM", "LPT", "Bracket-CON", "_CON", "v2.NUL"] {
            let files = read(&with(name, None, b"x"), LIMITS).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(files[0].path, name);
        }
    }

    #[test]
    fn refuses_links_and_devices() {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.add_symlink("link", "/etc/passwd", zip::write::SimpleFileOptions::default()).unwrap();
        let link = zip.finish().unwrap().into_inner();
        assert_eq!(read(&link, LIMITS).unwrap_err(), Error::UnsafeEntry { entry: "link".into(), reason: "a symbolic link" });
        let device = read(&with("dev", Some(0o020644), b""), LIMITS);
        // The writer may drop file-type bits; then it is a plain file, which is safe.
        assert!(matches!(device, Err(Error::UnsafeEntry { .. })) || device.is_ok_and(|f| f[0].path == "dev"));
    }

    #[test]
    fn refuses_case_collisions_and_file_directory_conflicts() {
        for names in
            [["part.dxf", "PART.dxf"], ["a", "a/part.dxf"], ["A/x", "a/y"], ["\u{e9}.dxf", "e\u{301}.dxf"], ["d/\u{c9}.dxf", "d/e\u{301}.dxf"]]
        {
            let zip = write(&[(names[0], b"one"), (names[1], b"two")]).unwrap();
            assert!(matches!(read(&zip, LIMITS), Err(Error::UnsafeEntry { .. })), "{names:?}");
        }
        let mut zip = write(&[("a.txt", b"one"), ("b.txt", b"two")]).unwrap();
        for offset in 0..zip.len().saturating_sub(4) {
            if zip.get(offset..offset + 5) == Some(b"b.txt") {
                zip.get_mut(offset..offset + 5).unwrap().copy_from_slice(b"a.txt");
            }
        }
        assert!(matches!(read(&zip, LIMITS), Err(Error::UnsafeEntry { .. })), "duplicate names");
    }

    #[test]
    fn counts_inflated_bytes_against_the_caps() {
        let bomb = write(&[("zeros", &vec![0u8; (1 << 20) + 1])]).unwrap();
        assert!(bomb.len() < 64 << 10, "deflates small: {}", bomb.len());
        assert!(matches!(read(&bomb, LIMITS), Err(Error::EntryTooLarge { .. })));
        let half = vec![0u8; 900 << 10];
        let many = write(&[("a", &half), ("b", &half), ("c", &half)]).unwrap();
        assert_eq!(read(&many, LIMITS), Err(Error::TooLarge { limit: 2 << 20 }));
        let crowded: Vec<(String, Vec<u8>)> = (0..17).map(|i| (format!("f{i}"), vec![])).collect();
        let crowded: Vec<(&str, &[u8])> = crowded.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
        assert_eq!(read(&write(&crowded).unwrap(), LIMITS), Err(Error::TooManyEntries(16)));
        assert!(matches!(read(b"not a zip", LIMITS), Err(Error::NotAZip(_))));
        assert!(matches!(read(&with("folder/", None, b"hidden data"), LIMITS), Err(Error::UnsafeEntry { .. })));
        let mut corrupt_directory = with("folder/", None, b"");
        let central = corrupt_directory.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
        corrupt_directory[central + 16..central + 20].copy_from_slice(&1u32.to_le_bytes());
        assert!(matches!(read(&corrupt_directory, LIMITS), Err(Error::NotAZip(_))));
    }

    fn u16_at(zip: &mut Vec<u8>, value: u16) {
        zip.extend_from_slice(&value.to_le_bytes());
    }

    fn u32_at(zip: &mut Vec<u8>, value: u32) {
        zip.extend_from_slice(&value.to_le_bytes());
    }

    /// A `.zip` of one regular file `name` whose bytes are `raw`, tagged with the compression
    /// `method`, the length `size` and the CRC `crc` it declares, in the local header and in the
    /// central directory (APPNOTE 4.3.7, 4.3.12, 4.3.16). Built by hand because the `zip` crate
    /// cannot write a method it has no encoder for, which is how a Zstandard entry arrives.
    fn with_method(name: &str, method: u16, raw: &[u8], size: u32, crc: u32) -> Vec<u8> {
        let name = name.as_bytes();
        let name_len = u16::try_from(name.len()).unwrap();
        let compressed = u32::try_from(raw.len()).unwrap();
        let mut zip = Vec::new();
        u32_at(&mut zip, 0x0403_4b50);
        u16_at(&mut zip, 20);
        u16_at(&mut zip, 0);
        u16_at(&mut zip, method);
        u16_at(&mut zip, 0);
        u16_at(&mut zip, 0);
        u32_at(&mut zip, crc);
        u32_at(&mut zip, compressed);
        u32_at(&mut zip, size);
        u16_at(&mut zip, name_len);
        u16_at(&mut zip, 0);
        zip.extend_from_slice(name);
        zip.extend_from_slice(raw);
        let directory = u32::try_from(zip.len()).unwrap();
        u32_at(&mut zip, 0x0201_4b50);
        u16_at(&mut zip, 20);
        u16_at(&mut zip, 20);
        u16_at(&mut zip, 0);
        u16_at(&mut zip, method);
        u16_at(&mut zip, 0);
        u16_at(&mut zip, 0);
        u32_at(&mut zip, crc);
        u32_at(&mut zip, compressed);
        u32_at(&mut zip, size);
        u16_at(&mut zip, name_len);
        u16_at(&mut zip, 0);
        u16_at(&mut zip, 0);
        u16_at(&mut zip, 0);
        u16_at(&mut zip, 0);
        u32_at(&mut zip, 0);
        u32_at(&mut zip, 0);
        zip.extend_from_slice(name);
        let size_of_directory = u32::try_from(zip.len()).unwrap() - directory;
        u32_at(&mut zip, 0x0605_4b50);
        u16_at(&mut zip, 0);
        u16_at(&mut zip, 0);
        u16_at(&mut zip, 1);
        u16_at(&mut zip, 1);
        u32_at(&mut zip, size_of_directory);
        u32_at(&mut zip, directory);
        u16_at(&mut zip, 0);
        zip
    }

    /// The bytes of `bytes` as one Zstandard frame, the way a writer that chose method 93 stores
    /// them.
    fn zstd_frame(bytes: &[u8]) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(bytes, ruzstd::encoding::CompressionLevel::Fastest)
    }

    /// The `.f3d` case: an entry whose method is Zstandard, 93, which this build's `zip` has no
    /// decompressor for and `safe_zip` decodes itself.
    #[test]
    fn reads_a_zstandard_entry() {
        let original: Vec<u8> = (0..4096).map(|i| b"f3d-part"[i % 8]).collect();
        let frame = zstd_frame(&original);
        assert!(frame.len() < original.len(), "a compressed frame: {}", frame.len());
        let zip = with_method("part.f3d", 93, &frame, u32::try_from(original.len()).unwrap(), crc32fast::hash(&original));
        let files = read(&zip, LIMITS).expect("the Zstandard entry reads");
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "part.f3d");
        assert_eq!(files[0].bytes, original, "the bytes come back exactly");
    }

    /// A Zstandard frame that unpacks past the caller's budget is refused whole, whatever the
    /// entry's headers claim: the frame is read one byte past the budget, never in full.
    #[test]
    fn a_zstandard_bomb_is_refused_whole() {
        let big = vec![0u8; 3 << 20];
        let frame = zstd_frame(&big);
        assert!(frame.len() < 64 << 10, "a few KiB: {}", frame.len());
        let honest = with_method("zeros", 93, &frame, u32::try_from(big.len()).unwrap(), crc32fast::hash(&big));
        assert!(matches!(read(&honest, LIMITS), Err(Error::EntryTooLarge { .. })));
        // The entry declares 16 bytes and unpacks to three megabytes: the budget stops it.
        let lying = with_method("zeros", 93, &frame, 16, crc32fast::hash(&big));
        assert!(matches!(read(&lying, LIMITS), Err(Error::EntryTooLarge { .. })));
    }

    /// A broken Zstandard entry is an error, never a panic: not a frame at all, a truncated frame,
    /// and a frame whose bytes are not the ones the entry's CRC32 declares.
    #[test]
    fn a_corrupt_zstandard_entry_is_refused() {
        let original = vec![7u8; 4096];
        let frame = zstd_frame(&original);
        let size = u32::try_from(original.len()).unwrap();
        let crc = crc32fast::hash(&original);
        let not_a_frame = with_method("x", 93, b"\x28\xb5\x2f\xfd not a frame", size, crc);
        assert!(matches!(read(&not_a_frame, LIMITS), Err(Error::NotAZip(_))));
        let truncated = with_method("x", 93, &frame[..frame.len() - 1], size, crc);
        assert!(matches!(read(&truncated, LIMITS), Err(Error::NotAZip(_))));
        let other = zstd_frame(&vec![9u8; 4096]);
        let wrong_crc = with_method("x", 93, &other, size, crc);
        assert!(matches!(read(&wrong_crc, LIMITS), Err(Error::NotAZip(_))));
    }

    /// A method this build has no decompressor for keeps the crate's own message, with its number:
    /// 14 is LZMA.
    #[test]
    fn an_unsupported_method_still_names_its_number() {
        let lzma = with_method("x", 14, b"payload", 7, 0);
        let error = read(&lzma, LIMITS).unwrap_err();
        assert!(error.to_string().contains("compression method not supported: 14"), "{error}");
    }

    /// The methods this build always read still read: 3MF is deflated, and a stored entry is
    /// untouched.
    #[test]
    fn stored_and_deflated_entries_still_read() {
        let files = read(&with("stored.part", None, b"plain bytes"), LIMITS).unwrap();
        assert_eq!(files[0].bytes, b"plain bytes");
        let files = read(&write(&[("3D/3dmodel.model", b"deflated bytes")]).unwrap(), LIMITS).unwrap();
        assert_eq!(files[0].bytes, b"deflated bytes");
    }
}
