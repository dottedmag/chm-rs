// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

use std::io::{Cursor, ErrorKind, Read};

use crate::{Chm, Metadata, WindowRect, WindowSettings};

use super::fixture::archive_with_stored_entries;

#[test]
fn reads_system_records_and_preserves_original_bytes() {
    let system = system(&[
        (3, b"R\xe9sum\xe9\0"),
        (4, &0x10409u32.to_le_bytes()),
        (0, b"manual.hhc\0"),
        (1, b"/manual.hhk\0"),
        (2, b"start%20here.htm#intro\0"),
        (16, b"Tahoma, 10, 204\0"),
        (0x1234, b"unknown record"),
    ]);
    let metadata = archive(&[("/#SYSTEM", &system)]).metadata().unwrap();
    assert_eq!(
        metadata,
        Metadata {
            title: Some(b"R\xe9sum\xe9".to_vec()),
            lcid: Some(0x10409),
            table_of_contents: Some(b"/manual.hhc".to_vec().into()),
            index: Some(b"/manual.hhk".to_vec().into()),
            default_topic: Some(b"/start%20here.htm#intro".to_vec()),
            default_font: Some(b"Tahoma, 10, 204".to_vec()),
            ..Metadata::default()
        }
    );
    assert_eq!(metadata.charset(), Some(204));
}

#[test]
fn maps_font_charsets_to_windows_code_pages() {
    for (font, code_page) in [
        (b"Tahoma, 10, 0".as_slice(), Some(1252)),
        (b"Symbol, 10, 2", Some(42)),
        (b"Gulim, 10, 130", Some(1361)),
        (b"Tahoma, 10, 163", Some(1258)),
        (b"Tahoma, 10, 238", Some(1250)),
        (b"Tahoma, 10, 1", None),
        (b"Tahoma, 10, 77", None),
        (b"Tahoma, 10, 255", None),
        (b"Tahoma, 10, invalid", None),
    ] {
        let system = system(&[(16, font)]);
        let metadata = archive(&[("/#SYSTEM", &system)]).metadata().unwrap();
        assert_eq!(metadata.font_code_page(), code_page);
    }
    assert_eq!(Metadata::default().font_code_page(), None);
}

#[test]
fn maps_full_lcids_to_documented_windows_locale_names() {
    for (lcid, name) in [
        (0x0004u32, Some("zh-Hans")),
        (0x007f, Some("")),
        (0x0409, Some("en-US")),
        (0x0414, Some("nb-NO")),
        (0x082c, Some("az-Cyrl-AZ")),
        (0x10407, Some("de-DE_phoneb")),
        (0x1040e, Some("hu-HU_technl")),
        (0x0400, None),
        (0x1000, None),
        (0x3809, None),
        (0x10409, None),
        (0x80000409, None),
    ] {
        let system = system(&[(4, &lcid.to_le_bytes())]);
        let metadata = archive(&[("/#SYSTEM", &system)]).metadata().unwrap();
        assert_eq!(metadata.locale_name(), name, "{lcid:#x}");
    }
    assert_eq!(Metadata::default().locale_name(), None);
}

#[test]
fn infers_only_the_sitemaps_that_exist() {
    let system = system(&[(6, b"guide\0"), (0, b"explicit.hhc\0")]);
    let metadata = archive(&[("/#SYSTEM", &system), ("/Guide.HHK", b"index")])
        .metadata()
        .unwrap();
    assert_eq!(
        metadata.table_of_contents.as_ref().map(AsRef::as_ref),
        Some(b"/explicit.hhc".as_slice())
    );
    assert_eq!(
        metadata.index.as_ref().map(AsRef::as_ref),
        Some(b"/guide.hhk".as_slice())
    );

    let system = self::system(&[(6, b"guide\0")]);
    let metadata = archive(&[("/#SYSTEM", &system)]).metadata().unwrap();
    assert_eq!(metadata, Metadata::default());
}

#[test]
fn reads_window_navigation_and_handles_missing_string_offsets() {
    let strings = b"\0contents.hhc\0start.htm\0";
    let windows = windows([1, u32::MAX, 14]);
    let metadata = archive(&[("/#WINDOWS", &windows), ("/#STRINGS", strings)])
        .metadata()
        .unwrap();
    assert_eq!(
        metadata.table_of_contents.as_ref().map(AsRef::as_ref),
        Some(b"/contents.hhc".as_slice())
    );
    assert_eq!(metadata.index, None);
    assert_eq!(
        metadata.default_topic.as_deref(),
        Some(b"/start.htm".as_slice())
    );
}

#[test]
fn applies_window_and_system_precedence() {
    let system = system(&[(0, b"system.hhc\0"), (2, b"system.htm\0")]);
    let strings = b"\0start.htm\0";
    let windows = windows([u32::MAX - 1, 0, 1]);
    let metadata = archive(&[
        ("/#SYSTEM", &system),
        ("/#WINDOWS", &windows),
        ("/#STRINGS", strings),
    ])
    .metadata()
    .unwrap();
    assert_eq!(
        metadata.table_of_contents.as_ref().map(AsRef::as_ref),
        Some(b"/system.hhc".as_slice())
    );
    assert_eq!(
        metadata.default_topic.as_deref(),
        Some(b"/start.htm".as_slice())
    );
}

