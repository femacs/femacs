//! Native children owned by the editor or the currently entered VM isolate.

use super::windows_files::fd_handle;
use super::windows_paths::{error_code, fail};
use crate::common::{ECHILD, EFAULT, EILSEQ, EINVAL, ENOTSUP, EOVERFLOW, SIGINT, pid_t};
use crate::common::{EPERM, ESRCH, SIGKILL, SIGTERM};
use core::ffi::{CStr, c_char, c_int};
use std::collections::BTreeMap;
use std::os::windows::io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::{ChildExt, CommandExt};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use windows_sys::Win32::Foundation::STATUS_CONTROL_C_EXIT;
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_SUSPENDED, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    ResumeThread,
};

pub(crate) struct RegisteredChild {
    child: Child,
    job: OwnedHandle,
    signal: Option<c_int>,
}

pub(crate) type Children = BTreeMap<pid_t, RegisteredChild>;

fn last_error() -> c_int {
    error_code(std::io::Error::last_os_error())
}

fn signal_process(pid: pid_t, signal: c_int) -> Result<(), c_int> {
    if signal == 0 && pid > 0 {
        // SAFETY: only query the process, including external lock-file owners.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid as u32) };
        if handle.is_null() {
            return Err(if last_error() == EINVAL { ESRCH } else { EPERM });
        }
        // SAFETY: OpenProcess transferred a valid handle to the caller.
        drop(unsafe { OwnedHandle::from_raw_handle(handle) });
        return Ok(());
    }
    let id = pid.checked_abs().filter(|&id| id > 0).ok_or(ENOTSUP)?;
    with_children(|children| {
        let entry = children.get_mut(&id).ok_or(ESRCH)?;
        if entry.child.try_wait().map_err(error_code)?.is_some() {
            return Err(ESRCH);
        }
        match signal {
            0 => return Ok(()),
            SIGINT if pid < 0 => {
                // SAFETY: the child's nonzero PID identifies its own console group.
                if unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, id as u32) } == 0 {
                    return Err(last_error());
                }
                return Ok(());
            }
            SIGKILL | SIGTERM => {
                if pid < 0 {
                    // SAFETY: the job is private to the registered process tree.
                    if unsafe { TerminateJobObject(entry.job.as_raw_handle(), signal as u32) } == 0
                    {
                        return Err(last_error());
                    }
                } else {
                    entry.child.kill().map_err(error_code)?;
                }
                entry.signal = Some(signal);
                Ok(())
            }
            _ => Err(ENOTSUP),
        }
    })
}

#[unsafe(no_mangle)]
extern "C" fn kill(pid: pid_t, signal: c_int) -> c_int {
    match signal_process(pid, signal) {
        Ok(()) => 0,
        Err(code) => fail(code, -1),
    }
}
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

unsafe fn command_from_argv(
    program: *const c_char,
    mut argv: *const *mut c_char,
) -> Result<Command, c_int> {
    // SAFETY: non-null argv points to at least its first pointer slot.
    if argv.is_null() || unsafe { (*argv).is_null() } {
        return Err(EINVAL);
    }
    // SAFETY: program and all arguments are UTF-8 C strings. argv ends with a
    // null pointer. Command copies all arguments before the VM changes them.
    unsafe {
        // The VM normalizes paths to '/'. cmd.exe scans argv[0] for switches
        // and parses the /c in a path ending in /cmd.exe as a command.
        // Translate only the executable, preserving switches such as /d and /c.
        let mut command = Command::new(c_text(program)?.replace('/', "\\"));
        argv = argv.add(1);
        while !(*argv).is_null() {
            command.arg(c_text(*argv)?);
            argv = argv.add(1);
        }
        Ok(command)
    }
}

pub(crate) unsafe fn restart(program: *const c_char, argv: *const *mut c_char) -> c_int {
    // SAFETY: the runtime owns the original command-line vector through shutdown.
    let mut command = match unsafe { command_from_argv(program, argv) } {
        Ok(command) => command,
        Err(code) => return fail(code, -1),
    };
    match command.spawn() {
        Ok(_) => std::process::exit(0),
        Err(error) => fail(error_code(error), -1),
    }
}

pub(crate) unsafe fn run_subshell(
    shell: *const c_char,
    directory: *const c_char,
) -> Result<(), c_int> {
    // SAFETY: caller supplies two terminated strings and keeps them live through this call.
    let (shell, directory) = unsafe { (c_text(shell)?, c_text(directory)?) };
    Command::new(shell.replace('/', "\\"))
        .current_dir(directory)
        .env("PWD", directory)
        .status()
        .map(|_| ())
        .map_err(error_code)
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
    argv: *const *mut c_char,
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
    let mut command = unsafe { command_from_argv(*argv, argv) }?;
    // SAFETY: cwd remains a live C string.
    let cwd = unsafe { c_text(cwd) }?;
    command
        .current_dir(cwd)
        .creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED);
    // SAFETY: both vectors and their strings live through spawn. The caller keeps
    // the three descriptors open until spawn returns.
    unsafe {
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
    // Assign before the child can spawn descendants outside its job.
    // SAFETY: null attributes and name request a private, non-inheritable job.
    let raw_job = unsafe { CreateJobObjectW(core::ptr::null(), core::ptr::null()) };
    if raw_job.is_null() {
        return Err(last_error());
    }
    // SAFETY: CreateJobObjectW returned a new owned handle.
    let job = unsafe { OwnedHandle::from_raw_handle(raw_job) };
    let mut child = command.spawn().map_err(error_code)?;
    // SAFETY: both handles are live and this process created the suspended thread.
    if unsafe { AssignProcessToJobObject(job.as_raw_handle(), child.as_raw_handle()) } == 0
        || unsafe { ResumeThread(child.main_thread_handle().as_raw_handle()) } == u32::MAX
    {
        let code = last_error();
        let _ = child.kill();
        let _ = child.wait();
        return Err(code);
    }
    let pid = match pid_t::try_from(child.id()) {
        Ok(pid) if pid > 0 => pid,
        _ => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(EOVERFLOW);
        }
    };
    with_children(|children| {
        children.insert(
            pid,
            RegisteredChild {
                child,
                job,
                signal: None,
            },
        );
    });
    Ok(pid)
}

pub(crate) unsafe fn try_wait(pid: pid_t, status: *mut c_int) -> pid_t {
    let waiting = with_children(|children| {
        let child = children.get_mut(&pid).ok_or(ECHILD)?;
        let exit = child
            .child
            .try_wait()
            .map_err(error_code)?
            .map(|status| (status, child.signal));
        if exit.is_some() {
            children.remove(&pid);
        }
        Ok(exit)
    });
    match waiting {
        Ok(Some((exit, signal))) => {
            if !status.is_null() {
                let code = exit.code().expect("Windows process exit status");
                let wait_status = if let Some(signal) = signal {
                    signal
                } else if code == STATUS_CONTROL_C_EXIT {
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
