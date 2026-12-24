//! The VM uses a 1024-bit descriptor set. Winsock uses an array of SOCKETs.
//! Keep the two layouts separate and check UCRT streams alongside sockets.
use super::windows_events::{dispatch, replace_mask, wait_duration};
use super::windows_files::fd_handle;
use super::windows_paths::fail;
use crate::common::{EBADF, EINTR, EINVAL, EIO, fd_set, sigset_t, timespec};
use std::ffi::c_int;
use std::ptr::null_mut;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED, GetLastError, WAIT_OBJECT_0,
};
use windows_sys::Win32::Networking::WinSock::*;
use windows_sys::Win32::Storage::FileSystem::{FILE_TYPE_DISK, FILE_TYPE_PIPE, GetFileType};
use windows_sys::Win32::System::Pipes::PeekNamedPipe;
use windows_sys::Win32::System::Threading::WaitForSingleObject;

type Bits = [i32; 32];

fn contains(set: &Bits, index: usize) -> bool {
    set[index / 32] & (1 << (index % 32)) != 0
}

fn insert(set: &mut Bits, index: usize) {
    set[index / 32] |= 1 << (index % 32);
}

fn input_ready(fd: c_int) -> Result<bool, c_int> {
    let handle = fd_handle(fd)?;
    // SAFETY: all queries borrow the descriptor and consume no pipe or console data.
    unsafe {
        match GetFileType(handle) {
            FILE_TYPE_DISK => Ok(true),
            FILE_TYPE_PIPE => {
                let mut available = 0;
                if PeekNamedPipe(
                    handle,
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                ) != 0
                {
                    Ok(available > 0)
                } else if matches!(GetLastError(), ERROR_BROKEN_PIPE | ERROR_PIPE_NOT_CONNECTED) {
                    Ok(true) // EOF is readable.
                } else {
                    Err(EIO)
                }
            }
            _ => match WaitForSingleObject(handle, 0) {
                WAIT_OBJECT_0 => Ok(true),
                windows_sys::Win32::Foundation::WAIT_TIMEOUT => Ok(false),
                _ => Err(EBADF),
            },
        }
    }
}

fn ready(n: usize, requested: &[Bits; 3]) -> Result<([Bits; 3], c_int), c_int> {
    let mut sets = [[0; 32]; 3];
    let mut count = 0;
    for index in 0..n {
        let read = contains(&requested[0], index);
        let write = contains(&requested[1], index);
        let exception = contains(&requested[2], index);
        if !read && !write && !exception {
            continue;
        }
        // VM network descriptors are raw Winsock socket values. Probe them
        // before calling UCRT, whose invalid-parameter hook is process-fatal.
        let mut kind: c_int = 0;
        let mut len = size_of::<c_int>() as c_int;
        // SAFETY: the option buffer holds an integer and len describes it.
        let socket =
            unsafe { getsockopt(index, SOL_SOCKET, SO_TYPE, (&raw mut kind).cast(), &mut len) }
                == 0;
        let flags = if socket {
            let mut item = WSAPOLLFD {
                fd: index,
                events: if read { POLLRDNORM } else { 0 }
                    | if write || exception { POLLWRNORM } else { 0 },
                revents: 0,
            };
            // SAFETY: one live Winsock event record, nonblocking probe.
            if unsafe { WSAPoll(&mut item, 1, 0) } < 0 {
                return Err(EIO);
            }
            if item.revents & POLLNVAL != 0 {
                return Err(EBADF);
            }
            [
                item.revents & (POLLRDNORM | POLLHUP | POLLERR) != 0,
                item.revents & (POLLWRNORM | POLLERR | POLLHUP) != 0,
                item.revents & POLLERR != 0,
            ]
        } else {
            let fd = index as c_int;
            let handle = fd_handle(fd)?;
            // SAFETY: the descriptor owns the live handle during this query.
            let writable = write && unsafe { GetFileType(handle) } != FILE_TYPE_PIPE;
            if write && !writable {
                return Err(crate::common::ENOTSUP);
            }
            [read && input_ready(fd)?, writable, false]
        };
        for (slot, enabled) in flags.into_iter().enumerate() {
            if enabled && contains(&requested[slot], index) {
                insert(&mut sets[slot], index);
                count += 1;
            }
        }
    }
    Ok((sets, count))
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pselect(
    count: c_int,
    read: *mut fd_set,
    write: *mut fd_set,
    except: *mut fd_set,
    timeout: *const timespec,
    mask: *const sigset_t,
) -> c_int {
    if !(0..=1024).contains(&count) {
        return fail(EINVAL, -1);
    }
    // SAFETY: the VM supplies optional pointers to its own valid ABI structures.
    let (requested, limit, temporary) = unsafe {
        let limit = if let Some(t) = timeout.as_ref() {
            if t.tv_sec < 0 || !(0..1_000_000_000).contains(&t.tv_nsec) {
                return fail(EINVAL, -1);
            }
            Some(Duration::new(t.tv_sec as u64, t.tv_nsec as u32))
        } else {
            None
        };
        let sets = [read, write, except].map(|p| p.as_ref().map_or([0; 32], |s| s.fds_bits));
        (sets, limit, mask.as_ref().map(|m| m.__val))
    };
    let start = Instant::now();
    let saved = temporary.map(replace_mask);
    let result = loop {
        if dispatch() {
            break Err(EINTR);
        }
        match ready(count as usize, &requested) {
            Ok((_, 0)) => {}
            result => break result,
        }
        let mut wait = wait_duration();
        if let Some(limit) = limit {
            let remaining = limit.saturating_sub(start.elapsed());
            if remaining.is_zero() {
                break Ok(([[0; 32]; 3], 0));
            }
            wait = wait.min(remaining);
        }
        std::thread::park_timeout(wait);
    };
    if let Some(previous) = saved {
        replace_mask(previous);
    }
    match result {
        Ok((sets, ready_count)) => {
            for (ptr, bits) in [read, write, except].into_iter().zip(sets) {
                // SAFETY: non-null fd sets are writable on a successful return.
                if !ptr.is_null() {
                    unsafe {
                        (*ptr).fds_bits = bits;
                    }
                }
            }
            ready_count
        }
        Err(code) => fail(code, -1),
    }
}
