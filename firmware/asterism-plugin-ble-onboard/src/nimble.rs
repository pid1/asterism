//! The thin NimBLE layer: start and stop the stack, the GATT table, the
//! GAP event handler and the attribute callbacks. Every decision is made
//! by the state machine in `asterism-ble-onboard`; the callbacks only feed
//! it events and hand back its answers.
//!
//! Callbacks run on the NimBLE host task. They lock the shared state for
//! a moment and never call into NimBLE while holding it; the onboarding
//! thread likewise releases it before starting, stopping or notifying.

use core::ffi::{c_int, c_void};
use core::ptr;
use std::ffi::CString;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU32, AtomicU8, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::JoinHandle;

use asterism_platform_esp32::sys::{spawn, StackIn, ThreadSpec};
use esp_idf_svc::hal::cpu::Core;

use asterism_ble_onboard::machine::Passkey;
use asterism_ble_onboard::uuid;
use asterism_ble_onboard::Field;
use esp_idf_svc::sys::{self as sys, esp, EspError};
use log::{info, warn};

use crate::with_shared;

const INFO: usize = 1;
const SETTING: usize = 2;
const CONTROL: usize = 3;
const STATUS: usize = 4;

/// Advertising interval, 0.625 ms units: 200 to 250 ms. A phone finds the
/// board within a second or two, and the radio is busy for well under 1%
/// of the time.
const ADV_ITVL: (u16, u16) = (320, 400);
/// Connection interval asked for once connected, 1.25 ms units: 50 to
/// 100 ms. Few radio events per second for the few hundred bytes a
/// session moves, leaving the air to Wi-Fi's 20 ms audio.
const CONN_ITVL: (u16, u16) = (40, 80);
/// Supervision timeout, 10 ms units.
const SUPERVISION: u16 = 400;
/// HCI reason "remote user terminated connection".
const REASON_USER: u8 = 0x13;
/// Largest write accepted (an attribute value is at most 512 bytes).
const MAX_WRITE: usize = 514;

const fn uuid128(u: uuid::Uuid) -> sys::ble_uuid128_t {
    sys::ble_uuid128_t {
        u: sys::ble_uuid_t {
            type_: sys::BLE_UUID_TYPE_128 as u8,
        },
        value: u.le_bytes(),
    }
}

static SERVICE_UUID: sys::ble_uuid128_t = uuid128(uuid::SERVICE);
static INFO_UUID: sys::ble_uuid128_t = uuid128(uuid::INFO);
static SETTING_UUID: sys::ble_uuid128_t = uuid128(uuid::SETTING);
static CONTROL_UUID: sys::ble_uuid128_t = uuid128(uuid::CONTROL);
static STATUS_UUID: sys::ble_uuid128_t = uuid128(uuid::STATUS);

/// The Status value handle, filled in by NimBLE at registration.
static STATUS_HANDLE: AtomicU16 = AtomicU16::new(0);
static OWN_ADDR_TYPE: AtomicU8 = AtomicU8::new(0);
static RUNNING: AtomicBool = AtomicBool::new(false);
/// The host reached sync (on_sync ran) since the last start.
static SYNCED: AtomicBool = AtomicBool::new(false);

/// Whether the host has synced with the controller since the last start.
pub fn synced() -> bool {
    SYNCED.load(Ordering::Relaxed)
}
static PASSKEY_PAIRING: AtomicBool = AtomicBool::new(false);

struct Table(*const sys::ble_gatt_svc_def);
// SAFETY: the table is built once, leaked, and never changed afterwards;
// NimBLE only reads it.
unsafe impl Send for Table {}
// SAFETY: as above.
unsafe impl Sync for Table {}

static TABLE: OnceLock<Table> = OnceLock::new();
/// The NimBLE host thread while the stack is up.
static HOST: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);
/// Least free stack seen on the host thread, bytes.
static HOST_STACK_FREE: AtomicU32 = AtomicU32::new(u32::MAX);

