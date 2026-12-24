//! Windows token and local account queries for Lisp user and group primitives.

use super::windows_paths::{error_code, fail};
use crate::common::{EFAULT, EILSEQ, EINVAL, EIO, group, passwd};
use core::ffi::{CStr, c_char};
use core::ptr::{null, null_mut};
use std::cell::RefCell;
use std::io;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_TOKEN, HANDLE, LocalFree};
use windows_sys::Win32::NetworkManagement::NetManagement::{
    FILTER_NORMAL_ACCOUNT, LOCALGROUP_INFO_0, MAX_PREFERRED_LENGTH, NetApiBufferFree,
    NetLocalGroupEnum, NetUserEnum, NetUserGetInfo, USER_INFO_3,
};
use windows_sys::Win32::Security::Authorization::{
    GetSecurityInfo, SE_FILE_OBJECT, SetSecurityInfo,
};
use windows_sys::Win32::Security::{
    EqualSid, GROUP_SECURITY_INFORMATION, GetSidSubAuthority, GetSidSubAuthorityCount,
    GetTokenInformation, IsValidSid, LookupAccountNameW, LookupAccountSidW,
    OWNER_SECURITY_INFORMATION, PSID, SECURITY_MAX_SID_SIZE, TOKEN_PRIMARY_GROUP, TOKEN_QUERY,
    TOKEN_USER, TokenPrimaryGroup, TokenUser,
};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, ReOpenFile, WRITE_OWNER,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentThread, OpenProcessToken, OpenThreadToken,
};

fn token(effective: bool) -> Result<OwnedHandle, i32> {
    let mut handle = null_mut();
    // SAFETY: these pseudo-handles are valid on this thread and handle is writable.
    unsafe {
        if effective && OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut handle) == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(ERROR_NO_TOKEN as i32) {
                return Err(error_code(error));
            }
        }
        if handle.is_null() && OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle) == 0
        {
            return Err(error_code(io::Error::last_os_error()));
        }
        Ok(OwnedHandle::from_raw_handle(handle))
    }
}

// The VM's numeric uid/gid fields contain Windows relative identifiers. ACLs
// are evaluated by Windows on the full SIDs, never by comparing these numbers.
unsafe fn rid(sid: PSID) -> Result<u32, i32> {
    // SAFETY: callers pass SID storage owned by the OS or a validated query buffer.
    unsafe {
        if sid.is_null() || IsValidSid(sid) == 0 {
            return Err(EINVAL);
        }
        let index = (*GetSidSubAuthorityCount(sid))
            .checked_sub(1)
            .ok_or(EINVAL)?;
        Ok(*GetSidSubAuthority(sid, u32::from(index)))
    }
}

fn with_token_sid<T>(
    effective: bool,
    primary_group: bool,
    query: impl FnOnce(PSID) -> Result<T, i32>,
) -> Result<T, i32> {
    let token = token(effective)?;
    // Both records contain a pointer to a SID stored in the same output buffer.
    let mut storage = [0usize;
        (size_of::<TOKEN_USER>() + SECURITY_MAX_SID_SIZE as usize).div_ceil(size_of::<usize>())];
    let class = if primary_group {
        TokenPrimaryGroup
    } else {
        TokenUser
    };
    let mut bytes = 0;
    // SAFETY: the aligned storage can hold either record plus a maximum-size SID.
    let sid = unsafe {
        if GetTokenInformation(
            token.as_raw_handle(),
            class,
            storage.as_mut_ptr().cast(),
            size_of_val(&storage) as u32,
            &mut bytes,
        ) == 0
        {
            return Err(error_code(io::Error::last_os_error()));
        }
        if primary_group {
            (*storage.as_ptr().cast::<TOKEN_PRIMARY_GROUP>()).PrimaryGroup
        } else {
            (*storage.as_ptr().cast::<TOKEN_USER>()).User.Sid
        }
    };
    query(sid)
}

fn token_id(effective: bool, group: bool) -> u32 {
    // SAFETY: with_token_sid keeps the OS SID buffer live through the callback.
    with_token_sid(effective, group, |sid| unsafe { rid(sid) })
        .unwrap_or_else(|code| fail(code, u32::MAX))
}

#[unsafe(export_name = "femacs_windows_getuid")]
extern "C" fn getuid() -> u32 {
    token_id(false, false)
}
#[unsafe(export_name = "femacs_windows_geteuid")]
extern "C" fn geteuid() -> u32 {
    token_id(true, false)
}
#[unsafe(export_name = "femacs_windows_getgid")]
extern "C" fn getgid() -> u32 {
    token_id(false, true)
}
#[unsafe(export_name = "femacs_windows_getegid")]
extern "C" fn getegid() -> u32 {
    token_id(true, true)
}

