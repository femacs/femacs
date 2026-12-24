//! Copy a snapshot of IP Helper adapters into the VM's BSD address layout.
use super::windows_paths::fail;
use crate::common::{EFAULT, EIO, ENOMEM};
use crate::process::{
    AF_INET, AF_INET6, AF_LINK, IFF_BROADCAST, IFF_LOOPBACK, IFF_MULTICAST, IFF_RUNNING, IFF_UP,
    ifaddrs, sockaddr, sockaddr_dl, sockaddr_in, sockaddr_in6,
};
use std::ffi::{CStr, CString, c_int};
use std::ptr::null_mut;
use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR};
use windows_sys::Win32::NetworkManagement::IpHelper::*;
use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
use windows_sys::Win32::Networking::WinSock as ws;

// Each node owns all data referenced by its header, including the writable
// mask that the VM converts to a broadcast address in place.
#[repr(C)]
struct Interface {
    header: ifaddrs,
    name: CString,
    address: Address,
    mask: Address,
}

#[repr(C)]
union Address {
    v4: sockaddr_in,
    v6: sockaddr_in6,
    link: sockaddr_dl,
}

fn prepend(head: &mut *mut ifaddrs, name: &CStr, flags: u32, address: Address, mask: Address) {
    let mut node = Box::new(Interface {
        header: ifaddrs {
            ifa_next: *head,
            ifa_name: null_mut(),
            ifa_flags: flags,
            ifa_addr: null_mut(),
            ifa_netmask: null_mut(),
            ifa_dstaddr: null_mut(),
            ifa_data: null_mut(),
        },
        name: name.to_owned(),
        address,
        mask,
    });
    node.header.ifa_name = node.name.as_ptr().cast_mut();
    node.header.ifa_addr = (&raw mut node.address).cast();
    node.header.ifa_netmask = (&raw mut node.mask).cast();
    *head = Box::into_raw(node).cast();
}

fn convert(source: &ws::SOCKET_ADDRESS, prefix: u8) -> Option<(Address, Address)> {
    let address = source.lpSockaddr;
    let len = usize::try_from(source.iSockaddrLength).ok()?;
    if address.is_null() || len < size_of::<ws::ADDRESS_FAMILY>() {
        return None;
    }
    // SAFETY: IP Helper supplies a snapshot containing the declared address
    // length. Check that length and family before reading the corresponding union.
    unsafe {
        match (*address).sa_family {
            ws::AF_INET if len >= size_of::<ws::SOCKADDR_IN>() && prefix <= 32 => {
                let ip = &*address.cast::<ws::SOCKADDR_IN>();
                let mut value: sockaddr_in = core::mem::zeroed();
                value.sin_len = size_of::<sockaddr_in>() as u8;
                value.sin_family = AF_INET as u8;
                let mut mask = value;
                value.sin_addr.s_addr = ip.sin_addr.S_un.S_addr;
                mask.sin_addr.s_addr = (!u32::MAX.checked_shr(prefix.into()).unwrap_or(0)).to_be();
                Some((Address { v4: value }, Address { v4: mask }))
            }
            ws::AF_INET6 if len >= size_of::<ws::SOCKADDR_IN6>() && prefix <= 128 => {
                let ip = &*address.cast::<ws::SOCKADDR_IN6>();
                let mut value: sockaddr_in6 = core::mem::zeroed();
                value.sin6_len = size_of::<sockaddr_in6>() as u8;
                value.sin6_family = AF_INET6 as u8;
                let mut mask = value;
                value.sin6_addr.__u6_addr8 = ip.sin6_addr.u.Byte;
                value.sin6_scope_id = ip.Anonymous.sin6_scope_id;
                mask.sin6_addr.__u6_addr8 =
                    (!u128::MAX.checked_shr(prefix.into()).unwrap_or(0)).to_be_bytes();
                Some((Address { v6: value }, Address { v6: mask }))
            }
            _ => None,
        }
    }
}

