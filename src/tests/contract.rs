// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

use std::fs;
use std::io;
use std::path::Path;

use super::TestArchive;
use super::fixture::{
    CHAPTER_LEN, FRAME, PAYLOAD, SYSTEM, continuing_lzx_archive, indexed_archive, stored_byte,
    uncompressed_archive,
};

pub(super) trait Archive: Sized {
    fn open(path: &Path) -> io::Result<Self>;
    fn lookup(&self, path: &str) -> Option<Resolved>;
    fn read(&mut self, entry: &Resolved, offset: usize, buffer: &mut [u8]) -> usize;
    fn enumerate(&self, prefix: Option<&str>, filter: Filter, visit: Visit) -> (bool, Listing);
    fn use_single_frame_cache(&mut self) {}
}

struct Fixture {
    archive: TestArchive,
    _dir: tempfile::TempDir,
}

fn open_fixture(bytes: Vec<u8>) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.chm");
    fs::write(&path, bytes).unwrap();
    let archive = <TestArchive as Archive>::open(&path).expect("parser rejected synthetic CHM");
    Fixture { archive, _dir: dir }
}

#[derive(Debug)]
pub(super) struct Resolved {
    pub(super) path: String,
    pub(super) offset: u64,
    pub(super) len: u64,
    pub(super) section: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EntryKind {
    Normal,
    Special,
    Metadata,
}

#[derive(Clone, Copy)]
pub(super) enum Filter {
    All,
    Normal,
    Files,
    Dirs,
    Special,
    Metadata,
}

#[derive(Clone, Copy)]
pub(super) enum Visit {
    Continue,
    Stop,
    Fail,
}

#[derive(Default)]
pub(super) struct Listing(pub(super) Vec<(String, EntryKind, bool)>);

impl Listing {
    fn paths(&self) -> Vec<&str> {
        self.0.iter().map(|(path, _, _)| path.as_str()).collect()
    }
}

#[test]
fn rejects_missing_files_and_invalid_headers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("invalid.chm");
    assert!(<TestArchive as Archive>::open(&path).is_err());

    fs::write(&path, b"ITSF").unwrap();
    assert!(<TestArchive as Archive>::open(&path).is_err());

    let mut bytes = uncompressed_archive();
    bytes[..4].copy_from_slice(b"TEST");
    fs::write(&path, bytes).unwrap();
    assert!(<TestArchive as Archive>::open(&path).is_err());
}

#[test]
fn resolves_and_reads_uncompressed_objects() {
    let mut fixture = open_fixture(uncompressed_archive());
    let archive = &mut fixture.archive;
    let entry = archive.lookup("/PAYLOAD.BIN").unwrap();
    assert_eq!(
        (entry.section, entry.offset, entry.len),
        (0, SYSTEM.len() as u64 + 128, PAYLOAD.len() as u64),
    );
    assert_eq!(entry.path, "/payload.bin");
    assert!(archive.lookup("/missing").is_none());

    let mut buffer = [0xff; 20];
    assert_eq!(archive.read(&entry, 0, &mut buffer), 16);
    assert_eq!(&buffer[..16], PAYLOAD);
    assert_eq!(&buffer[16..], &[0xff; 4]);

    let mut buffer = [0xff; 6];
    assert_eq!(archive.read(&entry, 13, &mut buffer), 3);
    assert_eq!(&buffer, b"def\xff\xff\xff");
    assert_eq!(archive.read(&entry, 16, &mut buffer), 0);

    let empty = archive.lookup("/zero").unwrap();
    assert_eq!(empty.len, 0);
    assert_eq!(archive.read(&empty, 0, &mut buffer), 0);
    assert_eq!(&buffer, b"def\xff\xff\xff");
}

#[test]
fn enumerates_entry_types_across_listing_pages() {
    let fixture = open_fixture(indexed_archive());
    let archive = &fixture.archive;
    let (success, files) = archive.enumerate(None, Filter::Files, Visit::Continue);
    assert!(success);
    assert_eq!(
        files.paths(),
        [
            "/guide/art/cover.bin",
            "/guide/chapter.bin",
            "/guide/empty.html",
            "/readme.txt"
        ],
    );
    assert!(
        files
            .0
            .iter()
            .all(|(_, kind, dir)| *kind == EntryKind::Normal && !dir)
    );

    let (success, dirs) = archive.enumerate(None, Filter::Dirs, Visit::Continue);
    assert!(success);
    assert_eq!(dirs.paths(), ["/", "/guide/", "/guide/art/"]);

    let (success, special) = archive.enumerate(None, Filter::Special, Visit::Continue);
    assert!(success);
    assert_eq!(special.paths(), ["/#SYSTEM", "/$FIftiMain"]);

    let (success, meta) = archive.enumerate(None, Filter::Metadata, Visit::Continue);
    assert!(success);
    assert_eq!(meta.0.len(), 6);
    assert!(meta.0.iter().all(|(path, kind, dir)| {
        path.starts_with("::DataSpace/") && *kind == EntryKind::Metadata && !dir
    }));
}

