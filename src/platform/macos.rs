//! macOS Wi-Fi via CoreWLAN, plus unprivileged ICMP via a datagram socket.
//!
//! NOTE: this file has not been compiled - it was written on a Windows machine
//! with no macOS toolchain available. The shape is right and the APIs are the
//! documented ones, but expect to fix small signature mismatches on first build.
//! Anything that does not compile here is a naming detail, not a design problem.
//!
//! What macOS can and cannot do, relative to Windows:
//!   * CoreWLAN gives RSSI *and* a noise floor, so we can show true SNR - Windows
//!     cannot do this.
//!   * There is no public API for 802.11 retry / ACK-failure counters. Those
//!     require monitor mode, which needs elevated privileges and disassociates
//!     the interface. So `counters` stays None and the UI drops those panels.

use std::io;
use std::mem::MaybeUninit;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Instant;

use objc2_core_wlan::{CWInterface, CWWiFiClient};
use socket2::{Domain, Protocol, Socket, Type};

use super::{Pinger, WifiSnapshot, WifiSource};

pub struct MacWifi {
    interface: objc2::rc::Retained<CWInterface>,
}

unsafe impl Send for MacWifi {}

impl WifiSource for MacWifi {
    fn snapshot(&mut self) -> Result<WifiSnapshot, String> {
        let mut snap = WifiSnapshot::default();

        unsafe {
            if let Some(ssid) = self.interface.ssid() {
                snap.ssid = ssid.to_string();
                snap.connected = !snap.ssid.is_empty();
            }

            let rssi = self.interface.rssiValue() as i32;
            let noise = self.interface.noiseMeasurement() as i32;
            if rssi != 0 {
                snap.rssi_dbm = Some(rssi);
                // Map RSSI onto the same 0-100 scale Windows reports, so both
                // platforms drive the same widget. -50 dBm or better = 100%,
                // -100 dBm = 0%.
                let pct = ((rssi as f64 + 100.0) * 2.0).clamp(0.0, 100.0);
                snap.signal_pct = pct as u32;
            }
            if noise != 0 {
                snap.noise_dbm = Some(noise);
            }

            let tx = self.interface.transmitRate();
            snap.tx_mbps = tx;
            snap.rx_mbps = tx; // CoreWLAN exposes only one rate

            if let Some(ch) = self.interface.wlanChannel() {
                snap.channel = ch.channelNumber() as u32;
            }
        }

        // No PHY counters on this platform - see module docs.
        snap.counters = None;
        Ok(snap)
    }
}

pub fn open() -> Result<Box<dyn WifiSource + Send>, String> {
    unsafe {
        let client = CWWiFiClient::sharedWiFiClient();
        match client.interface() {
            Some(interface) => Ok(Box::new(MacWifi { interface })),
            None => Err("no Wi-Fi interface found".into()),
        }
    }
}

// ----------------------------------------------------------------- ICMP ----

pub struct MacPinger {
    socket: Socket,
    dest: SocketAddr,
    seq: u16,
}

unsafe impl Send for MacPinger {}

/// Standard one's-complement checksum over the ICMP message.
fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        sum += u16::from_be_bytes([data[i], data[i + 1]]) as u32;
        i += 2;
    }
    if i < data.len() {
        sum += (data[i] as u32) << 8;
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

impl Pinger for MacPinger {
    fn ping(&mut self, timeout_ms: u32) -> Option<f64> {
        self.seq = self.seq.wrapping_add(1);

        let mut pkt = vec![0u8; 16];
        pkt[0] = 8; // echo request
        pkt[1] = 0; // code
        // checksum at [2..4], filled below
        pkt[4..6].copy_from_slice(&0u16.to_be_bytes()); // kernel rewrites the id
        pkt[6..8].copy_from_slice(&self.seq.to_be_bytes());
        for (i, b) in pkt[8..].iter_mut().enumerate() {
            *b = i as u8;
        }
        let ck = checksum(&pkt);
        pkt[2..4].copy_from_slice(&ck.to_be_bytes());

        self.socket
            .set_read_timeout(Some(std::time::Duration::from_millis(timeout_ms as u64)))
            .ok()?;

        let start = Instant::now();
        self.socket.send_to(&pkt, &self.dest.into()).ok()?;

        let mut buf = [MaybeUninit::<u8>::uninit(); 256];
        loop {
            let n = self.socket.recv(&mut buf).ok()?;
            if n == 0 {
                return None;
            }
            let recvd: &[u8] = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, n) };

            // Depending on the OS build, a datagram ICMP socket may or may not
            // hand back the leading IP header. Detect and skip it rather than
            // assuming either way.
            let icmp = if !recvd.is_empty() && (recvd[0] >> 4) == 4 {
                let ihl = ((recvd[0] & 0x0F) as usize) * 4;
                if recvd.len() <= ihl {
                    continue;
                }
                &recvd[ihl..]
            } else {
                recvd
            };

            // Type 0 = echo reply. Match on sequence so we cannot be fooled by a
            // stale reply from an earlier, timed-out probe.
            if icmp.len() >= 8 && icmp[0] == 0 {
                let seq = u16::from_be_bytes([icmp[6], icmp[7]]);
                if seq == self.seq {
                    return Some(start.elapsed().as_secs_f64() * 1000.0);
                }
            }

            if start.elapsed().as_millis() as u32 >= timeout_ms {
                return None;
            }
        }
    }
}

pub fn open_pinger(target: [u8; 4]) -> Result<Box<dyn Pinger + Send>, String> {
    // macOS permits SOCK_DGRAM + IPPROTO_ICMP without root, unlike raw sockets.
    let socket = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::ICMPV4))
        .map_err(|e: io::Error| format!("icmp socket: {e}"))?;
    let dest = SocketAddr::V4(SocketAddrV4::new(
        Ipv4Addr::new(target[0], target[1], target[2], target[3]),
        0,
    ));
    Ok(Box::new(MacPinger {
        socket,
        dest,
        seq: 0,
    }))
}

pub fn default_gateway() -> Option<[u8; 4]> {
    // `route -n get default` is the stable, dependency-free way to ask.
    let out = std::process::Command::new("/sbin/route")
        .args(["-n", "get", "default"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("gateway:") {
            let ip: Ipv4Addr = rest.trim().parse().ok()?;
            return Some(ip.octets());
        }
    }
    None
}
