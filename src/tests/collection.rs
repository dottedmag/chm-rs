// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

use std::fs;
use std::io::{Cursor, ErrorKind, Read};

use crate::Chm;

use super::fixture::{
    archive_with_stored_entries, indexed_archive, short_lzx_archive, stored_byte,
};

#[test]
fn opens_one_or_several_files_with_the_same_entry_api() {
    let dir = tempfile::tempdir().unwrap();
    let main = dir.path().join("help.chm");
    let companion = dir.path().join("help.chi");
    fs::write(
        &main,
        archive_with_stored_entries(&[("/help/a.htm", b"first"), ("/help/intro.htm", b"original")]),
    )
    .unwrap();
    fs::write(
        &companion,
        archive_with_stored_entries(&[
            ("/HELP/INTRO.HTM", b"replacement"),
            ("/help/b.htm", b"second"),
        ]),
    )
    .unwrap();

    let single = Chm::open(&main).unwrap();
    let one_file = Chm::open_files([&main]).unwrap();
    let collection = Chm::open_files([&main, &companion]).unwrap();
    let reversed = Chm::open_files([&companion, &main]).unwrap();
    for (archive, expected) in [
        (&single, "original"),
        (&one_file, "original"),
        (&collection, "replacement"),
        (&reversed, "original"),
    ] {
        let entry = archive.entry("/Help/Intro.htm").unwrap();
        let entry = archive.entry_by_id(&entry.id()).unwrap();
        let mut contents = String::new();
        archive
            .open_entry(&entry)
            .unwrap()
            .read_to_string(&mut contents)
            .unwrap();
        assert_eq!(contents, expected);
    }
    let directory = collection.entry("/help/").unwrap();
    let mut paths: Vec<_> = directory
        .children()
        .unwrap()
        .map(|entry| entry.path().as_bytes())
        .collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            b"/HELP/INTRO.HTM".as_slice(),
            b"/help/a.htm",
            b"/help/b.htm"
        ]
    );
}

#[test]
fn preserves_duplicate_records_from_the_winning_file() {
    let original = archive_with_stored_entries(&[("/entry.txt", b"old")]);
    let companion = super::fixture::case_colliding_archive();
    let archive = Chm::from_sources([Cursor::new(original), Cursor::new(companion)]).unwrap();
    let mut contents = Vec::new();
    for entry in archive.root_entry().children().unwrap() {
        let mut bytes = Vec::new();
        archive
            .open_entry(&entry)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        contents.push(bytes);
    }
    assert_eq!(contents, [b"first".to_vec(), b"second".to_vec()]);
}

#[test]
fn decompresses_each_entry_using_its_own_files_metadata() {
    let archive = Chm::from_sources([
        Cursor::new(indexed_archive()),
        Cursor::new(short_lzx_archive()),
    ])
    .unwrap();
    let first = archive.entry("/guide/chapter.bin").unwrap();
    let second = archive.entry("/short.bin").unwrap();
    let mut first = archive.open_entry(&first).unwrap();
    let mut second = archive.open_entry(&second).unwrap();
    let mut bytes = [0; 4];
    first.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"AAAA");
    second.read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, [0, 1, 2, 3].map(stored_byte));
    first.read_exact(&mut bytes).unwrap();
    assert_eq!(bytes, [0, 1, 2, 3]);
}

#[test]
fn rejects_empty_lists_and_invalid_members() {
    let no_files: [&std::path::Path; 0] = [];
    assert_eq!(
        Chm::open_files(no_files).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );

    let dir = tempfile::tempdir().unwrap();
    let first = dir.path().join("help.chm");
    let missing = dir.path().join("help.chi");
    fs::write(
        &first,
        archive_with_stored_entries(&[("/index.htm", b"topic")]),
    )
    .unwrap();
    assert_eq!(
        Chm::open_files([&first, &missing]).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}
