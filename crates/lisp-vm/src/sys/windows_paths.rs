//! Windows path operations for the VM's UTF-8 C ABI.

use crate::sys_common::{
    AT_FDCWD, EACCES, EEXIST, EFAULT, EILSEQ, EINVAL, EIO, ENAMETOOLONG, ENOENT, ENOMEM, ENOSPC,
    ENOTDIR, ENOTEMPTY, ERANGE, EROFS, EXDEV, PATH_MAX, errno, malloc, mode_t, ssize_t,
};
use std::ffi::{CStr, c_char, c_int};
use std::fs;
use std::io::{self, ErrorKind};
use std::os::windows::fs::{FileTypeExt, symlink_dir, symlink_file};
use std::path::{Path, PathBuf};
use std::ptr;
use windows_sys::Win32::Foundation::ERROR_FILENAME_EXCED_RANGE;

unsafe extern "C" {
    fn _wchdir(path: *const u16) -> c_int;
    fn _wchmod(path: *const u16, mode: c_int) -> c_int;
    fn _wmkdir(path: *const u16) -> c_int;
}

pub(super) fn error_code(error: io::Error) -> c_int {
    match error.kind() {
        ErrorKind::NotFound => ENOENT,
        ErrorKind::PermissionDenied => EACCES,
        ErrorKind::AlreadyExists => EEXIST,
        ErrorKind::InvalidInput => EINVAL,
        ErrorKind::InvalidData => EILSEQ,
        ErrorKind::NotADirectory => ENOTDIR,
        ErrorKind::DirectoryNotEmpty => ENOTEMPTY,
        ErrorKind::CrossesDevices => EXDEV,
        ErrorKind::ReadOnlyFilesystem => EROFS,
        ErrorKind::StorageFull => ENOSPC,
        _ if error.raw_os_error() == Some(ERROR_FILENAME_EXCED_RANGE as i32) => ENAMETOOLONG,
        _ => EIO,
    }
}

pub(super) fn fail<T>(code: c_int, value: T) -> T {
    // SAFETY: errno returns this thread's live UCRT error slot.
    unsafe {
        *errno() = code;
    }
    value
}

fn status(result: io::Result<()>) -> c_int {
    match result {
        Ok(()) => 0,
        Err(error) => fail(error_code(error), -1),
    }
}

pub(super) unsafe fn path<'a>(raw: *const c_char) -> Result<&'a Path, c_int> {
    if raw.is_null() {
        return Err(EFAULT);
    }
    // SAFETY: the caller provides a live, NUL-terminated filename.
    let text = unsafe { CStr::from_ptr(raw) }
        .to_str()
        .map_err(|_| EILSEQ)?;
    if text.is_empty() {
        return Err(ENOENT);
    }
    Ok(Path::new(text))
}

fn wide(path: &Path) -> Result<Vec<u16>, c_int> {
    let text = path.to_str().ok_or(EILSEQ)?;
    Ok(text.replace('/', "\\").encode_utf16().chain([0]).collect())
}

fn vm_filename(path: &Path) -> Result<String, c_int> {
    let name = path.to_str().ok_or(EILSEQ)?.replace('\\', "/");
    if let Some(server_and_share) = name.strip_prefix("//?/UNC/") {
        return Ok(format!("//{server_and_share}"));
    }
    if let Some(drive_path) = name.strip_prefix("//?/") {
        if drive_path.as_bytes().get(1) == Some(&b':') {
            return Ok(drive_path.to_owned());
        }
    }
    Ok(name)
}

pub(crate) fn long_filename(name: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;

    let input = wide(Path::new(name)).ok()?;
    let mut buffer = vec![0u16; 260];
    loop {
        // SAFETY: input is terminated and buffer holds the supplied number of
        // UTF-16 code units. On insufficient space the count includes the NUL.
        let length =
            unsafe { GetLongPathNameW(input.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) }
                as usize;
        if length == 0 || length > 32768 {
            return None;
        }
        if length < buffer.len() {
            let long = String::from_utf16(&buffer[..length]).ok()?;
            return vm_filename(Path::new(&long)).ok();
        }
        buffer.resize(length + 1, 0);
    }
}