/// Least free stack of the NimBLE host thread over its runs, bytes
/// (`u32::MAX` before the first run ended).
pub fn host_stack_free() -> u32 {
    HOST_STACK_FREE.load(Ordering::Relaxed)
}

/// ESP-IDF's NimBLE host task priority: configMAX_PRIORITIES (25) - 4.
const HOST_PRIORITY: u8 = 21;
static NAME: OnceLock<CString> = OnceLock::new();

fn chr(
    uuid: &'static sys::ble_uuid128_t,
    which: usize,
    flags: u32,
    handle: *mut u16,
) -> sys::ble_gatt_chr_def {
    sys::ble_gatt_chr_def {
        uuid: &uuid.u,
        access_cb: Some(access),
        arg: which as *mut c_void,
        flags,
        val_handle: handle,
        ..Default::default()
    }
}

/// The service: Info readable by anyone in range; Setting, Control and
/// Status only over an encrypted link, and on passkey boards an
/// authenticated one (MITM-protected).
fn table(passkey: bool) -> *const sys::ble_gatt_svc_def {
    TABLE
        .get_or_init(|| {
            let auth = |enc: u32, authen: u32| enc | if passkey { authen } else { 0 };
            let read = auth(
                sys::BLE_GATT_CHR_F_READ_ENC,
                sys::BLE_GATT_CHR_F_READ_AUTHEN,
            );
            let write = auth(
                sys::BLE_GATT_CHR_F_WRITE_ENC,
                sys::BLE_GATT_CHR_F_WRITE_AUTHEN,
            );
            let chrs: &'static mut [sys::ble_gatt_chr_def; 5] = Box::leak(Box::new([
                chr(&INFO_UUID, INFO, sys::BLE_GATT_CHR_F_READ, ptr::null_mut()),
                chr(
                    &SETTING_UUID,
                    SETTING,
                    sys::BLE_GATT_CHR_F_WRITE | write,
                    ptr::null_mut(),
                ),
                chr(
                    &CONTROL_UUID,
                    CONTROL,
                    sys::BLE_GATT_CHR_F_WRITE | write,
                    ptr::null_mut(),
                ),
                chr(
                    &STATUS_UUID,
                    STATUS,
                    sys::BLE_GATT_CHR_F_READ | read | sys::BLE_GATT_CHR_F_NOTIFY,
                    STATUS_HANDLE.as_ptr(),
                ),
                sys::ble_gatt_chr_def::default(),
            ]));
            let svcs: &'static mut [sys::ble_gatt_svc_def; 2] = Box::leak(Box::new([
                sys::ble_gatt_svc_def {
                    type_: sys::BLE_GATT_SVC_TYPE_PRIMARY as u8,
                    uuid: &SERVICE_UUID.u,
                    includes: ptr::null_mut(),
                    characteristics: chrs.as_ptr(),
                },
                sys::ble_gatt_svc_def::default(),
            ]));
            Table(svcs.as_ptr())
        })
        .0
}

/// "Asterism-" and the last two bytes of the Bluetooth address, so two
/// boards in one room can be told apart.
fn name() -> &'static CString {
    NAME.get_or_init(|| {
        let mut mac = [0u8; 6];
        // SAFETY: esp_read_mac writes 6 bytes for a Bluetooth MAC.
        unsafe { sys::esp_read_mac(mac.as_mut_ptr(), sys::esp_mac_type_t_ESP_MAC_BT) };
        CString::new(format!("Asterism-{:02X}{:02X}", mac[4], mac[5])).unwrap_or_default()
    })
}

/// [`name`] as text.
pub fn advertised_name() -> String {
    name().to_str().unwrap_or("Asterism").to_string()
}