#[test]
fn enumerates_directory_children_across_listing_pages() {
    let fixture = open_fixture(indexed_archive());
    let archive = &fixture.archive;
    let (success, children) = archive.enumerate(Some("/GuIdE"), Filter::All, Visit::Continue);
    assert!(success);
    assert_eq!(
        children.paths(),
        ["/guide/art/", "/guide/chapter.bin", "/guide/empty.html"],
    );

    let (success, children) =
        archive.enumerate(Some("/guide/art/"), Filter::Normal, Visit::Continue);
    assert!(success);
    assert_eq!(children.paths(), ["/guide/art/cover.bin"]);

    let (success, missing) = archive.enumerate(Some("/missing/"), Filter::All, Visit::Continue);
    assert!(success);
    assert!(missing.0.is_empty());
}

#[test]
fn enumeration_honors_callback_return_values() {
    let fixture = open_fixture(indexed_archive());
    let archive = &fixture.archive;
    for (visit, expected) in [(Visit::Stop, true), (Visit::Fail, false)] {
        let (success, listing) = archive.enumerate(None, Filter::All, visit);
        assert_eq!(success, expected);
        assert_eq!(listing.paths(), ["/"]);

        let (success, listing) = archive.enumerate(Some("/guide/"), Filter::All, visit);
        assert_eq!(success, expected);
        assert_eq!(listing.paths(), ["/guide/art/"]);
    }
}

#[test]
fn reads_lzx_ranges_across_frames_and_reset_intervals() {
    let mut fixture = open_fixture(indexed_archive());
    let archive = &mut fixture.archive;
    archive.use_single_frame_cache();

    let entry = archive.lookup("/GUIDE/CHAPTER.BIN").unwrap();
    assert_eq!(
        (entry.section, entry.offset, entry.len),
        (1, (FRAME - 4) as u64, CHAPTER_LEN as u64),
    );

    // Start in the second frame and let the decoder seek back to its reset.
    let mut partial = [0xff; 8];
    assert_eq!(archive.read(&entry, 4 + 250, &mut partial), 8);
    assert_eq!(partial, [250, 0, 1, 2, 3, 4, 5, 6]);

    let later = archive.lookup("/readme.txt").unwrap();
    let mut output = [0; 24];
    assert_eq!(archive.read(&later, 0, &mut output), 24);
    assert_eq!(output, [b'Z'; 24]);

    let mut output = vec![0xff; CHAPTER_LEN + 1];
    assert_eq!(archive.read(&entry, 0, &mut output), CHAPTER_LEN);
    assert_eq!(&output[..4], b"AAAA");
    assert!(
        output[4..4 + FRAME]
            .iter()
            .copied()
            .eq((0..FRAME).map(stored_byte))
    );
    assert_eq!(&output[4 + FRAME..], b"ZZZZ\xff");

    assert_eq!(archive.read(&entry, CHAPTER_LEN - 2, &mut partial), 2);
    assert_eq!(partial, [b'Z', b'Z', 1, 2, 3, 4, 5, 6]);
    assert_eq!(archive.read(&entry, CHAPTER_LEN, &mut partial), 0);
}

#[test]
fn reads_lzx_block_continuation_with_previous_frame_history() {
    let mut fixture = open_fixture(continuing_lzx_archive());
    let archive = &mut fixture.archive;
    let entry = archive.lookup("/continuation.bin").unwrap();

    // Read the continuation first, so the decoder must recover frame one's state.
    let mut output = [0; 48];
    assert_eq!(archive.read(&entry, 8, &mut output), 40);
    assert_eq!(&output[..40], &[b'M'; 40]);
    assert_eq!(&output[40..], &[0; 8]);

    assert_eq!(archive.read(&entry, 0, &mut output), 48);
    assert_eq!(output, [b'M'; 48]);
}
