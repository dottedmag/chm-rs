// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

use std::io::{self, BufRead, BufReader, Read, Seek};

use crate::{
    ArchiveFile, Chm, EntryPathBuf, field, invalid, read_exact_at, read_string_at, u32_at, windows,
};

/// Project settings from a compiled HTML Help archive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Metadata {
    /// The help title as stored in the archive's encoding.
    pub title: Option<Vec<u8>>,
    /// The default topic path, including any query or fragment.
    pub default_topic: Option<Vec<u8>>,
    /// The path of the table of contents (.hhc).
    pub table_of_contents: Option<EntryPathBuf>,
    /// The path of the keyword index (.hhk).
    pub index: Option<EntryPathBuf>,
    /// The Windows locale identifier.
    pub lcid: Option<u32>,
    /// The raw default font specification, usually a face, size, and charset.
    pub default_font: Option<Vec<u8>>,
    /// The selected HTML Help window definition, if the archive has one.
    pub default_window: Option<WindowSettings>,
}

/// The initial bounds of an HTML Help window, in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Display settings from the selected HTML Help window definition.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct WindowSettings {
    /// The window type name in the archive's encoding.
    pub name: Option<Vec<u8>>,
    /// The caption displayed in the title bar.
    pub caption: Option<Vec<u8>>,
    /// The stored file name or URL for the Home button.
    pub home_target: Option<Vec<u8>>,
    /// The initial window bounds in pixels.
    pub position: Option<WindowRect>,
    /// The initial width of the navigation pane in pixels.
    pub navigation_width: Option<i32>,
    /// The `HHWIN_PROP_*` flags controlling window features.
    pub properties: Option<u32>,
    /// The `HHWIN_BUTTON_*` flags selecting toolbar buttons.
    pub toolbar_flags: Option<u32>,
}

impl Metadata {
    /// The Windows charset number specified by the default font, if present.
    pub fn charset(&self) -> Option<u8> {
        let font = self.default_font.as_deref()?;
        let charset = font.split(|&byte| byte == b',').nth(2)?;
        std::str::from_utf8(charset.trim_ascii()).ok()?.parse().ok()
    }

    /// The documented Windows code page for the default font's charset.
    ///
    /// An absent charset or a system-dependent charset such as DEFAULT_CHARSET
    /// or OEM_CHARSET yields `None`.
    pub fn font_code_page(&self) -> Option<u16> {
        self.charset().and_then(windows::font_code_page)
    }

    /// The documented Windows locale name for the archive's LCID.
    ///
    /// Preserves alternate sort orders. The invariant locale has an empty name.
    /// An absent LCID or one without a fixed assignment yields `None`.
    pub fn locale_name(&self) -> Option<&'static str> {
        self.lcid.and_then(windows::locale_name)
    }

    fn with_fallback(self, previous: Self) -> Self {
        Self {
            title: self.title.or(previous.title),
            default_topic: self.default_topic.or(previous.default_topic),
            table_of_contents: self.table_of_contents.or(previous.table_of_contents),
            index: self.index.or(previous.index),
            lcid: self.lcid.or(previous.lcid),
            default_font: self.default_font.or(previous.default_font),
            default_window: self.default_window.or(previous.default_window),
        }
    }
}

impl<R: Read + Seek> Chm<R> {
    /// Read archive metadata. Absent settings are returned as `None`.
    ///
    /// The TOC, index, and default topic paths are byte strings with a leading
    /// slash. In a multi-file archive the last file supplying each setting
    /// wins. Resolve those paths with [`Chm::entry`] across the whole archive.
    ///
    /// The window named by a file's project settings supplies window defaults.
    /// A companion without a name uses the last configured name in the archive.
    /// If there is no match, the first window definition in the file is used.
    ///
    /// # Errors
    ///
    /// Returns an error if metadata needed for a setting cannot be read or is malformed.
    pub fn metadata(&self) -> io::Result<Metadata> {
        let systems = self
            .files
            .iter()
            .map(ArchiveFile::read_system)
            .collect::<io::Result<Vec<_>>>()?;
        let inherited_window_name = systems
            .iter()
            .rev()
            .find_map(|system| system.window_name.clone());

        let mut metadata = Metadata::default();
        for (file, system) in self.files.iter().zip(systems) {
            let SystemMetadata {
                mut settings,
                sitemap_stem,
                window_name,
            } = system;
            if let Some(stem) = sitemap_stem {
                for (field, extension) in [
                    (&mut settings.table_of_contents, b".hhc"),
                    (&mut settings.index, b".hhk"),
                ] {
                    if field.is_none() {
                        let mut path = stem.clone();
                        path.extend_from_slice(extension);
                        if self.entry(&path).is_some_and(|entry| !entry.is_dir()) {
                            *field = Some(path.into());
                        }
                    }
                }
            }
            let preferred_window = window_name.as_deref().or(inherited_window_name.as_deref());
            file.apply_window_defaults(&mut settings, preferred_window)?;
            if settings.lcid.is_none() {
                settings.lcid = file.index_lcid()?;
            }
            metadata = settings.with_fallback(metadata);
        }
        Ok(metadata)
    }
}

