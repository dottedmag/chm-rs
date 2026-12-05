// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

mod collection;
mod compression;
mod contract;
mod fixture;
mod format;
mod fts;
mod metadata;

use std::io::{self, Cursor, Read, Seek, SeekFrom, Write};
use std::ops::ControlFlow;
use std::path::Path;

use crate::{Chm, Entry, Section};
use contract::{Archive, EntryKind, Filter, Listing, Resolved, Visit};
use fixture::{CHAPTER_LEN, FRAME, PAYLOAD, indexed_archive, stored_byte, uncompressed_archive};

type TestArchive = Chm;

impl From<&Entry<'_>> for EntryKind {
    fn from(entry: &Entry<'_>) -> Self {
        if !entry.is_internal() {
            Self::Normal
        } else if entry.path().as_bytes().starts_with(b"/") {
            Self::Special
        } else {
            Self::Metadata
        }
    }
}

impl Filter {
    fn matches(self, entry: &Entry<'_>) -> bool {
        match self {
            Self::All => true,
            Self::Normal => !entry.is_internal(),
            Self::Files => !entry.is_internal() && !entry.is_dir(),
            Self::Dirs => !entry.is_internal() && entry.is_dir(),
            Self::Special => EntryKind::from(entry) == EntryKind::Special,
            Self::Metadata => EntryKind::from(entry) == EntryKind::Metadata,
        }
    }
}

impl Archive for Chm {
    fn open(path: &Path) -> io::Result<Self> {
        Chm::open(path)
    }

    fn lookup(&self, path: &str) -> Option<Resolved> {
        self.entry(path).and_then(|entry| {
            let location = entry.location()?;
            Some(Resolved {
                path: String::from_utf8_lossy(entry.path().as_bytes()).into_owned(),
                offset: location.offset,
                len: entry.len(),
                section: match location.section {
                    Section::Uncompressed => 0,
                    Section::MsCompressed => 1,
                    Section::Other(section) => section,
                },
            })
        })
    }

    fn read(&mut self, entry: &Resolved, offset: usize, buffer: &mut [u8]) -> usize {
        let entry = self.entry(&entry.path).unwrap();
        let mut reader = self.open_entry(&entry).unwrap();
        reader.seek(SeekFrom::Start(offset as u64)).unwrap();
        reader.read(buffer).unwrap()
    }

    fn enumerate(&self, prefix: Option<&str>, filter: Filter, visit: Visit) -> (bool, Listing) {
        fn collect<'a>(
            entries: impl Iterator<Item = Entry<'a>>,
            filter: Filter,
            visit: Visit,
        ) -> (bool, Listing) {
            let mut listing = Listing::default();
            let result = entries
                .filter(|entry| entry.location().is_some() && filter.matches(entry))
                .try_for_each(|entry| {
                    listing.0.push((
                        String::from_utf8_lossy(entry.path().as_bytes()).into_owned(),
                        (&entry).into(),
                        entry.is_dir(),
                    ));
                    match visit {
                        Visit::Continue => ControlFlow::Continue(()),
                        Visit::Stop => ControlFlow::Break(true),
                        Visit::Fail => ControlFlow::Break(false),
                    }
                });
            (result.break_value().unwrap_or(true), listing)
        }
        match prefix {
            Some(prefix) => {
                let directory = if prefix.ends_with('/') {
                    self.entry(prefix)
                } else {
                    self.entry(format!("{prefix}/"))
                };
                let children = directory.and_then(|entry| entry.children());
                collect(children.into_iter().flatten(), filter, visit)
            }
            None => collect(self.root_entry().children_tree(), filter, visit),
        }
    }
}

#[test]
fn entry_reader_seeks_within_a_compressed_object() {
    let archive = Chm::from_source(Cursor::new(indexed_archive())).unwrap();
    let chapter = archive.entry("/guide/chapter.bin").unwrap();
    let mut entry = archive.open_entry(&chapter).unwrap();
    assert_eq!(
        entry.seek(SeekFrom::End(-6)).unwrap(),
        (CHAPTER_LEN - 6) as u64
    );
    let mut tail = Vec::new();
    assert_eq!(entry.read_to_end(&mut tail).unwrap(), 6);
    assert_eq!(
        tail,
        [
            stored_byte(FRAME - 2),
            stored_byte(FRAME - 1),
            b'Z',
            b'Z',
            b'Z',
            b'Z'
        ]
    );

    entry.rewind().unwrap();
    assert_eq!(
        entry.seek(SeekFrom::Current(-1)).unwrap_err().kind(),
        io::ErrorKind::InvalidInput
    );
    let mut start = [0; 4];
    entry.read_exact(&mut start).unwrap();
    assert_eq!(&start, b"AAAA");
}

