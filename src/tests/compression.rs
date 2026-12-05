// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

use std::io::ErrorKind::{InvalidData, UnexpectedEof, Unsupported};
use std::io::{self, Cursor, Read, Seek, Write};
use std::ops::Range;

use crate::{Chm, Section};

use super::fixture::{
    FRAME, LZX_CONTENT, LZX_CONTROL, RESET_TABLE, indexed_archive, short_lzx_archive,
    short_lzx_archive_with_metadata, stored_byte,
};

fn stored_entry_range(bytes: &[u8], path: &str) -> Range<usize> {
    let archive = Chm::from_source(Cursor::new(bytes)).unwrap();
    let location = archive.entry(path).unwrap().location().unwrap();
    assert_eq!(location.section, Section::Uncompressed);
    let start = archive.files[0].data.lock().unwrap().data_offset + location.offset;
    start as usize..(start + location.len) as usize
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn read_error(bytes: Vec<u8>) -> io::Error {
    let archive = Chm::from_source(Cursor::new(bytes)).unwrap();
    let entry = archive.entry("/short.bin").unwrap();
    archive
        .open_entry(&entry)
        .unwrap()
        .read_exact(&mut [0; 20])
        .unwrap_err()
}

#[test]
fn reads_lzxc_v1_with_all_window_sizes_and_four_byte_offsets() {
    for window_kib in [32, 64, 128, 256, 512, 1024, 2048] {
        let mut bytes = short_lzx_archive();
        let control = stored_entry_range(&bytes, LZX_CONTROL);
        let reset = stored_entry_range(&bytes, RESET_TABLE);
        write_u32(&mut bytes[control.clone()], 8, 1);
        write_u32(&mut bytes[control.clone()], 12, FRAME as u32);
        write_u32(&mut bytes[control], 16, window_kib * 1024);
        write_u32(&mut bytes[reset.clone()], 0, 3);
        write_u32(&mut bytes[reset], 8, 4);

        let archive = Chm::from_source(Cursor::new(bytes)).unwrap();
        let entry = archive.entry("/short.bin").unwrap();
        let mut decoded = Vec::new();
        archive
            .open_entry(&entry)
            .unwrap()
            .read_to_end(&mut decoded)
            .unwrap_or_else(|error| panic!("{window_kib} KiB window: {error}"));
        assert_eq!(decoded, (0..20).map(stored_byte).collect::<Vec<_>>());
    }
}

#[test]
fn rejects_missing_or_short_lzxc_metadata() {
    for path in [LZX_CONTROL, RESET_TABLE, LZX_CONTENT] {
        let error = read_error(short_lzx_archive_with_metadata(path, None));
        assert_eq!(error.kind(), InvalidData, "{path}");
        assert_eq!(error.to_string(), "missing CHM LZX metadata");
    }

    for path in [LZX_CONTROL, RESET_TABLE] {
        let error = read_error(short_lzx_archive_with_metadata(path, Some(&[])));
        assert_eq!(error.kind(), InvalidData, "{path}");
        assert_eq!(error.to_string(), "invalid CHM LZX metadata entry");
    }
}

#[test]
fn reads_four_byte_reset_offsets_across_frames() {
    let mut bytes = indexed_archive();
    let reset = stored_entry_range(&bytes, RESET_TABLE);
    let (encoded_offsets, remainder) = bytes[reset.start + 0x28..reset.end].as_chunks::<8>();
    assert!(remainder.is_empty());
    let original_offsets: Vec<_> = encoded_offsets
        .iter()
        .copied()
        .map(|bytes| u32::try_from(u64::from_le_bytes(bytes)).unwrap())
        .collect();
    let table = &mut bytes[reset];
    write_u32(table, 8, 4);
    for (index, offset) in original_offsets.into_iter().enumerate() {
        write_u32(table, 0x28 + index * 4, offset);
    }

    let archive = Chm::from_source(Cursor::new(bytes)).unwrap();
    let chapter = archive.entry("/guide/chapter.bin").unwrap();
    let mut output = [0; 8];
    archive
        .open_entry(&chapter)
        .unwrap()
        .read_exact(&mut output)
        .unwrap();
    assert_eq!(&output, b"AAAA\x00\x01\x02\x03");

    let readme = archive.entry("/readme.txt").unwrap();
    archive
        .open_entry(&readme)
        .unwrap()
        .read_exact(&mut output)
        .unwrap();
    assert_eq!(&output, b"ZZZZZZZZ");
}

#[test]
fn rejects_invalid_lzxc_control_fields() {
    let bytes = short_lzx_archive();
    let control = stored_entry_range(&bytes, LZX_CONTROL);
    let faults = [
        (
            4,
            u32::from_le_bytes(*b"TEST"),
            InvalidData,
            "missing LZXC control signature",
        ),
        (8, 0, Unsupported, "unsupported LZXC control version"),
        (16, 3, Unsupported, "unsupported CHM LZX window size"),
        (12, 0, InvalidData, "invalid LZXC reset interval"),
    ];
    for (offset, value, kind, message) in faults {
        let mut bytes = bytes.clone();
        write_u32(&mut bytes[control.clone()], offset, value);
        let error = read_error(bytes);
        assert_eq!(error.kind(), kind, "{message}");
        assert_eq!(error.to_string(), message);
    }

    let mut bytes = bytes;
    write_u32(&mut bytes[control.clone()], 8, 1);
    write_u32(&mut bytes[control.clone()], 16, 0x10000);
    write_u32(&mut bytes[control], 12, FRAME as u32 + 1);
    let error = read_error(bytes);
    assert_eq!(error.kind(), InvalidData);
    assert_eq!(error.to_string(), "invalid LZXC reset interval");
}

#[test]
fn rejects_invalid_lzx_reset_tables_and_entry_ranges() {
    let bytes = short_lzx_archive();
    let reset = stored_entry_range(&bytes, RESET_TABLE);
    let layout = "unsupported CHM LZX reset table layout";
    let bounds = "invalid CHM LZX reset table bounds";
    let faults = [
        (0, 1, Unsupported, layout),
        (32, FRAME as u32 / 2, Unsupported, layout),
        (8, 16, InvalidData, bounds),
        (12, 0x24, InvalidData, bounds),
        (12, 0x30, InvalidData, bounds),
        (4, 0, InvalidData, bounds),
        (24, u32::MAX, InvalidData, bounds),
        (
            16,
            19,
            InvalidData,
            "CHM entry extends past the LZX section",
        ),
        (0x28, u32::MAX, InvalidData, "invalid CHM LZX frame offsets"),
    ];
    for (offset, value, kind, message) in faults {
        let mut bytes = bytes.clone();
        write_u32(&mut bytes[reset.clone()], offset, value);
        let error = read_error(bytes);
        assert_eq!(error.kind(), kind, "{message}");
        assert_eq!(error.to_string(), message);
    }
}

#[test]
fn returns_a_partial_read_before_a_bad_lzx_frame() {
    fn check_read(source: impl Read + Seek) {
        let archive = Chm::from_source(source).unwrap();
        let chapter = archive.entry("/guide/chapter.bin").unwrap();
        let mut reader = archive.open_entry(&chapter).unwrap();
        let mut output = [0xff; 8];
        assert_eq!(reader.read(&mut output).unwrap(), 4);
        assert_eq!(reader.stream_position().unwrap(), 4);
        assert_eq!(&output, b"AAAA\xff\xff\xff\xff");
        assert_eq!(reader.read(&mut output).unwrap_err().kind(), InvalidData);
        assert_eq!(reader.stream_position().unwrap(), 4);
        assert_eq!(&output, b"AAAA\xff\xff\xff\xff");
    }

    let mut bytes = indexed_archive();
    let reset = stored_entry_range(&bytes, RESET_TABLE);
    let content = stored_entry_range(&bytes, LZX_CONTENT);
    let second_frame = u64::from_le_bytes(
        bytes[reset.start + 0x30..reset.start + 0x38]
            .try_into()
            .unwrap(),
    );
    let second_frame = content.start + second_frame as usize;
    bytes[second_frame..second_frame + 2].fill(0); // Invalid LZX block type.

    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&bytes).unwrap();
    check_read(file);
    check_read(Cursor::new(bytes));
}

#[test]
fn reports_a_reset_table_truncated_after_opening() {
    let bytes = short_lzx_archive();
    let reset = stored_entry_range(&bytes, RESET_TABLE);
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&bytes).unwrap();
    let archive = Chm::from_source(file.try_clone().unwrap()).unwrap();

    file.set_len((reset.start + 0x28 + 2) as u64).unwrap();
    let entry = archive.entry("/short.bin").unwrap();
    let mut reader = archive.open_entry(&entry).unwrap();
    assert_eq!(reader.read(&mut [0; 20]).unwrap_err().kind(), UnexpectedEof);
}
