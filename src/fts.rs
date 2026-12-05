// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

use std::cmp::Ordering;
use std::collections::HashSet;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Take};

use crate::{ArchiveFile, Chm, field, invalid, read_exact_at, u32_at, unsupported};

const INDEX_FIELDS_LEN: usize = 0x32;
const TOPIC_LEN: usize = 16;
const URL_TABLE_RECORD_LEN: usize = 12;
const URL_STRING_HEADER_LEN: u64 = 8;

/// How to match an indexed word in [`Chm::search`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchMode {
    /// Match the whole word.
    Exact,
    /// Match every word starting with the query.
    Prefix,
}

/// A topic found in the archive's full-text index.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SearchHit {
    /// The original title bytes, if the archive supplies a title.
    pub title: Option<Vec<u8>>,
    /// The original URL bytes, including any fragment.
    pub url: Vec<u8>,
}

impl<R: Read + Seek> Chm<R> {
    /// Search for a single word or word prefix in the archive's full-text index.
    ///
    /// Pass the query in the index's encoding. Search folds ASCII case.
    /// An empty query yields no hits. If `titles_only` is set, only words
    /// indexed in titles can produce hits.
    ///
    /// Returns one hit per matching topic in topic table order. Returns
    /// `Ok(None)` if the index is empty or a required index stream is missing.
    /// With multiple files, searches the last file with a complete index.
    ///
    /// # Errors
    ///
    /// Returns an error if required data cannot be read, is malformed, or uses
    /// an unsupported posting encoding.
    pub fn search(
        &self,
        query: impl AsRef<[u8]>,
        mode: SearchMode,
        titles_only: bool,
    ) -> io::Result<Option<Vec<SearchHit>>> {
        for file in self.files.iter().rev() {
            if let Some(hits) = file.search(query.as_ref(), mode, titles_only)? {
                return Ok(Some(hits));
            }
        }
        Ok(None)
    }
}

impl<R: Read + Seek> ArchiveFile<R> {
    fn search(
        &self,
        query: &[u8],
        mode: SearchMode,
        titles_only: bool,
    ) -> io::Result<Option<Vec<SearchHit>>> {
        let paths = [
            "/$FIftiMain",
            "/#TOPICS",
            "/#STRINGS",
            "/#URLTBL",
            "/#URLSTR",
        ];
        let [
            Some(index),
            Some(topics),
            Some(strings),
            Some(url_table),
            Some(url_strings),
        ] = paths.map(|path| self.internal_entry(path))
        else {
            return Ok(None);
        };
        if index.len == 0 {
            return Ok(None);
        }

        let mut nodes = BufReader::new(self.reader(index));
        let header = IndexHeader::read(&mut nodes, index.len)?;
        if query.is_empty() {
            return Ok(Some(Vec::new()));
        }

        let postings = BufReader::new(self.reader(index));
        let mut matching: Vec<_> = header
            .matching_topics(
                nodes,
                postings,
                &query.to_ascii_lowercase(),
                mode,
                titles_only,
                topics.len / TOPIC_LEN as u64,
            )?
            .into_iter()
            .collect();
        matching.sort_unstable();
        if matching.is_empty() {
            return Ok(Some(Vec::new()));
        }

        let mut topics = self.reader(topics);
        let mut strings = BufReader::new(self.reader(strings));
        let mut url_table = self.reader(url_table);
        let mut url_strings = BufReader::new(self.reader(url_strings));
        matching
            .into_iter()
            .map(|topic| {
                let mut record = [0; TOPIC_LEN];
                read_exact_at(
                    &mut topics,
                    u64::from(topic) * TOPIC_LEN as u64,
                    &mut record,
                )?;
                let title_offset = u32_at(&record, 4)?;
                let title = (title_offset != u32::MAX)
                    .then(|| read_string(&mut strings, u64::from(title_offset)))
                    .transpose()?;

                let mut url_record = [0; URL_TABLE_RECORD_LEN];
                read_exact_at(
                    &mut url_table,
                    u64::from(u32_at(&record, 8)?),
                    &mut url_record,
                )?;
                let url_offset = u64::from(u32_at(&url_record, 8)?) + URL_STRING_HEADER_LEN;
                let url = read_string(&mut url_strings, url_offset)?;
                Ok(SearchHit { title, url })
            })
            .collect::<io::Result<_>>()
            .map(Some)
    }
}

