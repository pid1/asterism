//! Keeps lwIP's hardware addresses for recent LAN callers (issue #62), as
//! [`asterism_lan_peers`] says when. Internet peers go through the router,
//! whose entry stays in use.
//!
//! The ARP table belongs to lwIP's tcpip thread, so every request runs there
//! through `tcpip_try_callback`, which never blocks the node thread: if
//! lwIP's queue is full, the request is skipped.

use std::ffi::c_void;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicU32, Ordering};

use asterism_lan_peers::Keeper;
use esp_idf_svc::sys;

/// Requests that renewed a kept caller's entry.
static REFRESHED: AtomicU32 = AtomicU32::new(0);
/// Requests sent because a caller's address was still unknown.
static RETRIED: AtomicU32 = AtomicU32::new(0);

/// lwIP's `ip4_addr_t`: one u32 in network byte order.
#[repr(C)]
struct Ip4Addr {
    addr: u32,
}

extern "C" {
    // lwIP: not in esp-idf-sys's bindings.
    fn etharp_request(netif: *mut c_void, ipaddr: *const Ip4Addr) -> i8;
    fn etharp_find_addr(
        netif: *mut c_void,
        ipaddr: *const Ip4Addr,
        eth_ret: *mut *mut c_void,
        ip_ret: *mut *const Ip4Addr,
    ) -> isize;
    fn tcpip_try_callback(f: unsafe extern "C" fn(*mut c_void), ctx: *mut c_void) -> i8;
}

fn station() -> *mut sys::esp_netif_t {
    // SAFETY: a NUL-terminated key; null means there is no station.
    unsafe { sys::esp_netif_get_handle_from_ifkey(c"WIFI_STA_DEF".as_ptr()) }
}

/// A private or link-local address on the station's own network.
fn on_lan(ip: Ipv4Addr) -> bool {
    let sta = station();
    if sta.is_null() || !(ip.is_private() || ip.is_link_local()) {
        return false;
    }
    let mut info = sys::esp_netif_ip_info_t::default();
    // SAFETY: a valid handle and an out-parameter of the right type.
    if unsafe { sys::esp_netif_get_ip_info(sta, &mut info) } != sys::ESP_OK {
        return false;
    }
    let ip = u32::from_ne_bytes(ip.octets());
    let (own, mask) = (info.ip.addr, info.netmask.addr);
    own != 0 && mask != 0 && ip & mask == own & mask && ip != own
}

/// Asks for `ip`'s hardware address. In lwIP's tcpip thread only.
unsafe fn request(ip: u32, only_if_missing: bool) {
    let sta = station();
    if sta.is_null() {
        return;
    }
    // SAFETY: a valid esp-netif handle.
    let netif = unsafe { sys::esp_netif_get_netif_impl(sta) }.cast::<c_void>();
    if netif.is_null() {
        return;
    }
    let ip = Ip4Addr { addr: ip };
    if only_if_missing {
        let mut eth = std::ptr::null_mut();
        let mut found = std::ptr::null();
        // SAFETY: the tcpip thread, a valid netif; finds resolved entries only.
        if unsafe { etharp_find_addr(netif, &ip, &mut eth, &mut found) } >= 0 {
            return;
        }
    }
    // SAFETY: as above.
    if unsafe { etharp_request(netif, &ip) } == 0 {
        let count = if only_if_missing {
            &RETRIED
        } else {
            &REFRESHED
        };
        count.fetch_add(1, Ordering::Relaxed);
    }
}

// The context is the address itself, so nothing is allocated.
unsafe extern "C" fn refresh(ctx: *mut c_void) {
    // SAFETY: lwIP calls this in its tcpip thread.
    unsafe { request(ctx as usize as u32, false) }
}

unsafe extern "C" fn retry(ctx: *mut c_void) {
    // SAFETY: lwIP calls this in its tcpip thread.
    unsafe { request(ctx as usize as u32, true) }
}

/// Call for every received datagram.
pub fn on_datagram(keeper: &mut Keeper, now_ms: u64, from: SocketAddr, data: &[u8]) {
    // A full frame of type IAX (6), subclass NEW (1).
    let new = data.len() >= 12 && data[0] & 0x80 != 0 && data[10] == 6 && data[11] == 1;
    if let (true, SocketAddr::V4(v4)) = (new, from) {
        if on_lan(*v4.ip()) {
            keeper.on_new(now_ms, *v4.ip());
        }
    }
}

/// Call every tick: sends what is due.
pub fn poll(keeper: &mut Keeper, now_ms: u64) {
    while let Some(ask) = keeper.poll(now_ms) {
        let ctx = u32::from_ne_bytes(ask.ip.octets()) as usize as *mut c_void;
        let f = if ask.only_if_missing { retry } else { refresh };
        // SAFETY: a plain function and a context that is never dereferenced.
        unsafe { tcpip_try_callback(f, ctx) };
    }
}

/// For the status line.
pub fn status() -> String {
    format!(
        "LAN callers' addresses: renewed {}, asked again {}",
        REFRESHED.load(Ordering::Relaxed),
        RETRIED.load(Ordering::Relaxed),
    )
}