#[test]
fn selects_the_named_window_and_reads_its_display_settings() {
    let system = system(&[(3, b"Archive title\0"), (5, b"SECOND\0")]);
    let mut strings = vec![0];
    let [
        first,
        second,
        first_topic,
        second_topic,
        toc,
        index,
        caption,
        home,
    ] = [
        b"first".as_slice(),
        b"second",
        b"wrong.htm",
        b"start.htm",
        b"contents.hhc",
        b"index.hhk",
        b"Window caption",
        b"https://example.com/help",
    ]
    .map(|value| window_test_string(&mut strings, value));

    let mut first_record = window_record([0, 0, first_topic]);
    first_record[0x08..0x0c].copy_from_slice(&first.to_le_bytes());
    let mut second_record = window_record([toc, index, second_topic]);
    for (offset, value) in [
        (0x08, second),
        (0x0c, 0x132),
        (0x10, 0x20),
        (0x14, caption),
        (0x4c, 240),
        (0x6c, home),
        (0x70, 0x2040),
    ] {
        second_record[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    for (offset, value) in [0x20, 0x24, 0x28, 0x2c]
        .into_iter()
        .zip([-20i32, 15, 780, 615])
    {
        second_record[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    let windows = window_table(&[&first_record, &second_record]);
    let metadata = archive(&[
        ("/#SYSTEM", &system),
        ("/#WINDOWS", &windows),
        ("/#STRINGS", &strings),
    ])
    .metadata()
    .unwrap();

    assert_eq!(
        metadata,
        Metadata {
            title: Some(b"Archive title".to_vec()),
            default_topic: Some(b"/start.htm".to_vec()),
            table_of_contents: Some(b"/contents.hhc".to_vec().into()),
            index: Some(b"/index.hhk".to_vec().into()),
            default_window: Some(WindowSettings {
                name: Some(b"second".to_vec()),
                caption: Some(b"Window caption".to_vec()),
                home_target: Some(b"https://example.com/help".to_vec()),
                position: Some(WindowRect {
                    left: -20,
                    top: 15,
                    right: 780,
                    bottom: 615
                }),
                navigation_width: Some(240),
                properties: Some(0x20),
                toolbar_flags: Some(0x2040),
            }),
            ..Metadata::default()
        }
    );
}

#[test]
fn uses_first_window_when_configured_name_has_no_match() {
    let system = system(&[(5, b"missing\0")]);
    let mut strings = vec![0];
    let first = window_test_string(&mut strings, b"first");
    let second = window_test_string(&mut strings, b"second");
    let mut first_record = window_record([0, 0, 0]);
    first_record[0x08..0x0c].copy_from_slice(&first.to_le_bytes());
    let mut second_record = window_record([0, 0, 0]);
    second_record[0x08..0x0c].copy_from_slice(&second.to_le_bytes());
    let windows = window_table(&[&first_record, &second_record]);
    let metadata = archive(&[
        ("/#SYSTEM", &system),
        ("/#WINDOWS", &windows),
        ("/#STRINGS", &strings),
    ])
    .metadata()
    .unwrap();
    assert_eq!(
        metadata.default_window.unwrap().name,
        Some(b"first".to_vec())
    );
}

#[test]
fn retains_older_short_window_records_without_optional_fields() {
    let mut window = window_record([0, 0, 0]);
    window[0x20..0x24].copy_from_slice(&123u32.to_le_bytes());
    let windows = window_table(&[&window[..0x6c]]);
    let metadata = archive(&[("/#WINDOWS", &windows), ("/#STRINGS", b"\0")])
        .metadata()
        .unwrap();
    assert_eq!(metadata.default_window, Some(WindowSettings::default()));
}

#[test]
fn reads_numeric_window_settings_without_a_string_table() {
    let mut window = window_record([0, 0, 0]);
    window[0x0c..0x10].copy_from_slice(&0x100u32.to_le_bytes());
    let windows = window_table(&[&window]);
    let metadata = archive(&[("/#WINDOWS", &windows)]).metadata().unwrap();
    assert_eq!(
        metadata.default_window,
        Some(WindowSettings {
            toolbar_flags: Some(0),
            ..WindowSettings::default()
        })
    );
}

#[test]
fn uses_the_project_window_name_for_a_companion_window_table() {
    let system = system(&[(5, b"second\0")]);
    let mut strings = vec![0];
    let first = window_test_string(&mut strings, b"first");
    let second = window_test_string(&mut strings, b"second");
    let mut first_record = window_record([0, 0, 0]);
    first_record[0x08..0x0c].copy_from_slice(&first.to_le_bytes());
    let mut second_record = window_record([0, 0, 0]);
    second_record[0x08..0x0c].copy_from_slice(&second.to_le_bytes());
    let windows = window_table(&[&first_record, &second_record]);
    let main = archive_with_stored_entries(&[("/#SYSTEM", &system)]);
    let companion =
        archive_with_stored_entries(&[("/#WINDOWS", &windows), ("/#STRINGS", &strings)]);
    let archive = Chm::from_sources([Cursor::new(main), Cursor::new(companion)]).unwrap();
    assert_eq!(
        archive.metadata().unwrap().default_window.unwrap().name,
        Some(b"second".to_vec())
    );
}

#[test]
fn falls_back_to_lcid_in_available_index_headers() {
    let system = system(&[(4, &0u32.to_le_bytes())]);
    let mut fts = [0; 0x82];
    fts[0x7e..].copy_from_slice(&0x0414u32.to_le_bytes());
    let mut btree = [0; 0x38];
    btree[0x34..].copy_from_slice(&0x0409u32.to_le_bytes());
    let keyword = "/$WWKeywordLinks/BTree";
    let associative = "/$WWAssociativeLinks/BTree";
    for (streams, expected) in [
        (
            vec![
                ("/#SYSTEM", system.as_slice()),
                ("/$FIftiMain", &fts),
                (keyword, &btree),
            ],
            0x0414,
        ),
        (
            vec![("/$FIftiMain", b""), (keyword, b""), (associative, &btree)],
            0x0409,
        ),
        (vec![("$WWKeywordLinks/BTree", &btree)], 0x0409),
    ] {
        assert_eq!(archive(&streams).metadata().unwrap().lcid, Some(expected));
    }
}

#[test]
fn reports_truncation_in_system_records() {
    let system = system(&[(3, b"title\0")]);
    for length in [2, 6, system.len() - 1] {
        let error = archive(&[("/#SYSTEM", &system[..length])])
            .metadata()
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
    }
}

#[test]
fn rejects_malformed_window_records_and_unterminated_strings() {
    let windows = windows([1, 0, 0]);
    let error = archive(&[("/#WINDOWS", &windows[..12]), ("/#STRINGS", b"\0file\0")])
        .metadata()
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    let error = archive(&[("/#WINDOWS", &windows), ("/#STRINGS", b"\0file")])
        .metadata()
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidData);
}

#[test]
fn merges_metadata_field_by_field_and_resolves_links_in_companions() {
    let main_system = system(&[
        (6, b"guide\0"),
        (1, b"index.hhk\0"),
        (2, b"start.htm\0"),
        (3, b"first title\0"),
    ]);
    let companion_system = system(&[(3, b"last title\0"), (4, &0x0409u32.to_le_bytes())]);
    let main = archive_with_stored_entries(&[
        ("/#SYSTEM", &main_system),
        ("/index.hhk", b"keyword index"),
    ]);
    let companion = archive_with_stored_entries(&[
        ("/#SYSTEM", &companion_system),
        ("/guide.hhc", b"table of contents"),
    ]);
    let archive = Chm::from_sources([Cursor::new(main), Cursor::new(companion)]).unwrap();

    let metadata = archive.metadata().unwrap();
    assert_eq!(metadata.title.as_deref(), Some(b"last title".as_slice()));
    assert_eq!(
        metadata.default_topic.as_deref(),
        Some(b"/start.htm".as_slice())
    );
    assert_eq!(metadata.lcid, Some(0x0409));
    for (path, expected) in [
        (metadata.table_of_contents, "table of contents"),
        (metadata.index, "keyword index"),
    ] {
        let entry = archive.entry(path.unwrap()).unwrap();
        let mut actual = String::new();
        archive
            .open_entry(&entry)
            .unwrap()
            .read_to_string(&mut actual)
            .unwrap();
        assert_eq!(actual, expected);
    }
}

fn archive(entries: &[(&'static str, &[u8])]) -> Chm<Cursor<Vec<u8>>> {
    Chm::from_source(Cursor::new(archive_with_stored_entries(entries))).unwrap()
}

fn system(records: &[(u16, &[u8])]) -> Vec<u8> {
    let mut bytes = 3u32.to_le_bytes().to_vec();
    for &(tag, value) in records {
        bytes.extend(tag.to_le_bytes());
        bytes.extend((value.len() as u16).to_le_bytes());
        bytes.extend_from_slice(value);
    }
    bytes
}

fn windows(offsets: [u32; 3]) -> Vec<u8> {
    window_table(&[&window_record(offsets)])
}

fn window_record(offsets: [u32; 3]) -> [u8; 0xc4] {
    let mut record = [0; 0xc4];
    for (field, value) in [0x60, 0x64, 0x68].into_iter().zip(offsets) {
        record[field..field + 4].copy_from_slice(&value.to_le_bytes());
    }
    record
}

fn window_table(records: &[&[u8]]) -> Vec<u8> {
    let size = records[0].len();
    let mut bytes = (records.len() as u32).to_le_bytes().to_vec();
    bytes.extend((size as u32).to_le_bytes());
    for record in records {
        assert_eq!(record.len(), size);
        bytes.extend_from_slice(record);
    }
    bytes
}

fn window_test_string(strings: &mut Vec<u8>, value: &[u8]) -> u32 {
    let offset = strings.len() as u32;
    strings.extend_from_slice(value);
    strings.push(0);
    offset
}
