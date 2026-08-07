//! Windows Wi-Fi + ICMP via direct FFI.
//!
//! Struct offsets below were verified against a live Intel AX201 (driver
//! 23.150.0.4) before this file was written - the probe confirmed the driver
//! actually populates RetryCount / MultipleRetryCount / ACKFailureCount, which
//! many drivers leave at zero.
//!
//! We read the WLAN_STATISTICS blob by byte offset rather than declaring the
//! full nested struct tree. It is a stable documented layout, and the offsets
//! are far easier to audit than three levels of #[repr(C)] definitions.

use std::ffi::c_void;
use std::ptr;

use super::{PhyCounters, Pinger, WifiSnapshot, WifiSource};

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

type Handle = *mut c_void;

#[link(name = "wlanapi")]
unsafe extern "system" {
    fn WlanOpenHandle(
        client_version: u32,
        reserved: *mut c_void,
        negotiated_version: *mut u32,
        client_handle: *mut Handle,
    ) -> u32;

    fn WlanEnumInterfaces(
        client_handle: Handle,
        reserved: *mut c_void,
        interface_list: *mut *mut c_void,
    ) -> u32;

    fn WlanQueryInterface(
        client_handle: Handle,
        interface_guid: *const Guid,
        op_code: u32,
        reserved: *mut c_void,
        data_size: *mut u32,
        data: *mut *mut c_void,
        opcode_value_type: *mut c_void,
    ) -> u32;

    fn WlanFreeMemory(memory: *mut c_void);
    fn WlanCloseHandle(client_handle: Handle, reserved: *mut c_void) -> u32;
}

#[link(name = "iphlpapi")]
unsafe extern "system" {
    fn IcmpCreateFile() -> Handle;
    fn IcmpCloseHandle(handle: Handle) -> i32;
    fn IcmpSendEcho(
        handle: Handle,
        destination: u32,
        request_data: *const c_void,
        request_size: u16,
        request_options: *const c_void,
        reply_buffer: *mut c_void,
        reply_size: u32,
        timeout: u32,
    ) -> u32;

    fn GetBestRoute(dest: u32, source: u32, best_route: *mut c_void) -> u32;
}

const OPCODE_CURRENT_CONNECTION: u32 = 7;
const OPCODE_CHANNEL_NUMBER: u32 = 8;
const OPCODE_STATISTICS: u32 = 0x1000_0101;
const OPCODE_RSSI: u32 = 0x1000_0102;

// --- WLAN_STATISTICS offsets -------------------------------------------------
// ullFourWayHandshakeFailures 0 | ullTKIPCounterMeasuresInvoked 8 | ullReserved 16
// MacUcastCounters 24 (96 bytes) | MacMcastCounters 120 (96 bytes)
// dwNumberOfPhys 216 (+4 pad) | PhyCounters[] 224, 144 bytes each (18 x u64)
const STATS_NUM_PHYS_OFF: usize = 216;
const STATS_PHY_BASE: usize = 224;
const PHY_STRUCT_LEN: usize = 144;

// Field indices within WLAN_PHY_FRAME_STATISTICS.
const PHY_TX_FRAMES: usize = 0;
const PHY_RETRY: usize = 3;
const PHY_MULTIPLE_RETRY: usize = 4;
const PHY_RTS_FAILURE: usize = 8;
const PHY_ACK_FAILURE: usize = 9;
const PHY_RX_FRAMES: usize = 10;
const PHY_FCS_ERROR: usize = 17;

// --- WLAN_CONNECTION_ATTRIBUTES offsets --------------------------------------
// isState 0 | wlanConnectionMode 4 | strProfileName[256] 8 (512 bytes)
// wlanAssociationAttributes 520
const CONN_ASSOC_OFF: usize = 520;
// Within WLAN_ASSOCIATION_ATTRIBUTES:
// dot11Ssid.uSSIDLength 0 | ucSSID[32] 4 | dot11BssType 36 | dot11Bssid[6] 40
// (2 pad) | dot11PhyType 48 | uDot11PhyIndex 52 | wlanSignalQuality 56
// ulRxRate 60 | ulTxRate 64
const ASSOC_SSID_LEN: usize = 0;
const ASSOC_SSID: usize = 4;
const ASSOC_SIGNAL_QUALITY: usize = 56;
const ASSOC_RX_RATE: usize = 60;
const ASSOC_TX_RATE: usize = 64;