/// Whether the stack is up.
pub fn running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// Initialises the controller and host and starts advertising (from the
/// sync callback).
pub fn start(passkey: bool) -> Result<(), EspError> {
    if running() {
        return Ok(());
    }
    PASSKEY_PAIRING.store(passkey, Ordering::Relaxed);
    SYNCED.store(false, Ordering::Relaxed);
    let svcs = table(passkey);
    // SAFETY: called from one thread (the onboarding thread) while the
    // stack is down; ble_hs_cfg is NimBLE's global configuration, set
    // before the host task starts; the service table is 'static.
    unsafe {
        // The controller logs the board's full Bluetooth address at INFO
        // ("Bluetooth MAC: …", tag BLE_INIT); keep that tag to warnings.
        // Our own line names only the advertised suffix.
        sys::esp_log_level_set(c"BLE_INIT".as_ptr(), sys::esp_log_level_t_ESP_LOG_WARN);
        // Controller init and enable, then the host (nimble_port_init does
        // all three in ESP-IDF v5.5).
        let rc = sys::nimble_port_init();
        if rc != sys::ESP_OK {
            warn!("onboard: nimble_port_init (controller and host) failed: rc {rc}");
            return esp!(rc);
        }
        info!("onboard: nimble_port_init: controller enabled, host initialised");
        let cfg = &mut *ptr::addr_of_mut!(sys::ble_hs_cfg);
        cfg.sync_cb = Some(on_sync);
        cfg.reset_cb = Some(on_reset);
        cfg.sm_io_cap = if passkey {
            sys::BLE_HS_IO_DISPLAY_ONLY
        } else {
            sys::BLE_HS_IO_NO_INPUT_OUTPUT
        } as u8;
        cfg.set_sm_bonding(0);
        cfg.set_sm_mitm(u32::from(passkey));
        cfg.set_sm_sc(1);
        cfg.sm_our_key_dist = 0;
        cfg.sm_their_key_dist = 0;
        sys::ble_svc_gap_init();
        sys::ble_svc_gatt_init();
        let rc = sys::ble_gatts_count_cfg(svcs);
        let rc = if rc == 0 {
            sys::ble_gatts_add_svcs(svcs)
        } else {
            rc
        };
        if rc != 0 {
            warn!("onboard: GATT table refused (count_cfg/add_svcs rc {rc})");
            let _ = sys::nimble_port_deinit();
            return esp!(sys::ESP_FAIL);
        }
        let rc = sys::ble_svc_gap_device_name_set(name().as_ptr());
        info!("onboard: Bluetooth initialised; GATT table registered; name set (rc {rc})");
    }
    // Up from here on, BEFORE the host thread exists: the host runs at
    // priority 21 and can reach sync (and call on_sync, which advertises
    // only while up) before this lower-priority thread runs again. Setting
    // this afterwards let on_sync find the stack "down" and skip
    // advertising without a word.
    RUNNING.store(true, Ordering::Relaxed);
    // The host task, with its stack in PSRAM rather than the internal RAM
    // nimble_port_freertos_init would take (4 KiB). Same core and priority
    // as ESP-IDF's own (core 0, configMAX_PRIORITIES - 4). It never touches
    // flash: no bonds or CCCDs are stored.
    let host = spawn(
        ThreadSpec {
            name: c"nimble_host",
            core: Core::Core0,
            priority: HOST_PRIORITY,
            // ESP-IDF's 4 KiB for the C stack, plus the Rust thread's own
            // frames; PSRAM is plentiful.
            stack: 6 * 1024,
            stack_in: StackIn::Psram,
        },
        // SAFETY: the host loop NimBLE expects; it returns once
        // nimble_port_stop has been processed.
        || {
            unsafe { sys::nimble_port_run() };
            HOST_STACK_FREE.fetch_min(crate::stack_free(), Ordering::Relaxed);
        },
    );
    match host {
        Ok(h) => *HOST.lock().unwrap_or_else(|e| e.into_inner()) = Some(h),
        Err(e) => {
            RUNNING.store(false, Ordering::Relaxed);
            warn!("onboard: NimBLE host thread did not start: {e:#}");
            // SAFETY: the host never ran; undo nimble_port_init.
            let _ = unsafe { sys::nimble_port_deinit() };
            return esp!(sys::ESP_FAIL);
        }
    }
    info!("onboard: NimBLE host thread started; waiting for host sync");
    Ok(())
}

