//! Fallback for platforms with no implementation (Linux, BSD, ...).
//! Compiles and runs; simply reports that it has nothing to show.

use super::{Pinger, WifiSnapshot, WifiSource};

pub struct NoWifi;

impl WifiSource for NoWifi {
    fn snapshot(&mut self) -> Result<WifiSnapshot, String> {
        Err("no Wi-Fi backend for this platform".into())
    }
}

pub fn open() -> Result<Box<dyn WifiSource + Send>, String> {
    Ok(Box::new(NoWifi))
}

pub struct NoPing;

impl Pinger for NoPing {
    fn ping(&mut self, _timeout_ms: u32) -> Option<f64> {
        None
    }
}

pub fn open_pinger(_target: [u8; 4]) -> Result<Box<dyn Pinger + Send>, String> {
    Ok(Box::new(NoPing))
}

pub fn default_gateway() -> Option<[u8; 4]> {
    None
}
