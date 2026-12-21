// SPDX-License-Identifier: MIT
//! A zip reader for bundles: the central directory, and one entry at a time, stored or deflated,
//! with a size cap. It reads what [`super::zip::ZipWriter`] writes and plain zip in general. A zip64
//! archive is refused when opened; an entry that is encrypted, needs zip64 or uses another method
//! is refused when read.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use flate2::read::DeflateDecoder;

use crate::units::Bytes;

const CENTRAL_HEADER_SIGNATURE: u32 = 0x0201_4B50;
const LOCAL_HEADER_SIGNATURE: u32 = 0x0403_4B50;
const END_RECORD_SIGNATURE: u32 = 0x0605_4B50;
const END_RECORD_SIZE: usize = 22;
const CENTRAL_HEADER_SIZE: usize = 46;
const LOCAL_HEADER_SIZE: usize = 30;
/// The end record is followed by a comment of at most this many bytes.
const COMMENT_MAX: usize = 0xFFFF;
const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;
const FLAG_ENCRYPTED: u16 = 0x0001;
/// Largest central directory read.
const DIRECTORY_MAX: usize = 64 * 1024 * 1024;
/// A 16-bit count of this value means the real one is in a zip64 record.
const ZIP64_COUNT: u16 = 0xFFFF;
/// A 32-bit size or offset of this value means the real one is in a zip64 record.
const ZIP64_VALUE: u32 = 0xFFFF_FFFF;

/// One entry of the central directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryInfo {
    pub name: String,
    method: u16,
    flags: u16,
    compressed: u64,
    /// Uncompressed size.
    pub size: u64,
    local_offset: u64,
}

/// An open zip archive.
#[derive(Debug)]
pub struct ZipReader {
    path: PathBuf,
    file: File,
    entries: Vec<EntryInfo>,
}

fn u16_at(data: &[u8], at: usize) -> u16 {
    data.get(at..at + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32_at(data: &[u8], at: usize) -> u32 {
    data.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl ZipReader {
    /// Opens `path` and reads its central directory.
    pub fn open(path: &Path) -> Result<Self, String> {
        let shown = path.display();
        let mut file = File::open(path).map_err(|e| format!("{shown}: {e}"))?;
        let length = file.metadata().map_err(|e| format!("{shown}: {e}"))?.len();
        let tail_length = usize::try_from(length).unwrap_or(usize::MAX).min(END_RECORD_SIZE + COMMENT_MAX);
        let mut tail = vec![0; tail_length];
        file.seek(SeekFrom::End(-i64::try_from(tail_length).unwrap_or(0)))
            .and_then(|_| file.read_exact(&mut tail))
            .map_err(|e| format!("{shown}: {e}"))?;
        let end = (0..=tail.len().saturating_sub(END_RECORD_SIZE))
            .rev()
            .find(|&at| u32_at(&tail, at) == END_RECORD_SIGNATURE)
            .ok_or_else(|| format!("{shown}: not a zip archive (no end of central directory)"))?;
        let (count, directory_size, directory_offset) =
            (u16_at(&tail, end + 10), u32_at(&tail, end + 12), u32_at(&tail, end + 16));
        if count == ZIP64_COUNT || directory_size == ZIP64_VALUE || directory_offset == ZIP64_VALUE {
            return Err(format!("{shown}: zip64 archives are not supported"));
        }
        let (count, directory_size, directory_offset) =
            (usize::from(count), directory_size as usize, u64::from(directory_offset));
        if directory_size > DIRECTORY_MAX {
            return Err(format!("{shown}: central directory too large"));
        }
        let mut directory = vec![0; directory_size];
        file.seek(SeekFrom::Start(directory_offset))
            .and_then(|_| file.read_exact(&mut directory))
            .map_err(|e| format!("{shown}: cannot read the central directory: {e}"))?;
        let mut entries = Vec::with_capacity(count);
        let mut at = 0;
        for _ in 0..count {
            if u32_at(&directory, at) != CENTRAL_HEADER_SIGNATURE {
                return Err(format!("{shown}: damaged central directory"));
            }
            let name_length = usize::from(u16_at(&directory, at + 28));
            let extra_length = usize::from(u16_at(&directory, at + 30));
            let comment_length = usize::from(u16_at(&directory, at + 32));
            let name_bytes = directory
                .get(at + CENTRAL_HEADER_SIZE..at + CENTRAL_HEADER_SIZE + name_length)
                .ok_or_else(|| format!("{shown}: damaged central directory"))?;
            entries.push(EntryInfo {
                name: String::from_utf8_lossy(name_bytes).into_owned(),
                flags: u16_at(&directory, at + 8),
                method: u16_at(&directory, at + 10),
                compressed: u64::from(u32_at(&directory, at + 20)),
                size: u64::from(u32_at(&directory, at + 24)),
                local_offset: u64::from(u32_at(&directory, at + 42)),
            });
            at += CENTRAL_HEADER_SIZE + name_length + extra_length + comment_length;
        }
        Ok(Self { path: path.to_path_buf(), file, entries })
    }

    /// The entries, in archive order.
    #[must_use]
    pub fn entries(&self) -> &[EntryInfo] {
        &self.entries
    }

    /// The contents of the entry `name`, at most `max` of it; None when there is no such entry.
    pub fn read(&mut self, name: &str, max: Bytes) -> Result<Option<Vec<u8>>, String> {
        let Some(entry) = self.entries.iter().find(|e| e.name == name).cloned() else {
            return Ok(None);
        };
        let shown = format!("{}: {name}", self.path.display());
        if entry.flags & FLAG_ENCRYPTED != 0 {
            return Err(format!("{shown}: encrypted"));
        }
        if [entry.compressed, entry.size, entry.local_offset].contains(&u64::from(ZIP64_VALUE)) {
            return Err(format!("{shown}: zip64 entries are not supported"));
        }
        let mut header = [0; LOCAL_HEADER_SIZE];
        self.file
            .seek(SeekFrom::Start(entry.local_offset))
            .and_then(|_| self.file.read_exact(&mut header))
            .map_err(|e| format!("{shown}: {e}"))?;
        if u32_at(&header, 0) != LOCAL_HEADER_SIGNATURE {
            return Err(format!("{shown}: damaged local header"));
        }
        let skip = i64::from(u16_at(&header, 26)) + i64::from(u16_at(&header, 28));
        self.file.seek(SeekFrom::Current(skip)).map_err(|e| format!("{shown}: {e}"))?;
        let raw = (&mut self.file).take(entry.compressed);
        let mut data = Vec::new();
        let limit = max.get();
        let result = match entry.method {
            METHOD_STORED => raw.take(limit).read_to_end(&mut data),
            METHOD_DEFLATED => DeflateDecoder::new(raw).take(limit).read_to_end(&mut data),
            other => return Err(format!("{shown}: compression method {other} is not supported")),
        };
        result.map_err(|e| format!("{shown}: {e}"))?;
        Ok(Some(data))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[path = "read_tests.rs"]
mod tests;