struct IndexHeader {
    len: u64,
    root: u32,
    depth: u16,
    node_size: u32,
    doc_root: u8,
    count_root: u8,
    location_root: u8,
}

impl IndexHeader {
    fn read(source: &mut impl Read, len: u64) -> io::Result<Self> {
        let mut data = [0; INDEX_FIELDS_LEN];
        source.read_exact(&mut data)?;
        if &data[..4] != b"\0\0\x28\0" {
            return Err(invalid("invalid CHM full-text index signature"));
        }
        let [
            doc_scale,
            doc_root,
            count_scale,
            count_root,
            location_scale,
            location_root,
        ] = field(&data, 0x1e)?;
        if [doc_scale, count_scale, location_scale] != [2; 3] {
            return Err(unsupported("unsupported CHM full-text posting scale"));
        }
        if [doc_root, count_root, location_root]
            .into_iter()
            .any(|root| root > 32)
        {
            return Err(invalid("invalid CHM full-text posting root size"));
        }
        let depth = u16::from_le_bytes(field(&data, 0x18)?);
        let node_size = u32_at(&data, 0x2e)?;
        if depth == 0 || node_size < 8 {
            return Err(invalid("invalid CHM full-text tree dimensions"));
        }
        Ok(Self {
            len,
            root: u32_at(&data, 8)?,
            depth,
            node_size,
            doc_root,
            count_root,
            location_root,
        })
    }

    fn matching_topics(
        &self,
        mut nodes: impl Read + Seek,
        mut postings: impl Read + Seek,
        query: &[u8],
        mode: SearchMode,
        titles_only: bool,
        topic_count: u64,
    ) -> io::Result<HashSet<u32>> {
        let mut visited = HashSet::new();
        let mut topics = HashSet::new();
        let mut word = Vec::new();
        let mut offset = self.root;

        for _ in 1..self.depth {
            let (_, mut branch) = self.read_node(&mut nodes, offset, false, &mut visited)?;
            word.clear();
            let mut child = None;
            // A branch key is the last word in its child. Keys are front-coded.
            while branch.limit() != 0 {
                read_word(&mut branch, &mut word)?;
                let mut link = [0; 6];
                branch.read_exact(&mut link)?;
                if word.as_slice() >= query {
                    child = Some(u32_at(&link, 0)?);
                    break;
                }
            }
            let Some(child) = child else {
                return Ok(topics);
            };
            offset = child;
        }

        loop {
            let (next, mut leaf) = self.read_node(&mut nodes, offset, true, &mut visited)?;
            word.clear();
            while leaf.limit() != 0 {
                read_word(&mut leaf, &mut word)?;
                let key = match mode {
                    SearchMode::Exact => word.as_slice(),
                    SearchMode::Prefix => &word[..word.len().min(query.len())],
                };
                let order = key.cmp(query);
                if order == Ordering::Greater {
                    return Ok(topics);
                }

                let in_title = read_byte(&mut leaf)? == 1;
                let count = read_posting_integer(&mut leaf)?;
                let mut location = [0; 6];
                leaf.read_exact(&mut location)?;
                let len = read_posting_integer(&mut leaf)?;
                if order == Ordering::Equal && (!titles_only || in_title) {
                    self.add_postings(
                        &mut postings,
                        u32_at(&location, 0)?,
                        len,
                        count,
                        topic_count,
                        &mut topics,
                    )?;
                }
            }
            // A word can have more than one record, even across a leaf boundary.
            if next == 0 {
                return Ok(topics);
            }
            offset = next;
        }
    }