pub(crate) fn expand_filename(name: &str, base: &str) -> Result<String, c_int> {
    let name = Path::new(name);
    let combined = if name.as_os_str().is_empty() {
        PathBuf::from(base)
    } else {
        Path::new(base).join(name)
    };
    std::path::absolute(combined)
        .map_err(error_code)
        .and_then(|path| vm_filename(&path))
}

unsafe fn write_filename(name: &str, buffer: *mut c_char, capacity: usize) -> *mut c_char {
    let required = name.len() + 1;
    if required > capacity {
        return fail(ERANGE, ptr::null_mut());
    }
    let output = if buffer.is_null() {
        // SAFETY: the result is C-owned and can be released with the matching free.
        unsafe { malloc(required) }.cast::<c_char>()
    } else {
        buffer
    };
    if output.is_null() {
        return fail(ENOMEM, output);
    }
    // SAFETY: output is allocated above or supplied with at least capacity writable bytes.
    unsafe {
        ptr::copy_nonoverlapping(name.as_ptr(), output.cast::<u8>(), name.len());
        output.add(name.len()).write(0);
    }
    output
}

#[unsafe(export_name = "femacs_windows_access")]
unsafe extern "C" fn access(raw: *const c_char, mode: c_int) -> c_int {
    // SAFETY: raw comes from the runtime's NUL-terminated filename ABI.
    unsafe { super::windows_files::faccessat(AT_FDCWD, raw, mode, 0) }
}

pub(super) fn is_executable(path: &Path) -> bool {
    path.extension()
        .and_then(|suffix| suffix.to_str())
        .is_some_and(|suffix| {
            ["exe", "com", "bat", "cmd"]
                .iter()
                .any(|ext| suffix.eq_ignore_ascii_case(ext))
        })
}

#[unsafe(export_name = "femacs_windows_chdir")]
unsafe extern "C" fn chdir(raw: *const c_char) -> c_int {
    // SAFETY: raw comes from the runtime's NUL-terminated filename ABI.
    let path = match unsafe { path(raw) }.and_then(wide) {
        Ok(path) => path,
        Err(code) => return fail(code, -1),
    };
    // SAFETY: the vector supplies a live, NUL-terminated UTF-16 filename.
    unsafe { _wchdir(path.as_ptr()) }
}

#[unsafe(export_name = "femacs_windows_fchdir")]
unsafe extern "C" fn fchdir(fd: c_int) -> c_int {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_NAME_NORMALIZED, GetFinalPathNameByHandleW,
    };
    let handle = match super::windows_files::fd_handle(fd) {
        Ok(handle) => handle,
        Err(code) => return fail(code, -1),
    };
    let mut buffer = vec![0u16; 256];
    loop {
        // SAFETY: caller keeps fd open and buffer supplies the advertised capacity.
        let size = unsafe {
            GetFinalPathNameByHandleW(
                handle,
                buffer.as_mut_ptr(),
                buffer.len() as u32,
                FILE_NAME_NORMALIZED,
            )
        } as usize;
        if size == 0 {
            return fail(error_code(io::Error::last_os_error()), -1);
        }
        if size < buffer.len() {
            // SAFETY: the complete returned name has a trailing NUL in the buffer.
            return unsafe { _wchdir(buffer.as_ptr()) };
        }
        if size > 32768 {
            return fail(ENAMETOOLONG, -1);
        }
        buffer.resize(size + 1, 0);
    }
}

#[unsafe(export_name = "femacs_windows_chmod")]
unsafe extern "C" fn chmod(raw: *const c_char, mode: mode_t) -> c_int {
    // SAFETY: raw comes from the runtime's NUL-terminated filename ABI.
    let path = match unsafe { path(raw) }.and_then(wide) {
        Ok(path) => path,
        Err(code) => return fail(code, -1),
    };
    const S_IREAD: c_int = 0o400;
    const S_IWRITE: c_int = 0o200;
    let ucrt_mode = (if mode & 0o444 != 0 { S_IREAD } else { 0 })
        | (if mode & 0o222 != 0 { S_IWRITE } else { 0 });
    // SAFETY: the vector supplies a live, NUL-terminated UTF-16 filename.
    unsafe { _wchmod(path.as_ptr(), ucrt_mode) }
}

