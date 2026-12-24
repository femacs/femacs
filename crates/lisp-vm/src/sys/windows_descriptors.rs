//! UCRT descriptor flags, pipe readiness and console size.
use super::windows_files::fd_handle;
use super::windows_paths::{error_code, fail};
use crate::keyboard::FIONREAD;
use crate::sys_common::{
    EINVAL, EIO, ENOTSUP, F_DUPFD, F_DUPFD_CLOEXEC, F_GETFD, F_GETFL, F_SETFD, F_SETFL, FD_CLOEXEC,
    O_NONBLOCK, O_RDONLY, O_RDWR, O_WRONLY, close, dup, errno,
};
use crate::sysdep::{FIONBIO, TIOCGWINSZ, winsize};
use core::ffi::{c_int, c_ulong};
use core::ptr::{null, null_mut};
use windows_sys::Wdk::Storage::FileSystem::{
    FILE_ACCESS_INFORMATION, FileAccessInformation, NtQueryInformationFile,
};
use windows_sys::Win32::Foundation::{
    GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT, SetHandleInformation,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_READ_DATA, FILE_TYPE_DISK, FILE_TYPE_PIPE, FILE_WRITE_DATA, GetFileType,
};
use windows_sys::Win32::System::Console::{
    CONSOLE_SCREEN_BUFFER_INFO, GetConsoleScreenBufferInfo, GetNumberOfConsoleInputEvents,
};
use windows_sys::Win32::System::Pipes::{
    GetNamedPipeHandleStateW, PIPE_NOWAIT, PeekNamedPipe, SetNamedPipeHandleState,
};

fn os_error() -> c_int {
    error_code(std::io::Error::last_os_error())
}

fn set_inherit(handle: HANDLE, inherit: bool) -> Result<c_int, c_int> {
    let flags = if inherit { HANDLE_FLAG_INHERIT } else { 0 };
    // SAFETY: only the inheritance flag on the borrowed descriptor changes.
    if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, flags) } == 0 {
        Err(os_error())
    } else {
        Ok(0)
    }
}

fn duplicate(fd: c_int, minimum: c_int, inherit: bool) -> Result<c_int, c_int> {
    if minimum < 0 || minimum >= 8192 {
        return Err(EINVAL);
    }
    // _dup selects the lowest free slot. Hold intervening slots until the
    // target is reserved so _dup2 cannot overwrite another thread's descriptor.
    let mut reserved = Vec::new();
    let result = loop {
        // SAFETY: fd was validated by fd_handle and remains borrowed.
        let next = unsafe { dup(fd) };
        if next < 0 {
            // SAFETY: read the UCRT error before closing the temporary slots.
            break Err(unsafe { *errno() });
        }
        reserved.push(next);
        if next >= minimum {
            match fd_handle(next).and_then(|handle| set_inherit(handle, inherit)) {
                Ok(_) => {
                    reserved.pop();
                    break Ok(next);
                }
                Err(code) => break Err(code),
            }
        }
    };
    for temporary in reserved {
        // SAFETY: we own each temporary descriptor exactly once.
        unsafe {
            close(temporary);
        }
    }
    result
}

fn pipe_mode(handle: HANDLE) -> Result<u32, c_int> {
    let mut mode = 0;
    // SAFETY: only the state output is requested and the handle is borrowed.
    if unsafe {
        GetNamedPipeHandleStateW(
            handle,
            &mut mode,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            0,
        )
    } == 0
    {
        return Err(os_error());
    }
    Ok(mode)
}

fn nonblocking(handle: HANDLE, enabled: bool) -> Result<c_int, c_int> {
    // SAFETY: the descriptor remains open while the handle type is queried.
    if unsafe { GetFileType(handle) } != FILE_TYPE_PIPE {
        return Err(ENOTSUP);
    }
    let mut mode = pipe_mode(handle)? & !PIPE_NOWAIT;
    if enabled {
        mode |= PIPE_NOWAIT;
    }
    // SAFETY: mode is a live DWORD and preserves the pipe read mode.
    if unsafe { SetNamedPipeHandleState(handle, &mode, null(), null()) } == 0 {
        return Err(os_error());
    }
    Ok(0)
}