struct Ownership {
    owner: PSID,
    group: PSID,
    descriptor: *mut core::ffi::c_void,
}

impl Drop for Ownership {
    fn drop(&mut self) {
        // SAFETY: GetSecurityInfo allocated the descriptor and we own it.
        unsafe {
            LocalFree(self.descriptor);
        }
    }
}

unsafe fn ownership(file: HANDLE) -> Result<Ownership, i32> {
    let mut owner = null_mut();
    let mut group = null_mut();
    let mut descriptor = null_mut();
    // SAFETY: file stays open while querying its security descriptor. The returned
    // SIDs live in that descriptor until LocalFree.
    unsafe {
        let status = GetSecurityInfo(
            file,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION,
            &mut owner,
            &mut group,
            null_mut(),
            null_mut(),
            &mut descriptor,
        );
        if status != 0 {
            return Err(error_code(io::Error::from_raw_os_error(status as i32)));
        }
        Ok(Ownership {
            owner,
            group,
            descriptor,
        })
    }
}

pub(super) unsafe fn file_owner(file: HANDLE) -> (u32, u32) {
    // SAFETY: file is live, and both SIDs remain valid while security is owned.
    unsafe {
        match ownership(file) {
            Ok(security) => (
                rid(security.owner).unwrap_or(u32::MAX),
                rid(security.group).unwrap_or(u32::MAX),
            ),
            Err(_) => (u32::MAX, u32::MAX),
        }
    }
}

pub(crate) unsafe fn copy_file_ownership(input: i32, output: i32, copy_user: bool) -> bool {
    use super::windows_files::fd_handle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    let copy = || {
        let source = fd_handle(input)?;
        let destination = fd_handle(output)?;
        // SAFETY: the caller keeps both descriptors open. The descriptors own
        // their SID storage until after SetSecurityInfo completes.
        unsafe {
            let src = ownership(source)?;
            let dst = ownership(destination)?;
            if src.group.is_null()
                || dst.group.is_null()
                || (copy_user && (src.owner.is_null() || dst.owner.is_null()))
            {
                return Err(EINVAL);
            }
            let mut fields = 0;
            if copy_user && EqualSid(src.owner, dst.owner) == 0 {
                fields |= OWNER_SECURITY_INFORMATION;
            }
            if EqualSid(src.group, dst.group) == 0 {
                fields |= GROUP_SECURITY_INFORMATION;
            }
            if fields == 0 {
                return Ok(());
            }
            let writable = ReOpenFile(
                destination,
                WRITE_OWNER,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                0,
            );
            if writable == INVALID_HANDLE_VALUE {
                return Err(error_code(io::Error::last_os_error()));
            }
            let writable = OwnedHandle::from_raw_handle(writable);
            let status = SetSecurityInfo(
                writable.as_raw_handle(),
                SE_FILE_OBJECT,
                fields,
                if fields & OWNER_SECURITY_INFORMATION != 0 {
                    src.owner
                } else {
                    null_mut()
                },
                if fields & GROUP_SECURITY_INFORMATION != 0 {
                    src.group
                } else {
                    null_mut()
                },
                null(),
                null(),
            );
            if status != 0 {
                return Err(error_code(io::Error::from_raw_os_error(status as i32)));
            }
            Ok(())
        }
    };
    match copy() {
        Ok(()) => true,
        Err(code) => fail(code, false),
    }
}

fn token_name(effective: bool, group: bool) -> Result<String, i32> {
    with_token_sid(effective, group, |sid| {
        let mut name = [0u16; 512];
        let mut domain = [0u16; 256];
        let mut len = name.len() as u32;
        let mut domain_len = domain.len() as u32;
        let mut kind = 0;
        // SAFETY: the SID lives for this query and both buffers have their advertised capacity.
        if unsafe {
            LookupAccountSidW(
                null(),
                sid,
                name.as_mut_ptr(),
                &mut len,
                domain.as_mut_ptr(),
                &mut domain_len,
                &mut kind,
            )
        } == 0
        {
            return Err(error_code(io::Error::last_os_error()));
        }
        Ok(String::from_utf16_lossy(&name[..len as usize]))
    })
}

struct NetPage(*mut u8);