fn collect(adapter: &IP_ADAPTER_ADDRESSES_LH, head: &mut *mut ifaddrs) {
    if adapter.AdapterName.is_null() {
        return;
    }
    // SAFETY: the native adapter name is a terminated string in the live snapshot.
    let name = unsafe { CStr::from_ptr(adapter.AdapterName.cast()) };
    let mut flags = 0;
    if adapter.OperStatus == IfOperStatusUp {
        flags |= IFF_RUNNING | IFF_UP;
    }
    if adapter.IfType == IF_TYPE_SOFTWARE_LOOPBACK {
        flags |= IFF_LOOPBACK;
    }
    // SAFETY: Flags is the DWORD view of the native adapter flag union.
    if unsafe { adapter.Anonymous2.Flags } & IP_ADAPTER_NO_MULTICAST == 0 {
        flags |= IFF_MULTICAST;
    }
    let mut current = adapter.FirstUnicastAddress;
    // SAFETY: the snapshot remains allocated for the traversal of its unicast list.
    while let Some(entry) = unsafe { current.as_ref() } {
        if let Some((address, mask)) = convert(&entry.Address, entry.OnLinkPrefixLength) {
            // SAFETY: all Address variants start with the VM sockaddr header.
            let ipv4 = unsafe { address.v4.sin_family } == AF_INET as u8;
            let broadcast = if ipv4 && flags & IFF_LOOPBACK == 0 && entry.OnLinkPrefixLength < 31 {
                IFF_BROADCAST
            } else {
                0
            };
            prepend(head, name, (flags | broadcast) as u32, address, mask);
        }
        current = entry.Next;
    }
    if adapter.PhysicalAddressLength == 6 {
        // SAFETY: sockaddr_dl is a plain integer record with a fixed byte array.
        let mut link: sockaddr_dl = unsafe { core::mem::zeroed() };
        link.sdl_family = AF_LINK as u8;
        link.sdl_len = size_of::<sockaddr_dl>() as u8;
        link.sdl_alen = 6;
        for (byte, value) in link.sdl_data.iter_mut().zip(adapter.PhysicalAddress) {
            *byte = value as _;
        }
        prepend(head, name, flags as u32, Address { link }, Address { link });
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn getifaddrs(out: *mut *mut ifaddrs) -> c_int {
    if out.is_null() {
        return fail(EFAULT, -1);
    }
    let mut bytes = 15 * 1024u32;
    for _ in 0..4 {
        // Use an aligned allocation for the linked IP Helper records.
        let mut buffer = Vec::<u64>::new();
        let words = (bytes as usize).div_ceil(size_of::<u64>());
        if buffer.try_reserve_exact(words).is_err() {
            return fail(ENOMEM, -1);
        }
        let first = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // SAFETY: the allocation has at least bytes writable bytes, with 8-byte alignment.
        let code = unsafe {
            GetAdaptersAddresses(
                ws::AF_UNSPEC.into(),
                GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER,
                null_mut(),
                first,
                &mut bytes,
            )
        };
        if code == ERROR_BUFFER_OVERFLOW {
            continue;
        }
        let mut head = null_mut();
        if code == NO_ERROR {
            let mut current = first;
            // SAFETY: a successful call initializes the adapter list within buffer.
            while let Some(adapter) = unsafe { current.as_ref() } {
                collect(adapter, &mut head);
                current = adapter.Next;
            }
        } else if code != ERROR_NO_DATA {
            return fail(EIO, -1);
        }
        // SAFETY: the caller owns the output slot and receives the copied list.
        unsafe {
            out.write(head);
        }
        return 0;
    }
    fail(crate::common::EAGAIN, -1)
}

#[unsafe(no_mangle)]
unsafe extern "C" fn freeifaddrs(mut head: *mut ifaddrs) {
    while !head.is_null() {
        // SAFETY: Interface is repr(C) with header first. Each node was
        // allocated exactly once by prepend and is released once here.
        let node = unsafe { Box::from_raw(head.cast::<Interface>()) };
        head = node.header.ifa_next;
    }
}