/// Stops advertising, drops the connection, stops the host and
/// de-initialises host and controller, which frees their heap.
pub fn stop() {
    if !running() {
        return;
    }
    // SAFETY: the stack is up; nimble_port_stop waits for the host task to
    // leave nimble_port_run, after which deinit is allowed.
    unsafe {
        sys::ble_gap_adv_stop();
        let rc = sys::nimble_port_stop();
        if rc == 0 {
            // nimble_port_run has returned; let the thread end and free
            // its stack before the controller goes.
            if let Some(h) = HOST.lock().unwrap_or_else(|e| e.into_inner()).take() {
                let _ = h.join();
            }
            if let Err(e) = esp!(sys::nimble_port_deinit()) {
                warn!("onboard: Bluetooth de-init failed: {e}");
            }
        } else {
            warn!("onboard: Bluetooth stop failed ({rc})");
        }
    }
    RUNNING.store(false, Ordering::Relaxed);
}

unsafe extern "C" fn on_sync() {
    // SAFETY: plain NimBLE calls on the host task once the host is in
    // sync with the controller.
    unsafe {
        let rc = sys::ble_hs_util_ensure_addr(0);
        let mut t = 0u8;
        let rc2 = sys::ble_hs_id_infer_auto(0, &mut t);
        if rc2 == 0 {
            OWN_ADDR_TYPE.store(t, Ordering::Relaxed);
        }
        SYNCED.store(true, Ordering::Relaxed);
        // The address type only (0 public, 1 random), never the address.
        if rc == 0 && rc2 == 0 {
            info!("onboard: host in sync with the controller (address type {t})");
        } else {
            warn!("onboard: host in sync, but no usable address (ensure_addr rc {rc}, infer_auto rc {rc2})");
        }
    }
    advertise();
}

unsafe extern "C" fn on_reset(reason: c_int) {
    warn!("onboard: Bluetooth host reset ({reason})");
}

/// Starts connectable advertising: flags and the service UUID, the name
/// in the scan response.
pub fn advertise() {
    if !running() {
        warn!("onboard: not advertising: Bluetooth is not up");
        return;
    }
    // SAFETY: the structures live across the calls, which copy them; the
    // UUID and name are 'static.
    unsafe {
        if sys::ble_gap_adv_active() != 0 {
            info!("onboard: already advertising");
            return;
        }
        let mut f = sys::ble_hs_adv_fields {
            flags: (sys::BLE_HS_ADV_F_DISC_GEN | sys::BLE_HS_ADV_F_BREDR_UNSUP) as u8,
            uuids128: &SERVICE_UUID,
            num_uuids128: 1,
            ..Default::default()
        };
        f.set_uuids128_is_complete(1);
        let rc = sys::ble_gap_adv_set_fields(&f);
        let n = name().as_bytes();
        let mut r = sys::ble_hs_adv_fields {
            name: n.as_ptr(),
            name_len: n.len() as u8,
            ..Default::default()
        };
        r.set_name_is_complete(1);
        let rc2 = sys::ble_gap_adv_rsp_set_fields(&r);
        let p = sys::ble_gap_adv_params {
            conn_mode: sys::BLE_GAP_CONN_MODE_UND as u8,
            disc_mode: sys::BLE_GAP_DISC_MODE_GEN as u8,
            itvl_min: ADV_ITVL.0,
            itvl_max: ADV_ITVL.1,
            ..Default::default()
        };
        let rc3 = sys::ble_gap_adv_start(
            OWN_ADDR_TYPE.load(Ordering::Relaxed),
            ptr::null(),
            i32::MAX, // BLE_HS_FOREVER
            &p,
            Some(gap_event),
            ptr::null_mut(),
        );
        if rc != 0 || rc2 != 0 || rc3 != 0 {
            warn!(
                "onboard: advertising failed: adv_set_fields rc {rc}, adv_rsp_set_fields rc {rc2}, adv_start rc {rc3}"
            );
        } else {
            info!(
                "onboard: advertising as {}",
                name().to_str().unwrap_or("Asterism")
            );
        }
    }
}

