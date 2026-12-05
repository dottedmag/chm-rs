// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

use std::io::Cursor;

use super::fixture::archive_with_stored_entries;
use crate::{Chm, SearchMode};

type TestArchive = Chm<Cursor<Vec<u8>>>;

const DOCUMENTS: [(&[u8], &[u8]); 5] = [
    (b"R\xe9sum\xe9", b"alpha-a.htm"),
    (b"R\xe9sum\xe9", b"alpha-b.htm"),
    (b"Alphabet", b"alphabet.htm"),
    (b"Alpine", b"alpine.htm#topic"),
    (b"Alpha Alphabet", b"alpha-title.htm"),
];

#[track_caller]
fn assert_hits(
    archive: &TestArchive,
    query: &[u8],
    mode: SearchMode,
    titles_only: bool,
    documents: &[usize],
) {
    let mut actual: Vec<_> = archive
        .search(query, mode, titles_only)
        .unwrap()
        .unwrap()
        .into_iter()
        .map(|hit| (hit.title.unwrap(), hit.url))
        .collect();
    let mut expected = documents
        .iter()
        .map(|&document| {
            let (title, url) = DOCUMENTS[document];
            (title.to_vec(), url.to_vec())
        })
        .collect::<Vec<_>>();
    actual.sort_unstable();
    expected.sort_unstable();
    assert_eq!(actual, expected);
}

#[test]
fn exact_search_is_ascii_case_insensitive_and_preserves_distinct_hits() {
    let archive = archive(&index(), None);
    assert_hits(&archive, b"ALPHA", SearchMode::Exact, false, &[0, 1, 4]);
}

#[test]
fn exact_search_preserves_the_result_url_fragment() {
    let archive = archive(&index(), None);
    assert_hits(&archive, b"alpine", SearchMode::Exact, false, &[3]);
}

#[test]
fn prefix_search_finds_documents_for_every_matching_word() {
    let archive = archive(&index(), None);
    assert_hits(
        &archive,
        b"AlP",
        SearchMode::Prefix,
        false,
        &[0, 1, 2, 3, 4],
    );
}

#[test]
fn prefix_search_includes_the_exact_word_and_longer_matches() {
    let archive = archive(&index(), None);
    assert_hits(&archive, b"alpha", SearchMode::Prefix, false, &[0, 1, 2, 4]);
}

#[test]
fn title_only_search_skips_body_hits() {
    let archive = archive(&index(), None);
    assert_hits(&archive, b"alpha", SearchMode::Exact, true, &[4]);
    assert_hits(&archive, b"alp", SearchMode::Prefix, true, &[2, 3, 4]);
}

#[test]
fn exact_search_with_no_match_returns_an_empty_result() {
    let archive = archive(&index(), None);
    assert_hits(&archive, b"alp", SearchMode::Exact, false, &[]);
    assert_hits(&archive, b"zebra", SearchMode::Exact, false, &[]);
}

#[test]
fn prefix_search_with_no_match_returns_an_empty_result() {
    let archive = archive(&index(), None);
    assert_hits(&archive, b"alpia", SearchMode::Prefix, false, &[]);
    assert_hits(&archive, b"pine", SearchMode::Prefix, false, &[]);
}

#[test]
fn empty_queries_return_no_hits() {
    let archive = archive(&index(), None);
    for mode in [SearchMode::Exact, SearchMode::Prefix] {
        assert_hits(&archive, b"", mode, false, &[]);
    }
}

#[test]
fn reads_a_single_leaf_with_a_frequently_used_word_in_an_untitled_topic() {
    let mut index = index_header(1, 1, 1, [2, 1, 6]);
    // Document 0 with 150 locations, each one position after the previous location.
    let mut posting = [0; 134];
    posting[..3].copy_from_slice(&[0x1f, 0xc5, 0x80]);
    for location in 0..150 {
        let last_bit = 18 + location * 7 + 6;
        posting[last_bit / 8] |= 0x80 >> (last_bit % 8);
    }
    let mut leaf = Vec::new();
    push_posting(
        &mut leaf,
        0,
        b"alpha",
        false,
        1,
        ROOT + NODE_SIZE,
        posting.len() as u32,
    );
    push_node(&mut index, Some(0), &leaf);
    index.extend(posting);

    let archive =
        Chm::from_source(source_with_documents(&index, None, &[(None, b"alpha.htm")])).unwrap();
    let actual = archive.search("alpha", SearchMode::Exact, false).unwrap();
    assert_eq!(
        actual.unwrap(),
        [crate::SearchHit {
            title: None,
            url: b"alpha.htm".to_vec()
        }]
    );
}

