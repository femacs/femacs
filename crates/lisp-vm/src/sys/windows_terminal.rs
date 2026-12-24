//! Translate VM terminal settings to console modes and serial port DCBs.
use super::windows_files::fd_handle;
use super::windows_paths::{error_code, fail};
use crate::common::{EINVAL, ENOTSUP, speed_t, termios};
use crate::sysdep::{
    CLOCAL, CREAD, CRTSCTS, CS5, CS6, CS7, CS8, CSIZE, CSTOPB, ECHO, ECHONL, ICANON, IEXTEN, ISIG,
    IXOFF, IXON, OPOST, PARENB, PARODD, TCOON, TCSADRAIN, TCSAFLUSH, TCSANOW, VEOF, VERASE, VINTR,
    VMIN, VTIME,
};
use core::ffi::c_int;
use windows_sys::Win32::Devices::Communication::*;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::FlushFileBuffers;
use windows_sys::Win32::System::Console::*;

fn failure() -> c_int {
    fail(error_code(std::io::Error::last_os_error()), -1)
}

fn console_mode(handle: HANDLE) -> Option<u32> {
    let mut mode = 0;
    // SAFETY: mode is writable and handle is borrowed for this call.
    (unsafe { GetConsoleMode(handle, &mut mode) } != 0).then_some(mode)
}

// The Win32 DCB bitfield is exposed as a DWORD by windows-sys.
const BINARY: u32 = 1;
const PARITY_CHECK: u32 = 1 << 1;
const CTS_FLOW: u32 = 1 << 2;
const XON_OUTPUT: u32 = 1 << 8;
const XON_INPUT: u32 = 1 << 9;
const RTS_MASK: u32 = 3 << 12;
const RTS_HANDSHAKE: u32 = 2 << 12;
const RTS_ENABLE: u32 = 1 << 12;