#[test]
fn reads_itsf_v2_with_implicit_data_offset() {
    let archive = Chm::from_source(Cursor::new(fixture::uncompressed_v2_archive())).unwrap();
    let entry = archive.entry("/payload.bin").unwrap();
    let mut output = [0; 16];
    archive
        .open_entry(&entry)
        .unwrap()
        .read_exact(&mut output)
        .unwrap();
    assert_eq!(&output, PAYLOAD);
}

#[test]
fn reads_an_unpadded_final_lzx_frame() {
    let archive = Chm::from_source(Cursor::new(fixture::short_lzx_archive())).unwrap();
    let entry = archive.entry("/short.bin").unwrap();
    let mut output = Vec::new();
    archive
        .open_entry(&entry)
        .unwrap()
        .read_to_end(&mut output)
        .unwrap();
    assert_eq!(output, (0..20).map(stored_byte).collect::<Vec<_>>());
}

#[test]
fn opens_the_exact_entry_during_traversal() {
    let archive = Chm::from_source(Cursor::new(fixture::case_colliding_archive())).unwrap();
    let other = Chm::from_source(Cursor::new(fixture::case_colliding_archive())).unwrap();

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

    let foreign_entry = other.entry("/entry.txt").unwrap();
    let error = archive.open_entry(&foreign_entry).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
}

#[test]
fn entry_paths_preserve_bytes_when_borrowed_and_owned() {
    let name = b"/name?.txt";
    let mut bytes = fixture::archive_with_stored_entries(&[("/name?.txt", b"body")]);
    let offset = bytes
        .windows(name.len())
        .position(|window| window == name)
        .unwrap();
    bytes[offset + 5] = 0xff;

    let archive = Chm::from_source(Cursor::new(&bytes)).unwrap();
    let expected = crate::EntryPath::from_bytes(b"/name\xff.txt");
    let path = archive.entry(expected).unwrap().path();
    assert_eq!(path, expected);
    let owned = path.to_path_buf();
    assert_eq!(owned.as_path(), expected);
    assert_eq!(archive.entry(&owned).unwrap().path(), expected);

    drop(archive);
    let reopened = Chm::from_source(Cursor::new(bytes)).unwrap();
    assert_eq!(
        reopened.entry(owned.as_path()).unwrap().path().as_bytes(),
        b"/name\xff.txt"
    );
    assert_eq!(owned.into_bytes(), b"/name\xff.txt");
}

#[test]
fn resolves_owned_ids_to_exact_entries() {
    let source = fixture::case_colliding_archive();
    let archive = Chm::from_source(Cursor::new(&source)).unwrap();
    let ids = archive
        .root_entry()
        .children_tree()
        .map(|entry| entry.id())
        .collect::<Vec<_>>();
    assert_eq!(ids.len(), 3);

    let archive = Box::new(archive);
    assert_eq!(
        archive.entry_by_id(&ids[0]).unwrap().path().as_bytes(),
        b"/"
    );
    for (id, expected) in ids[1..].iter().zip([b"first".as_slice(), b"second"]) {
        let entry = archive.entry_by_id(id).unwrap();
        let mut bytes = Vec::new();
        archive
            .open_entry(&entry)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, expected);
    }

    drop(archive);
    let reopened = Chm::from_source(Cursor::new(&source)).unwrap();
    assert!(reopened.entry_by_id(&ids[1]).is_none());
}