/// Ends a connection.
pub fn disconnect(conn: u16) {
    if running() {
        // SAFETY: plain NimBLE call; an unknown handle is an error code.
        unsafe { sys::ble_gap_terminate(conn, REASON_USER) };
    }
}

/// Sends a Status notification.
pub fn notify(conn: u16, value: &[u8]) {
    let handle = STATUS_HANDLE.load(Ordering::Relaxed);
    if !running() || handle == 0 {
        return;
    }
    // SAFETY: the mbuf is handed to NimBLE, which frees it.
    unsafe {
        let om = sys::ble_hs_mbuf_from_flat(value.as_ptr().cast(), value.len() as u16);
        if !om.is_null() {
            sys::ble_gatts_notify_custom(conn, handle, om);
        }
    }
}

fn security(conn: u16) -> (bool, bool) {
    let mut d = sys::ble_gap_conn_desc::default();
    // SAFETY: fills `d` for a known connection.
    if unsafe { sys::ble_gap_conn_find(conn, &mut d) } != 0 {
        return (false, false);
    }
    (
        d.sec_state.encrypted() != 0,
        d.sec_state.authenticated() != 0,
    )
}

unsafe extern "C" fn gap_event(event: *mut sys::ble_gap_event, _: *mut c_void) -> c_int {
    // SAFETY: NimBLE passes a valid event; the union member read matches
    // its type.
    let ev = unsafe { &mut *event };
    match ev.type_ as u32 {
        sys::BLE_GAP_EVENT_CONNECT => {
            // SAFETY: CONNECT event.
            let c = unsafe { ev.__bindgen_anon_1.connect };
            if c.status != 0 {
                advertise();
                return 0;
            }
            info!("onboard: client connected");
            with_shared(|s| s.connected(c.conn_handle));
            let p = sys::ble_gap_upd_params {
                itvl_min: CONN_ITVL.0,
                itvl_max: CONN_ITVL.1,
                latency: 0,
                supervision_timeout: SUPERVISION,
                min_ce_len: 0,
                max_ce_len: 0,
            };
            // SAFETY: plain NimBLE calls for this connection.
            unsafe {
                // No pairing request from here: the client pairs when it
                // first touches a protected characteristic (insufficient
                // authentication), so reading Info alone shows no passkey
                // and does not hold the link for the pairing timeout.
                sys::ble_gap_update_params(c.conn_handle, &p);
            }
        }
        sys::BLE_GAP_EVENT_DISCONNECT => {
            // SAFETY: DISCONNECT event.
            let d = unsafe { ev.__bindgen_anon_1.disconnect };
            info!("onboard: client disconnected (reason {})", d.reason);
            with_shared(|s| s.disconnected(d.conn.conn_handle));
        }
        sys::BLE_GAP_EVENT_ENC_CHANGE => {
            // SAFETY: ENC_CHANGE event.
            let e = unsafe { ev.__bindgen_anon_1.enc_change };
            let (enc, auth) = if e.status == 0 {
                security(e.conn_handle)
            } else {
                (false, false)
            };
            if enc {
                info!(
                    "onboard: paired (LE Secure Connections, {})",
                    if auth { "passkey" } else { "no passkey" }
                );
            } else {
                warn!("onboard: pairing failed ({})", e.status);
            }
            with_shared(|s| s.machine.security_changed(e.conn_handle, enc, auth));
        }
        sys::BLE_GAP_EVENT_PASSKEY_ACTION => {
            // SAFETY: PASSKEY_ACTION event.
            let p = unsafe { ev.__bindgen_anon_1.passkey };
            if u32::from(p.params.action) == sys::BLE_SM_IOACT_DISP
                && PASSKEY_PAIRING.load(Ordering::Relaxed)
            {
                // A fresh passkey for every pairing, from the hardware RNG
                // (true random while the radio is on).
                // SAFETY: plain query.
                let pk = Passkey::from_random(unsafe { sys::esp_random() });
                let mut io = sys::ble_sm_io {
                    action: p.params.action,
                    __bindgen_anon_1: sys::ble_sm_io__bindgen_ty_1 {
                        passkey: pk.value(),
                    },
                };
                // SAFETY: answers this connection's pending passkey action.
                unsafe { sys::ble_sm_inject_io(p.conn_handle, &mut io) };
                info!("onboard: passkey shown on the display");
                with_shared(|s| s.machine.passkey(p.conn_handle, pk));
            }
        }
        sys::BLE_GAP_EVENT_SUBSCRIBE => {
            // SAFETY: SUBSCRIBE event.
            let sub = unsafe { ev.__bindgen_anon_1.subscribe };
            if sub.attr_handle == STATUS_HANDLE.load(Ordering::Relaxed) {
                with_shared(|s| s.subscribed = sub.cur_notify() != 0);
            }
        }
        sys::BLE_GAP_EVENT_REPEAT_PAIRING => {
            // No bonds are kept; a peer that remembers one may pair again.
            return sys::BLE_GAP_REPEAT_PAIRING_RETRY as c_int;
        }
        _ => {}
    }
    0
}

