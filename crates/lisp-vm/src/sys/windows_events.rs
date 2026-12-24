//! Cooperative VM signals. Windows creates a separate thread for console
//! notifications. Only the owning interpreter thread may invoke Lisp handlers.
use super::windows_paths::fail;
use crate::common::{
    EINVAL, ENOTSUP, ESRCH, ITIMER_REAL, NSIG, SIG_BLOCK, SIG_IGN, SIG_SETMASK, SIG_UNBLOCK,
    SIGALRM, SIGCHLD, SIGCONT, SIGINT, SIGKILL, SIGQUIT, SIGSTOP, SIGURG, SIGWINCH, itimerval,
    sigaction as Action, sigset_t, timeval,
};
use core::ffi::{c_int, c_uint, c_void};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};
use windows_sys::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, SetConsoleCtrlHandler};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

// Use a handler word for SIG_IGN (1), which must never be materialized as a
// Rust function reference. Preserve the ABI of the VM's sigaction record.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Disposition {
    handler: usize,
    mask: u32,
    flags: c_int,
}
const _: () = assert!(size_of::<Disposition>() == size_of::<Action>());
static ACTIONS: Mutex<[Disposition; NSIG as usize]> = Mutex::new(
    [Disposition {
        handler: 0,
        mask: 0,
        flags: 0,
    }; NSIG as usize],
);
static THREADS: Mutex<BTreeMap<u32, Weak<Inbox>>> = Mutex::new(BTreeMap::new());
static CONSOLE_TARGET: AtomicU32 = AtomicU32::new(0);
static CONSOLE_PENDING: AtomicU32 = AtomicU32::new(0);
static CONSOLE_HANDLED: AtomicU32 = AtomicU32::new(0);

struct Inbox {
    id: u32,
    pending: AtomicU32,
    thread: std::thread::Thread,
}

impl Drop for Inbox {
    fn drop(&mut self) {
        THREADS
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
        let _ = CONSOLE_TARGET.compare_exchange(self.id, 0, Ordering::AcqRel, Ordering::Acquire);
    }
}

thread_local! {
    static INBOX: Arc<Inbox> = {
        // SAFETY: the ID is unique for the lifetime of the calling thread.
        let id = unsafe { GetCurrentThreadId() };
        let inbox = Arc::new(Inbox { id, pending: AtomicU32::new(0), thread: std::thread::current() });
        THREADS.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Arc::downgrade(&inbox));
        inbox
    };
    static MASK: Cell<u32> = const { Cell::new(0) };
    static TIMER: Cell<Timer> = Cell::new(Timer::default());
}

pub(crate) fn thread_id() -> u32 {
    INBOX.with(|inbox| inbox.id)
}

fn bit(sig: c_int) -> u32 {
    if (1..NSIG).contains(&sig) {
        1 << (sig - 1)
    } else {
        0
    }
}

unsafe extern "system" fn console(event: u32) -> i32 {
    let flag = match event {
        CTRL_C_EVENT => bit(SIGINT),
        CTRL_BREAK_EVENT => bit(SIGQUIT),
        _ => return 0,
    };
    if CONSOLE_TARGET.load(Ordering::Acquire) == 0
        || CONSOLE_HANDLED.load(Ordering::Acquire) & flag == 0
    {
        return 0;
    }
    CONSOLE_PENDING.fetch_or(flag, Ordering::Release);
    1
}

