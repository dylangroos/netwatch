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

/// Counter ratios are formed across this much history rather than across a
/// single tick.
///
/// A 20 Hz tick spans 50 ms, in which a desktop transmits perhaps 5-10 frames.
/// Dividing two retries by seven frames reports 28%, which describes the
/// denominator rather than the link - and those spikes then dominate the plot.
/// Widening the denominator to a full second of frames (~150 under load) keeps
/// the 20 Hz visual resolution while making the ratio mean something.
const RATIO_WINDOW: Duration = Duration::from_millis(1000);

/// Frames required within the window before any percentage is reported. Below
/// this the link is too quiet for a ratio to carry information, and reporting
/// zero is more honest than reporting noise.
const MIN_FRAMES: u64 = 25;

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

struct WindowStats {
    tx_fps: f64,
    rx_fps: f64,
    retry_pct: f64,
    ack_fail_pct: f64,
}

/// Rolling buffer of raw counter readings, used to form rates and ratios across
/// RATIO_WINDOW rather than across one tick.
struct CounterWindow {
    samples: VecDeque<(Instant, PhyCounters)>,
}

impl CounterWindow {
    fn new() -> Self {
        Self {
            samples: VecDeque::new(),
        }
    }

    fn push(&mut self, now: Instant, counters: PhyCounters) {
        self.samples.push_back((now, counters));
        // Drop readings that have fallen out of the window, but keep the oldest
        // one that still spans it - that is the reading the delta is measured
        // from. Testing samples[1] rather than samples[0] is what preserves it.
        while self.samples.len() >= 2 {
            let second_oldest = self.samples[1].0;
            if now.duration_since(second_oldest) >= RATIO_WINDOW {
                self.samples.pop_front();
            } else {
                break;
            }
        }
    }

    /// Frame rates and contention percentages across the window. None until
    /// there are two readings to difference.
    fn stats(&self) -> Option<WindowStats> {
        if self.samples.len() < 2 {
            return None;
        }
        let (t0, first) = self.samples[0];
        let (t1, last) = *self.samples.back()?;
        let span = t1.duration_since(t0).as_secs_f64();
        if span <= 0.0 {
            return None;
        }

        // Counters are monotonic, but a driver reset or adapter restart zeroes
        // them. saturating_sub renders that discontinuity as a flat zero rather
        // than an enormous spike.
        let d_tx = last.tx_frames.saturating_sub(first.tx_frames);
        let d_rx = last.rx_frames.saturating_sub(first.rx_frames);
        let d_retry = last.retries.saturating_sub(first.retries);
        let d_ack = last.ack_failures.saturating_sub(first.ack_failures);

        let (retry_pct, ack_fail_pct) = if d_tx >= MIN_FRAMES {
            // ACK failures can legitimately exceed transmitted frames, since each
            // retry can fail its own acknowledgement. The clamp is a display
            // bound, not a correction.
            (
                (d_retry as f64 / d_tx as f64 * 100.0).min(100.0),
                (d_ack as f64 / d_tx as f64 * 100.0).min(100.0),
            )
        } else {
            (0.0, 0.0)
        };

        Some(WindowStats {
            tx_fps: d_tx as f64 / span,
            rx_fps: d_rx as f64 / span,
            retry_pct,
            ack_fail_pct,
        })
    }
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
        let mut window = CounterWindow::new();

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
                        window.push(now, cur);
                        if let Some(w) = window.stats() {
                            sample.tx_fps = w.tx_fps;
                            sample.rx_fps = w.rx_fps;
                            sample.retry_pct = w.retry_pct;
                            sample.ack_fail_pct = w.ack_fail_pct;
                        }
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