impl Drop for NetPage {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: this buffer came from a NetAPI query and is released exactly once.
            unsafe {
                NetApiBufferFree(self.0.cast());
            }
        }
    }
}

unsafe fn native_name(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut length = 0;
    // SAFETY: NetAPI returns a NUL-terminated UTF-16 string valid until the page is released.
    unsafe {
        while *ptr.add(length) != 0 {
            length += 1;
        }
        String::from_utf16_lossy(core::slice::from_raw_parts(ptr, length))
    }
}

fn local_users<T>(mut select: impl FnMut(&USER_INFO_3) -> Option<T>) -> Result<Option<T>, i32> {
    let mut resume = 0;
    loop {
        let mut page = NetPage(null_mut());
        let (mut count, mut total) = (0, 0);
        // SAFETY: level 3 selects USER_INFO_3 and NetPage owns the returned records.
        let status = unsafe {
            NetUserEnum(
                null(),
                3,
                FILTER_NORMAL_ACCOUNT,
                &mut page.0,
                MAX_PREFERRED_LENGTH,
                &mut count,
                &mut total,
                &mut resume,
            )
        };
        if status != 0 && status != ERROR_MORE_DATA {
            return Err(error_code(io::Error::from_raw_os_error(status as i32)));
        }
        for index in 0..count as usize {
            // SAFETY: NetUserEnum returned count records of the requested type.
            let record = unsafe { &*page.0.cast::<USER_INFO_3>().add(index) };
            if let Some(value) = select(record) {
                return Ok(Some(value));
            }
        }
        if status == 0 {
            return Ok(None);
        }
        if count == 0 {
            return Err(EIO);
        }
    }
}

pub(crate) fn user_names() -> Vec<String> {
    let mut names = Vec::new();
    let _ = local_users::<()>(|user| {
        // SAFETY: user belongs to the live NetAPI page.
        names.push(unsafe { native_name(user.usri3_name) });
        None
    });
    names
}

pub(crate) fn group_names() -> Vec<String> {
    let mut names = Vec::new();
    let mut resume = 0;
    loop {
        let mut page = NetPage(null_mut());
        let (mut count, mut total) = (0, 0);
        // SAFETY: level 0 selects LOCALGROUP_INFO_0; NetPage owns the returned buffer.
        let status = unsafe {
            NetLocalGroupEnum(
                null(),
                0,
                &mut page.0,
                MAX_PREFERRED_LENGTH,
                &mut count,
                &mut total,
                &mut resume,
            )
        };
        if status != 0 && status != ERROR_MORE_DATA {
            break;
        }
        for index in 0..count as usize {
            // SAFETY: the local NetAPI page contains count valid group records.
            let name = unsafe { (*page.0.cast::<LOCALGROUP_INFO_0>().add(index)).lgrpi0_name };
            names.push(unsafe { native_name(name) });
        }
        if status == 0 || count == 0 {
            break;
        }
    }
    names
}

fn local_group_id(name: &str) -> Option<u32> {
    let name: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let mut sid = [0u32; (SECURITY_MAX_SID_SIZE / 4) as usize];
    let mut sid_len = SECURITY_MAX_SID_SIZE;
    let mut domain = [0u16; 256];
    let mut domain_len = domain.len() as u32;
    let mut kind = 0;
    // SAFETY: name is NUL-terminated and the SID and domain buffers have the specified sizes.
    unsafe {
        if LookupAccountNameW(
            null(),
            name.as_ptr(),
            sid.as_mut_ptr().cast(),
            &mut sid_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut kind,
        ) == 0
        {
            return None;
        }
        rid(sid.as_mut_ptr().cast()).ok()
    }
}

struct User {
    name: String,
    full_name: String,
    home: String,
    id: u32,
    primary_group: u32,
}

impl User {
    unsafe fn from_local(record: &USER_INFO_3) -> Self {
        // SAFETY: the caller holds the NetAPI record through these UTF-16 copies.
        unsafe {
            Self {
                name: native_name(record.usri3_name),
                full_name: native_name(record.usri3_full_name),
                home: native_name(record.usri3_home_dir),
                id: record.usri3_user_id,
                primary_group: record.usri3_primary_group_id,
            }
        }
    }

    fn named(name: &str) -> Result<Self, i32> {
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let mut page = NetPage(null_mut());
        // SAFETY: the local server reads a NUL-terminated username and returns USER_INFO_3.
        let status = unsafe { NetUserGetInfo(null(), wide.as_ptr(), 3, &mut page.0) };
        if status != 0 {
            return Err(error_code(io::Error::from_raw_os_error(status as i32)));
        }
        // SAFETY: the page owns one USER_INFO_3 for this successful level-3 lookup.
        Ok(unsafe { Self::from_local(&*page.0.cast::<USER_INFO_3>()) })
    }