fn append(om: *mut sys::os_mbuf, data: &[u8]) -> c_int {
    // SAFETY: appends to the response mbuf NimBLE handed us.
    let rc = unsafe { sys::os_mbuf_append(om, data.as_ptr().cast(), data.len() as u16) };
    if rc == 0 {
        0
    } else {
        sys::BLE_ATT_ERR_INSUFFICIENT_RES as c_int
    }
}

unsafe extern "C" fn access(
    conn: u16,
    _attr: u16,
    ctxt: *mut sys::ble_gatt_access_ctxt,
    arg: *mut c_void,
) -> c_int {
    // SAFETY: NimBLE passes a valid context for the duration of the call.
    let ctxt = unsafe { &mut *ctxt };
    let which = arg as usize;
    match u32::from(ctxt.op) {
        sys::BLE_GATT_ACCESS_OP_READ_CHR => {
            let data = with_shared(|s| match which {
                INFO => s.info(),
                STATUS => s.status(conn),
                _ => Vec::new(),
            })
            .unwrap_or_default();
            append(ctxt.om, &data)
        }
        sys::BLE_GATT_ACCESS_OP_WRITE_CHR => {
            let mut buf = [0u8; MAX_WRITE];
            // SAFETY: reads the mbuf chain NimBLE handed us.
            let len = unsafe { sys::os_mbuf_len(ctxt.om) } as usize;
            if len > buf.len() {
                return sys::BLE_ATT_ERR_INVALID_ATTR_VALUE_LEN as c_int;
            }
            let mut got = 0u16;
            // SAFETY: copies at most buf.len() bytes into buf.
            unsafe {
                sys::ble_hs_mbuf_to_flat(
                    ctxt.om,
                    buf.as_mut_ptr().cast(),
                    buf.len() as u16,
                    &mut got,
                )
            };
            let data = &buf[..usize::from(got)];
            let result = with_shared(|s| match which {
                SETTING => s.machine.write_setting(conn, data),
                CONTROL => s.machine.control(conn, data),
                _ => Err(sys::BLE_ATT_ERR_UNLIKELY as u8),
            })
            .unwrap_or(Err(sys::BLE_ATT_ERR_UNLIKELY as u8));
            if result.is_ok() {
                match which {
                    SETTING => info!(
                        "onboard: staged {}",
                        data.first()
                            .and_then(|id| Field::from_id(*id))
                            .map_or("?", Field::name)
                    ),
                    _ => info!(
                        "onboard: control command {}",
                        data.first().copied().unwrap_or(0)
                    ),
                }
            }
            // The write may have held a secret.
            for b in buf.iter_mut() {
                // SAFETY: a valid, aligned byte of `buf`.
                unsafe { ptr::write_volatile(b, 0) };
            }
            match result {
                Ok(()) => 0,
                Err(code) => c_int::from(code),
            }
        }
        _ => sys::BLE_ATT_ERR_UNLIKELY as c_int,
    }
}
