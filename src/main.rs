//! netwatch - a live view of Wi-Fi contention.
//!
//! Windows shows retry / ACK-failure rates straight from the 802.11 PHY counters,
//! which is as close to "how contended is this channel" as user space can get
//! without monitor mode. macOS has no equivalent counters, so it falls back to
//! signal, SNR and latency.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod platform;
mod sampler;

const SAMPLE_HZ: f64 = 20.0;

fn main() -> eframe::Result<()> {
    let shared = sampler::start(SAMPLE_HZ);

    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([900.0, 640.0])
            .with_min_inner_size([560.0, 360.0])
            .with_title("netwatch"),
        ..Default::default()
    };

    eframe::run_native(
        "netwatch",
        options,
        Box::new(move |_cc| Ok(Box::new(app::NetwatchApp::new(shared)))),
    )
}
