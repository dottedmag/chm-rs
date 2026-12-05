// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

//! Synthetic ITSF v3 archives with the directory and LZX layout seen in the
//! sample archives. All paths and payloads are generated here, apart from the
//! format's standard metadata names.

pub(super) const FRAME: usize = 0x8000;
pub(super) const CHAPTER_LEN: usize = FRAME + 8;
pub(super) const SYSTEM: &[u8] = b"\x03\0\0\0";
pub(super) const PAYLOAD: &[u8] = b"0123456789abcdef";

const ITSF_LEN: usize = 0x60;
const SECTION_HEADER_LEN: usize = 0x18;
const ITSP_LEN: usize = 0x54;
pub(super) const ITSP_OFFSET: usize = ITSF_LEN + SECTION_HEADER_LEN;
pub(super) const PMGL_OFFSET: usize = ITSP_OFFSET + ITSP_LEN;
pub(super) const PAGE_LEN: usize = 0x1000;
const NO_PAGE: u32 = u32::MAX;
const LZX_GUID: &str = "{7FC28940-9D31-11D0-9B27-00A0C91E9C7C}";
pub(super) const LZX_CONTROL: &str = "::DataSpace/Storage/MSCompressed/ControlData";
pub(super) const LZX_CONTENT: &str = "::DataSpace/Storage/MSCompressed/Content";
pub(super) const RESET_TABLE: &str = concat!(
    "::DataSpace/Storage/MSCompressed/Transform/",
    "{7FC28940-9D31-11D0-9B27-00A0C91E9C7C}/InstanceData/ResetTable",
);

pub(super) fn uncompressed_archive() -> Vec<u8> {
    let mut archive = Archive::default();
    archive.add_stored("/", &[]);
    archive.add_stored("/#SYSTEM", SYSTEM);
    archive.add_stored("/padding.bin", &[0; 128]);
    archive.add_stored("/payload.bin", PAYLOAD);
    archive.add_stored("/zero", &[]);
    archive.add_stored("::DataSpace/NameList", &section_names(&["Uncompressed"]));
    archive.finish(None)
}

