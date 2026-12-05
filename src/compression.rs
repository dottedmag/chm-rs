// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

use std::io::{self, Read, Seek};

use lzxd::{Lzxd, MAX_CHUNK_SIZE, WindowSize};

use crate::{Location, Section, add_offset, invalid, read_exact_at, u32_at, u64_at, unsupported};

const FRAME_LEN: u64 = MAX_CHUNK_SIZE as u64;
const MAX_PACKED_FRAME_LEN: u64 = 0x10000;
const RESET_HEADER_LEN: u64 = 0x28;

pub(super) const METADATA: [&str; 3] = [
    "::DataSpace/Storage/MSCompressed/ControlData",
    concat!(
        "::DataSpace/Storage/MSCompressed/Transform/",
        "{7FC28940-9D31-11D0-9B27-00A0C91E9C7C}/InstanceData/ResetTable"
    ),
    "::DataSpace/Storage/MSCompressed/Content",
];

pub(super) struct Compression {
    window: WindowSize,
    reset_every: u64,
    span: u64,
    content_offset: u64,
    content_len: u64,
    table: ResetTable,
    packed: Vec<u8>,
    cached: Option<DecodedFrame>,
}

struct ResetTable {
    offset: u64,
    stride: u64,
    count: u64,
}

struct DecodedFrame {
    number: u64,
    decoder: Lzxd,
    bytes: Vec<u8>,
}

impl Compression {
    pub(super) fn new(
        source: &mut (impl Read + Seek),
        data_offset: u64,
        data_len: u64,
        metadata: [Option<Location>; 3],
    ) -> io::Result<Self> {
        let [control, reset, content] = metadata;
        let control = stored_metadata(control, 24, data_len)?;
        let reset = stored_metadata(reset, RESET_HEADER_LEN, data_len)?;
        let content = stored_metadata(content, 0, data_len)?;

        let mut control_data = [0; 24];
        read_exact_at(source, data_offset + control.offset, &mut control_data)?;
        if &control_data[4..8] != b"LZXC" {
            return Err(invalid("missing LZXC control signature"));
        }
        let unit = match u32_at(&control_data, 8)? {
            1 => 1,
            2 => FRAME_LEN,
            _ => return Err(unsupported("unsupported LZXC control version")),
        };
        let window = match u64::from(u32_at(&control_data, 16)?) * unit {
            0x0000_8000 => WindowSize::KB32,
            0x0001_0000 => WindowSize::KB64,
            0x0002_0000 => WindowSize::KB128,
            0x0004_0000 => WindowSize::KB256,
            0x0008_0000 => WindowSize::KB512,
            0x0010_0000 => WindowSize::MB1,
            0x0020_0000 => WindowSize::MB2,
            _ => return Err(unsupported("unsupported CHM LZX window size")),
        };
        let reset_bytes = u64::from(u32_at(&control_data, 12)?) * unit;
        if reset_bytes == 0 || !reset_bytes.is_multiple_of(FRAME_LEN) {
            return Err(invalid("invalid LZXC reset interval"));
        }

        let mut header = [0; RESET_HEADER_LEN as usize];
        read_exact_at(source, data_offset + reset.offset, &mut header)?;
        if !matches!(u32_at(&header, 0)?, 2 | 3) || u64_at(&header, 32)? != FRAME_LEN {
            return Err(unsupported("unsupported CHM LZX reset table layout"));
        }
        let count = u64::from(u32_at(&header, 4)?);
        let stride = u64::from(u32_at(&header, 8)?);
        let table_offset = u64::from(u32_at(&header, 12)?);
        let span = u64_at(&header, 16)?;
        let content_len = u64_at(&header, 24)?;
        if !matches!(stride, 4 | 8)
            || table_offset < RESET_HEADER_LEN
            || table_offset + stride * count > reset.len
            || count < span.div_ceil(FRAME_LEN)
            || content_len > content.len
        {
            return Err(invalid("invalid CHM LZX reset table bounds"));
        }
        Ok(Self {
            window,
            reset_every: reset_bytes / FRAME_LEN,
            span,
            content_offset: data_offset + content.offset,
            content_len,
            table: ResetTable {
                offset: data_offset + reset.offset + table_offset,
                stride,
                count,
            },
            packed: Vec::new(),
            cached: None,
        })
    }