fn comm_state(handle: HANDLE) -> Option<DCB> {
    let mut state = DCB {
        DCBlength: size_of::<DCB>() as u32,
        ..Default::default()
    };
    // SAFETY: state is a properly sized writable DCB.
    (unsafe { GetCommState(handle, &mut state) } != 0).then_some(state)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn tcgetattr(fd: c_int, out: *mut termios) -> c_int {
    let handle = match fd_handle(fd) {
        Ok(handle) => handle,
        Err(code) => return fail(code, -1),
    };
    // SAFETY: the VM's termios contains integer fields only.
    let mut attr: termios = unsafe { core::mem::zeroed() };
    attr.c_cflag = CREAD | CLOCAL;
    attr.c_cc[VMIN] = 1;
    if let Some(mode) = console_mode(handle) {
        attr.c_cflag |= CS8;
        attr.c_cc[VINTR] = 3;
        attr.c_cc[VEOF] = 26;
        attr.c_cc[VERASE] = 8;
        if mode & ENABLE_ECHO_INPUT != 0 {
            attr.c_lflag |= ECHO;
        }
        if mode & ENABLE_LINE_INPUT != 0 {
            attr.c_lflag |= ICANON;
        }
        if mode & ENABLE_PROCESSED_INPUT != 0 {
            attr.c_lflag |= ISIG;
        }
    } else if let Some(state) = comm_state(handle) {
        attr.c_ispeed = state.BaudRate as speed_t;
        attr.c_ospeed = attr.c_ispeed;
        attr.c_cflag |= match state.ByteSize {
            5 => CS5,
            6 => CS6,
            7 => CS7,
            8 => CS8,
            _ => return fail(ENOTSUP, -1),
        };
        attr.c_cflag |= match state.Parity {
            NOPARITY => 0,
            ODDPARITY => PARENB | PARODD,
            EVENPARITY => PARENB,
            _ => return fail(ENOTSUP, -1),
        };
        if state.StopBits == TWOSTOPBITS {
            attr.c_cflag |= CSTOPB;
        }
        if state._bitfield & CTS_FLOW != 0 {
            attr.c_cflag |= CRTSCTS;
        }
        if state._bitfield & XON_OUTPUT != 0 {
            attr.c_iflag |= IXON;
        }
        if state._bitfield & XON_INPUT != 0 {
            attr.c_iflag |= IXOFF;
        }
    } else {
        return failure();
    }
    // SAFETY: tcgetattr's caller supplies a writable VM termios.
    unsafe {
        out.write(attr);
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn tcsetattr(fd: c_int, action: c_int, settings: *const termios) -> c_int {
    if !matches!(action, TCSANOW | TCSADRAIN | TCSAFLUSH) {
        return fail(EINVAL, -1);
    }
    let handle = match fd_handle(fd) {
        Ok(handle) => handle,
        Err(code) => return fail(code, -1),
    };
    // SAFETY: the caller holds a valid VM termios for this call.
    let attr = unsafe { &*settings };
    if let Some(mut mode) = console_mode(handle) {
        mode &= !(ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT);
        if attr.c_lflag & ECHO != 0 {
            mode |= ENABLE_ECHO_INPUT;
        }
        if attr.c_lflag & ICANON != 0 {
            mode |= ENABLE_LINE_INPUT;
        }
        if attr.c_lflag & ISIG != 0 {
            mode |= ENABLE_PROCESSED_INPUT;
        }
        // SAFETY: GetConsoleMode identified this borrowed console handle.
        if unsafe { SetConsoleMode(handle, mode) } == 0 {
            return failure();
        }
    } else if let Some(mut state) = comm_state(handle) {
        state.BaudRate = match u32::try_from(attr.c_ospeed) {
            Ok(speed) if speed > 0 => speed,
            _ => return fail(EINVAL, -1),
        };
        state.ByteSize = match attr.c_cflag & CSIZE {
            CS5 => 5,
            CS6 => 6,
            CS7 => 7,
            _ => 8,
        };
        state.StopBits = if attr.c_cflag & CSTOPB != 0 {
            TWOSTOPBITS
        } else {
            ONESTOPBIT
        };
        state.Parity = if attr.c_cflag & PARENB == 0 {
            NOPARITY
        } else if attr.c_cflag & PARODD != 0 {
            ODDPARITY
        } else {
            EVENPARITY
        };
        state._bitfield &= !(PARITY_CHECK | CTS_FLOW | XON_INPUT | XON_OUTPUT | RTS_MASK);
        state._bitfield |= BINARY;
        if state.Parity != NOPARITY {
            state._bitfield |= PARITY_CHECK;
        }
        if attr.c_iflag & IXON != 0 {
            state._bitfield |= XON_OUTPUT;
        }
        if attr.c_iflag & IXOFF != 0 {
            state._bitfield |= XON_INPUT;
        }
        state._bitfield |= if attr.c_cflag & CRTSCTS != 0 {
            CTS_FLOW | RTS_HANDSHAKE
        } else {
            RTS_ENABLE
        };
        // SAFETY: the same live communications handle supplied the initial DCB.
        unsafe {
            if action != TCSANOW && FlushFileBuffers(handle) == 0 {
                return failure();
            }
            if SetCommState(handle, &state) == 0 {
                return failure();
            }
        }
    } else {
        return failure();
    }
    if action == TCSAFLUSH {
        flush_input(handle)
    } else {
        0
    }
}

fn flush_input(handle: HANDLE) -> c_int {
    // SAFETY: both operations act on the borrowed input handle only.
    let ok = unsafe {
        if console_mode(handle).is_some() {
            FlushConsoleInputBuffer(handle)
        } else {
            PurgeComm(handle, PURGE_RXCLEAR | PURGE_RXABORT)
        }
    };
    if ok == 0 { failure() } else { 0 }
}

#[unsafe(no_mangle)]
extern "C" fn tcflush(fd: c_int, selector: c_int) -> c_int {
    if selector != crate::process::TCIFLUSH {
        return fail(ENOTSUP, -1);
    }
    fd_handle(fd)
        .map(flush_input)
        .unwrap_or_else(|code| fail(code, -1))
}

#[unsafe(no_mangle)]
extern "C" fn tcdrain(fd: c_int) -> c_int {
    let handle = match fd_handle(fd) {
        Ok(handle) => handle,
        Err(code) => return fail(code, -1),
    };
    // Console writes are synchronous, serial queues must explicitly drain.
    if console_mode(handle).is_some() {
        return 0;
    }
    // SAFETY: the handle stays borrowed through the blocking flush.
    if unsafe { FlushFileBuffers(handle) } == 0 {
        failure()
    } else {
        0
    }
}

#[unsafe(no_mangle)]
extern "C" fn tcflow(fd: c_int, action: c_int) -> c_int {
    let handle = match fd_handle(fd) {
        Ok(handle) => handle,
        Err(code) => return fail(code, -1),
    };
    if action != TCOON {
        return fail(ENOTSUP, -1);
    }
    // SAFETY: SETXON resumes transmission on the borrowed serial handle.
    if unsafe { EscapeCommFunction(handle, SETXON) } == 0 {
        failure()
    } else {
        0
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cfmakeraw(settings: *mut termios) {
    // SAFETY: the caller owns an initialized writable termios.
    let attr = unsafe { &mut *settings };
    attr.c_iflag = 0;
    attr.c_oflag &= !OPOST;
    attr.c_lflag &= !(ECHO | ECHONL | ICANON | ISIG | IEXTEN);
    attr.c_cflag = (attr.c_cflag & !(CSIZE | PARENB)) | CS8;
    attr.c_cc[VMIN] = 1;
    attr.c_cc[VTIME] = 0;
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cfsetspeed(settings: *mut termios, speed: speed_t) -> c_int {
    if speed == 0 || u32::try_from(speed).is_err() {
        return fail(EINVAL, -1);
    }
    // SAFETY: the caller owns a writable termios.
    unsafe {
        (*settings).c_ispeed = speed;
        (*settings).c_ospeed = speed;
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn cfgetospeed(settings: *const termios) -> speed_t {
    // SAFETY: the caller supplies initialized terminal settings.
    unsafe { (*settings).c_ospeed }
}