/// Read a `u64` at `byte_off` from a buffer, without assuming alignment.
unsafe fn read_u64(base: *const u8, byte_off: usize) -> u64 {
    unsafe { ptr::read_unaligned(base.add(byte_off) as *const u64) }
}

unsafe fn read_u32(base: *const u8, byte_off: usize) -> u32 {
    unsafe { ptr::read_unaligned(base.add(byte_off) as *const u32) }
}

pub struct WindowsWifi {
    handle: Handle,
    guid: Guid,
}

// The WLAN client handle is just an opaque kernel handle; it is safe to use from
// whichever thread owns this struct.
unsafe impl Send for WindowsWifi {}

impl WindowsWifi {
    /// Query one opcode. Returns the raw blob plus its length, already copied
    /// out so the caller does not have to think about WlanFreeMemory.
    fn query(&self, opcode: u32) -> Result<Vec<u8>, String> {
        let mut size: u32 = 0;
        let mut data: *mut c_void = ptr::null_mut();
        let rc = unsafe {
            WlanQueryInterface(
                self.handle,
                &self.guid,
                opcode,
                ptr::null_mut(),
                &mut size,
                &mut data,
                ptr::null_mut(),
            )
        };
        if rc != 0 || data.is_null() {
            return Err(format!("WlanQueryInterface(0x{opcode:x}) failed: {rc}"));
        }
        let out = unsafe { std::slice::from_raw_parts(data as *const u8, size as usize).to_vec() };
        unsafe { WlanFreeMemory(data) };
        Ok(out)
    }
}

impl Drop for WindowsWifi {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { WlanCloseHandle(self.handle, ptr::null_mut()) };
        }
    }
}

impl WifiSource for WindowsWifi {
    fn snapshot(&mut self) -> Result<WifiSnapshot, String> {
        let mut snap = WifiSnapshot::default();

        // Association state: SSID, signal quality, negotiated rates.
        // This fails when the interface is not connected, which is not an error.
        if let Ok(conn) = self.query(OPCODE_CURRENT_CONNECTION) {
            if conn.len() >= CONN_ASSOC_OFF + 68 {
                let base = conn.as_ptr();
                let a = CONN_ASSOC_OFF;
                let ssid_len = unsafe { read_u32(base, a + ASSOC_SSID_LEN) } as usize;
                let ssid_len = ssid_len.min(32);
                let ssid_bytes = &conn[a + ASSOC_SSID..a + ASSOC_SSID + ssid_len];
                snap.ssid = String::from_utf8_lossy(ssid_bytes).trim().to_string();
                snap.signal_pct = unsafe { read_u32(base, a + ASSOC_SIGNAL_QUALITY) };
                // ulRxRate / ulTxRate are in kbps.
                snap.rx_mbps = unsafe { read_u32(base, a + ASSOC_RX_RATE) } as f64 / 1000.0;
                snap.tx_mbps = unsafe { read_u32(base, a + ASSOC_TX_RATE) } as f64 / 1000.0;
                snap.connected = !snap.ssid.is_empty();
            }
        }

        if let Ok(ch) = self.query(OPCODE_CHANNEL_NUMBER) {
            if ch.len() >= 4 {
                snap.channel = unsafe { read_u32(ch.as_ptr(), 0) };
            }
        }

        // RSSI is optional - plenty of drivers decline this opcode, and some
        // return a success code with a value that is plainly not dBm (the Intel
        // AX201 hands back a small positive integer). Real RSSI is negative and
        // roughly -100..-20, so anything outside that is discarded rather than
        // displayed as a confident wrong number.
        if let Ok(rssi) = self.query(OPCODE_RSSI) {
            if rssi.len() >= 4 {
                let v = unsafe { ptr::read_unaligned(rssi.as_ptr() as *const i32) };
                if (-100..=-20).contains(&v) {
                    snap.rssi_dbm = Some(v);
                }
            }
        }

        // The contention counters - the reason this tool exists.
        let stats = self.query(OPCODE_STATISTICS)?;
        if stats.len() >= STATS_PHY_BASE + PHY_STRUCT_LEN {
            let base = stats.as_ptr();
            let n_phys = unsafe { read_u32(base, STATS_NUM_PHYS_OFF) };
            if n_phys >= 1 {
                let f = |idx: usize| unsafe { read_u64(base, STATS_PHY_BASE + idx * 8) };
                snap.counters = Some(PhyCounters {
                    tx_frames: f(PHY_TX_FRAMES),
                    retries: f(PHY_RETRY),
                    multiple_retries: f(PHY_MULTIPLE_RETRY),
                    ack_failures: f(PHY_ACK_FAILURE),
                    rts_failures: f(PHY_RTS_FAILURE),
                    rx_frames: f(PHY_RX_FRAMES),
                    fcs_errors: f(PHY_FCS_ERROR),
                });
            }
        }

        Ok(snap)
    }
}