    fn current(effective: bool) -> Result<Self, i32> {
        let name = token_name(effective, false)?;
        let id = token_id(effective, false);
        let primary_group = token_id(effective, true);
        let mut user = Self::named(&name)
            .ok()
            .filter(|user| user.id == id)
            .unwrap_or_else(|| Self {
                name,
                full_name: String::new(),
                home: String::new(),
                id,
                primary_group,
            });
        user.primary_group = primary_group;
        if user.home.is_empty() && (!effective || id == getuid()) {
            user.home = std::env::home_dir()
                .and_then(|path| path.into_os_string().into_string().ok())
                .unwrap_or_default();
        }
        Ok(user)
    }
}

fn terminated(text: &str) -> Vec<u8> {
    let mut value = text.as_bytes().to_vec();
    value.push(0);
    value
}

// Keep the VM's non-reentrant records valid until the next lookup of the same
// kind on this thread. Moving the backing Vec values does not move their data.
thread_local! {
    static USER_ROW: RefCell<Option<(passwd, [Vec<u8>; 4])>> = const { RefCell::new(None) };
    static GROUP_ROW: RefCell<Option<(group, Vec<u8>)>> = const { RefCell::new(None) };
}

fn publish_user(user: Result<User, i32>) -> *mut passwd {
    let user = match user {
        Ok(user) => user,
        Err(code) => return fail(code, null_mut()),
    };
    let full = if user.full_name.is_empty() {
        &user.name
    } else {
        &user.full_name
    };
    let mut storage = [
        terminated(&user.name),
        terminated(full),
        terminated(&user.home.replace('\\', "/")),
        terminated(
            &std::env::var("COMSPEC")
                .unwrap_or_default()
                .replace('\\', "/"),
        ),
    ];
    let record = passwd {
        pw_name: storage[0].as_mut_ptr().cast(),
        pw_passwd: null_mut(),
        pw_uid: user.id,
        pw_gid: user.primary_group,
        pw_change: 0,
        pw_class: null_mut(),
        pw_gecos: storage[1].as_mut_ptr().cast(),
        pw_dir: storage[2].as_mut_ptr().cast(),
        pw_shell: storage[3].as_mut_ptr().cast(),
        pw_expire: 0,
    };
    USER_ROW.with(|row| &raw mut row.borrow_mut().insert((record, storage)).0)
}

#[unsafe(export_name = "femacs_windows_getpwuid")]
extern "C" fn getpwuid(id: u32) -> *mut passwd {
    let user = if id == geteuid() {
        User::current(true)
    } else if id == getuid() {
        User::current(false)
    } else {
        local_users(|record| {
            // SAFETY: the record is backed by the current NetUserEnum page.
            (record.usri3_user_id == id).then(|| unsafe { User::from_local(record) })
        })
        .and_then(|value| value.ok_or(0))
    };
    publish_user(user)
}

#[unsafe(export_name = "femacs_windows_getpwnam")]
unsafe extern "C" fn getpwnam(raw: *const c_char) -> *mut passwd {
    if raw.is_null() {
        return fail(EFAULT, null_mut());
    }
    // SAFETY: raw is a NUL-terminated login name supplied by the caller.
    let Ok(name) = unsafe { CStr::from_ptr(raw) }.to_str() else {
        return fail(EILSEQ, null_mut());
    };
    let user = match User::current(true) {
        Ok(user) if user.name.eq_ignore_ascii_case(name) => Ok(user),
        _ => User::named(name),
    };
    publish_user(user)
}

#[unsafe(export_name = "femacs_windows_getgrgid")]
extern "C" fn getgrgid(id: u32) -> *mut group {
    let name = if id == getegid() {
        token_name(true, true).ok()
    } else if id == getgid() {
        token_name(false, true).ok()
    } else {
        group_names()
            .into_iter()
            .find(|name| local_group_id(name) == Some(id))
    };
    let Some(name) = name else {
        return fail(0, null_mut());
    };
    let mut storage = terminated(&name);
    let record = group {
        gr_name: storage.as_mut_ptr().cast(),
        gr_passwd: null_mut(),
        gr_gid: id,
        gr_mem: null_mut(),
    };
    GROUP_ROW.with(|row| &raw mut row.borrow_mut().insert((record, storage)).0)
}
