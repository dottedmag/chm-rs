// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

use std::io::ErrorKind::{
    InvalidData, InvalidInput, IsADirectory, Other, UnexpectedEof, Unsupported,
};
use std::io::{Cursor, ErrorKind, Read, Seek, SeekFrom, Write};

use crate::Chm;

use super::fixture::{
    ITSP_OFFSET, PAGE_LEN, PAYLOAD, PMGL_OFFSET, archive_with_entry_range,
    archive_with_listing_data, uncompressed_archive,
};

#[test]
fn rejects_invalid_archive_headers_and_page_links() {
    let faults: &[(usize, &[u8], ErrorKind, &str)] = &[
        (
            4,
            &4u32.to_le_bytes(),
            Unsupported,
            "unsupported ITSF version",
        ),
        (
            8,
            &0x57u32.to_le_bytes(),
            InvalidData,
            "invalid ITSF header length",
        ),
        (
            0x48,
            &u64::MAX.to_le_bytes(),
            InvalidData,
            "CHM offset overflow",
        ),
        (
            0x48,
            &0u64.to_le_bytes(),
            InvalidData,
            "CHM directory or data section outside archive",
        ),
        (
            0x50,
            &0u64.to_le_bytes(),
            InvalidData,
            "CHM directory or data section outside archive",
        ),
        (
            0x50,
            &0x10000u64.to_le_bytes(),
            InvalidData,
            "CHM directory or data section outside archive",
        ),
        (
            0x58,
            &u64::MAX.to_le_bytes(),
            InvalidData,
            "CHM directory or data section outside archive",
        ),
        (
            ITSP_OFFSET,
            b"TEST",
            InvalidData,
            "invalid ITSP directory header",
        ),
        (
            ITSP_OFFSET + 4,
            &2u32.to_le_bytes(),
            InvalidData,
            "invalid ITSP directory header",
        ),
        (
            ITSP_OFFSET + 8,
            &0u32.to_le_bytes(),
            InvalidData,
            "invalid ITSP directory header",
        ),
        (
            ITSP_OFFSET + 0x10,
            &0u32.to_le_bytes(),
            InvalidData,
            "invalid CHM directory page layout",
        ),
        (
            ITSP_OFFSET + 0x2c,
            &2u32.to_le_bytes(),
            InvalidData,
            "invalid CHM directory page layout",
        ),
        (
            ITSP_OFFSET + 0x20,
            &1u32.to_le_bytes(),
            InvalidData,
            "invalid CHM directory page link",
        ),
        (
            PMGL_OFFSET + 0x10,
            &0u32.to_le_bytes(),
            InvalidData,
            "invalid CHM directory page link",
        ),
        (
            PMGL_OFFSET,
            b"PMGI",
            InvalidData,
            "missing PMGL directory page signature",
        ),
        (
            PMGL_OFFSET + 4,
            &(PAGE_LEN as u32 + 1).to_le_bytes(),
            InvalidData,
            "invalid PMGL free space",
        ),
        (
            PMGL_OFFSET + 4,
            &1u32.to_le_bytes(),
            InvalidData,
            "invalid PMGL listing bounds",
        ),
        (
            PMGL_OFFSET + 4,
            &(PAGE_LEN as u32 - 0x13).to_le_bytes(),
            InvalidData,
            "invalid PMGL listing bounds",
        ),
    ];
    for &(offset, value, kind, message) in faults {
        let mut bytes = uncompressed_archive();
        bytes[offset..offset + value.len()].copy_from_slice(value);
        let error = Chm::from_source(Cursor::new(bytes)).unwrap_err();
        assert_eq!(error.kind(), kind, "{message} at {offset:#x}");
        assert_eq!(error.to_string(), message, "field at {offset:#x}");
    }

    let mut bytes = uncompressed_archive();
    bytes.truncate(0x5c);
    assert_eq!(
        Chm::from_source(Cursor::new(bytes)).unwrap_err().kind(),
        UnexpectedEof
    );
}

#[test]
fn rejects_invalid_directory_records_and_integers() {
    let overflow = [0x82, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00];
    let faults: &[(&[u8], u16, &str)] = &[
        (&[0x80], 1, "truncated CHM integer"),
        (&[0x80; 10], 1, "unterminated CHM integer"),
        (&overflow, 1, "CHM integer overflow"),
        (b"\x00", 1, "invalid CHM path"),
        (b"\x03/a", 1, "invalid CHM path"),
        (b"\x02/\0", 1, "invalid CHM path"),
        (b"\x00", 0, "PMGL entry count disagrees with listing length"),
    ];
    for &(data, count, message) in faults {
        let bytes = archive_with_listing_data(data, count);
        let error = Chm::from_source(Cursor::new(bytes)).unwrap_err();
        assert_eq!(error.kind(), InvalidData);
        assert_eq!(error.to_string(), message);
    }

    let bytes = archive_with_entry_range(0, u64::MAX, 1);
    let error = Chm::from_source(Cursor::new(bytes)).unwrap_err();
    assert_eq!(error.kind(), InvalidData);
    assert_eq!(error.to_string(), "CHM offset overflow");

    let bytes = archive_with_listing_data(b"\x90\x80\x80\x80\x00", 1);
    let error = Chm::from_source(Cursor::new(bytes)).unwrap_err();
    assert_eq!(error.kind(), InvalidData);
    let expected = if usize::BITS < 64 {
        "invalid CHM path length"
    } else {
        "invalid CHM path"
    };
    assert_eq!(error.to_string(), expected);
}