#[derive(Default)]
struct SystemMetadata {
    settings: Metadata,
    sitemap_stem: Option<Vec<u8>>,
    window_name: Option<Vec<u8>>,
}

impl<R: Read + Seek> ArchiveFile<R> {
    fn read_system(&self) -> io::Result<SystemMetadata> {
        let mut system = SystemMetadata::default();
        let Some(location) = self
            .internal_entry("/#SYSTEM")
            .filter(|entry| entry.len != 0)
        else {
            return Ok(system);
        };
        let mut source = BufReader::new(self.reader(location));
        source.read_exact(&mut [0; 4])?;

        let mut data = Vec::new();
        while !source.fill_buf()?.is_empty() {
            let mut record = [0; 4];
            source.read_exact(&mut record)?;
            let [tag_low, tag_high, len_low, len_high] = record;
            let tag = u16::from_le_bytes([tag_low, tag_high]);
            data.resize(usize::from(u16::from_le_bytes([len_low, len_high])), 0);
            source.read_exact(&mut data)?;
            match tag {
                0 => system.settings.table_of_contents = system_string(&data).map(root_entry_path),
                1 => system.settings.index = system_string(&data).map(root_entry_path),
                2 => system.settings.default_topic = system_path(&data),
                3 => system.settings.title = system_string(&data),
                4 => system.settings.lcid = locale(u32_at(&data, 0)?),
                5 => system.window_name = system_string(&data),
                6 => system.sitemap_stem = system_path(&data),
                16 => system.settings.default_font = system_string(&data),
                _ => {}
            }
        }
        Ok(system)
    }

