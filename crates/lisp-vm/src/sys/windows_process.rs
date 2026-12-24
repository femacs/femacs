//! Native children owned by the editor or the currently entered VM isolate.

use super::windows_files::fd_handle;
use super::windows_paths::{error_code, fail};
use crate::common::{ECHILD, EFAULT, EILSEQ, EINVAL, ENOTSUP, EOVERFLOW, SIGINT, pid_t};
use core::ffi::{CStr, c_char, c_int};
use std::collections::BTreeMap;
use std::os::windows::io::BorrowedHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT;
use windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP;

pub(crate) type Children = BTreeMap<pid_t, Child>;
static EDITOR_CHILDREN: Mutex<Children> = Mutex::new(Children::new());

unsafe extern "C" {
    fn _wputenv(entry: *const u16) -> c_int;
}

#[unsafe(export_name = "femacs_windows_putenv")]
unsafe extern "C" fn putenv(entry: *mut c_char) -> c_int {
    // SAFETY: entry is a NUL-terminated UTF-8 environment assignment from the VM.
    let entry = match unsafe { c_text(entry) } {
        Ok(entry) => entry,
        Err(code) => return fail(code, -1),
    };
    let wide_entry: Vec<u16> = entry.encode_utf16().chain([0]).collect();
    // SAFETY: UCRT reads the terminated buffer and retains a separate copy.
    unsafe { _wputenv(wide_entry.as_ptr()) }
}

fn with_children<T>(operation: impl FnOnce(&mut Children) -> T) -> T {
    #[cfg(feature = "isolate_vm")]
    if super::isolate::is_isolate_active() {
        return super::isolate::with_current_isolate(|isolate| {
            operation(&mut isolate.windows_children)
        })
        .expect("active VM isolate");
    }
    operation(
        &mut EDITOR_CHILDREN
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
    )
}

unsafe fn c_text<'a>(ptr: *const c_char) -> Result<&'a str, c_int> {
    if ptr.is_null() {
        return Err(EFAULT);
    }
    // SAFETY: the caller supplies a NUL-terminated string.
    unsafe { CStr::from_ptr(ptr) }.to_str().map_err(|_| EILSEQ)
}

unsafe fn stdio(fd: c_int) -> Result<Stdio, c_int> {
    let handle = fd_handle(fd)?;
    // SAFETY: the caller keeps the descriptor and handle open until the duplicate is made.
    unsafe { BorrowedHandle::borrow_raw(handle) }
        .try_clone_to_owned()
        .map(Stdio::from)
        .map_err(error_code)
}

pub(crate) unsafe fn spawn(
    streams: [c_int; 3],
    mut argv: *const *mut c_char,
    mut envp: *const *mut c_char,
    cwd: *const c_char,
    pty_name: *const c_char,
) -> Result<pid_t, c_int> {
    if !pty_name.is_null() {
        return Err(ENOTSUP);
    }
    if argv.is_null() || envp.is_null() {
        return Err(EFAULT);
    }
    // SAFETY: argv is a NUL-terminated vector and cwd is a NUL-terminated path.
    let (program, cwd) = unsafe { (c_text(*argv)?, c_text(cwd)?) };
    let mut command = Command::new(program);
    command
        .current_dir(cwd)
        .creation_flags(CREATE_NEW_PROCESS_GROUP);
    // SAFETY: both vectors and their strings live through spawn. The caller keeps
    // the three descriptors open until spawn returns.
    unsafe {
        argv = argv.add(1);
        while !(*argv).is_null() {
            command.arg(c_text(*argv)?);
            argv = argv.add(1);
        }
        command.env_clear();
        while !(*envp).is_null() {
            let entry = c_text(*envp)?;
            if let Some((key, value)) = entry.split_once('=') {
                if key.is_empty() {
                    return Err(EINVAL);
                }
                command.env(key, value);
            }
            envp = envp.add(1);
        }
        command
            .stdin(stdio(streams[0])?)
            .stdout(stdio(streams[1])?)
            .stderr(stdio(if streams[2] < 0 {
                streams[1]
            } else {
                streams[2]
            })?);
    }
    let mut child = command.spawn().map_err(error_code)?;
    let pid = match pid_t::try_from(child.id()) {
        Ok(pid) if pid > 0 => pid,
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(EOVERFLOW);
        }
    };
    with_children(|children| {
        children.insert(pid, child);
    });
    Ok(pid)
}

pub(crate) unsafe fn try_wait(pid: pid_t, status: *mut c_int) -> pid_t {
    let waiting = with_children(|children| {
        let child = children.get_mut(&pid).ok_or(ECHILD)?;
        let exit = child.try_wait().map_err(error_code)?;
        if exit.is_some() {
            children.remove(&pid);
        }
        Ok(exit)
    });
    match waiting {
        Ok(Some(exit)) => {
            if !status.is_null() {
                let code = exit.code().expect("Windows process exit status");
                let wait_status = if code == STATUS_CONTROL_C_EXIT {
                    SIGINT
                } else {
                    (code & 0xff) << 8
                };
                // SAFETY: non-null status points to the caller's writable result.
                unsafe {
                    status.write(wait_status);
                }
            }
            pid
        }
        Ok(None) => 0,
        Err(code) => fail(code, -1),
    }
}
