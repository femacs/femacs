//! Windows open and metadata for the VM's file descriptors.

use super::windows_paths::{error_code, fail, path};
use crate::sys_common::{AT_EACCESS, EACCES, R_OK, W_OK, X_OK};
use crate::sys_common::{
    AT_FDCWD, AT_SYMLINK_NOFOLLOW, EBADF, EEXIST, EFAULT, EINVAL, EISDIR, ELOOP, ENAMETOOLONG,
    ENOTDIR, EOVERFLOW, O_APPEND, O_BINARY, O_CREAT, O_DIRECTORY, O_EXCL, O_NOFOLLOW, O_RDONLY,
    O_RDWR, O_SYNC, O_TEXT, O_TRUNC, O_WRONLY, PROMOTED_MODE_T, S_IFCHR, S_IFDIR, S_IFIFO, S_IFLNK,
    S_IFREG, UTIME_NOW, UTIME_OMIT, mode_t, stat, timespec,
};
use core::ffi::{c_char, c_int};
use std::fs::{File, FileTimes, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, IntoRawHandle};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicU16, Ordering};
use std::time::{Duration, SystemTime};
use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile,
};
use windows_sys::Win32::Foundation::{
    HANDLE, INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE, RtlNtStatusToDosError, UNICODE_STRING,
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED,
    FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_SYSTEM,
    FILE_ATTRIBUTE_TAG_INFO, FILE_ATTRIBUTE_TEMPORARY, FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_WRITE_THROUGH, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_INFO_BY_HANDLE_CLASS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_STANDARD_INFO, FILE_TYPE_CHAR, FILE_TYPE_DISK, FILE_TYPE_PIPE,
    FILE_WRITE_ATTRIBUTES, FILE_WRITE_DATA, FileAttributeTagInfo, FileBasicInfo, FileStandardInfo,
    GetFileInformationByHandle, GetFileInformationByHandleEx, GetFileType, READ_CONTROL,
    ReOpenFile, SYNCHRONIZE, SetFileInformationByHandle,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY, FILE_EXECUTE, FILE_READ_DATA,
};
use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

const UCRT_NOINHERIT: c_int = 0x80;
const UCRT_APPEND: c_int = 0x08;
// The Win32 IsReparseTagNameSurrogate macro tests this bit. It identifies
// reparse points that substitute another name, including junctions.
const REPARSE_NAME_SURROGATE: u32 = 0x20000000;
const FILE_SHARING: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
static CREATE_MASK: AtomicU16 = AtomicU16::new(0);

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

