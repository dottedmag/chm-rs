// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

//! Read Microsoft Compiled HTML Help (CHM) archives.
//!
//! # Quick start
//!
//! Ordinary paths begin with `/` and directory paths end in `/`. [`Chm::entry`]
//! matches ASCII case-insensitively, including for synthesized directories.
//!
//! Start at [`Chm::root_entry`]. [`Entry::children`] lists immediate children
//! and [`Entry::children_tree`] walks the whole subtree.
//! Use [`Chm::open_files`] when a help archive has companion files to index together.
//!
//! ```no_run
//! # fn main() -> std::io::Result<()> {
//! use std::io;
//!
//! let archive = chm_rs::Chm::open("manual.chm")?;
//! for entry in archive.root_entry().children_tree() {
//!     if !entry.is_dir() && !entry.is_internal() {
//!         let mut reader = archive.open_entry(&entry)?;
//!         let bytes = io::copy(&mut reader, &mut io::sink())?;
//!         println!("{}: {bytes} bytes", String::from_utf8_lossy(entry.path().as_bytes()));
//!     }
//! }
//! # Ok(())
//! # }
//! ```

mod compression;
mod directory;
mod entry_path;
mod fts;
mod metadata;
mod windows;

use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, Read, Seek, SeekFrom};
use std::path::Path;
use std::{ptr, sync::Mutex};

use compression::Compression;
use directory::Directory;
pub use directory::{Children, Entry, EntryId};
pub use entry_path::{EntryPath, EntryPathBuf};
pub use fts::{SearchHit, SearchMode};
pub use metadata::{Metadata, WindowRect, WindowSettings};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Section {
    Uncompressed,
    MsCompressed,
    Other(u64),
}

#[derive(Clone, Copy, Debug)]
struct Location {
    source: usize,
    section: Section,
    offset: u64,
    len: u64,
}

/// One or more CHM files with a shared directory and entry data read on demand.
pub struct Chm<R = File> {
    directory: Directory,
    files: Vec<ArchiveFile<R>>,
}

struct ArchiveFile<R> {
    internal: HashMap<Box<[u8]>, Location>,
    data: Mutex<ArchiveData<R>>,
}

struct ArchiveData<R> {
    source: R,
    data_offset: u64,
    data_len: u64,
    compression: Option<Compression>,
}

impl<R> fmt::Debug for Chm<R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Chm")
            .field("directory", &self.directory)
            .field("file_count", &self.files.len())
            .finish_non_exhaustive()
    }
}

impl Chm<File> {
    /// Open a CHM file and index its directory.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::open_files([path])
    }

    /// Open an ordered list of CHM files as a single archive.
    ///
    /// Paths shared by multiple files resolve to the last file in the list.
    /// Directory traversal combines children from all files.
    ///
    /// # Errors
    ///
    /// Returns an error if the list is empty or any file cannot be opened or indexed.
    pub fn open_files<P: AsRef<Path>>(paths: impl IntoIterator<Item = P>) -> io::Result<Self> {
        Self::index_sources(paths.into_iter().map(File::open))
    }
}

impl<R: Read + Seek> Chm<R> {
    /// Load the directory of an archive starting at byte zero of `source`.
    ///
    /// # Errors
    ///
    /// Unsupported ITSF versions produce [`io::ErrorKind::Unsupported`].
    pub fn from_source(source: R) -> io::Result<Self> {
        Self::from_sources([source])
    }

    /// Index one or more CHM sources ordered as in [`Chm::open_files`].
    ///
    /// The directory of each source is read starting at byte zero. An empty
    /// list returns [`io::ErrorKind::InvalidInput`].
    pub fn from_sources(sources: impl IntoIterator<Item = R>) -> io::Result<Self> {
        Self::index_sources(sources.into_iter().map(Ok))
    }

    fn index_sources(sources: impl IntoIterator<Item = io::Result<R>>) -> io::Result<Self> {
        let mut files = Vec::new();
        let mut entries = Vec::new();
        for source in sources {
            let mut source = source?;
            let file_len = source.seek(SeekFrom::End(0))?;
            let (data_offset, mut stored) = directory::parse(&mut source, file_len, files.len())?;
            let mut internal = HashMap::new();
            for entry in &stored {
                if directory::is_internal_path(&entry.path) {
                    internal
                        .entry(entry.path.to_ascii_lowercase().into_boxed_slice())
                        .or_insert(entry.location);
                }
            }
            files.push(ArchiveFile {
                internal,
                data: Mutex::new(ArchiveData {
                    source,
                    data_offset,
                    data_len: file_len - data_offset,
                    compression: None,
                }),
            });
            entries.append(&mut stored);
        }
        if files.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "no CHM sources",
            ));
        }
        let directory = Directory::new(entries, files.len());
        Ok(Self { directory, files })
    }

    /// Look up a full archive path, using ASCII case-insensitive comparison.
    /// Directory paths include their trailing slash.
    pub fn entry(&self, path: impl AsRef<[u8]>) -> Option<Entry<'_>> {
        self.directory.entry(path)
    }

    /// Look up the exact entry identified by [`Entry::id`].
    ///
    /// An ID from another archive instance returns `None`.
    pub fn entry_by_id(&self, id: &EntryId) -> Option<Entry<'_>> {
        self.directory.entry_by_id(id)
    }

    /// The root directory, synthesized if the archive omits its record.
    pub fn root_entry(&self) -> Entry<'_> {
        self.directory.root_entry()
    }

    /// Open the exact file returned by lookup or traversal.
    ///
    /// # Errors
    ///
    /// Entries from another archive produce [`io::ErrorKind::InvalidInput`].
    /// Directories produce [`io::ErrorKind::IsADirectory`].
    /// Errors in entry data surface during reads.
    pub fn open_entry(&self, entry: &Entry<'_>) -> io::Result<EntryReader<'_, R>> {
        if !ptr::eq(&self.directory, entry.directory) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "CHM entry belongs to another archive",
            ));
        }
        let location = entry
            .location()
            .filter(|_| !entry.is_dir())
            .ok_or_else(|| io::Error::from(io::ErrorKind::IsADirectory))?;
        Ok(self.files[location.source].reader(location))
    }
}

