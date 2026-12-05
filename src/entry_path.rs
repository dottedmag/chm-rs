// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

/// A borrowed path in a CHM archive, backed by its original bytes.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EntryPath<'a>(&'a [u8]);

impl<'a> EntryPath<'a> {
    /// Wrap archive path bytes.
    pub fn from_bytes(bytes: &'a [u8]) -> Self {
        Self(bytes)
    }

    /// Borrow the original bytes for the lifetime of the underlying path.
    pub fn as_bytes(&self) -> &'a [u8] {
        self.0
    }

    /// Copy the path into an owned buffer.
    pub fn to_path_buf(&self) -> EntryPathBuf {
        EntryPathBuf(self.0.to_vec())
    }
}

impl AsRef<[u8]> for EntryPath<'_> {
    fn as_ref(&self) -> &[u8] {
        self.0
    }
}

/// An owned path in a CHM archive.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct EntryPathBuf(Vec<u8>);

impl EntryPathBuf {
    /// Borrow this path.
    pub fn as_path(&self) -> EntryPath<'_> {
        EntryPath(&self.0)
    }

    /// Borrow the original path bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }

    /// Consume the path and return its byte buffer.
    pub fn into_bytes(self) -> Vec<u8> {
        self.0
    }
}

impl From<Vec<u8>> for EntryPathBuf {
    fn from(bytes: Vec<u8>) -> Self {
        Self(bytes)
    }
}

impl AsRef<[u8]> for EntryPathBuf {
    fn as_ref(&self) -> &[u8] {
        self.as_bytes()
    }
}