fn file_flags(handle: HANDLE) -> Result<c_int, c_int> {
    let mut access = FILE_ACCESS_INFORMATION::default();
    let mut status = Default::default();
    // SAFETY: both outputs have the native layout required by FileAccessInformation.
    let code = unsafe {
        NtQueryInformationFile(
            handle,
            &mut status,
            (&raw mut access).cast(),
            size_of_val(&access) as u32,
            FileAccessInformation,
        )
    };
    if code < 0 {
        return Err(EIO);
    }
    let mut flags = match access.AccessFlags & (FILE_READ_DATA | FILE_WRITE_DATA) {
        FILE_READ_DATA => O_RDONLY,
        FILE_WRITE_DATA => O_WRONLY,
        _ => O_RDWR,
    };
    // SAFETY: handle remains live during the type query.
    if unsafe { GetFileType(handle) } == FILE_TYPE_PIPE && pipe_mode(handle)? & PIPE_NOWAIT != 0 {
        flags |= O_NONBLOCK;
    }
    Ok(flags)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn fcntl(fd: c_int, action: c_int, mut args: ...) -> c_int {
    let handle = match fd_handle(fd) {
        Ok(handle) => handle,
        Err(code) => return fail(code, -1),
    };
    // SAFETY: only the commands requiring a promoted integer read the third argument.
    let result = unsafe {
        match action {
            F_DUPFD | F_DUPFD_CLOEXEC => duplicate(fd, args.next_arg::<c_int>(), action == F_DUPFD),
            F_GETFD => {
                let mut flags = 0;
                if GetHandleInformation(handle, &mut flags) == 0 {
                    Err(os_error())
                } else {
                    Ok(if flags & HANDLE_FLAG_INHERIT == 0 {
                        FD_CLOEXEC
                    } else {
                        0
                    })
                }
            }
            F_SETFD => set_inherit(handle, args.next_arg::<c_int>() & FD_CLOEXEC == 0),
            F_GETFL => file_flags(handle),
            F_SETFL => nonblocking(handle, args.next_arg::<c_int>() & O_NONBLOCK != 0),
            _ => Err(ENOTSUP),
        }
    };
    result.unwrap_or_else(|code| fail(code, -1))
}

fn bytes_available(handle: HANDLE) -> Result<c_int, c_int> {
    let mut count = 0;
    // SAFETY: both API calls write a DWORD to count, without consuming input.
    let success = unsafe {
        match GetFileType(handle) {
            FILE_TYPE_PIPE => {
                PeekNamedPipe(handle, null_mut(), 0, null_mut(), &mut count, null_mut())
            }
            FILE_TYPE_DISK => return Err(ENOTSUP),
            _ => GetNumberOfConsoleInputEvents(handle, &mut count),
        }
    };
    if success == 0 {
        return Err(os_error());
    }
    Ok(count.min(c_int::MAX as u32) as c_int)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn ioctl(fd: c_int, request: c_ulong, mut args: ...) -> c_int {
    let handle = match fd_handle(fd) {
        Ok(handle) => handle,
        Err(code) => return fail(code, -1),
    };
    // SAFETY: each supported request specifies its own live input/output pointer.
    unsafe {
        match request {
            FIONBIO => nonblocking(handle, *args.next_arg::<*mut c_int>() != 0)
                .unwrap_or_else(|code| fail(code, -1)),
            FIONREAD => match bytes_available(handle) {
                Ok(count) => {
                    args.next_arg::<*mut c_int>().write(count);
                    0
                }
                Err(code) => fail(code, -1),
            },
            TIOCGWINSZ => {
                let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
                if GetConsoleScreenBufferInfo(handle, &mut info) == 0 {
                    return fail(os_error(), -1);
                }
                let rect = info.srWindow;
                args.next_arg::<*mut winsize>().write(winsize {
                    ws_row: (rect.Bottom - rect.Top + 1) as u16,
                    ws_col: (rect.Right - rect.Left + 1) as u16,
                    ws_xpixel: 0,
                    ws_ypixel: 0,
                });
                0
            }
            _ => fail(ENOTSUP, -1),
        }
    }
}