#[test]
fn rejects_truncated_fixed_width_fields() {
    let errors = [
        crate::field::<2>(&[0; 1], 0).unwrap_err(),
        crate::u32_at(&[0; 3], 0).unwrap_err(),
        crate::u64_at(&[0; 7], 0).unwrap_err(),
    ];
    for error in errors {
        assert_eq!(error.kind(), InvalidData);
        assert_eq!(error.to_string(), "truncated CHM field");
    }
}

#[test]
fn rejects_reads_from_an_unsupported_storage_section() {
    let archive = Chm::from_source(Cursor::new(archive_with_entry_range(2, 0, 4))).unwrap();
    let entry = archive.entry("/entry.bin").unwrap();
    let mut reader = archive.open_entry(&entry).unwrap();
    let mut bytes = [0xff; 4];
    let error = reader.read(&mut bytes).unwrap_err();
    assert_eq!(error.kind(), Unsupported);
    assert_eq!(bytes, [0xff; 4]);
}

#[test]
fn detects_a_stored_entry_extending_past_the_archive() {
    let archive = Chm::from_source(Cursor::new(archive_with_entry_range(
        0,
        PAYLOAD.len() as u64 - 4,
        8,
    )))
    .unwrap();
    let entry = archive.entry("/entry.bin").unwrap();
    let mut reader = archive.open_entry(&entry).unwrap();
    let mut bytes = [0xff; 8];
    assert_eq!(reader.read(&mut bytes).unwrap_err().kind(), UnexpectedEof);
    assert_eq!(bytes, [0xff; 8]);

    reader.read_exact(&mut bytes[..4]).unwrap();
    assert_eq!(&bytes[..4], &PAYLOAD[PAYLOAD.len() - 4..]);
    assert_eq!(reader.read(&mut bytes).unwrap_err().kind(), UnexpectedEof);
}

#[test]
fn reports_empty_entries_and_formats_archive_state() {
    let archive = Chm::from_source(Cursor::new(uncompressed_archive())).unwrap();
    let root = archive.root_entry();
    let empty = archive.entry("/zero").unwrap();
    let payload = archive.entry("/payload.bin").unwrap();
    assert!(root.is_empty());
    assert!(empty.is_empty());
    assert!(!payload.is_empty());
    assert!(archive.entry("").is_none());
    assert!(format!("{archive:?}").contains("entry_count: "));
    assert!(format!("{empty:?}").contains("len: 0"));
    assert!(format!("{:?}", root.children().unwrap()).contains("remaining: 5"));

    let mut reader = archive.open_entry(&payload).unwrap();
    reader.read_exact(&mut [0]).unwrap();
    assert!(format!("{reader:?}").contains("pos: 1"));
}

#[test]
fn file_backed_reader_rejects_directories_and_seek_overflow() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&uncompressed_archive()).unwrap();
    let archive = Chm::from_source(file).unwrap();
    assert_eq!(
        archive
            .open_entry(&archive.root_entry())
            .unwrap_err()
            .kind(),
        IsADirectory
    );
    let entry = archive.entry("/payload.bin").unwrap();
    let mut reader = archive.open_entry(&entry).unwrap();
    reader.seek(SeekFrom::Start(u64::MAX)).unwrap();
    assert_eq!(
        reader.seek(SeekFrom::Current(1)).unwrap_err().kind(),
        InvalidInput
    );
    assert_eq!(reader.stream_position().unwrap(), u64::MAX);
}

#[test]
fn reports_poisoned_reader_state_as_an_io_error() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&uncompressed_archive()).unwrap();
    let archive = Chm::from_source(file).unwrap();
    let entry = archive.entry("/payload.bin").unwrap();
    let panic = std::panic::catch_unwind(|| {
        let _state = archive.files[0].data.lock().unwrap();
        panic!("simulated panic while holding the archive read lock");
    });
    assert!(panic.is_err());

    let mut reader = archive.open_entry(&entry).unwrap();
    let error = reader.read(&mut [0]).unwrap_err();
    assert_eq!(error.kind(), Other);
    assert!(error.to_string().contains("poisoned"));
}
