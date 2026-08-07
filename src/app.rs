//! egui front end: a live strip-chart of Wi-Fi contention.
//!
//! Targets egui/eframe 0.36, where `App::update(ctx, frame)` became
//! `App::ui(ui, frame)` and the separate `TopBottomPanel` / `SidePanel` types
//! were folded into one `Panel` that is shown *inside* a `Ui` rather than a
//! `Context`.

use eframe::egui;
use egui_plot::{GridInput, GridMark, Legend, Line, Plot, PlotPoints};

use crate::sampler::{Sample, SharedHandle};

pub struct NetwatchApp {
    shared: SharedHandle,
    window_secs: f64,
    /// When true, every plot re-fits its bounds each frame and ignores drag/zoom.
    /// egui_plot hands bounds control to the user on first interaction and never
    /// takes it back, so a live chart has to reassert them or it strands itself.
    follow: bool,
}

impl NetwatchApp {
    pub fn new(shared: SharedHandle) -> Self {
        Self {
            shared,
            window_secs: 60.0,
            follow: true,
        }
    }

    /// Common configuration so every plot follows (or doesn't) identically.
    ///
    /// Y auto-bounds stay OFF deliberately. `auto_bounds` overrides `include_y`,
    /// so a flat trace (retry pegged at 0.0, signal steady at 53%) collapses the
    /// range to nearly nothing and the axis formatter emits nonsense like "100k"
    /// on a 0-50 scale. Fixed vertical ranges also make spikes comparable between
    /// one glance and the next, which is the whole job of a monitor.
    fn plot<'a>(&self, id: &str, height: f32) -> Plot<'a> {
        Plot::new(id.to_owned())
            .height(height)
            .legend(Legend::default())
            .auto_bounds(egui::Vec2b::new(self.follow, false))
            .allow_drag(!self.follow)
            .allow_zoom(!self.follow)
            .allow_scroll(!self.follow)
            .allow_boxed_zoom(!self.follow)
    }
}

/// Pull one series out of the history as plot points.
fn series(samples: &[Sample], f: impl Fn(&Sample) -> f64) -> PlotPoints<'static> {
    samples.iter().map(|s| [s.t, f(s)]).collect()
}

/// Same, but on a log10 scale.
///
/// Received frames outnumber transmitted ones by roughly 30:1 under load and
/// 130:1 at idle, so a shared linear axis pins the tx line flat against zero and
/// the plot silently becomes rx-only. Log is the honest way to show both.
fn series_log(samples: &[Sample], f: impl Fn(&Sample) -> f64) -> PlotPoints<'static> {
    samples
        .iter()
        .map(|s| [s.t, f(s).max(1.0).log10()])
        .collect()
}

fn fmt_count(v: f64) -> String {
    if v >= 1000.0 {
        format!("{:.0}k", v / 1000.0)
    } else {
        format!("{v:.0}")
    }
}

/// Durations need their own formatter - reusing `fmt_count` and appending "ms"
/// renders 1000 ms as "1kms".
fn fmt_ms(v: f64) -> String {
    if v >= 1000.0 {
        format!("{:.0}s", v / 1000.0)
    } else {
        format!("{v:.0}ms")
    }
}

/// Grid marks at each power of ten, so the log axis reads as 1 / 10 / 100 / 1k.
fn log_grid(input: GridInput) -> Vec<GridMark> {
    let (lo, hi) = input.bounds;
    let mut marks = Vec::new();
    let start = lo.floor() as i32;
    let end = hi.ceil() as i32;
    for e in start..=end {
        marks.push(GridMark {
            value: e as f64,
            step_size: 1.0,
        });
    }
    marks
}

/// Green below 10% retries, amber to 30%, red past that. Those thresholds come
/// from observation: an uncontended channel sits in low single digits.
fn color_for(pct: f64) -> egui::Color32 {
    if pct < 10.0 {
        egui::Color32::from_rgb(80, 200, 120)
    } else if pct < 30.0 {
        egui::Color32::from_rgb(230, 190, 80)
    } else {
        egui::Color32::from_rgb(230, 100, 100)
    }
}