#[test]
fn interleaves_reads_from_two_compressed_entries() {
    let archive = Chm::from_source(Cursor::new(indexed_archive())).unwrap();
    let chapter = archive.entry("/guide/chapter.bin").unwrap();
    let readme = archive.entry("/readme.txt").unwrap();
    let mut chapter = archive.open_entry(&chapter).unwrap();
    let mut readme = archive.open_entry(&readme).unwrap();

    let mut prefix = [0; 2];
    chapter.read_exact(&mut prefix).unwrap();
    assert_eq!(&prefix, b"AA");

    let mut readme_prefix = [0; 8];
    readme.read_exact(&mut readme_prefix).unwrap();
    assert_eq!(&readme_prefix, b"ZZZZZZZZ");

    let mut chapter_next = [0; 6];
    chapter.read_exact(&mut chapter_next).unwrap();
    assert_eq!(chapter_next, [b'A', b'A', 0, 1, 2, 3]);

    let mut readme_tail = Vec::new();
    readme.read_to_end(&mut readme_tail).unwrap();
    assert_eq!(readme_tail, vec![b'Z'; 16]);
}

#[test]
fn children_can_outlive_the_prefix() {
    let archive = Chm::from_source(Cursor::new(indexed_archive())).unwrap();
    let children = {
        let prefix = String::from("/GuIdE/");
        archive
            .entry(prefix.as_bytes())
            .unwrap()
            .children()
            .unwrap()
    };
    assert_eq!(
        children
            .map(|entry| entry.path().as_bytes())
            .collect::<Vec<_>>(),
        [
            b"/guide/art/".as_slice(),
            b"/guide/chapter.bin",
            b"/guide/empty.html"
        ]
    );
}

#[test]
fn navigates_children_from_a_directory_entry() {
    let archive = Chm::from_source(Cursor::new(indexed_archive())).unwrap();
    let guide = archive.entry("/guide/").unwrap();
    let mut children = guide.children().unwrap();

    let art = children.next().unwrap();
    assert_eq!(art.path().as_bytes(), b"/guide/art/");
    let mut artwork = art.children().unwrap();
    let cover = artwork.next().unwrap();
    assert_eq!(cover.path().as_bytes(), b"/guide/art/cover.bin");
    assert!(cover.children().is_none());
    assert!(artwork.next().is_none());

    let chapter = children.next().unwrap();
    assert_eq!(chapter.path().as_bytes(), b"/guide/chapter.bin");
    assert!(chapter.children().is_none());
}

#[test]
fn walks_implicit_directories_and_metadata_from_the_root() {
    let archive = Chm::from_source(Cursor::new(fixture::implicit_directory_archive())).unwrap();
    let root = archive.root_entry();
    assert_eq!(root.path().as_bytes(), b"/");
    assert!(root.is_dir());
    assert_eq!(archive.entry("/").unwrap().path(), root.path());

    let guide = archive.entry("/GUIDE/").unwrap();
    let part = archive.entry("/guide/part/").unwrap();
    assert_eq!(guide.path().as_bytes(), b"/Guide/");
    assert_eq!(part.path().as_bytes(), b"/GUIDE/part/");
    assert_eq!(
        guide
            .children()
            .unwrap()
            .map(|entry| entry.path().as_bytes())
            .collect::<Vec<_>>(),
        [b"/GUIDE/part/".as_slice(), b"/guide/Appendix.txt"]
    );

    for directory in [root, guide, part] {
        assert_eq!(
            archive.open_entry(&directory).unwrap_err().kind(),
            io::ErrorKind::IsADirectory
        );
    }

    let paths = archive
        .root_entry()
        .children_tree()
        .map(|entry| entry.path().as_bytes())
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        [
            "/",
            "/Guide/",
            "/GUIDE/part/",
            "/Guide/Part/chapter.html",
            "/guide/Appendix.txt",
            "::DataSpace/",
            "::DataSpace/NameList"
        ]
        .map(str::as_bytes)
    );
}

#[test]
fn detects_a_stored_entry_truncated_after_opening() {
    let mut file = tempfile::tempfile().unwrap();
    file.write_all(&uncompressed_archive()).unwrap();
    let archive = Chm::from_source(file.try_clone().unwrap()).unwrap();
    let entry = archive.entry("/payload.bin").unwrap();
    let data_offset = archive.files[0].data.lock().unwrap().data_offset;
    file.set_len(data_offset + entry.location().unwrap().offset + 4)
        .unwrap();

    let mut reader = archive.open_entry(&entry).unwrap();
    let mut prefix = Vec::new();
    let error = reader.read_to_end(&mut prefix).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
    assert_eq!(prefix, &PAYLOAD[..4]);
    assert_eq!(reader.stream_position().unwrap(), 4);
}