#[test]
fn missing_search_streams_make_the_index_unavailable() {
    let bytes = index();
    for missing in [
        "/$FIftiMain",
        "/#TOPICS",
        "/#STRINGS",
        "/#URLTBL",
        "/#URLSTR",
    ] {
        let archive = archive(&bytes, Some(missing));
        assert_eq!(
            archive.search(b"alpha", SearchMode::Exact, false).unwrap(),
            None,
            "{missing}"
        );
    }
}

#[test]
fn an_empty_index_stream_is_unavailable() {
    let archive = archive(&[], None);
    assert_eq!(
        archive.search("alpha", SearchMode::Exact, false).unwrap(),
        None
    );
}

#[test]
fn rejects_truncated_index_header() {
    let archive = archive(&index()[..12], None);
    assert!(archive.search(b"alpha", SearchMode::Exact, false).is_err());
}

#[test]
fn rejects_truncated_postings() {
    let mut bytes = index();
    bytes.pop(); // Remove the posting for "alpine".
    let archive = archive(&bytes, None);
    assert!(archive.search(b"alpine", SearchMode::Exact, false).is_err());
}

#[test]
fn selects_a_complete_index_and_keeps_its_tables_together() {
    let index = index();
    let original_documents = DOCUMENTS.map(|(title, url)| (Some(title), url));
    let mut other_documents = original_documents;
    other_documents[0] = (Some(b"Other title"), b"other.htm");

    let original = source_with_documents(&index, None, &original_documents);
    let partial = source_with_documents(&index, Some("/#URLSTR"), &other_documents);
    let archive = Chm::from_sources([original.clone(), partial]).unwrap();
    assert_hits(&archive, b"alpha", SearchMode::Exact, false, &[0, 1, 4]);

    let complete = source_with_documents(&index, None, &other_documents);
    let archive = Chm::from_sources([original, complete]).unwrap();
    let hits = archive
        .search(b"alpha", SearchMode::Exact, false)
        .unwrap()
        .unwrap();
    assert_eq!(hits[0].url, b"other.htm");
    assert_eq!(hits[0].title.as_deref(), Some(b"Other title".as_slice()));
}

fn archive(index: &[u8], missing: Option<&str>) -> TestArchive {
    Chm::from_source(source_with_documents(
        index,
        missing,
        &DOCUMENTS.map(|(title, url)| (Some(title), url)),
    ))
    .unwrap()
}

fn source_with_documents(
    index: &[u8],
    missing: Option<&str>,
    documents: &[(Option<&[u8]>, &[u8])],
) -> Cursor<Vec<u8>> {
    let mut topics = Vec::new();
    let mut strings = vec![0];
    let mut url_table = Vec::new();
    let mut urls = Vec::new();
    for &(title, url) in documents {
        let title_offset = if let Some(title) = title {
            let offset = strings.len() as u32;
            strings.extend(title);
            strings.push(0);
            offset
        } else {
            u32::MAX
        };
        let mut topic = [0; 16];
        topic[4..8].copy_from_slice(&title_offset.to_le_bytes());
        topic[8..12].copy_from_slice(&(url_table.len() as u32).to_le_bytes());
        topics.extend(topic);

        url_table.extend([0; 8]);
        url_table.extend((urls.len() as u32).to_le_bytes());
        urls.extend([0; 8]);
        urls.extend(url);
        urls.push(0);
    }

    let entries: Vec<(&str, &[u8])> = [
        ("/#STRINGS", strings.as_slice()),
        ("/#TOPICS", topics.as_slice()),
        ("/#URLSTR", urls.as_slice()),
        ("/#URLTBL", url_table.as_slice()),
        ("/$FIftiMain", index),
    ]
    .into_iter()
    .filter(|(path, _)| Some(*path) != missing)
    .collect();
    Cursor::new(archive_with_stored_entries(&entries))
}

