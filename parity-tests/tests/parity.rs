// SPDX-FileCopyrightText: 2026 Mikhail Gusarov
// SPDX-License-Identifier: Apache-2.0 OR LGPL-2.1-or-later

#[path = "../../src/tests/contract.rs"]
mod contract;
#[allow(dead_code)] // Only the Rust suite uses some of the shared fixtures.
#[path = "../../src/tests/fixture.rs"]
mod fixture;

use std::ffi::{CStr, CString, c_int, c_void};
use std::io;
use std::path::Path;
use std::ptr::{NonNull, addr_of, from_mut};

use chmlib_sys::{chmFile as ChmFile, chmUnitInfo as ChmUnitInfo, *};

use contract::{Archive, EntryKind, Filter, Listing, Resolved, Visit};

struct TestArchive(NonNull<ChmFile>);

impl TestArchive {
    fn resolve(&self, path: &str) -> Option<ChmUnitInfo> {
        let path = CString::new(path).unwrap();
        let mut entry = ChmUnitInfo {
            start: 0,
            length: 0,
            space: 0,
            flags: 0,
            path: [0; CHM_MAX_PATHLEN as usize + 1],
        };
        let status = unsafe { chm_resolve_object(self.0.as_ptr(), path.as_ptr(), &mut entry) };
        (status == CHM_RESOLVE_SUCCESS as c_int).then_some(entry)
    }
}

impl Archive for TestArchive {
    fn open(path: &Path) -> io::Result<Self> {
        let path = CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
        NonNull::new(unsafe { chm_open(path.as_ptr()) })
            .map(Self)
            .ok_or_else(|| io::Error::other("CHMLib rejected archive"))
    }

    fn lookup(&self, path: &str) -> Option<Resolved> {
        self.resolve(path).map(|entry| Resolved {
            path: unsafe { CStr::from_ptr(entry.path.as_ptr()) }
                .to_string_lossy()
                .into_owned(),
            offset: entry.start,
            len: entry.length,
            section: entry.space as u64,
        })
    }

    fn read(&mut self, entry: &Resolved, offset: usize, buffer: &mut [u8]) -> usize {
        let mut entry = self.resolve(&entry.path).unwrap();
        let len = unsafe {
            chm_retrieve_object(
                self.0.as_ptr(),
                &mut entry,
                buffer.as_mut_ptr(),
                offset as u64,
                buffer.len() as i64,
            )
        };
        usize::try_from(len).unwrap()
    }

    fn use_single_frame_cache(&mut self) {
        unsafe { chm_set_param(self.0.as_ptr(), CHM_PARAM_MAX_BLOCKS_CACHED as c_int, 1) };
    }

    fn enumerate(&self, prefix: Option<&str>, filter: Filter, visit: Visit) -> (bool, Listing) {
        let mask = match filter {
            Filter::All => CHM_ENUMERATE_ALL,
            Filter::Normal => CHM_ENUMERATE_NORMAL,
            Filter::Files => CHM_ENUMERATE_NORMAL | CHM_ENUMERATE_FILES,
            Filter::Dirs => CHM_ENUMERATE_NORMAL | CHM_ENUMERATE_DIRS,
            Filter::Special => CHM_ENUMERATE_SPECIAL,
            Filter::Metadata => CHM_ENUMERATE_META,
        } as c_int;
        let result = match visit {
            Visit::Continue => CHM_ENUMERATOR_CONTINUE,
            Visit::Stop => CHM_ENUMERATOR_SUCCESS,
            Visit::Fail => CHM_ENUMERATOR_FAILURE,
        } as c_int;
        let mut state = (Listing::default(), result);
        let context = from_mut(&mut state).cast();
        let handle = self.0.as_ptr();
        let status = unsafe {
            match prefix {
                Some(prefix) => {
                    let prefix = CString::new(prefix).unwrap();
                    chm_enumerate_dir(handle, prefix.as_ptr(), mask, Some(collect), context)
                }
                None => chm_enumerate(handle, mask, Some(collect), context),
            }
        };
        (status == 1, state.0)
    }
}

impl Drop for TestArchive {
    fn drop(&mut self) {
        unsafe { chm_close(self.0.as_ptr()) };
    }
}

unsafe extern "C" fn collect(
    _handle: *mut ChmFile,
    entry: *mut ChmUnitInfo,
    context: *mut c_void,
) -> c_int {
    let (listing, result) = unsafe { &mut *context.cast::<(Listing, c_int)>() };
    // Only the path bytes through the NUL terminator are initialized by C.
    let path = unsafe { CStr::from_ptr(addr_of!((*entry).path).cast()) };
    let flags = unsafe { (*entry).flags } as u32;
    let kind = if flags & CHM_ENUMERATE_SPECIAL != 0 {
        EntryKind::Special
    } else if flags & CHM_ENUMERATE_META != 0 {
        EntryKind::Metadata
    } else {
        EntryKind::Normal
    };
    listing.0.push((
        path.to_string_lossy().into_owned(),
        kind,
        flags & CHM_ENUMERATE_DIRS != 0,
    ));
    *result
}
