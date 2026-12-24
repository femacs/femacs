//! Directory enumeration anchored to the open Windows directory handle.

use super::windows_files::{fd_handle, file_info};
use super::windows_paths::{error_code, fail};
use crate::dired::dirent;
use crate::sys_common::{DIR, EBADF, EILSEQ, EIO, ENAMETOOLONG, ENOTDIR, S_IFDIR, S_IFREG, close};
use core::ffi::{c_char, c_int, c_void};
use std::io;
use windows_sys::Win32::Foundation::{ERROR_HANDLE_EOF, ERROR_NO_MORE_FILES};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_BASIC_INFO, FILE_ID_BOTH_DIR_INFO,
    FileBasicInfo, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo,
    GetFileInformationByHandleEx,
};

struct Directory {
    fd: c_int,
    data: Box<[u64]>,
    offset: Option<usize>,
    restart: bool,
    exhausted: bool,
    entry: dirent,
}

impl Directory {
    fn fill(&mut self) -> Result<bool, c_int> {
        if self.exhausted {
            return Ok(false);
        }
        let handle = fd_handle(self.fd)?;
        let class = if self.restart {
            FileIdBothDirectoryRestartInfo
        } else {
            FileIdBothDirectoryInfo
        };
        // SAFETY: Directory owns fd. data is an aligned, writable query buffer.
        let result = unsafe {
            GetFileInformationByHandleEx(
                handle,
                class,
                self.data.as_mut_ptr().cast(),
                size_of_val(self.data.as_ref()) as u32,
            )
        };
        if result == 0 {
            let error = io::Error::last_os_error();
            if matches!(error.raw_os_error(), Some(code)
                if code == ERROR_NO_MORE_FILES as i32 || code == ERROR_HANDLE_EOF as i32)
            {
                self.exhausted = true;
                return Ok(false);
            }
            return Err(error_code(error));
        }
        self.restart = false;
        self.offset = Some(0);
        Ok(true)
    }

    fn next(&mut self) -> Result<*mut c_void, c_int> {
        if self.offset.is_none() && !self.fill()? {
            return Ok(core::ptr::null_mut());
        }
        let offset = self.offset.take().expect("loaded directory page");
        let maximum = size_of_val(self.data.as_ref());
        let header_end = offset + size_of::<FILE_ID_BOTH_DIR_INFO>();
        if header_end > maximum {
            return Err(EIO);
        }
        // SAFETY: the initialized buffer contains at least a full header at offset.
        let record = unsafe {
            self.data
                .as_ptr()
                .cast::<u8>()
                .add(offset)
                .cast::<FILE_ID_BOTH_DIR_INFO>()
                .read_unaligned()
        };
        let start = offset + core::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
        let bytes = record.FileNameLength as usize;
        let end = start + bytes;
        if end > maximum
            || !start.is_multiple_of(align_of::<u16>())
            || bytes == 0
            || !bytes.is_multiple_of(size_of::<u16>())
        {
            return Err(EIO);
        }
        if record.NextEntryOffset != 0 {
            let next = offset + record.NextEntryOffset as usize;
            if next < end || next >= maximum {
                return Err(EIO);
            }
            self.offset = Some(next);
        }
        // SAFETY: start/end delimit a checked, aligned run of UTF-16 code units.
        let wide = unsafe {
            core::slice::from_raw_parts(
                self.data.as_ptr().cast::<u8>().add(start).cast::<u16>(),
                bytes / 2,
            )
        };
        let name = String::from_utf16(wide).map_err(|_| EILSEQ)?;
        if name.len() >= self.entry.d_name.len() {
            return Err(ENAMETOOLONG);
        }
        self.entry.d_ino = record.FileId as u64;
        self.entry.d_namlen = name.len() as u16;
        self.entry.d_reclen = size_of::<dirent>() as u16;
        self.entry.d_type = if record.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            0 // Let the VM query the kind of reparse point with lstat.
        } else if record.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            (S_IFDIR >> 12) as u8
        } else {
            (S_IFREG >> 12) as u8
        };
        for (dst, src) in self.entry.d_name.iter_mut().zip(name.bytes().chain([0])) {
            *dst = src as c_char;
        }
        Ok((&raw mut self.entry).cast())
    }
}

#[unsafe(export_name = "femacs_windows_fdopendir")]
unsafe extern "C" fn fdopendir(fd: c_int) -> *mut DIR {
    let result = fd_handle(fd).and_then(|handle| {
        // SAFETY: fd remains live and FileBasicInfo returns this record type.
        unsafe { file_info::<FILE_BASIC_INFO>(handle, FileBasicInfo) }.map_err(error_code)
    });
    match result {
        Ok(info) if info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 => {
            Box::into_raw(Box::new(Directory {
                fd,
                data: vec![0; 8192].into_boxed_slice(),
                offset: None,
                restart: true,
                exhausted: false,
                // SAFETY: dirent consists entirely of integer scalars and a byte array.
                entry: unsafe { core::mem::zeroed() },
            }))
            .cast()
        }
        Ok(_) => fail(ENOTDIR, core::ptr::null_mut()),
        Err(code) => fail(code, core::ptr::null_mut()),
    }
}

#[unsafe(export_name = "femacs_windows_readdir")]
unsafe extern "C" fn readdir(dir: *mut DIR) -> *mut c_void {
    // SAFETY: dir is a live, uniquely accessed Directory from fdopendir, or null.
    match unsafe { dir.cast::<Directory>().as_mut() } {
        Some(dir) => dir
            .next()
            .unwrap_or_else(|code| fail(code, core::ptr::null_mut())),
        None => fail(EBADF, core::ptr::null_mut()),
    }
}

#[unsafe(export_name = "femacs_windows_closedir")]
unsafe extern "C" fn closedir(dir: *mut DIR) -> c_int {
    if dir.is_null() {
        return fail(EBADF, -1);
    }
    // SAFETY: this takes back the allocation from fdopendir and closes its owned fd.
    unsafe { close(Box::from_raw(dir.cast::<Directory>()).fd) }
}