#[unsafe(no_mangle)]
unsafe extern "C" fn sigaction(
    sig: c_int,
    new: *const Disposition,
    old: *mut Disposition,
) -> c_int {
    if bit(sig) == 0 || (!new.is_null() && matches!(sig, SIGKILL | SIGSTOP)) {
        return fail(EINVAL, -1);
    }
    // SAFETY: both optional pointers are VM sigaction records. Read before
    // updating old in case the caller supplied the same record twice.
    let replacement = unsafe { new.as_ref().copied() };
    let mut actions = ACTIONS.lock().unwrap_or_else(|e| e.into_inner());
    let slot = &mut actions[sig as usize];
    // SAFETY: non-null old points to writable storage.
    if !old.is_null() {
        unsafe {
            old.write(*slot);
        }
    }
    if let Some(action) = replacement {
        if matches!(sig, SIGINT | SIGQUIT) {
            static INSTALLED: OnceLock<bool> = OnceLock::new();
            // SAFETY: console only touches process-lifetime atomic variables.
            if !*INSTALLED.get_or_init(|| unsafe { SetConsoleCtrlHandler(Some(console), 1) } != 0) {
                return fail(ENOTSUP, -1);
            }
            let _ = CONSOLE_TARGET.compare_exchange(
                0,
                thread_id(),
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            if action.handler == 0 {
                CONSOLE_HANDLED.fetch_and(!bit(sig), Ordering::Release);
            } else {
                CONSOLE_HANDLED.fetch_or(bit(sig), Ordering::Release);
            }
        }
        *slot = action;
    }
    0
}

#[unsafe(no_mangle)]
extern "C" fn femacs_windows_signal(sig: c_int, handler: usize) -> usize {
    let mut old = Disposition::default();
    let action = Disposition {
        handler,
        ..Default::default()
    };
    // SAFETY: the two records are live for the duration of the registration.
    if unsafe { sigaction(sig, &action, &mut old) } == 0 {
        old.handler
    } else {
        usize::MAX
    }
}

#[unsafe(no_mangle)]
extern "C" fn pthread_kill(target: *mut c_void, sig: c_int) -> c_int {
    if sig != 0 && bit(sig) == 0 {
        return EINVAL;
    }
    let id = target.addr() as u32;
    let inbox = THREADS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
        .and_then(Weak::upgrade);
    let Some(inbox) = inbox else {
        return ESRCH;
    };
    if sig != 0 {
        inbox.pending.fetch_or(bit(sig), Ordering::Release);
        inbox.thread.unpark();
    }
    0
}

#[unsafe(no_mangle)]
extern "C" fn femacs_windows_raise(sig: c_int) -> c_int {
    if bit(sig) == 0 {
        return fail(EINVAL, -1);
    }
    INBOX.with(|inbox| inbox.pending.fetch_or(bit(sig), Ordering::Release));
    dispatch();
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn pthread_sigmask(
    how: c_int,
    set: *const sigset_t,
    old: *mut sigset_t,
) -> c_int {
    let previous = MASK.get();
    // SAFETY: the VM provides optional pointers to readable and writable signal sets.
    let change = unsafe { set.as_ref().map(|mask| mask.__val) };
    if !old.is_null() {
        // SAFETY: non-null old is writable, including when set aliases it.
        unsafe {
            (*old).__val = previous;
        }
    }
    if let Some(bits) = change {
        let mask = match how {
            SIG_BLOCK => previous | bits,
            SIG_UNBLOCK => previous & !bits,
            SIG_SETMASK => bits,
            _ => return EINVAL,
        };
        MASK.set(mask & !(bit(SIGKILL) | bit(SIGSTOP)));
        if previous & !mask != 0 {
            dispatch();
        }
    }
    0
}

#[derive(Default, Copy, Clone)]
struct Timer {
    due: Option<Instant>,
    interval: Duration,
}

fn duration(value: timeval) -> Option<Duration> {
    if !(0..1_000_000).contains(&value.tv_usec) {
        return None;
    }
    Some(Duration::new(
        value.tv_sec.try_into().ok()?,
        value.tv_usec as u32 * 1000,
    ))
}

fn time_value(value: Duration) -> timeval {
    timeval {
        tv_sec: value.as_secs() as _,
        tv_usec: value.subsec_micros() as _,
    }
}

fn replace_timer(delay: Duration, interval: Duration) -> Result<itimerval, c_int> {
    let now = Instant::now();
    let due = if delay.is_zero() {
        None
    } else {
        Some(now.checked_add(delay).ok_or(EINVAL)?)
    };
    let previous = TIMER.replace(Timer { due, interval });
    let left = previous
        .due
        .map(|t| t.saturating_duration_since(now))
        .unwrap_or_default();
    Ok(itimerval {
        it_value: time_value(left),
        it_interval: time_value(previous.interval),
    })
}

#[unsafe(no_mangle)]
unsafe extern "C" fn setitimer(which: c_int, new: *const itimerval, old: *mut itimerval) -> c_int {
    // Wall time cannot substitute for the profiler's CPU-time samples.
    if which != ITIMER_REAL {
        return fail(ENOTSUP, -1);
    }
    // SAFETY: a non-null new pointer refers to a live pair of timevals.
    let Some(value) = (unsafe { new.as_ref() }) else {
        return fail(EINVAL, -1);
    };
    let (Some(delay), Some(interval)) = (duration(value.it_value), duration(value.it_interval))
    else {
        return fail(EINVAL, -1);
    };
    match replace_timer(delay, interval) {
        Ok(previous) => {
            // SAFETY: the optional previous timer output is caller-owned.
            if !old.is_null() {
                unsafe {
                    old.write(previous);
                }
            }
            0
        }
        Err(code) => fail(code, -1),
    }
}

#[unsafe(no_mangle)]
extern "C" fn alarm(seconds: c_uint) -> c_uint {
    match replace_timer(Duration::from_secs(seconds.into()), Duration::ZERO) {
        Ok(old) => (old.it_value.tv_sec as u32).saturating_add(u32::from(old.it_value.tv_usec > 0)),
        Err(code) => fail(code, 0),
    }
}

fn collect(inbox: &Inbox) {
    if inbox.id == CONSOLE_TARGET.load(Ordering::Acquire) {
        inbox
            .pending
            .fetch_or(CONSOLE_PENDING.swap(0, Ordering::AcqRel), Ordering::Release);
    }
    let mut timer = TIMER.get();
    if let Some(due) = timer.due {
        let now = Instant::now();
        if now >= due {
            inbox.pending.fetch_or(bit(SIGALRM), Ordering::Release);
            timer.due = if timer.interval.is_zero() {
                None
            } else {
                let elapsed = now.duration_since(due).as_nanos() % timer.interval.as_nanos();
                now.checked_add(timer.interval - Duration::from_nanos(elapsed as u64))
            };
            TIMER.set(timer);
        }
    }
}

pub(super) fn replace_mask(mask: u32) -> u32 {
    MASK.replace(mask & !(bit(SIGKILL) | bit(SIGSTOP)))
}

pub(super) fn wait_duration() -> Duration {
    // Console control callbacks can only touch atomics. Bound the time to
    // observe them, and shorten this further for the next Lisp deadline.
    let limit = Duration::from_millis(10);
    TIMER.get().due.map_or(limit, |due| {
        if MASK.get() & bit(SIGALRM) != 0 {
            limit
        } else {
            limit.min(due.saturating_duration_since(Instant::now()))
        }
    })
}

pub(crate) fn dispatch() -> bool {
    let mut delivered = false;
    loop {
        let available = INBOX.with(|inbox| {
            collect(inbox);
            let pending = inbox.pending.load(Ordering::Acquire) & !MASK.get();
            if pending != 0 {
                inbox
                    .pending
                    .fetch_and(!(1 << pending.trailing_zeros()), Ordering::AcqRel);
            }
            pending
        });
        if available == 0 {
            return delivered;
        }
        let sig = available.trailing_zeros() as c_int + 1;
        let action = ACTIONS.lock().unwrap_or_else(|e| e.into_inner())[sig as usize];
        match action.handler {
            SIG_IGN => continue,
            0 if matches!(sig, SIGCHLD | SIGURG | SIGWINCH | SIGCONT) => continue,
            0 => std::process::exit(128 + sig),
            handler => {
                let old = MASK.replace(MASK.get() | action.mask | bit(sig));
                // SAFETY: the VM installs one-argument handlers through emacs_sigaction_init.
                // Neither the global action lock nor a TLS borrow crosses this callback.
                unsafe {
                    let callback: unsafe extern "C" fn(c_int) = std::mem::transmute(handler);
                    callback(sig);
                }
                MASK.set(old);
                delivered = true;
            }
        }
    }
}