pub fn open() -> Result<Box<dyn WifiSource + Send>, String> {
    let mut negotiated: u32 = 0;
    let mut handle: Handle = ptr::null_mut();
    let rc = unsafe { WlanOpenHandle(2, ptr::null_mut(), &mut negotiated, &mut handle) };
    if rc != 0 {
        return Err(format!("WlanOpenHandle failed: {rc}"));
    }

    let mut list: *mut c_void = ptr::null_mut();
    let rc = unsafe { WlanEnumInterfaces(handle, ptr::null_mut(), &mut list) };
    if rc != 0 || list.is_null() {
        unsafe { WlanCloseHandle(handle, ptr::null_mut()) };
        return Err(format!("WlanEnumInterfaces failed: {rc}"));
    }

    // WLAN_INTERFACE_INFO_LIST: dwNumberOfItems 0, dwIndex 4, entries at 8.
    // WLAN_INTERFACE_INFO: GUID(16) + strInterfaceDescription[256] (512) + state(4).
    let count = unsafe { ptr::read_unaligned(list as *const u32) };
    if count == 0 {
        unsafe {
            WlanFreeMemory(list);
            WlanCloseHandle(handle, ptr::null_mut());
        }
        return Err("no wireless interfaces present".into());
    }
    let guid = unsafe { ptr::read_unaligned((list as *const u8).add(8) as *const Guid) };
    unsafe { WlanFreeMemory(list) };

    Ok(Box::new(WindowsWifi { handle, guid }))
}

// ----------------------------------------------------------------- ICMP ----

pub struct WindowsPinger {
    handle: Handle,
    dest: u32,
    reply: Vec<u8>,
    payload: [u8; 32],
}

unsafe impl Send for WindowsPinger {}

impl Drop for WindowsPinger {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { IcmpCloseHandle(self.handle) };
        }
    }
}

impl Pinger for WindowsPinger {
    fn ping(&mut self, timeout_ms: u32) -> Option<f64> {
        let n = unsafe {
            IcmpSendEcho(
                self.handle,
                self.dest,
                self.payload.as_ptr() as *const c_void,
                self.payload.len() as u16,
                ptr::null(),
                self.reply.as_mut_ptr() as *mut c_void,
                self.reply.len() as u32,
                timeout_ms,
            )
        };
        if n == 0 {
            return None;
        }
        // ICMP_ECHO_REPLY: Address 0, Status 4, RoundTripTime 8.
        let status = unsafe { read_u32(self.reply.as_ptr(), 4) };
        if status != 0 {
            return None; // non-zero IP_STATUS means it did not actually arrive
        }
        Some(unsafe { read_u32(self.reply.as_ptr(), 8) } as f64)
    }
}

pub fn open_pinger(target: [u8; 4]) -> Result<Box<dyn Pinger + Send>, String> {
    let handle = unsafe { IcmpCreateFile() };
    if handle.is_null() || handle as isize == -1 {
        return Err("IcmpCreateFile failed".into());
    }
    Ok(Box::new(WindowsPinger {
        handle,
        dest: u32::from_le_bytes(target),
        reply: vec![0u8; 256],
        payload: [b'n'; 32],
    }))
}

pub fn default_gateway() -> Option<[u8; 4]> {
    // Ask the routing table how it would reach a public address, then take the
    // next hop. MIB_IPFORWARDROW.dwForwardNextHop sits at offset 12.
    let mut row = [0u8; 128];
    let dest = u32::from_le_bytes([8, 8, 8, 8]);
    let rc = unsafe { GetBestRoute(dest, 0, row.as_mut_ptr() as *mut c_void) };
    if rc != 0 {
        return None;
    }
    let next_hop = unsafe { read_u32(row.as_ptr(), 12) };
    if next_hop == 0 {
        return None;
    }
    Some(next_hop.to_le_bytes())
}
