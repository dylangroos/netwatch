//! Background sampling threads and the shared history the UI reads from.
//!
//! Two threads, deliberately separate:
//!
//!   * the Wi-Fi thread polls PHY counters fast (default 20 Hz) and differentiates
//!     them, because contention is bursty and averaging it away defeats the point;
//!   * the ping thread runs slower and independently, because a blocking ICMP
//!     round trip must never stall counter sampling.
//!
//! The UI never blocks on either: it locks, clones what it needs, and releases.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::platform::{self, PhyCounters, WifiSnapshot};

/// One point on the timeline.
#[derive(Debug, Clone, Copy, Default)]
pub struct Sample {
    /// Seconds since app start.
    pub t: f64,
    /// Percentage of transmitted frames that needed at least one retry.
    pub retry_pct: f64,
    /// Percentage of transmitted frames that went unacknowledged.
    pub ack_fail_pct: f64,
    pub tx_fps: f64,
    pub rx_fps: f64,
    pub signal_pct: f64,
    pub latency_ms: Option<f64>,
}

pub struct Shared {
    pub history: VecDeque<Sample>,
    pub latest: WifiSnapshot,
    pub latest_latency: Option<f64>,
    pub error: Option<String>,
    pub gateway: Option<[u8; 4]>,
    pub sample_hz: f64,
    /// True when the platform supplies PHY contention counters at all.
    pub has_counters: bool,
}

impl Shared {
    fn new() -> Self {
        Self {
            history: VecDeque::with_capacity(MAX_POINTS),
            latest: WifiSnapshot::default(),
            latest_latency: None,
            error: None,
            gateway: None,
            sample_hz: 0.0,
            has_counters: false,
        }
    }
}

/// ~2 minutes of history at 20 Hz. Enough to see a pattern, small enough to plot
/// without decimation.
pub const MAX_POINTS: usize = 2400;

pub type SharedHandle = Arc<Mutex<Shared>>;

pub fn start(hz: f64) -> SharedHandle {
    let shared: SharedHandle = Arc::new(Mutex::new(Shared::new()));

    let gateway = platform::default_gateway();
    if let Ok(mut s) = shared.lock() {
        s.gateway = gateway;
    }

    spawn_wifi_thread(shared.clone(), hz);
    if let Some(gw) = gateway {
        spawn_ping_thread(shared.clone(), gw);
    }

    shared
}

fn spawn_wifi_thread(shared: SharedHandle, hz: f64) {
    let period = Duration::from_secs_f64(1.0 / hz.max(1.0));

    thread::spawn(move || {
        let mut source = match platform::open() {
            Ok(s) => s,
            Err(e) => {
                if let Ok(mut s) = shared.lock() {
                    s.error = Some(e);
                }
                return;
            }
        };

        let start = Instant::now();
        let mut prev: Option<(Instant, PhyCounters)> = None;

        loop {
            let tick = Instant::now();

            match source.snapshot() {
                Ok(snap) => {
                    let now = Instant::now();
                    let mut sample = Sample {
                        t: now.duration_since(start).as_secs_f64(),
                        signal_pct: snap.signal_pct as f64,
                        ..Default::default()
                    };

                    if let Some(cur) = snap.counters {
                        if let Some((prev_at, prev_counters)) = prev {
                            let dt = now.duration_since(prev_at).as_secs_f64();
                            if dt > 0.0 {
                                // Counters are monotonic, but a driver reset (or
                                // adapter restart) can zero them. Treat any
                                // backwards step as a discontinuity, not a spike.
                                let d_tx = cur.tx_frames.saturating_sub(prev_counters.tx_frames);
                                let d_retry = cur.retries.saturating_sub(prev_counters.retries);
                                let d_ack =
                                    cur.ack_failures.saturating_sub(prev_counters.ack_failures);
                                let d_rx = cur.rx_frames.saturating_sub(prev_counters.rx_frames);

                                sample.tx_fps = d_tx as f64 / dt;
                                sample.rx_fps = d_rx as f64 / dt;

                                // Only form the ratio when the denominator can
                                // support it. At 20 Hz an idle link often sends
                                // 0-2 frames per tick, and dividing a handful of
                                // retries by that produces percentages in the
                                // thousands - which then dominates the plot's
                                // autoscale and flattens every real reading.
                                //
                                // ACK failures can legitimately exceed transmitted
                                // frames (each retry can fail its own ack), so the
                                // clamp is a display bound, not a correction.
                                const MIN_FRAMES: u64 = 10;
                                if d_tx >= MIN_FRAMES {
                                    sample.retry_pct =
                                        (d_retry as f64 / d_tx as f64 * 100.0).min(100.0);
                                    sample.ack_fail_pct =
                                        (d_ack as f64 / d_tx as f64 * 100.0).min(100.0);
                                }
                            }
                        }
                        prev = Some((now, cur));
                    }

                    if let Ok(mut s) = shared.lock() {
                        sample.latency_ms = s.latest_latency;
                        s.has_counters = snap.counters.is_some();
                        s.latest = snap;
                        s.error = None;
                        s.sample_hz = hz;
                        if s.history.len() >= MAX_POINTS {
                            s.history.pop_front();
                        }
                        s.history.push_back(sample);
                    }
                }
                Err(e) => {
                    if let Ok(mut s) = shared.lock() {
                        s.error = Some(e);
                    }
                }
            }

            let elapsed = tick.elapsed();
            if elapsed < period {
                thread::sleep(period - elapsed);
            }
        }
    });
}

fn spawn_ping_thread(shared: SharedHandle, gateway: [u8; 4]) {
    thread::spawn(move || {
        let mut pinger = match platform::open_pinger(gateway) {
            Ok(p) => p,
            Err(_) => return, // latency is a bonus; its absence is not fatal
        };
        loop {
            let rtt = pinger.ping(1000);
            if let Ok(mut s) = shared.lock() {
                s.latest_latency = rtt;
            }
            thread::sleep(Duration::from_millis(200));
        }
    });
}