impl<R> ArchiveFile<R> {
    fn internal_entry(&self, path: &str) -> Option<Location> {
        self.internal
            .get(path.to_ascii_lowercase().as_bytes())
            .copied()
    }

    fn reader(&self, location: Location) -> EntryReader<'_, R> {
        EntryReader {
            file: self,
            location,
            pos: 0,
        }
    }
}

impl<R: Read + Seek> ArchiveData<R> {
    fn read(
        &mut self,
        file: &ArchiveFile<R>,
        location: Location,
        offset: u64,
        buffer: &mut [u8],
    ) -> io::Result<usize> {
        let len = location.len.saturating_sub(offset).min(buffer.len() as u64) as usize;
        if len == 0 {
            return Ok(0);
        }
        let buffer = &mut buffer[..len];
        let start = add_offset(location.offset, offset)?;

        match location.section {
            Section::Uncompressed => {
                let truncated =
                    || io::Error::new(io::ErrorKind::UnexpectedEof, "truncated CHM entry");
                if add_offset(start, len as u64)? > self.data_len {
                    return Err(truncated());
                }
                self.source
                    .seek(SeekFrom::Start(self.data_offset + start))?;
                match self.source.read(buffer)? {
                    0 => Err(truncated()),
                    read => Ok(read),
                }
            }
            Section::MsCompressed => {
                if self.compression.is_none() {
                    let metadata = compression::METADATA.map(|name| file.internal_entry(name));
                    self.compression = Some(Compression::new(
                        &mut self.source,
                        self.data_offset,
                        self.data_len,
                        metadata,
                    )?);
                }
                self.compression
                    .as_mut()
                    .expect("compression initialized")
                    .read(&mut self.source, start, buffer)
            }
            Section::Other(section) => Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unsupported CHM storage section {section}"),
            )),
        }
    }
}

/// A reader bounded by one archive entry. The entry's first byte is at seek offset zero.
///
/// Readers have independent positions. Entries from the same file share its
/// source and decompression cache.
///
/// If the backing source ends before a stored entry does, reading returns
/// [`io::ErrorKind::UnexpectedEof`].
pub struct EntryReader<'a, R> {
    file: &'a ArchiveFile<R>,
    location: Location,
    pos: u64,
}

impl<R> fmt::Debug for EntryReader<'_, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EntryReader")
            .field("len", &self.location.len)
            .field("pos", &self.pos)
            .finish_non_exhaustive()
    }
}

impl<R: Read + Seek> Read for EntryReader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let len = self
            .file
            .data
            .lock()
            .map_err(|_| io::Error::other("CHM reader state poisoned"))?
            .read(self.file, self.location, self.pos, buffer)?;
        self.pos += len as u64;
        Ok(len)
    }
}

impl<R: Read + Seek> Seek for EntryReader<'_, R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.pos = match position {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::End(delta) => self.location.len.checked_add_signed(delta),
            SeekFrom::Current(delta) => self.pos.checked_add_signed(delta),
        }
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid CHM entry seek"))?;
        Ok(self.pos)
    }
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn unsupported(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, message)
}

fn add_offset(base: u64, offset: u64) -> io::Result<u64> {
    base.checked_add(offset)
        .ok_or_else(|| invalid("CHM offset overflow"))
}

fn read_exact_at(source: &mut (impl Read + Seek), offset: u64, buf: &mut [u8]) -> io::Result<()> {
    source.seek(SeekFrom::Start(offset))?;
    source.read_exact(buf)
}

fn read_string_at(source: &mut (impl BufRead + Seek), offset: u64) -> io::Result<Vec<u8>> {
    source.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    source.read_until(0, &mut bytes)?;
    if bytes.pop() != Some(0) {
        return Err(invalid("unterminated CHM string"));
    }
    Ok(bytes)
}

fn field<const N: usize>(data: &[u8], offset: usize) -> io::Result<[u8; N]> {
    data.get(offset..)
        .and_then(|data| data.first_chunk())
        .copied()
        .ok_or_else(|| invalid("truncated CHM field"))
}

fn u32_at(data: &[u8], offset: usize) -> io::Result<u32> {
    field(data, offset).map(u32::from_le_bytes)
}

fn u64_at(data: &[u8], offset: usize) -> io::Result<u64> {
    field(data, offset).map(u64::from_le_bytes)
}

#[cfg(test)]
mod tests;