pub(super) unsafe fn file_info<T: Default>(
    handle: HANDLE,
    class: FILE_INFO_BY_HANDLE_CLASS,
) -> io::Result<T> {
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
    // The VM's BSD O_ACCMODE includes O_SEARCH, which itself contains
    // O_DIRECTORY. Only the low two bits select read/write access.
    let (read, write, mut mask) = match flags & (O_WRONLY | O_RDWR) {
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
        let requested = unsafe { args.next_arg::<PROMOTED_MODE_T>() } as mode_t;
        if requested & !CREATE_MASK.load(Ordering::Relaxed) & 0o222 == 0 {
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
    // SAFETY: the caller keeps the handle live through the security query.
    (result.st_uid, result.st_gid) = unsafe { super::windows_accounts::file_owner(handle) };
    Ok(result)
}

#[unsafe(export_name = "femacs_windows_stat")]
unsafe extern "C" fn stat_filename(raw: *const c_char, output: *mut stat) -> c_int {
    // SAFETY: caller supplies a NUL-terminated path and writable stat record.
    unsafe { fstatat(AT_FDCWD, raw, output, 0) }
}

#[unsafe(export_name = "femacs_windows_lstat")]
unsafe extern "C" fn lstat(raw: *const c_char, output: *mut stat) -> c_int {
    // SAFETY: caller supplies a NUL-terminated path and writable stat record.
    unsafe { fstatat(AT_FDCWD, raw, output, AT_SYMLINK_NOFOLLOW) }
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

pub(super) unsafe fn open_metadata_at(
    dir: c_int,
    name: &Path,
    access: u32,
    no_follow: bool,
) -> Result<File, c_int> {
    if dir == AT_FDCWD
        || name.has_root()
        || matches!(name.components().next(), Some(Component::Prefix(_)))
    {
        let flags = FILE_FLAG_BACKUP_SEMANTICS
            | if no_follow {
                FILE_FLAG_OPEN_REPARSE_POINT
            } else {
                0
            };
        return OpenOptions::new()
            .access_mode(access)
            .custom_flags(flags)
            .open(name)
            .map_err(error_code);
    }
    let parent = fd_handle(dir)?;
    let mut wide: Vec<u16> = name
        .as_os_str()
        .encode_wide()
        .map(|unit| {
            if unit == u16::from(b'/') {
                u16::from(b'\\')
            } else {
                unit
            }
        })
        .collect();
    let length = u16::try_from(wide.len() * size_of::<u16>()).map_err(|_| ENAMETOOLONG)?;
    let object_name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: wide.as_mut_ptr(),
    };
    let attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: parent,
        ObjectName: &object_name,
        Attributes: OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let flags = FILE_SYNCHRONOUS_IO_NONALERT
        | if no_follow {
            FILE_OPEN_REPARSE_POINT
        } else {
            0
        };
    let mut handle = core::ptr::null_mut();
    let mut status = IO_STATUS_BLOCK::default();
    // SAFETY: the caller holds the parent fd open and the input/output records live through NtOpenFile.
    let result = unsafe {
        NtOpenFile(
            &mut handle,
            access | SYNCHRONIZE,
            &attributes,
            &mut status,
            FILE_SHARING,
            flags,
        )
    };
    if result < 0 {
        // SAFETY: RtlNtStatusToDosError accepts the status returned above.
        let os_error = unsafe { RtlNtStatusToDosError(result) } as i32;
        return Err(error_code(io::Error::from_raw_os_error(os_error)));
    }
    // SAFETY: a successful NtOpenFile returns a handle owned by the caller.
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn follow_flag(flags: c_int) -> Result<bool, c_int> {
    if flags & !AT_SYMLINK_NOFOLLOW == 0 {
        Ok(flags & AT_SYMLINK_NOFOLLOW != 0)
    } else {
        Err(EINVAL)
    }
}

#[unsafe(export_name = "femacs_windows_pathconf")]
unsafe extern "C" fn pathconf(raw: *const c_char, item: c_int) -> core::ffi::c_long {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_CASE_SENSITIVE_INFO, FileCaseSensitiveInfo,
    };
    const FILE_CS_FLAG_CASE_SENSITIVE_DIR: u32 = 1;
    if item != crate::fileio::_PC_CASE_SENSITIVE {
        return fail(EINVAL, -1);
    }
    let query = || {
        // SAFETY: raw is the caller's NUL-terminated filename.
        let name = unsafe { path(raw) }?;
        let directory = if name.is_dir() {
            name
        } else {
            name.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
        };
        // SAFETY: AT_FDCWD resolves relative to the caller's current directory.
        let file = unsafe { open_metadata_at(AT_FDCWD, directory, FILE_READ_ATTRIBUTES, false) }?;
        // SAFETY: FileCaseSensitiveInfo returns FILE_CASE_SENSITIVE_INFO for this live handle.
        let info = unsafe {
            file_info::<FILE_CASE_SENSITIVE_INFO>(file.as_raw_handle(), FileCaseSensitiveInfo)
        }
        .map_err(error_code)?;
        Ok(i32::from(info.Flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR != 0))
    };
    query().unwrap_or_else(|code| fail(code, -1))
}

#[unsafe(export_name = "femacs_windows_fstatat")]
unsafe extern "C" fn fstatat(
    dir: c_int,
    raw: *const c_char,
    output: *mut stat,
    flags: c_int,
) -> c_int {
    if output.is_null() {
        return fail(EFAULT, -1);
    }
    let read = || {
        let no_follow = follow_flag(flags)?;
        // SAFETY: raw is the caller's terminated name and dir is kept open.
        let name = unsafe { path(raw) }?;
        // A directory can permit metadata queries without allowing reads of its ACL.
        // SAFETY: dir stays live and the borrowed filename remains valid for both attempts.
        let file = match unsafe {
            open_metadata_at(dir, name, FILE_READ_ATTRIBUTES | READ_CONTROL, no_follow)
        } {
            Err(EACCES) => unsafe { open_metadata_at(dir, name, FILE_READ_ATTRIBUTES, no_follow) }?,
            other => other?,
        };
        // SAFETY: the local File owns the handle.
        unsafe { stat_handle(file.as_raw_handle(), Some(name), no_follow) }
    };
    match read() {
        Ok(data) => {
            // SAFETY: output is the writable stat record supplied by the caller.
            unsafe {
                output.write(data);
            }
            0
        }
        Err(code) => fail(code, -1),
    }
}

unsafe fn reopen_metadata(fd: c_int) -> Result<File, c_int> {
    let handle = fd_handle(fd)?;
    // SAFETY: fd remains live and ReOpenFile gives us a distinct owned handle.
    let replacement = unsafe {
        ReOpenFile(
            handle,
            FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES,
            FILE_SHARING,
            FILE_FLAG_BACKUP_SEMANTICS,
        )
    };
    if replacement == INVALID_HANDLE_VALUE {
        return Err(error_code(io::Error::last_os_error()));
    }
    // SAFETY: ownership of the replacement handle passes to File.
    Ok(unsafe { File::from_raw_handle(replacement) })
}

fn set_mode(file: &File, mode: mode_t) -> Result<(), c_int> {
    const MUTABLE: u32 = FILE_ATTRIBUTE_ARCHIVE
        | FILE_ATTRIBUTE_HIDDEN
        | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED
        | FILE_ATTRIBUTE_OFFLINE
        | FILE_ATTRIBUTE_READONLY
        | FILE_ATTRIBUTE_SYSTEM
        | FILE_ATTRIBUTE_TEMPORARY;
    // SAFETY: FileBasicInfo reads the matching FILE_BASIC_INFO for a live file.
    let mut attributes =
        unsafe { file_info::<FILE_BASIC_INFO>(file.as_raw_handle(), FileBasicInfo) }
            .map_err(error_code)?
            .FileAttributes
            & (MUTABLE & !FILE_ATTRIBUTE_READONLY);
    if mode & 0o222 == 0 {
        attributes |= FILE_ATTRIBUTE_READONLY;
    }
    // Leaving the time fields zero requests that the timestamps be retained.
    let info = FILE_BASIC_INFO {
        FileAttributes: if attributes == 0 {
            FILE_ATTRIBUTE_NORMAL
        } else {
            attributes
        },
        ..Default::default()
    };
    // SAFETY: info has the layout expected for FileBasicInfo.
    if unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileBasicInfo,
            (&raw const info).cast(),
            size_of::<FILE_BASIC_INFO>() as u32,
        )
    } == 0
    {
        Err(error_code(io::Error::last_os_error()))
    } else {
        Ok(())
    }
}

