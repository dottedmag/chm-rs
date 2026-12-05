// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io::{self, Read, Seek};
use std::slice;
use std::sync::Arc;

use crate::{
    EntryPath, Location, Section, add_offset, field, invalid, read_exact_at, u32_at, u64_at,
    unsupported,
};

const ITSP_LEN: usize = 0x54;
const PMGL_LEN: usize = 0x14;
const NO_PAGE: u32 = u32::MAX;

pub(super) struct Directory {
    identity: Arc<()>,
    entries: Vec<EntryRecord>,
    lookup: HashMap<(usize, Box<[u8]>), usize>,
}

impl fmt::Debug for Directory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Directory")
            .field("entry_count", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Directory {
    pub(super) fn new(mut stored: Vec<StoredEntry>, source_count: usize) -> Self {
        if source_count > 1 {
            let owners: HashMap<_, _> = stored
                .iter()
                .map(|entry| (entry.path.to_ascii_lowercase(), entry.location.source))
                .collect();
            // Keep duplicate records from the winning source, as for a single file.
            stored.retain(|entry| {
                owners.get(&entry.path.to_ascii_lowercase()) == Some(&entry.location.source)
            });
        }
        let mut directory = Self {
            identity: Arc::new(()),
            entries: vec![EntryRecord {
                path: Arc::from(b"/".as_slice()),
                path_len: 1,
                location: None,
                children: Vec::new(),
            }],
            lookup: HashMap::with_capacity(stored.len()),
        };
        for entry in stored {
            directory.insert(entry);
        }
        directory
    }

    fn insert(&mut self, entry: StoredEntry) {
        if entry.path.as_ref() == b"/" && self.entries[0].location.is_none() {
            self.entries[0].location = Some(entry.location);
            return;
        }

        let mut parent = 0;
        let mut path_len = 0;
        for component in components(&entry.path) {
            path_len += component.len();
            let location = (path_len == entry.path.len()).then_some(entry.location);
            let next_index = self.entries.len();
            let index = *self
                .lookup
                .entry((parent, component.to_ascii_lowercase().into_boxed_slice()))
                .or_insert(next_index);
            if index == next_index || (location.is_some() && self.entries[index].location.is_some())
            {
                // Keep duplicate records in the walk, with the first record used for lookup.
                self.entries.push(EntryRecord {
                    path: Arc::clone(&entry.path),
                    path_len,
                    location,
                    children: Vec::new(),
                });
                self.entries[parent].children.push(next_index);
            } else if location.is_some() {
                // A stored directory takes the place of its synthesized prefix.
                self.entries[index].path = Arc::clone(&entry.path);
                self.entries[index].location = location;
            }
            parent = index;
        }
    }

    pub(super) fn root_entry(&self) -> Entry<'_> {
        self.entry_at(0)
    }

    pub(super) fn entry(&self, path: impl AsRef<[u8]>) -> Option<Entry<'_>> {
        let path = path.as_ref();
        if path.is_empty() {
            return None;
        }
        if path == b"/" {
            return Some(self.root_entry());
        }
        let mut index = 0;
        for component in components(path) {
            index = *self
                .lookup
                .get(&(index, component.to_ascii_lowercase().into_boxed_slice()))?;
        }
        Some(self.entry_at(index))
    }

    pub(super) fn entry_by_id(&self, id: &EntryId) -> Option<Entry<'_>> {
        Arc::ptr_eq(&self.identity, &id.archive).then(|| self.entry_at(id.index))
    }

    fn entry_at(&self, index: usize) -> Entry<'_> {
        Entry {
            directory: self,
            index,
        }
    }
}

// Keep the initial slash on the first component so rooted paths and metadata
// paths remain distinct even though both are reachable from the root.
fn components(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut start = 0;
    let mut end = usize::from(path.starts_with(b"/") && path.len() > 1);
    path[end..]
        .split_inclusive(|&byte| byte == b'/')
        .map(move |part| {
            end += part.len();
            let component = &path[start..end];
            start = end;
            component
        })
}

pub(super) struct StoredEntry {
    pub(super) path: Arc<[u8]>,
    pub(super) location: Location,
}