    fn apply_window_defaults(
        &self,
        metadata: &mut Metadata,
        window_name: Option<&[u8]>,
    ) -> io::Result<()> {
        let Some(windows) = self
            .internal_entry("/#WINDOWS")
            .filter(|entry| entry.len != 0)
        else {
            return Ok(());
        };

        // Serialized HH_WINTYPE layout. String fields are offsets into #STRINGS.
        const NAME: u64 = 0x08;
        const NAVIGATION_END: usize = 0x6c;
        const HOME_END: usize = 0x70;
        const TOOLBAR_END: usize = 0x74;
        // HHWIN_PARAM_* values from htmlhelp.h.
        const PROPERTIES: u32 = 1 << 1;
        const POSITION: u32 = 1 << 4;
        const NAV_WIDTH: u32 = 1 << 5;
        const TOOLBAR: u32 = 1 << 8;

        let mut reader = self.reader(windows);
        let mut header = [0; 8];
        reader.read_exact(&mut header)?;
        let count = u64::from(u32_at(&header, 0)?);
        if count == 0 {
            return Ok(());
        }
        let size = u64::from(u32_at(&header, 4)?);
        let first = header.len() as u64;
        if size < NAVIGATION_END as u64 || count * size > windows.len - first {
            return Err(invalid("invalid CHM window table size"));
        }

        let mut strings = self
            .internal_entry("/#STRINGS")
            .map(|location| BufReader::new(self.reader(location)));
        let mut selected = first;
        if let Some(preferred) = window_name.filter(|_| strings.is_some()) {
            for index in 0..count {
                let offset = first + index * size;
                let mut name_offset = [0; 4];
                read_exact_at(&mut reader, offset + NAME, &mut name_offset)?;
                let name = window_string(strings.as_mut(), u32::from_le_bytes(name_offset))?;
                if name.is_some_and(|name| name.eq_ignore_ascii_case(preferred)) {
                    selected = offset;
                    break;
                }
            }
        }

        let mut record = [0; TOOLBAR_END];
        let length = size.min(record.len() as u64) as usize;
        let record = &mut record[..length];
        read_exact_at(&mut reader, selected, record)?;

        if metadata.table_of_contents.is_none() {
            metadata.table_of_contents =
                window_string(strings.as_mut(), u32_at(record, 0x60)?)?.map(root_entry_path);
        }
        if metadata.index.is_none() {
            metadata.index =
                window_string(strings.as_mut(), u32_at(record, 0x64)?)?.map(root_entry_path);
        }
        if let Some(topic) = window_string(strings.as_mut(), u32_at(record, 0x68)?)? {
            metadata.default_topic = Some(root_path(topic));
        }

        let valid = u32_at(record, 0x0c)?;
        let position = (valid & POSITION != 0)
            .then(|| -> io::Result<_> {
                Ok(WindowRect {
                    left: i32::from_le_bytes(field(record, 0x20)?),
                    top: i32::from_le_bytes(field(record, 0x24)?),
                    right: i32::from_le_bytes(field(record, 0x28)?),
                    bottom: i32::from_le_bytes(field(record, 0x2c)?),
                })
            })
            .transpose()?;
        metadata.default_window = Some(WindowSettings {
            name: window_string(strings.as_mut(), u32_at(record, NAME as usize)?)?,
            caption: window_string(strings.as_mut(), u32_at(record, 0x14)?)?,
            home_target: if length >= HOME_END {
                window_string(strings.as_mut(), u32_at(record, 0x6c)?)?
            } else {
                None
            },
            position,
            navigation_width: (valid & NAV_WIDTH != 0)
                .then(|| field(record, 0x4c).map(i32::from_le_bytes))
                .transpose()?,
            properties: (valid & PROPERTIES != 0)
                .then(|| u32_at(record, 0x10))
                .transpose()?,
            toolbar_flags: (valid & TOOLBAR != 0)
                .then(|| u32_at(record, 0x70))
                .transpose()?,
        });
        Ok(())
    }

    fn index_lcid(&self) -> io::Result<Option<u32>> {
        for (path, offset) in [
            ("/$FIftiMain", 0x7e),
            ("/$WWKeywordLinks/BTree", 0x34),
            ("$WWKeywordLinks/BTree", 0x34),
            ("/$WWAssociativeLinks/BTree", 0x34),
            ("$WWAssociativeLinks/BTree", 0x34),
        ] {
            let Some(entry) = self
                .internal_entry(path)
                .filter(|entry| entry.len >= offset + 4)
            else {
                continue;
            };
            let mut lcid = [0; 4];
            read_exact_at(&mut self.reader(entry), offset, &mut lcid)?;
            if let Some(lcid) = locale(u32::from_le_bytes(lcid)) {
                return Ok(Some(lcid));
            }
        }
        Ok(None)
    }
}

fn system_string(data: &[u8]) -> Option<Vec<u8>> {
    let end = data
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(data.len());
    (end != 0).then(|| data[..end].to_vec())
}

fn system_path(data: &[u8]) -> Option<Vec<u8>> {
    system_string(data).map(root_path)
}

fn window_string(
    source: Option<&mut (impl BufRead + Seek)>,
    offset: u32,
) -> io::Result<Option<Vec<u8>>> {
    let Some(source) = source.filter(|_| !matches!(offset, 0 | u32::MAX)) else {
        return Ok(None);
    };
    let value = read_string_at(source, u64::from(offset))?;
    Ok((!value.is_empty()).then_some(value))
}

fn root_entry_path(path: Vec<u8>) -> EntryPathBuf {
    root_path(path).into()
}

fn root_path(mut path: Vec<u8>) -> Vec<u8> {
    if !path.starts_with(b"/") {
        path.insert(0, b'/');
    }
    path
}

fn locale(id: u32) -> Option<u32> {
    (!matches!(id, 0 | u32::MAX)).then_some(id)
}