    fn read_node<'a, R: Read + Seek>(
        &self,
        source: &'a mut R,
        offset: u32,
        leaf: bool,
        visited: &mut HashSet<u32>,
    ) -> io::Result<(u32, Take<&'a mut R>)> {
        if u64::from(offset) < INDEX_FIELDS_LEN as u64
            || u64::from(offset) + u64::from(self.node_size) > self.len
            || !visited.insert(offset)
        {
            return Err(invalid("invalid CHM full-text node link"));
        }
        let header_len = if leaf { 8 } else { 2 };
        let mut header = [0; 8];
        read_exact_at(source, u64::from(offset), &mut header[..header_len])?;
        let next = if leaf { u32_at(&header, 0)? } else { 0 };
        let free = u16::from_le_bytes(field(&header, header_len - 2)?);
        let used = self
            .node_size
            .checked_sub(u32::from(free) + header_len as u32)
            .ok_or_else(|| invalid("invalid CHM full-text node free space"))?;
        Ok((next, source.take(u64::from(used))))
    }

    fn add_postings(
        &self,
        source: &mut (impl Read + Seek),
        offset: u32,
        len: u32,
        count: u32,
        topic_count: u64,
        topics: &mut HashSet<u32>,
    ) -> io::Result<()> {
        if u64::from(offset) + u64::from(len) > self.len || count > len {
            return Err(invalid("invalid CHM full-text posting range"));
        }
        source.seek(SeekFrom::Start(u64::from(offset)))?;
        let mut bits = Bits {
            source: source.take(u64::from(len)),
            byte: 0,
            remaining: 0,
        };
        let mut topic = 0u32;
        for _ in 0..count {
            topic = topic
                .checked_add(bits.number(self.doc_root)?)
                .filter(|&topic| u64::from(topic) < topic_count)
                .ok_or_else(|| invalid("invalid CHM full-text topic index"))?;
            let locations = bits.number(self.count_root)?;
            for _ in 0..locations {
                bits.number(self.location_root)?;
            }
            // Each document's positions are padded to the next byte.
            bits.remaining = 0;
            topics.insert(topic);
        }
        Ok(())
    }
}

fn read_word(source: &mut impl Read, word: &mut Vec<u8>) -> io::Result<()> {
    let mut fields = [0; 2];
    source.read_exact(&mut fields)?;
    let [len, prefix] = fields;
    let prefix = usize::from(prefix);
    if len == 0 || prefix > word.len() || (len == 1 && prefix == 0) {
        return Err(invalid("invalid CHM full-text word"));
    }
    word.resize(prefix + usize::from(len - 1), 0);
    source.read_exact(&mut word[prefix..])?;
    word[prefix..].make_ascii_lowercase();
    Ok(())
}

fn read_byte(source: &mut impl Read) -> io::Result<u8> {
    let mut byte = [0];
    source.read_exact(&mut byte)?;
    Ok(byte[0])
}

fn read_posting_integer(source: &mut impl Read) -> io::Result<u32> {
    // Posting records store the least significant seven bits first.
    let mut value = 0;
    for shift in (0..28).step_by(7) {
        let byte = read_byte(source)?;
        value |= u32::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    let high = read_byte(source)?;
    if high > 0x0f {
        return Err(invalid("CHM full-text posting integer overflow"));
    }
    Ok(value | (u32::from(high) << 28))
}

struct Bits<R> {
    source: R,
    byte: u8,
    remaining: u8,
}

impl<R: Read> Bits<R> {
    fn number(&mut self, root: u8) -> io::Result<u32> {
        let mut prefix = 0u8;
        while self.read(1)? != 0 {
            prefix += 1;
            if root + prefix > 32 {
                return Err(invalid("CHM full-text posting value overflow"));
            }
        }
        let suffix_len = root + prefix.saturating_sub(1);
        let suffix = self.read(suffix_len)?;
        Ok(if prefix == 0 {
            suffix
        } else {
            suffix | (1 << suffix_len)
        })
    }

    fn read(&mut self, mut count: u8) -> io::Result<u32> {
        let mut value = 0;
        while count != 0 {
            if self.remaining == 0 {
                self.byte = read_byte(&mut self.source)?;
                self.remaining = 8;
            }
            let take = count.min(self.remaining);
            self.remaining -= take;
            let bits = u32::from(self.byte >> self.remaining) & ((1 << take) - 1);
            value = (value << take) | bits;
            count -= take;
        }
        Ok(value)
    }
}

fn read_string(source: &mut (impl BufRead + Seek), offset: u64) -> io::Result<Vec<u8>> {
    source.seek(SeekFrom::Start(offset))?;
    let mut data = Vec::new();
    source.read_until(0, &mut data)?;
    if data.pop() != Some(0) {
        return Err(invalid("unterminated CHM full-text result string"));
    }
    Ok(data)
}