fn errno_status(result: Result<(), c_int>) -> c_int {
    match result {
        Ok(()) => 0,
        Err(code) => fail(code, -1),
    }
}

#[unsafe(export_name = "femacs_windows_fchmod")]
unsafe extern "C" fn fchmod(fd: c_int, mode: mode_t) -> c_int {
    // SAFETY: caller keeps fd open.
    errno_status(unsafe { reopen_metadata(fd) }.and_then(|file| set_mode(&file, mode)))
}

#[unsafe(export_name = "femacs_windows_fchmodat")]
unsafe extern "C" fn fchmodat(dir: c_int, raw: *const c_char, mode: mode_t, flags: c_int) -> c_int {
    let change = || {
        let no_follow = follow_flag(flags)?;
        // SAFETY: raw is the caller's terminated name and dir is kept open.
        let name = unsafe { path(raw) }?;
        let file = unsafe {
            open_metadata_at(
                dir,
                name,
                FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES,
                no_follow,
            )
        }?;
        set_mode(&file, mode)
    };
    errno_status(change())
}

#[unsafe(export_name = "femacs_windows_faccessat")]
pub(super) unsafe extern "C" fn faccessat(
    dir: c_int,
    raw: *const c_char,
    mode: c_int,
    flags: c_int,
) -> c_int {
    let check = || {
        let no_follow = follow_flag(flags & !AT_EACCESS)?;
        if mode & !(R_OK | W_OK | X_OK) != 0 {
            return Err(EINVAL);
        }
        // SAFETY: the caller supplies a terminated name and keeps dir open.
        let name = unsafe { path(raw) }?;
        let file = unsafe { open_metadata_at(dir, name, FILE_READ_ATTRIBUTES, no_follow) }?;
        // SAFETY: the file owns the live handle and FileBasicInfo matches FILE_BASIC_INFO.
        let attributes =
            unsafe { file_info::<FILE_BASIC_INFO>(file.as_raw_handle(), FileBasicInfo) }
                .map_err(error_code)?
                .FileAttributes;
        let is_directory = attributes & FILE_ATTRIBUTE_DIRECTORY != 0;
        if (mode & X_OK != 0 && !is_directory && !super::windows_paths::is_executable(name))
            || (mode & W_OK != 0 && !is_directory && attributes & FILE_ATTRIBUTE_READONLY != 0)
        {
            return Err(EACCES);
        }
        let mut requested = 0;
        if mode & R_OK != 0 {
            requested |= FILE_READ_DATA;
        }
        if mode & W_OK != 0 {
            requested |= if is_directory {
                FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY
            } else {
                FILE_WRITE_DATA
            };
        }
        if mode & X_OK != 0 {
            requested |= FILE_EXECUTE;
        }
        if requested != 0 {
            // SAFETY: file owns the original handle. ReOpenFile checks permissions
            // on that same object and creates a new handle on success.
            let probe = unsafe {
                ReOpenFile(
                    file.as_raw_handle(),
                    requested,
                    FILE_SHARING,
                    FILE_FLAG_BACKUP_SEMANTICS,
                )
            };
            if probe == INVALID_HANDLE_VALUE {
                return Err(error_code(io::Error::last_os_error()));
            }
            // SAFETY: ReOpenFile transferred ownership of the new handle.
            drop(unsafe { File::from_raw_handle(probe) });
        }
        Ok(())
    };
    errno_status(check())
}

