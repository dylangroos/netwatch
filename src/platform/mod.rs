//! Platform abstraction over what each OS will tell us about the Wi-Fi link.
//!
//! The two platforms genuinely differ in what they expose, and the UI is honest
//! about that rather than pretending to a common denominator:
//!
//!   * Windows exposes 802.11 PHY frame counters (retries, ACK failures, FCS
//!     errors) through the Native Wifi API. These are *direct* measurements of
//!     contention: a retry means we transmitted and did not get acknowledged.
//!   * macOS exposes no such counters through any public API, but does report a
//!     noise floor, which Windows does not - so it can show true SNR instead.
//!
//! Fields that a platform cannot supply are `None`, and the UI omits those panels.

#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub use windows as imp;

#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub use macos as imp;

#[cfg(not(any(windows, target_os = "macos")))]
pub mod unsupported;
#[cfg(not(any(windows, target_os = "macos")))]
pub use unsupported as imp;

/// Raw 802.11 PHY frame counters. Monotonic since driver load; the sampler
/// differentiates them. Windows only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PhyCounters {
    pub tx_frames: u64,
    pub retries: u64,
    pub multiple_retries: u64,
    pub ack_failures: u64,
    pub rts_failures: u64,
    pub rx_frames: u64,
    pub fcs_errors: u64,
}

/// One observation of the wireless link.
#[derive(Debug, Clone, Default)]
pub struct WifiSnapshot {
    pub connected: bool,
    pub ssid: String,
    pub channel: u32,
    /// 0-100. Windows reports this directly; macOS derives it from RSSI.
    pub signal_pct: u32,
    pub rssi_dbm: Option<i32>,
    /// macOS only - enables a true SNR readout.
    pub noise_dbm: Option<i32>,
    pub rx_mbps: f64,
    pub tx_mbps: f64,
    /// Windows only - the contention data this tool exists for.
    pub counters: Option<PhyCounters>,
}

impl WifiSnapshot {
    /// Signal-to-noise ratio in dB, when the platform gives us both halves.
    pub fn snr_db(&self) -> Option<i32> {
        match (self.rssi_dbm, self.noise_dbm) {
            (Some(r), Some(n)) => Some(r - n),
            _ => None,
        }
    }
}

/// A live handle to the platform's Wi-Fi interface.
pub trait WifiSource {
    fn snapshot(&mut self) -> Result<WifiSnapshot, String>;
}

/// Open the platform Wi-Fi source.
pub fn open() -> Result<Box<dyn WifiSource + Send>, String> {
    imp::open()
}

/// Round-trip time to a host, using whatever unprivileged ICMP path the OS allows.
pub trait Pinger {
    fn ping(&mut self, timeout_ms: u32) -> Option<f64>;
}

pub fn open_pinger(target: [u8; 4]) -> Result<Box<dyn Pinger + Send>, String> {
    imp::open_pinger(target)
}

/// Best-effort default gateway discovery, so the app works without configuration.
pub fn default_gateway() -> Option<[u8; 4]> {
    imp::default_gateway()
}