pub(super) fn is_internal_path(path: &[u8]) -> bool {
    match path {
        [b'/', b'#' | b'$', ..] => true,
        [b'/', ..] => false,
        _ => true,
    }
}

struct EntryRecord {
    // Implicit directories share a prefix of a stored entry's path.
    path: Arc<[u8]>,
    path_len: usize,
    location: Option<Location>,
    children: Vec<usize>,
}

/// An owned identifier for an entry in one open archive.
///
/// Resolve it with [`Chm::entry_by_id`](crate::Chm::entry_by_id). The ID can
/// outlive the archive without keeping it open.
#[derive(Clone, Debug)]
pub struct EntryId {
    archive: Arc<()>,
    index: usize,
}

/// A file, directory, or internal entry borrowed from the archive index.
pub struct Entry<'a> {
    pub(super) directory: &'a Directory,
    index: usize,
}

impl fmt::Debug for Entry<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("path", &self.path().as_bytes())
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}

impl<'a> Entry<'a> {
    /// An owned identifier for this exact entry, including when paths collide.
    pub fn id(&self) -> EntryId {
        EntryId {
            archive: Arc::clone(&self.directory.identity),
            index: self.index,
        }
    }

    /// The archive path. Synthesized directories use a prefix of a stored path.
    pub fn path(&self) -> EntryPath<'a> {
        let record = self.record();
        EntryPath::from_bytes(&record.path[..record.path_len])
    }

    /// Uncompressed size in bytes.
    pub fn len(&self) -> u64 {
        self.location().map_or(0, |location| location.len)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Directories are identified by a trailing slash.
    pub fn is_dir(&self) -> bool {
        self.path().as_bytes().ends_with(b"/")
    }

    /// Internal paths begin with `/#` or `/$`, or lack a leading slash.
    pub fn is_internal(&self) -> bool {
        is_internal_path(self.path().as_bytes())
    }

    /// List immediate children in order of first appearance in the archive.
    /// Files return `None`.
    pub fn children(&self) -> Option<Children<'a>> {
        self.is_dir().then(|| Children {
            directory: self.directory,
            entries: self.record().children.iter(),
        })
    }

    /// Walk this entry and its descendants in depth-first order.
    pub fn children_tree(&self) -> impl Iterator<Item = Entry<'a>> + use<'a> {
        let directory = self.directory;
        let root = directory.entry_at(self.index);
        let mut levels = vec![self.record().children.iter()];
        std::iter::once(root).chain(std::iter::from_fn(move || {
            while let Some(children) = levels.last_mut() {
                if let Some(&index) = children.next() {
                    let entry = directory.entry_at(index);
                    let children = &entry.record().children;
                    if !children.is_empty() {
                        levels.push(children.iter());
                    }
                    return Some(entry);
                }
                levels.pop();
            }
            None
        }))
    }

    pub(super) fn location(&self) -> Option<Location> {
        self.record().location
    }

    fn record(&self) -> &'a EntryRecord {
        &self.directory.entries[self.index]
    }
}

/// An iterator over the immediate children of a directory.
pub struct Children<'a> {
    directory: &'a Directory,
    entries: slice::Iter<'a, usize>,
}

impl fmt::Debug for Children<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Children")
            .field("remaining", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl<'a> Iterator for Children<'a> {
    type Item = Entry<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        self.entries
            .next()
            .map(|&index| self.directory.entry_at(index))
    }
}