pub(super) fn archive_with_stored_entries(entries: &[(&'static str, &[u8])]) -> Vec<u8> {
    let mut archive = Archive::default();
    for &(path, data) in entries {
        archive.add_stored(path, data);
    }
    archive.finish(None)
}

pub(super) fn archive_with_listing_data(data: &[u8], count: u16) -> Vec<u8> {
    let mut archive = uncompressed_archive();
    let mut page = Page::new(b"PMGL", &[0, NO_PAGE, NO_PAGE]);
    page.bytes.extend_from_slice(data);
    page.entries = count;
    archive[PMGL_OFFSET..PMGL_OFFSET + PAGE_LEN].copy_from_slice(&page.finish());
    archive
}

pub(super) fn archive_with_entry_range(section: u64, offset: u64, len: u64) -> Vec<u8> {
    Archive {
        entries: vec![Entry {
            path: "/entry.bin",
            section,
            offset,
            len,
        }],
        stored: PAYLOAD.to_vec(),
    }
    .finish(None)
}

pub(super) fn case_colliding_archive() -> Vec<u8> {
    let mut archive = Archive::default();
    archive.add_stored("/entry.txt", b"first");
    archive.add_stored("/ENTRY.TXT", b"second");
    archive.finish(None)
}

pub(super) fn implicit_directory_archive() -> Vec<u8> {
    let mut archive = Archive::default();
    archive.add_stored("/Guide/Part/chapter.html", PAYLOAD);
    archive.add_stored("/guide/Appendix.txt", b"appendix");
    archive.add_stored("/GUIDE/part/", &[]);
    archive.add_stored("::DataSpace/NameList", &section_names(&["Uncompressed"]));
    archive.finish(None)
}

pub(super) fn uncompressed_v2_archive() -> Vec<u8> {
    let mut bytes = uncompressed_archive();
    let header_len = (ITSF_LEN - 8) as u64;
    let dir_offset = header_len + SECTION_HEADER_LEN as u64;
    let file_len = (bytes.len() - 8) as u64;
    bytes[4..8].copy_from_slice(&2u32.to_le_bytes());
    bytes[8..12].copy_from_slice(&(header_len as u32).to_le_bytes());
    bytes[0x38..0x40].copy_from_slice(&header_len.to_le_bytes());
    bytes[0x48..0x50].copy_from_slice(&dir_offset.to_le_bytes());
    bytes.drain(0x58..0x60);
    let section_size_offset = header_len as usize + 8;
    bytes[section_size_offset..section_size_offset + 8].copy_from_slice(&file_len.to_le_bytes());
    bytes
}

pub(super) fn indexed_archive() -> Vec<u8> {
    let mut archive = Archive::default();
    archive.add_stored("/", &[]);
    archive.add_stored("/#SYSTEM", SYSTEM);
    archive.add_compressed("/$FIftiMain", 0, 2);
    archive.add_stored("/guide/", &[]);
    archive.add_stored("/guide/art/", &[]);
    let split = archive.entries.len();
    archive.add_compressed("/guide/art/cover.bin", FRAME - 128, 64);
    archive.add_compressed("/guide/chapter.bin", FRAME - 4, CHAPTER_LEN);
    archive.add_stored("/guide/empty.html", &[]);
    archive.add_compressed("/readme.txt", 2 * FRAME + 16, 24);

    // The final frame is padded, but the span ends with readme.txt.
    archive.add_lzx(
        &[
            first_repeated_lzx_frame(b'A', FRAME),
            stored_lzx_frame(false, FRAME),
            first_repeated_lzx_frame(b'Z', FRAME),
        ],
        2 * FRAME + 40,
    );
    archive.finish(Some(split))
}

pub(super) fn short_lzx_archive() -> Vec<u8> {
    short_lzx_fixture().finish(None)
}

pub(super) fn short_lzx_archive_with_metadata(path: &'static str, data: Option<&[u8]>) -> Vec<u8> {
    let mut archive = short_lzx_fixture();
    archive.entries.retain(|entry| entry.path != path);
    if let Some(data) = data {
        archive.add_stored(path, data);
    }
    archive.finish(None)
}

fn short_lzx_fixture() -> Archive {
    let mut archive = Archive::default();
    archive.add_stored("/", &[]);
    archive.add_compressed("/short.bin", 0, 20);
    archive.add_lzx(&[stored_lzx_frame(true, 20)], 20);
    archive
}

pub(super) fn continuing_lzx_archive() -> Vec<u8> {
    let mut archive = Archive::default();
    archive.add_stored("/", &[]);
    archive.add_compressed("/continuation.bin", FRAME - 8, 48);

    let first = first_repeated_lzx_frame(b'M', 2 * FRAME);
    let mut second = LzxBits::default();
    // Continue the same verbatim block. The first match copies from frame one
    // using the existing trees and repeated offset.
    write_repeated_matches(&mut second);
    second.write(0, 2);
    archive.add_lzx(&[first, second.finish()], FRAME + 40);
    archive.finish(None)
}

struct Entry {
    path: &'static str,
    section: u64,
    offset: u64,
    len: u64,
}

#[derive(Default)]
struct Archive {
    entries: Vec<Entry>,
    stored: Vec<u8>,
}

impl Archive {
    fn add_stored(&mut self, path: &'static str, data: &[u8]) {
        self.entries.push(Entry {
            path,
            section: 0,
            offset: self.stored.len() as u64,
            len: data.len() as u64,
        });
        self.stored.extend(data);
    }

    fn add_compressed(&mut self, path: &'static str, offset: usize, len: usize) {
        self.entries.push(Entry {
            path,
            section: 1,
            offset: offset as u64,
            len: len as u64,
        });
    }

    fn add_lzx(&mut self, frames: &[Vec<u8>], span: usize) {
        let mut content = Vec::new();
        let mut offsets = Vec::new();
        for frame in frames {
            offsets.push(content.len() as u64);
            content.extend_from_slice(frame);
        }

        let mut control = Vec::new();
        words(&mut control, &[6]);
        control.extend(b"LZXC");
        // v2, two frames per reset, a 64 KiB window, one window per reset.
        words(&mut control, &[2, 2, 2, 1, 0]);

        let span = span as u64;
        let mut reset = Vec::new();
        words(&mut reset, &[2, offsets.len() as u32, 8, 0x28]);
        for value in [span, content.len() as u64, FRAME as u64] {
            reset.extend(value.to_le_bytes());
        }
        reset.extend(offsets.into_iter().flat_map(u64::to_le_bytes));

        self.add_stored(
            "::DataSpace/NameList",
            &section_names(&["Uncompressed", "MSCompressed"]),
        );
        self.add_stored(LZX_CONTENT, &content);
        self.add_stored(LZX_CONTROL, &control);
        self.add_stored(
            "::DataSpace/Storage/MSCompressed/SpanInfo",
            &span.to_le_bytes(),
        );
        let transform_list: Vec<_> = LZX_GUID
            .encode_utf16()
            .take(19)
            .flat_map(u16::to_le_bytes)
            .collect();
        self.add_stored(
            "::DataSpace/Storage/MSCompressed/Transform/List",
            &transform_list,
        );
        self.add_stored(RESET_TABLE, &reset);
    }

    fn finish(self, split: Option<usize>) -> Vec<u8> {
        let (pages, root, tail) = if let Some(split) = split {
            let mut root = Page::new(b"PMGI", &[]);
            root.add(self.entries[0].path, &[0]);
            root.add(self.entries[split].path, &[1]);
            (
                vec![
                    listing(&self.entries[..split], NO_PAGE, 1),
                    listing(&self.entries[split..], 0, NO_PAGE),
                    root.finish(),
                ],
                2,
                1,
            )
        } else {
            (vec![listing(&self.entries, NO_PAGE, NO_PAGE)], NO_PAGE, 0)
        };
        let dir_offset = ITSP_OFFSET;
        let dir_len = ITSP_LEN + pages.len() * PAGE_LEN;
        let data_offset = dir_offset + dir_len;

        let mut bytes = b"ITSF".to_vec();
        words(&mut bytes, &[3, ITSF_LEN as u32, 1, 0, 0x409]);
        bytes.extend(0x10fd017caa7bd0119e0c00a0c922e6ecu128.to_be_bytes());
        bytes.extend(0x11fd017caa7bd0119e0c00a0c922e6ecu128.to_be_bytes());
        for value in [
            ITSF_LEN,
            SECTION_HEADER_LEN,
            dir_offset,
            dir_len,
            data_offset,
        ] {
            bytes.extend((value as u64).to_le_bytes());
        }

        words(&mut bytes, &[0x01fe, 0]);
        bytes.extend(((data_offset + self.stored.len()) as u64).to_le_bytes());
        words(&mut bytes, &[0, 0]);

        bytes.extend(b"ITSP");
        let depth = if split.is_some() { 2 } else { 1 };
        words(
            &mut bytes,
            &[1, ITSP_LEN as u32, 10, PAGE_LEN as u32, 2, depth],
        );
        words(
            &mut bytes,
            &[root, 0, tail, NO_PAGE, pages.len() as u32, 0x409],
        );
        bytes.extend(0x6a92025d2e21d0119df900a0c922e6ecu128.to_be_bytes());
        words(&mut bytes, &[ITSP_LEN as u32, NO_PAGE, NO_PAGE, NO_PAGE]);
        assert_eq!(bytes.len(), dir_offset + ITSP_LEN);

        for page in pages {
            bytes.extend(page);
        }
        bytes.extend(self.stored);
        bytes
    }
}

fn words(bytes: &mut Vec<u8>, values: &[u32]) {
    bytes.extend(values.iter().copied().flat_map(u32::to_le_bytes));
}

fn section_names(sections: &[&str]) -> Vec<u8> {
    let mut names = vec![0, 0];
    names.extend((sections.len() as u16).to_le_bytes());
    for name in sections {
        names.extend((name.len() as u16).to_le_bytes());
        names.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
    }
    let word_count = (names.len() / 2) as u16;
    names[..2].copy_from_slice(&word_count.to_le_bytes());
    names
}

fn encint(bytes: &mut Vec<u8>, value: u64) {
    let groups = (u64::BITS - value.leading_zeros()).max(1).div_ceil(7);
    for group in (0..groups).rev() {
        bytes.push(((value >> (group * 7)) as u8 & 0x7f) | (u8::from(group != 0) << 7));
    }
}

fn listing(entries: &[Entry], prev: u32, next: u32) -> Vec<u8> {
    let mut page = Page::new(b"PMGL", &[0, prev, next]);
    for entry in entries {
        page.add(entry.path, &[entry.section, entry.offset, entry.len]);
    }
    page.finish()
}

struct Page {
    bytes: Vec<u8>,
    header_len: usize,
    quickref: Vec<u16>,
    entries: u16,
}

impl Page {
    fn new(signature: &[u8; 4], fields: &[u32]) -> Self {
        let mut bytes = signature.to_vec();
        words(&mut bytes, &[0]);
        words(&mut bytes, fields);
        Self {
            header_len: bytes.len(),
            bytes,
            quickref: Vec::new(),
            entries: 0,
        }
    }

    fn add(&mut self, path: &str, fields: &[u64]) {
        // Quick-reference density 2 records every fifth entry after the first.
        if self.entries != 0 && self.entries.is_multiple_of(5) {
            self.quickref
                .push((self.bytes.len() - self.header_len) as u16);
        }
        encint(&mut self.bytes, path.len() as u64);
        self.bytes.extend(path.as_bytes());
        for &field in fields {
            encint(&mut self.bytes, field);
        }
        self.entries += 1;
    }

    fn finish(mut self) -> Vec<u8> {
        let free = PAGE_LEN - self.bytes.len();
        let footer_len = 2 * (1 + self.quickref.len());
        assert!(free >= footer_len);
        self.bytes[4..8].copy_from_slice(&(free as u32).to_le_bytes());
        self.bytes.resize(PAGE_LEN - footer_len, 0);
        self.bytes
            .extend(self.quickref.into_iter().rev().flat_map(u16::to_le_bytes));
        self.bytes.extend(self.entries.to_le_bytes());
        self.bytes
    }
}

pub(super) fn stored_byte(offset: usize) -> u8 {
    (offset % 251) as u8
}

fn stored_lzx_frame(first: bool, len: usize) -> Vec<u8> {
    let mut bits = LzxBits::default();
    if first {
        bits.write(0, 1); // Stream header at reset.
    }
    bits.write(3, 3); // Uncompressed block type.
    bits.write(len as u32, 24);
    let mut bytes = bits.finish();
    words(&mut bytes, &[1, 1, 1]); // Repeated match offsets R0, R1, and R2.
    bytes.extend((0..len).map(stored_byte));
    bytes
}

fn first_repeated_lzx_frame(literal: u8, block_len: usize) -> Vec<u8> {
    let mut bits = LzxBits::default();
    bits.write(0, 1); // Stream header at reset. No Intel E8 preprocessing.
    bits.write(1, 3); // Verbatim block type.
    bits.write(block_len as u32, 24);

    // The main tree has two one-bit codes: a literal and a 3-byte match
    // at the repeated offset R0 (initially 1). No length footer is needed.
    write_lzx_lengths(&mut bits, 256, Some(literal as usize));
    write_lzx_lengths(&mut bits, 256, Some(1)); // Main symbols 256..512.
    write_lzx_lengths(&mut bits, 249, None);
    bits.write(0, 2); // Two literals cover the remainder of the frame.
    write_repeated_matches(&mut bits);
    bits.finish()
}

fn write_repeated_matches(bits: &mut LzxBits) {
    for _ in 0..(FRAME - 2) / 3 {
        bits.write(1, 1);
    }
}

fn write_lzx_lengths(bits: &mut LzxBits, count: usize, symbol: Option<usize>) {
    // The pretree encodes deltas from the initial zero lengths. Symbol 0
    // leaves a length at 0 and symbol 16 changes it to 1 modulo 17.
    for delta in 0..20 {
        bits.write(u32::from(delta == 0 || delta == 16), 4);
    }
    for index in 0..count {
        bits.write(u32::from(symbol == Some(index)), 1);
    }
}

#[derive(Default)]
struct LzxBits {
    bytes: Vec<u8>,
    word: u16,
    used: u32,
}

impl LzxBits {
    fn write(&mut self, value: u32, count: u32) {
        // LZX packs bits MSB first within little-endian 16-bit words.
        for shift in (0..count).rev() {
            self.word |= (((value >> shift) & 1) as u16) << (15 - self.used);
            self.used += 1;
            if self.used == 16 {
                self.bytes.extend(self.word.to_le_bytes());
                self.word = 0;
                self.used = 0;
            }
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.used != 0 {
            self.bytes.extend(self.word.to_le_bytes());
        }
        self.bytes
    }
}