const NODE_SIZE: usize = 0x1000;
const ROOT: usize = 0x404;
const FIRST_LEAF: usize = ROOT + NODE_SIZE;
const SECOND_LEAF: usize = FIRST_LEAF + NODE_SIZE;
const POSTINGS: usize = SECOND_LEAF + NODE_SIZE;

fn index_header(depth: u16, leaves: u32, documents: u32, roots: [u8; 3]) -> Vec<u8> {
    let mut bytes = vec![0; ROOT];
    bytes[..4].copy_from_slice(&[0, 0, 0x28, 0]);
    bytes[4..8].copy_from_slice(&documents.to_le_bytes());
    bytes[8..12].copy_from_slice(&(ROOT as u32).to_le_bytes());
    bytes[0x10..0x14].copy_from_slice(&leaves.to_le_bytes());
    bytes[0x14..0x18].copy_from_slice(&(ROOT as u32).to_le_bytes());
    bytes[0x18..0x1a].copy_from_slice(&depth.to_le_bytes());
    bytes[0x1a..0x1e].copy_from_slice(&7u32.to_le_bytes());
    bytes[0x1e..0x24].copy_from_slice(&[2, roots[0], 2, roots[1], 2, roots[2]]);
    bytes[0x2e..0x32].copy_from_slice(&(NODE_SIZE as u32).to_le_bytes());
    bytes[0x7a..0x7e].copy_from_slice(&1252u32.to_le_bytes());
    bytes
}

fn index() -> Vec<u8> {
    let mut bytes = index_header(2, 2, DOCUMENTS.len() as u32, [0; 3]);
    let mut branch = Vec::new();
    for (prefix, suffix, child) in [
        (0, b"alphabet".as_slice(), FIRST_LEAF),
        (3, b"ine", SECOND_LEAF),
    ] {
        push_word(&mut branch, prefix, suffix);
        branch.extend((child as u32).to_le_bytes());
        branch.extend([0; 2]);
    }
    push_node(&mut bytes, None, &branch);

    let mut leaf = Vec::new();
    push_posting(&mut leaf, 0, b"alpha", false, 2, POSTINGS, 2);
    push_posting(&mut leaf, 5, b"", true, 1, POSTINGS + 2, 2);
    push_posting(&mut leaf, 5, b"bet", true, 2, POSTINGS + 4, 2);
    push_node(&mut bytes, Some(SECOND_LEAF), &leaf);

    leaf.clear();
    push_posting(&mut leaf, 0, b"alpine", true, 1, POSTINGS + 6, 1);
    push_node(&mut bytes, Some(0), &leaf);

    // Scale-2, root-0 postings with one location per document.
    bytes.extend([0x40, 0xAC]); // alpha in bodies of documents 0 and 1
    bytes.extend([0xE2, 0x00]); // alpha in title of document 4
    bytes.extend([0xC8, 0xC8]); // alphabet in titles of documents 2 and 4
    bytes.push(0xD8); // alpine in title of document 3
    bytes
}

fn push_word(data: &mut Vec<u8>, prefix: u8, suffix: &[u8]) {
    data.extend([1 + suffix.len() as u8, prefix]);
    data.extend(suffix);
}

fn push_posting(
    leaf: &mut Vec<u8>,
    prefix: u8,
    suffix: &[u8],
    title: bool,
    documents: u32,
    offset: usize,
    size: u32,
) {
    push_word(leaf, prefix, suffix);
    leaf.push(u8::from(title));
    push_posting_integer(leaf, documents);
    leaf.extend((offset as u32).to_le_bytes());
    leaf.extend([0; 2]);
    push_posting_integer(leaf, size);
}

fn push_posting_integer(bytes: &mut Vec<u8>, mut value: u32) {
    while value >= 0x80 {
        bytes.push(value as u8 | 0x80);
        value >>= 7;
    }
    bytes.push(value as u8);
}

fn push_node(index: &mut Vec<u8>, next_leaf: Option<usize>, records: &[u8]) {
    let start = index.len();
    if let Some(next) = next_leaf {
        index.extend((next as u32).to_le_bytes());
        index.extend([0; 2]);
    }
    let free = NODE_SIZE - (index.len() - start) - 2 - records.len();
    index.extend((free as u16).to_le_bytes());
    index.extend(records);
    index.resize(start + NODE_SIZE, 0);
}