    pub(super) fn read(
        &mut self,
        source: &mut (impl Read + Seek),
        mut offset: u64,
        buffer: &mut [u8],
    ) -> io::Result<usize> {
        if add_offset(offset, buffer.len() as u64)? > self.span {
            return Err(invalid("CHM entry extends past the LZX section"));
        }
        let mut copied = 0;
        while copied < buffer.len() {
            let frame = match self.frame(source, offset / FRAME_LEN) {
                Ok(frame) => frame,
                Err(error) if copied == 0 => return Err(error),
                Err(_) => break,
            };
            let start = (offset % FRAME_LEN) as usize;
            let len = (buffer.len() - copied).min(frame.len() - start);
            buffer[copied..copied + len].copy_from_slice(&frame[start..start + len]);
            copied += len;
            offset += len as u64;
        }
        Ok(copied)
    }

    fn frame(&mut self, source: &mut (impl Read + Seek), number: u64) -> io::Result<&[u8]> {
        if !self
            .cached
            .as_ref()
            .is_some_and(|frame| frame.number == number)
        {
            let available = (self.span - number * FRAME_LEN).min(FRAME_LEN) as usize;
            match self.decode_through(source, number, MAX_CHUNK_SIZE) {
                // Most CHM writers pad the last frame. Some encode a shorter
                // frame. Retry from its reset, since a failed decode changes state.
                Err(error)
                    if available < MAX_CHUNK_SIZE && error.kind() == io::ErrorKind::InvalidData =>
                {
                    self.decode_through(source, number, available)?;
                }
                result => result?,
            }
        }
        Ok(&self.cached.as_ref().expect("frame decoded").bytes)
    }

    fn decode_through(
        &mut self,
        source: &mut (impl Read + Seek),
        number: u64,
        output_len: usize,
    ) -> io::Result<()> {
        let reset = number - number % self.reset_every;
        let previous = self
            .cached
            .take()
            .filter(|frame| (reset..number).contains(&frame.number));
        let first = previous.as_ref().map_or(reset, |frame| frame.number + 1);
        let mut frame = previous.unwrap_or_else(|| DecodedFrame {
            number,
            decoder: Lzxd::new(self.window),
            bytes: Vec::new(),
        });
        for index in first..=number {
            let start = self.table.frame_offset(source, index)?;
            let end = if index + 1 < self.table.count {
                self.table.frame_offset(source, index + 1)?
            } else {
                self.content_len
            };
            if start >= end || end > self.content_len || end - start > MAX_PACKED_FRAME_LEN {
                return Err(invalid("invalid CHM LZX frame offsets"));
            }
            self.packed.resize((end - start) as usize, 0);
            read_exact_at(source, self.content_offset + start, &mut self.packed)?;
            let len = if index == number {
                output_len
            } else {
                MAX_CHUNK_SIZE
            };
            let bytes = frame
                .decoder
                .decompress_next(&self.packed, len)
                .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
            if index == number {
                frame.bytes.clear();
                frame.bytes.extend_from_slice(bytes);
            }
        }
        frame.number = number;
        self.cached = Some(frame);
        Ok(())
    }
}

impl ResetTable {
    fn frame_offset(&self, source: &mut (impl Read + Seek), number: u64) -> io::Result<u64> {
        let mut bytes = [0; 8];
        read_exact_at(
            source,
            self.offset + number * self.stride,
            &mut bytes[..self.stride as usize],
        )?;
        Ok(u64::from_le_bytes(bytes))
    }
}

fn stored_metadata(
    location: Option<Location>,
    min_len: u64,
    data_len: u64,
) -> io::Result<Location> {
    let location = location.ok_or_else(|| invalid("missing CHM LZX metadata"))?;
    if location.section != Section::Uncompressed
        || location.len < min_len
        || add_offset(location.offset, location.len)? > data_len
    {
        return Err(invalid("invalid CHM LZX metadata entry"));
    }
    Ok(location)
}