pub(super) fn parse(
    source: &mut (impl Read + Seek),
    file_len: u64,
    source_index: usize,
) -> io::Result<(u64, Vec<StoredEntry>)> {
    let mut header = [0; 0x60];
    read_exact_at(source, 0, &mut header[..0x58])?;
    if &header[..4] != b"ITSF" {
        return Err(invalid("missing ITSF signature"));
    }
    let version = u32_at(&header, 4)?;
    let header_len = u32_at(&header, 8)? as u64;
    let dir_offset = u64_at(&header, 0x48)?;
    let dir_len = u64_at(&header, 0x50)?;
    let dir_end = add_offset(dir_offset, dir_len)?;
    let data_offset = match (version, header_len) {
        (2, 0x58..) => dir_end,
        (3, 0x60..) => {
            read_exact_at(source, 0x58, &mut header[0x58..])?;
            u64_at(&header, 0x58)?
        }
        (2 | 3, _) => return Err(invalid("invalid ITSF header length")),
        _ => return Err(unsupported("unsupported ITSF version")),
    };
    if dir_offset < header_len
        || dir_len < ITSP_LEN as u64
        || dir_end > file_len
        || data_offset > file_len
    {
        return Err(invalid("CHM directory or data section outside archive"));
    }

    let mut itsp = [0; ITSP_LEN];
    read_exact_at(source, dir_offset, &mut itsp)?;
    if &itsp[..4] != b"ITSP" || u32_at(&itsp, 4)? != 1 || u32_at(&itsp, 8)? != ITSP_LEN as u32 {
        return Err(invalid("invalid ITSP directory header"));
    }
    let page_len = u32_at(&itsp, 0x10)? as usize;
    let page_count = u32_at(&itsp, 0x2c)?;
    // Directory pages use 16-bit offsets in their quick-reference tables.
    if !(PMGL_LEN + 2..=0x10000).contains(&page_len)
        || u64::from(page_count) * page_len as u64 > dir_len - ITSP_LEN as u64
    {
        return Err(invalid("invalid CHM directory page layout"));
    }

    let mut index = u32_at(&itsp, 0x20)?;
    let mut visited = HashSet::new();
    let mut entries = Vec::new();
    let mut page = vec![0; page_len];
    // PMGL pages are linked in listing order. The PMGI index is only needed
    // when looking up an entry without loading the complete directory.
    while index != NO_PAGE {
        if index >= page_count || !visited.insert(index) {
            return Err(invalid("invalid CHM directory page link"));
        }
        let page_offset = dir_offset + ITSP_LEN as u64 + u64::from(index) * page_len as u64;
        read_exact_at(source, page_offset, &mut page)?;
        parse_listing(&page, source_index, &mut entries)?;
        index = u32_at(&page, 0x10)?;
    }
    Ok((data_offset, entries))
}

fn parse_listing(
    page: &[u8],
    source_index: usize,
    entries: &mut Vec<StoredEntry>,
) -> io::Result<()> {
    if &page[..4] != b"PMGL" {
        return Err(invalid("missing PMGL directory page signature"));
    }
    let free_space = u32_at(page, 4)? as usize;
    let end = page
        .len()
        .checked_sub(free_space)
        .ok_or_else(|| invalid("invalid PMGL free space"))?;
    let count = u16::from_le_bytes(field(page, page.len() - 2)?) as usize;
    if free_space < 2 || end < PMGL_LEN {
        return Err(invalid("invalid PMGL listing bounds"));
    }
    let mut data = &page[PMGL_LEN..end];
    for _ in 0..count {
        let path_len =
            usize::try_from(encint(&mut data)?).map_err(|_| invalid("invalid CHM path length"))?;
        let (path, rest) = data
            .split_at_checked(path_len)
            .filter(|(path, _)| !path.is_empty() && !path.contains(&0))
            .ok_or_else(|| invalid("invalid CHM path"))?;
        data = rest;
        let section = match encint(&mut data)? {
            0 => Section::Uncompressed,
            1 => Section::MsCompressed,
            section => Section::Other(section),
        };
        let offset = encint(&mut data)?;
        let len = encint(&mut data)?;
        add_offset(offset, len)?;
        entries.push(StoredEntry {
            path: path.into(),
            location: Location {
                source: source_index,
                section,
                offset,
                len,
            },
        });
    }
    if data.is_empty() {
        Ok(())
    } else {
        Err(invalid("PMGL entry count disagrees with listing length"))
    }
}

fn encint(data: &mut &[u8]) -> io::Result<u64> {
    let mut number = 0u64;
    for _ in 0..10 {
        let (&byte, rest) = data
            .split_first()
            .ok_or_else(|| invalid("truncated CHM integer"))?;
        *data = rest;
        number = number
            .checked_mul(128)
            .map(|number| number | u64::from(byte & 0x7f))
            .ok_or_else(|| invalid("CHM integer overflow"))?;
        if byte & 0x80 == 0 {
            return Ok(number);
        }
    }
    Err(invalid("unterminated CHM integer"))
}
