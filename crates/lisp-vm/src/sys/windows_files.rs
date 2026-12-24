//! Windows open and metadata for the VM's file descriptors.

use super::windows_paths::{error_code, fail, path};
use crate::sys_common::{
    EBADF, EEXIST, EFAULT, EINVAL, EISDIR, ELOOP, ENOTDIR, EOVERFLOW, O_ACCMODE, O_APPEND,
    O_BINARY, O_CREAT, O_DIRECTORY, O_EXCL, O_NOFOLLOW, O_RDONLY, O_RDWR, O_SYNC, O_TEXT, O_TRUNC,
    O_WRONLY, PROMOTED_MODE_T, S_IFCHR, S_IFDIR, S_IFIFO, S_IFLNK, S_IFREG, mode_t, stat, timespec,
};
use core::ffi::{c_char, c_int};
use std::fs::OpenOptions;
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, IntoRawHandle};
use std::path::Path;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_WRITE_THROUGH, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_INFO_BY_HANDLE_CLASS, FILE_READ_ATTRIBUTES, FILE_STANDARD_INFO, FILE_TYPE_CHAR,
    FILE_TYPE_DISK, FILE_TYPE_PIPE, FILE_WRITE_DATA, FileAttributeTagInfo, FileBasicInfo,
    FileStandardInfo, GetFileInformationByHandle, GetFileInformationByHandleEx, GetFileType,
};

const UCRT_NOINHERIT: c_int = 0x80;
const UCRT_APPEND: c_int = 0x08;
// The Win32 IsReparseTagNameSurrogate macro tests this bit. It identifies
// reparse points that substitute another name, including junctions.
const REPARSE_NAME_SURROGATE: u32 = 0x20000000;

unsafe extern "C" {
    fn _open_osfhandle(handle: isize, flags: c_int) -> c_int;
    fn _get_osfhandle(fd: c_int) -> isize;
}

pub(super) fn fd_handle(fd: c_int) -> Result<HANDLE, c_int> {
    if fd < 0 {
        return Err(EBADF);
    }
    // SAFETY: UCRT looks up the descriptor without transferring ownership.
    let handle = unsafe { _get_osfhandle(fd) };
    if handle == -1 || handle == -2 || handle == 0 {
        Err(EBADF)
    } else {
        Ok(handle as HANDLE)
    }
}