impl eframe::App for NetwatchApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Keep animating regardless of input; this is a live instrument.
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(33));

        let (samples, latest, latency, error, gateway, has_counters) = {
            let s = match self.shared.lock() {
                Ok(s) => s,
                Err(_) => return,
            };
            (
                s.history.iter().copied().collect::<Vec<_>>(),
                s.latest.clone(),
                s.latest_latency,
                s.error.clone(),
                s.gateway,
                s.has_counters,
            )
        };

        egui::Panel::top("header").show(ui, |ui| {
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.heading("netwatch");
                ui.separator();
                if latest.connected {
                    ui.label(egui::RichText::new(&latest.ssid).strong());
                    ui.label(format!("ch {}", latest.channel));
                    ui.label(format!("{}%", latest.signal_pct));
                    ui.label(format!("rx {:.0} Mbps", latest.rx_mbps));
                    ui.label(format!("tx {:.0} Mbps", latest.tx_mbps));
                    if let Some(snr) = latest.snr_db() {
                        ui.label(format!("SNR {snr} dB"));
                    } else if let Some(rssi) = latest.rssi_dbm {
                        ui.label(format!("{rssi} dBm"));
                    }
                } else {
                    ui.colored_label(egui::Color32::GRAY, "not connected");
                }
                ui.separator();
                match latency {
                    Some(ms) => ui.label(format!("gw {ms:.0} ms")),
                    None => ui.colored_label(egui::Color32::from_rgb(230, 100, 100), "gw ---"),
                };
                if let Some(gw) = gateway {
                    ui.weak(format!("{}.{}.{}.{}", gw[0], gw[1], gw[2], gw[3]));
                }
            });
            ui.add_space(6.0);
        });

        egui::Panel::bottom("footer").show(ui, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::Slider::new(&mut self.window_secs, 10.0..=120.0)
                        .text("window (s)")
                        .fixed_decimals(0),
                );
                ui.separator();
                ui.checkbox(&mut self.follow, "follow live")
                    .on_hover_text("Uncheck to drag and zoom the plots for inspection");
                ui.separator();
                if let Some(e) = &error {
                    ui.colored_label(egui::Color32::from_rgb(230, 100, 100), e);
                } else if !has_counters {
                    ui.weak("PHY contention counters unavailable on this platform");
                } else {
                    ui.weak("retry % = frames needing retransmission; the contention signal");
                }
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default().show(ui, |ui| {
            if samples.is_empty() {
                ui.centered_and_justified(|ui| ui.spinner());
                return;
            }

            let t_now = samples.last().map(|s| s.t).unwrap_or(0.0);
            let t_min = (t_now - self.window_secs).max(0.0);
            let visible: Vec<Sample> = samples.iter().copied().filter(|s| s.t >= t_min).collect();

            let current_retry = visible.last().map(|s| s.retry_pct).unwrap_or(0.0);

            if has_counters {
                ui.horizontal(|ui| {
                    ui.label("current retry rate:");
                    ui.label(
                        egui::RichText::new(format!("{current_retry:.1}%"))
                            .size(24.0)
                            .color(color_for(current_retry))
                            .strong(),
                    );
                });

                // Four stacked plots. Only the last carries an x-axis label, so the
                // others keep their vertical budget for the trace itself.
                //
                // GAP matters: butted directly together, the bottom y-axis tick of
                // one plot lands on the top tick of the next and they render as
                // overlapping glyphs ("1kms", "0r").
                const GAP: f32 = 7.0;
                let h = ((ui.available_height() - 26.0 - GAP * 3.0) / 4.0).max(60.0);

                self.plot("contention", h)
                    .include_y(0.0)
                    .include_y(60.0)
                    .show(ui, |p| {
                        p.line(
                            Line::new("retry %", series(&visible, |s| s.retry_pct))
                                .color(egui::Color32::from_rgb(230, 120, 90)),
                        );
                        p.line(
                            Line::new("ack failure %", series(&visible, |s| s.ack_fail_pct))
                                .color(egui::Color32::from_rgb(150, 120, 230)),
                        );
                    });

                ui.add_space(GAP);

                // Log scale: see series_log. Axis ticks are formatted back to real
                // frame counts so the reader never has to think in exponents.
                // 1 to 100k frames/s: rx peaked above 50k during a download.
                self.plot("frames", h)
                    .include_y(0.0)
                    .include_y(5.0)
                    .y_grid_spacer(log_grid)
                    .y_axis_formatter(|m, _| fmt_count(10f64.powf(m.value)))
                    .show(ui, |p| {
                        p.line(
                            Line::new("tx frames/s", series_log(&visible, |s| s.tx_fps))
                                .color(egui::Color32::from_rgb(90, 180, 230)),
                        );
                        p.line(
                            Line::new("rx frames/s", series_log(&visible, |s| s.rx_fps))
                                .color(egui::Color32::from_rgb(120, 210, 160)),
                        );
                    });

                ui.add_space(GAP);

                // Latency gets its own log axis. It ranges from 1 ms to several
                // hundred during a spike, and on a linear scale shared with
                // signal % a single 800 ms outlier flattens everything else to a
                // line on the floor.
                // 1 ms to 1000 ms: covers a healthy link and a bad contention spike.
                self.plot("latency", h)
                    .include_y(0.0)
                    .include_y(3.0)
                    .y_grid_spacer(log_grid)
                    .y_axis_formatter(|m, _| fmt_ms(10f64.powf(m.value)))
                    .show(ui, |p| {
                        p.line(
                            Line::new(
                                "gw latency",
                                series_log(&visible, |s| s.latency_ms.unwrap_or(0.0)),
                            )
                            .color(egui::Color32::from_rgb(230, 130, 180)),
                        );
                    });

                ui.add_space(GAP);

                self.plot("signal", h)
                    .include_y(0.0)
                    .include_y(100.0)
                    .x_axis_label("seconds")
                    .show(ui, |p| {
                        p.line(
                            Line::new("signal %", series(&visible, |s| s.signal_pct))
                                .color(egui::Color32::from_rgb(220, 200, 100)),
                        );
                    });
            } else {
                // macOS and anything else: no PHY counters, so show what we do have.
                let h = (ui.available_height() / 2.0).max(80.0);
                self.plot("link_only", h)
                    .include_y(0.0)
                    .include_y(100.0)
                    .show(ui, |p| {
                        p.line(
                            Line::new("signal %", series(&visible, |s| s.signal_pct))
                                .color(egui::Color32::from_rgb(220, 200, 100)),
                        );
                    });
                self.plot("latency_only", h)
                    .include_y(0.0)
                    .x_axis_label("seconds")
                    .show(ui, |p| {
                        p.line(
                            Line::new(
                                "gw latency (ms)",
                                series(&visible, |s| s.latency_ms.unwrap_or(0.0)),
                            )
                            .color(egui::Color32::from_rgb(230, 130, 180)),
                        );
                    });
            }
        });
    }
}