#[unsafe(export_name = "femacs_windows_getcwd")]
unsafe extern "C" fn getcwd(buffer: *mut c_char, capacity: usize) -> *mut c_char {
    if !buffer.is_null() && capacity == 0 {
        return fail(EINVAL, ptr::null_mut());
    }
    let path = match std::env::current_dir()
        .map_err(error_code)
        .and_then(|path| vm_filename(&path))
    {
        Ok(path) => path,
        Err(code) => return fail(code, ptr::null_mut()),
    };
    let capacity = if buffer.is_null() && capacity == 0 {
        usize::MAX
    } else {
        capacity
    };
    // SAFETY: the caller provides capacity writable bytes or requests a C allocation.
    unsafe { write_filename(&path, buffer, capacity) }
}

#[unsafe(export_name = "femacs_windows_realpath")]
unsafe extern "C" fn realpath(raw: *const c_char, output: *mut c_char) -> *mut c_char {
    // SAFETY: raw comes from the runtime's NUL-terminated filename ABI.
    let resolved = unsafe { path(raw) }
        .and_then(|path| fs::canonicalize(path).map_err(error_code))
        .and_then(|path| vm_filename(&path));
    let name = match resolved {
        Ok(name) => name,
        Err(code) => return fail(code, ptr::null_mut()),
    };
    let capacity = if output.is_null() {
        usize::MAX
    } else {
        PATH_MAX as usize
    };
    if name.len() >= capacity {
        return fail(ENAMETOOLONG, ptr::null_mut());
    }
    // SAFETY: the realpath ABI requires a PATH_MAX buffer or a null pointer.
    unsafe { write_filename(&name, output, capacity) }
}

#[unsafe(export_name = "femacs_windows_mkdir")]
unsafe extern "C" fn mkdir(raw: *const c_char, _mode: mode_t) -> c_int {
    // SAFETY: raw comes from the runtime's NUL-terminated filename ABI.
    let path = match unsafe { path(raw) }.and_then(wide) {
        Ok(path) => path,
        Err(code) => return fail(code, -1),
    };
    // SAFETY: the vector supplies a live, NUL-terminated UTF-16 filename.
    // The new directory inherits the parent directory's Windows ACL.
    unsafe { _wmkdir(path.as_ptr()) }
}

#[unsafe(export_name = "femacs_windows_rmdir")]
unsafe extern "C" fn rmdir(raw: *const c_char) -> c_int {
    // SAFETY: raw comes from the runtime's NUL-terminated filename ABI.
    match unsafe { path(raw) } {
        Ok(path) => status(fs::remove_dir(path)),
        Err(code) => fail(code, -1),
    }
}

#[unsafe(export_name = "femacs_windows_unlink")]
unsafe extern "C" fn unlink(raw: *const c_char) -> c_int {
    // SAFETY: raw comes from the runtime's NUL-terminated filename ABI.
    let path = match unsafe { path(raw) } {
        Ok(path) => path,
        Err(code) => return fail(code, -1),
    };
    match fs::symlink_metadata(path) {
        Ok(data) if data.file_type().is_symlink_dir() => status(fs::remove_dir(path)),
        Ok(_) => status(fs::remove_file(path)),
        Err(error) => fail(error_code(error), -1),
    }
}

#[unsafe(export_name = "femacs_windows_link")]
unsafe extern "C" fn link(source: *const c_char, destination: *const c_char) -> c_int {
    // SAFETY: both arguments come from the runtime's NUL-terminated filename ABI.
    match (unsafe { path(source) }, unsafe { path(destination) }) {
        (Ok(source), Ok(destination)) => status(fs::hard_link(source, destination)),
        (Err(code), _) | (_, Err(code)) => fail(code, -1),
    }
}

#[unsafe(export_name = "femacs_windows_symlink")]
unsafe extern "C" fn symlink(target: *const c_char, link: *const c_char) -> c_int {
    // SAFETY: both arguments come from the runtime's NUL-terminated filename ABI.
    let (target, link) = match (unsafe { path(target) }, unsafe { path(link) }) {
        (Ok(target), Ok(link)) => (target, link),
        (Err(code), _) | (_, Err(code)) => return fail(code, -1),
    };
    let destination: PathBuf = link.parent().unwrap_or(Path::new("")).join(target);
    if destination.is_dir()
        || target
            .to_str()
            .is_some_and(|name| name.ends_with(['/', '\\']))
    {
        status(symlink_dir(target, link))
    } else {
        status(symlink_file(target, link))
    }
}