#[unsafe(export_name = "femacs_windows_umask")]
unsafe extern "C" fn umask(mask: mode_t) -> mode_t {
    CREATE_MASK.swap(mask & 0o777, Ordering::Relaxed)
}

fn timestamp(time: timespec, now: SystemTime) -> Result<Option<SystemTime>, c_int> {
    match time.tv_nsec {
        UTIME_OMIT => Ok(None),
        UTIME_NOW => Ok(Some(now)),
        nanos @ 0..=999_999_999 => {
            let seconds = Duration::from_secs(time.tv_sec.unsigned_abs());
            let start = if time.tv_sec < 0 {
                SystemTime::UNIX_EPOCH.checked_sub(seconds)
            } else {
                SystemTime::UNIX_EPOCH.checked_add(seconds)
            };
            start
                .and_then(|start| start.checked_add(Duration::from_nanos(nanos as u64)))
                .map(Some)
                .ok_or(EOVERFLOW)
        }
        _ => Err(EINVAL),
    }
}

unsafe fn file_times(times: *const timespec) -> Result<Option<FileTimes>, c_int> {
    let now = SystemTime::now();
    let (access, modified) = if times.is_null() {
        (Some(now), Some(now))
    } else {
        // SAFETY: the ABI requires two readable records for a non-null times pointer.
        unsafe { (timestamp(*times, now)?, timestamp(*times.add(1), now)?) }
    };
    if access.is_none() && modified.is_none() {
        return Ok(None);
    }
    let mut native = FileTimes::new();
    if let Some(access) = access {
        native = native.set_accessed(access);
    }
    if let Some(modified) = modified {
        native = native.set_modified(modified);
    }
    Ok(Some(native))
}

#[unsafe(export_name = "femacs_windows_futimens")]
unsafe extern "C" fn futimens(fd: c_int, times: *const timespec) -> c_int {
    let change = || {
        // SAFETY: times is null or a readable pair, and fd remains open.
        if let Some(times) = unsafe { file_times(times) }? {
            let file = unsafe { reopen_metadata(fd) }?;
            file.set_times(times).map_err(error_code)?;
        }
        Ok(())
    };
    errno_status(change())
}

#[unsafe(export_name = "femacs_windows_utimensat")]
unsafe extern "C" fn utimensat(
    dir: c_int,
    raw: *const c_char,
    times: *const timespec,
    flags: c_int,
) -> c_int {
    let change = || {
        let no_follow = follow_flag(flags)?;
        // SAFETY: raw is the caller's terminated name, times is null or a readable pair,
        // and dir is kept open.
        let name = unsafe { path(raw) }?;
        if let Some(times) = unsafe { file_times(times) }? {
            let file = unsafe { open_metadata_at(dir, name, FILE_WRITE_ATTRIBUTES, no_follow) }?;
            file.set_times(times).map_err(error_code)?;
        }
        Ok(())
    };
    errno_status(change())
}