unsafe fn file_info<T: Default>(handle: HANDLE, class: FILE_INFO_BY_HANDLE_CLASS) -> io::Result<T> {
    let mut info = T::default();
    // SAFETY: the caller supplies a live handle and T with the queried class's layout.
    if unsafe {
        GetFileInformationByHandleEx(
            handle,
            class,
            (&mut info as *mut T).cast(),
            size_of::<T>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

#[unsafe(export_name = "femacs_windows_open")]
unsafe extern "C" fn open(raw: *const c_char, flags: c_int, mut args: ...) -> c_int {
    // SAFETY: raw comes from the runtime's NUL-terminated filename ABI.
    let filename = match unsafe { path(raw) } {
        Ok(filename) => filename,
        Err(code) => return fail(code, -1),
    };
    let (read, write, mut mask) = match flags & O_ACCMODE {
        O_RDONLY => (true, false, FILE_GENERIC_READ),
        O_WRONLY => (false, true, FILE_GENERIC_WRITE),
        O_RDWR => (true, true, FILE_GENERIC_READ | FILE_GENERIC_WRITE),
        _ => return fail(EINVAL, -1),
    };
    let create = flags & O_CREAT != 0;
    let truncate = flags & O_TRUNC != 0;
    let append = write && flags & O_APPEND != 0;
    let directory = flags & O_DIRECTORY != 0;
    let no_follow = flags & O_NOFOLLOW != 0;
    let null_device = filename.as_os_str().eq_ignore_ascii_case("NUL");
    if (truncate && !write) || (create && directory) {
        return fail(EINVAL, -1);
    }
    if null_device && create && flags & O_EXCL != 0 {
        return fail(EEXIST, -1);
    }
    if append && !truncate {
        // FILE_APPEND_DATA without FILE_WRITE_DATA gives append semantics
        // even when another handle writes between this open and the write.
        mask &= !FILE_WRITE_DATA;
    }
    let mut native_flags = if flags & O_SYNC != 0 {
        FILE_FLAG_WRITE_THROUGH
    } else {
        0
    };
    if no_follow {
        native_flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }
    if directory || no_follow {
        native_flags |= FILE_FLAG_BACKUP_SEMANTICS;
    }
    let create_attributes = if create {
        // SAFETY: the open ABI supplies a promoted mode argument with O_CREAT.
        if unsafe { args.next_arg::<PROMOTED_MODE_T>() } & 0o222 == 0 {
            FILE_ATTRIBUTE_READONLY
        } else {
            FILE_ATTRIBUTE_NORMAL
        }
    } else {
        FILE_ATTRIBUTE_NORMAL
    };
    let file = OpenOptions::new()
        .read(read)
        .write(write || create)
        .access_mode(mask)
        .create(create && !null_device)
        .create_new(create && flags & O_EXCL != 0)
        .attributes(create_attributes)
        .custom_flags(native_flags)
        .open(filename);
    let file = match file {
        Ok(file) => file,
        Err(error) => return fail(error_code(error), -1),
    };
    if directory || no_follow {
        // SAFETY: the handle is live and FILE_ATTRIBUTE_TAG_INFO matches FileAttributeTagInfo.
        match unsafe {
            file_info::<FILE_ATTRIBUTE_TAG_INFO>(file.as_raw_handle(), FileAttributeTagInfo)
        } {
            Ok(info) if no_follow && info.ReparseTag & REPARSE_NAME_SURROGATE != 0 => {
                return fail(ELOOP, -1);
            }
            Ok(info) if directory && info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 => {
                return fail(ENOTDIR, -1);
            }
            Ok(info) if write && info.FileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 => {
                return fail(EISDIR, -1);
            }
            Ok(_) => {}
            Err(error) => return fail(error_code(error), -1),
        }
    }
    if truncate
        && !null_device
        && let Err(error) = file.set_len(0)
    {
        return fail(error_code(error), -1);
    }
    let mut native = UCRT_NOINHERIT
        | if flags & O_TEXT != 0 {
            O_TEXT
        } else {
            O_BINARY
        };
    if append && truncate {
        native |= UCRT_APPEND;
    }
    // SAFETY: file keeps the handle alive. UCRT takes ownership on success.
    let fd = unsafe { _open_osfhandle(file.as_raw_handle() as isize, native) };
    if fd >= 0 {
        let _ = file.into_raw_handle();
    }
    fd
}

fn file_time(ticks: i64) -> timespec {
    const WINDOWS_UNIX_EPOCH: i64 = 116_444_736_000_000_000;
    const TICKS_PER_SECOND: i64 = 10_000_000;
    let since_epoch = ticks.saturating_sub(WINDOWS_UNIX_EPOCH);
    timespec {
        tv_sec: since_epoch.div_euclid(TICKS_PER_SECOND),
        tv_nsec: (since_epoch.rem_euclid(TICKS_PER_SECOND) * 100) as _,
    }
}

fn file_mode(kind: mode_t, attributes: u32, filename: Option<&Path>) -> mode_t {
    let mut mode = kind | 0o444;
    if attributes & FILE_ATTRIBUTE_READONLY == 0 {
        mode |= 0o222;
    }
    if kind == S_IFDIR
        || kind == S_IFLNK
        || filename.is_some_and(super::windows_paths::is_executable)
    {
        mode |= 0o111;
    }
    mode
}

unsafe fn stat_handle(
    handle: HANDLE,
    filename: Option<&Path>,
    no_follow: bool,
) -> Result<stat, c_int> {
    // SAFETY: all stat fields are integer scalars or records of integer scalars.
    let mut result: stat = unsafe { core::mem::zeroed() };
    // SAFETY: the caller keeps the handle live.
    match unsafe { GetFileType(handle) } {
        FILE_TYPE_CHAR => result.st_mode = S_IFCHR | 0o666,
        FILE_TYPE_PIPE => result.st_mode = S_IFIFO | 0o666,
        FILE_TYPE_DISK => {
            // SAFETY: the handle is live and each record matches the Win32 info class.
            let (basic, size) = unsafe {
                (
                    file_info::<FILE_BASIC_INFO>(handle, FileBasicInfo).map_err(error_code)?,
                    file_info::<FILE_STANDARD_INFO>(handle, FileStandardInfo)
                        .map_err(error_code)?,
                )
            };
            let mut identity = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: handle is live and identity is a writable Win32 record.
            if unsafe { GetFileInformationByHandle(handle, &mut identity) } == 0 {
                return Err(error_code(io::Error::last_os_error()));
            }
            // SAFETY: the handle is live and FILE_ATTRIBUTE_TAG_INFO matches FileAttributeTagInfo.
            let is_link = no_follow
                && unsafe {
                    file_info::<FILE_ATTRIBUTE_TAG_INFO>(handle, FileAttributeTagInfo)
                        .map_err(error_code)?
                        .ReparseTag
                        & REPARSE_NAME_SURROGATE
                        != 0
                };
            let kind = if is_link {
                S_IFLNK
            } else if size.Directory {
                S_IFDIR
            } else {
                S_IFREG
            };
            result.st_mode = file_mode(kind, basic.FileAttributes, filename);
            result.st_dev = identity.dwVolumeSerialNumber as _;
            result.st_ino =
                (u64::from(identity.nFileIndexHigh) << 32) | u64::from(identity.nFileIndexLow);
            result.st_nlink = size.NumberOfLinks.try_into().map_err(|_| EOVERFLOW)?;
            result.st_size = size.EndOfFile;
            result.st_blocks = size.AllocationSize / 512;
            result.st_atimespec = file_time(basic.LastAccessTime);
            result.st_mtimespec = file_time(basic.LastWriteTime);
            result.st_ctimespec = file_time(basic.ChangeTime);
            result.st_birthtimespec = file_time(basic.CreationTime);
        }
        _ => return Err(error_code(io::Error::last_os_error())),
    }
    // Windows owner and group SIDs have no POSIX numeric representation.
    Ok(result)
}

unsafe fn stat_path(raw: *const c_char, output: *mut stat, no_follow: bool) -> c_int {
    if output.is_null() {
        return fail(EFAULT, -1);
    }
    // SAFETY: raw comes from the runtime's NUL-terminated filename ABI.
    let filename = match unsafe { path(raw) } {
        Ok(filename) => filename,
        Err(code) => return fail(code, -1),
    };
    let mut flags = FILE_FLAG_BACKUP_SEMANTICS;
    if no_follow {
        flags |= FILE_FLAG_OPEN_REPARSE_POINT;
    }
    let file = match OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(flags)
        .open(filename)
    {
        Ok(file) => file,
        Err(error) => return fail(error_code(error), -1),
    };
    // SAFETY: file keeps its handle live and output points to the caller's writable record.
    match unsafe { stat_handle(file.as_raw_handle(), Some(filename), no_follow) } {
        Ok(data) => {
            unsafe {
                output.write(data);
            }
            0
        }
        Err(code) => fail(code, -1),
    }
}

#[unsafe(export_name = "femacs_windows_stat")]
unsafe extern "C" fn stat_filename(raw: *const c_char, output: *mut stat) -> c_int {
    // SAFETY: caller supplies a NUL-terminated path and writable stat record.
    unsafe { stat_path(raw, output, false) }
}

#[unsafe(export_name = "femacs_windows_lstat")]
unsafe extern "C" fn lstat(raw: *const c_char, output: *mut stat) -> c_int {
    // SAFETY: caller supplies a NUL-terminated path and writable stat record.
    unsafe { stat_path(raw, output, true) }
}

#[unsafe(export_name = "femacs_windows_fstat")]
unsafe extern "C" fn fstat(fd: c_int, output: *mut stat) -> c_int {
    if output.is_null() {
        return fail(EFAULT, -1);
    }
    let handle = match fd_handle(fd) {
        Ok(handle) => handle,
        Err(code) => return fail(code, -1),
    };
    // SAFETY: caller keeps fd live and supplies a writable stat record.
    match unsafe { stat_handle(handle, None, false) } {
        Ok(data) => {
            unsafe {
                output.write(data);
            }
            0
        }
        Err(code) => fail(code, -1),
    }
}