fn reparse_target(data: &[u8]) -> Result<String, c_int> {
    use windows_sys::Win32::System::SystemServices::{
        IO_REPARSE_TAG_MOUNT_POINT, IO_REPARSE_TAG_SYMLINK,
    };

    // The 8-byte reparse header is followed by offsets in bytes from PathBuffer.
    // A symbolic link has an additional flags field before that buffer.
    if data.len() < 16 {
        return Err(EIO);
    }
    let tag = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    let word = |i| u16::from_le_bytes([data[i], data[i + 1]]) as usize;
    let payload = match tag {
        IO_REPARSE_TAG_SYMLINK => 20,
        IO_REPARSE_TAG_MOUNT_POINT => 16,
        _ => return Err(EINVAL),
    };
    let data_end = 8 + word(4);
    let begin = payload + word(8);
    let end = begin + word(10);
    if data_end > data.len() || end > data_end || !begin.is_multiple_of(2) || !end.is_multiple_of(2)
    {
        return Err(EIO);
    }
    let target: Vec<u16> = data[begin..end]
        .chunks_exact(2)
        .map(|item| u16::from_le_bytes([item[0], item[1]]))
        .collect();
    let target = String::from_utf16(&target)
        .map_err(|_| EILSEQ)?
        .replace('\\', "/");
    if let Some(share) = target.strip_prefix("/??/UNC/") {
        return Ok(format!("//{share}"));
    }
    if let Some(name) = target.strip_prefix("/??/") {
        return if name.as_bytes().get(1) == Some(&b':') {
            Ok(name.to_owned())
        } else {
            Ok(format!("//?/{name}"))
        };
    }
    Ok(target)
}

unsafe fn target_at(fd: c_int, name: &Path) -> Result<String, c_int> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_NOT_A_REPARSE_POINT;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, MAXIMUM_REPARSE_DATA_BUFFER_SIZE,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_GET_REPARSE_POINT;
    // SAFETY: the caller keeps fd open. Opening the reparse point also works for dangling links.
    let file =
        unsafe { super::windows_files::open_metadata_at(fd, name, FILE_READ_ATTRIBUTES, true) }?;
    let mut buffer = vec![0u8; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize];
    let mut bytes = 0;
    // SAFETY: file owns the live handle and the output buffer is the advertised size.
    if unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_GET_REPARSE_POINT,
            ptr::null(),
            0,
            buffer.as_mut_ptr().cast(),
            buffer.len() as u32,
            &mut bytes,
            ptr::null_mut(),
        )
    } == 0
    {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(ERROR_NOT_A_REPARSE_POINT as i32) {
            Err(EINVAL)
        } else {
            Err(error_code(error))
        };
    }
    reparse_target(&buffer[..bytes as usize])
}

#[unsafe(export_name = "femacs_windows_readlink")]
unsafe extern "C" fn readlink(raw: *const c_char, buffer: *mut c_char, count: usize) -> ssize_t {
    // SAFETY: the caller provides a terminated filename and count writable bytes.
    unsafe { readlinkat(AT_FDCWD, raw, buffer, count) }
}

#[unsafe(export_name = "femacs_windows_readlinkat")]
unsafe extern "C" fn readlinkat(
    fd: c_int,
    raw: *const c_char,
    buffer: *mut c_char,
    count: usize,
) -> ssize_t {
    if count == 0 {
        return fail(EINVAL, -1);
    }
    if buffer.is_null() {
        return fail(EFAULT, -1);
    }
    // SAFETY: raw comes from the runtime's NUL-terminated filename ABI.
    let target = unsafe { path(raw) }.and_then(|path| unsafe { target_at(fd, path) });
    let target = match target {
        Ok(target) => target,
        Err(code) => return fail(code, -1),
    };
    let count = count.min(target.len()).min(ssize_t::MAX as usize);
    // SAFETY: the caller provides count writable bytes; readlink leaves the result unterminated.
    unsafe {
        ptr::copy_nonoverlapping(target.as_ptr(), buffer.cast::<u8>(), count);
    }
    count as ssize_t
}
