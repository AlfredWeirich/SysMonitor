//! CPU, Memory & Network usage monitor built with `iced` 0.14 and `cartesius`.
//!
//! This program samples per-CPU utilization, overall memory usage, and network
//! throughput (RX/TX) using `sysinfo`, then renders real-time interactive 2D
//! charts across two tabs (`CPU / Memory` and `Network`) using
//! `cartesius::MultiChart` with synchronized X axes.
//!
//! The UI provides controls for:
//! - Switching between **CPU / Memory** and **Network** tabs
//! - Toggling between showing all CPU cores vs. only the mean (CPU tab)
//! - Enabling/disabling cubic smoothing splines (`spline-approx`) for smoother curves
//! - Adjusting the sampling period (refresh rate)
//! - Adjusting the visible time window length
//! - Adjusting the spline smoothness parameter

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::Instant;

use cartesius::{
    ChartTheme, GridItem, LegendPosition, MultiChart, PointData, Series, SeriesStyle, SingleChart,
};
use iced::alignment::{Horizontal, Vertical};
use iced::keyboard;
use iced::keyboard::key::Named;
use iced::time::{self, Duration};
use iced::widget::operation::{focus_next, focus_previous};
use iced::widget::{Space, button, column, container, row, rule, scrollable, text, text_input};
use iced::{Color, Element, Event, Length, Subscription, Task, Theme, window};
use ndarray::Array1;
use spline_approx::CubicSmoothingSpline;
use sysinfo::{
    MINIMUM_CPU_UPDATE_INTERVAL, Networks, ProcessRefreshKind, ProcessesToUpdate, System,
};

/* ---------------- configuration ---------------- */

/// Lower bound of percentage-based Y-axes (CPU & Memory).
const Y_MIN: f32 = 0.0;
/// Upper bound of percentage-based Y-axes (CPU & Memory).
const Y_MAX: f32 = 100.0;
/// Minimum upper bound (KB/s) for network throughput charts so idle charts remain readable.
const NET_MIN_Y_MAX_KBPS: f32 = 10.0;

/// Default sampling period in seconds.
const DEFAULT_SAMPLE_PERIOD_SEC: f32 = 0.5;
/// Step size when adjusting the refresh rate via the `−`/`+` buttons.
const REFRESH_RATE_STEP_SEC: f32 = 0.1;
/// Default visible time span of the sliding window, in seconds.
const DEFAULT_WINDOW_TIME_SPAN_SEC: f32 = 60.0;

/// Minimum sample count required before attempting a spline fit.
const SPLINE_MIN_POINTS: usize = 4;
/// Number of upsampled segments per original step (visual smoothness).
const SPLINE_UPSAMPLE: usize = 4;
/// Spline smoothness in `[0, 1]`: `1.0` = interpolation; `0.0` = least-squares.
const DEFAULT_SPLINE_SMOOTH: f32 = 1.0;

/// Stroke width (px) for individual CPU core lines.
const CORE_LINE_WIDTH: u32 = 1;
/// Stroke width (px) for the mean CPU line and the memory usage line.
const MEAN_LINE_WIDTH: u32 = 3;
/// Stroke width (px) for network RX/TX lines.
const NET_LINE_WIDTH: u32 = 2;
/// RGB color used for emphasized mean CPU and memory lines.
const MEAN_LINE_COLOR: [u8; 3] = [30, 30, 30];
/// RGB color used for network download (RX) throughput.
const NET_RX_COLOR: [u8; 3] = [30, 136, 229];
/// RGB color used for network upload (TX) throughput.
const NET_TX_COLOR: [u8; 3] = [229, 90, 30];

/// Shared X-axis synchronization group connecting the CPU and Memory charts.
const LINKED_X_GROUP_SYS: &str = "sys_monitor_time";
/// Shared X-axis synchronization group connecting the Download and Upload charts.
const LINKED_X_GROUP_NET: &str = "sys_monitor_net_time";

/// Tile index of the CPU chart inside `cpu_mem_chart`.
const CPU_TILE_IDX: usize = 0;
/// Tile index of the Memory chart inside `cpu_mem_chart`.
const MEM_TILE_IDX: usize = 1;
/// Tile index of the Download (RX) chart inside `net_chart`.
const NET_RX_TILE_IDX: usize = 0;
/// Tile index of the Upload (TX) chart inside `net_chart`.
const NET_TX_TILE_IDX: usize = 1;

// --- UI sizing ---
/// Default button width in logical pixels.
const BUTTON_W: f32 = 120.0;
/// Default button height in logical pixels.
const BUTTON_H: f32 = 32.0;
/// Compact stepper button width (`−`/`+`) in logical pixels.
const STEP_BTN_W: f32 = 30.0;
/// Text input width in logical pixels.
const INPUT_W: f32 = 84.0;
/// Text input inner padding.
const INPUT_PAD: u16 = 6;
/// Text input font size in device-independent pixels.
const INPUT_FONT_PX: f32 = 15.0;
/// Maximum number of top processes displayed in the Processes tab.
const TOP_PROCESS_LIMIT: usize = 25;

/// Fixed label width for compact alignment.
const LABEL_W: f32 = 115.0;

/// Compute the ring buffer capacity given a sampling period and a visible window
/// length. The `+1` ensures that `capacity - 1` intervals cover `window_sec`.
#[inline]
fn capacity_for(sample_period_sec: f32, window_sec: f32) -> usize {
    (window_sec / sample_period_sec.max(0.001)).ceil() as usize + 1
}

/// Entry point: initializes macOS unified logging and runs the `iced` 0.14 application.
pub fn main() -> iced::Result {
    // Initialize Apple's Unified Logging System on macOS
    #[cfg(target_os = "macos")]
    let _ = oslog::OsLogger::new("eu.aweirich.sysmonitor")
        .level_filter(log::LevelFilter::Debug)
        .init();

    iced::application(MonitorState::new, update, view)
        .title("SysMonitor")
        .subscription(|state: &MonitorState| {
            Subscription::batch([
                time::every(state.sample_period()).map(|_| MonitorMessage::Tick),
                iced::event::listen().map(MonitorMessage::IcedEvent),
            ])
        })
        .antialiasing(true)
        .run()
}

/* ---------------- state & messages ---------------- */

/// Top-level navigation tabs in the monitor window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    /// Stacked CPU and Memory utilization charts.
    CpuMemory,
    /// Stacked Network Download (RX) and Upload (TX) throughput charts.
    Network,
    /// Live Top-Processes table sorted by CPU or Memory.
    Processes,
}

/// Sort criterion for the Top-Processes table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessSort {
    /// Sort descending by CPU utilization (%).
    Cpu,
    /// Sort descending by resident memory usage (bytes).
    Memory,
}

/// Snapshot of a single running process for rendering in the Processes tab.
#[derive(Debug, Clone)]
struct ProcessRow {
    /// Operating system process ID.
    pid: u32,
    /// Display name of the process.
    name: String,
    /// CPU utilization percentage (may exceed 100% on multi-core systems).
    cpu_usage: f32,
    /// Resident memory usage in bytes.
    memory_bytes: u64,
}

/// Messages representing all user and system events that mutate [`MonitorState`].
#[derive(Debug, Clone)]
enum MonitorMessage {
    /// Periodic sampling tick for CPU, memory, and network usage.
    Tick,
    /// Relay of raw `iced` window and keyboard events.
    IcedEvent(Event),
    /// Switch the active view tab.
    SelectTab(ActiveTab),
    /// Change the sort column in the Processes tab.
    SetProcessSort(ProcessSort),
    /// Update the substring filter in the Processes tab.
    ProcessFilterChanged(String),
    /// Toggle between all CPU cores and mean-only display.
    ToggleMeanOnly,
    /// Toggle cubic smoothing spline rendering on/off.
    ToggleSpline,
    /// Step refresh rate down by [`REFRESH_RATE_STEP_SEC`].
    DecreaseRefreshRate,
    /// Step refresh rate up by [`REFRESH_RATE_STEP_SEC`].
    IncreaseRefreshRate,
    /// Text input change for refresh rate (seconds).
    RefreshRateChanged(String),
    /// Submission/enter for refresh rate.
    RefreshRateSubmit,
    /// Text input change for visible time window length (seconds).
    WindowTimeSpanChanged(String),
    /// Submission/enter for visible time window length.
    WindowTimeSpanSubmit,
    /// Text input change for spline smoothness factor.
    SplineSmoothChanged(String),
    /// Submission/enter for spline smoothness.
    SplineSmoothSubmit,
}

/// Application state holding `sysinfo` handles, rolling time-series buffers,
/// UI controls, and one `cartesius` [`MultiChart`] per tab.
struct MonitorState {
    /// Currently visible tab.
    active_tab: ActiveTab,
    /// `sysinfo` system inspector for CPU & memory.
    sys: System,
    /// `sysinfo` network interface inspector for RX/TX throughput.
    networks: Networks,
    /// Monotonic start instant used to derive elapsed sample timestamps (seconds).
    start_time: Instant,
    /// Elapsed timestamps (in seconds) corresponding to each sample column.
    timestamps: VecDeque<f32>,
    /// Per-CPU rolling buffers of utilization percentages (`0..=100`).
    cpu_data: Vec<VecDeque<f32>>,
    /// Memory utilization rolling buffer (`0..=100`).
    mem_data: VecDeque<f32>,
    /// Network download throughput rolling buffer (KB/s).
    net_rx_data: VecDeque<f32>,
    /// Network upload throughput rolling buffer (KB/s).
    net_tx_data: VecDeque<f32>,
    /// If `true`, hide individual CPU cores and render only the mean line.
    show_mean_only: bool,
    /// If `true`, smooth curves with `spline-approx` before pushing to `cartesius`.
    show_spline: bool,
    /// Current sampling period in seconds.
    sample_period_sec: f32,
    /// Text field mirror of `sample_period_sec`.
    sample_period_input: String,
    /// Visible time window length in seconds.
    window_time_span: f32,
    /// Text field mirror of `window_time_span`.
    window_time_span_input: String,
    /// Spline smoothness parameter in `[0, 1]`.
    spline_smooth: f32,
    /// Text field mirror of `spline_smooth`.
    spline_smooth_input: String,
    /// Latest known window width in pixels (used for compact/wide toolbar layout).
    window_width: u32,
    /// Two-tile vertical `cartesius` dashboard for the CPU / Memory tab.
    cpu_mem_chart: MultiChart,
    /// Two-tile vertical `cartesius` dashboard for the Network tab.
    net_chart: MultiChart,
    /// Active sort order in the Processes tab.
    process_sort: ProcessSort,
    /// Case-insensitive substring filter for process names.
    process_filter: String,
    /// Total number of running processes observed in the last refresh.
    total_processes: usize,
    /// Sorted top processes snapshot displayed in the Processes tab.
    top_processes: Vec<ProcessRow>,
}

impl MonitorState {
    /// Initialize the state, warm up `sysinfo`, and build the initial [`MultiChart`]s.
    fn new() -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        std::thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL);
        sys.refresh_cpu_usage();
        sys.refresh_memory();

        let networks = Networks::new_with_refreshed_list();

        let sample_period_sec = DEFAULT_SAMPLE_PERIOD_SEC;
        let window_time_span = DEFAULT_WINDOW_TIME_SPAN_SEC;
        let spline_smooth = DEFAULT_SPLINE_SMOOTH;
        let cap = capacity_for(sample_period_sec, window_time_span);

        let cpu_count = sys.cpus().len();
        let cpu_data = (0..cpu_count)
            .map(|_| VecDeque::with_capacity(cap + 1))
            .collect();

        let cpu_chart = build_single_chart(
            "CPU Usage (%)",
            "Usage (%)",
            -window_time_span,
            0.0,
            Y_MIN,
            Y_MAX,
            LINKED_X_GROUP_SYS,
            Vec::new(),
        );
        let mem_chart = build_single_chart(
            "Memory Usage (%)",
            "Usage (%)",
            -window_time_span,
            0.0,
            Y_MIN,
            Y_MAX,
            LINKED_X_GROUP_SYS,
            Vec::new(),
        );
        let cpu_mem_chart =
            MultiChart::new(vec![GridItem::from(cpu_chart), GridItem::from(mem_chart)])
                .with_grid(2, 1)
                .with_theme(ChartTheme::light());

        let rx_chart = build_single_chart(
            "Network Download (RX)",
            "KB/s",
            -window_time_span,
            0.0,
            0.0,
            NET_MIN_Y_MAX_KBPS,
            LINKED_X_GROUP_NET,
            Vec::new(),
        );
        let tx_chart = build_single_chart(
            "Network Upload (TX)",
            "KB/s",
            -window_time_span,
            0.0,
            0.0,
            NET_MIN_Y_MAX_KBPS,
            LINKED_X_GROUP_NET,
            Vec::new(),
        );
        let net_chart = MultiChart::new(vec![GridItem::from(rx_chart), GridItem::from(tx_chart)])
            .with_grid(2, 1)
            .with_theme(ChartTheme::light());

        Self {
            active_tab: ActiveTab::CpuMemory,
            sys,
            networks,
            start_time: Instant::now(),
            timestamps: VecDeque::with_capacity(cap + 1),
            cpu_data,
            mem_data: VecDeque::with_capacity(cap + 1),
            net_rx_data: VecDeque::with_capacity(cap + 1),
            net_tx_data: VecDeque::with_capacity(cap + 1),
            show_mean_only: false,
            show_spline: true,
            sample_period_sec,
            sample_period_input: format!("{sample_period_sec:.2}"),
            window_time_span,
            window_time_span_input: format!("{window_time_span:.1}"),
            spline_smooth,
            spline_smooth_input: format!("{spline_smooth:.3}"),
            window_width: 1000,
            cpu_mem_chart,
            net_chart,
            process_sort: ProcessSort::Cpu,
            process_filter: String::new(),
            total_processes: 0,
            top_processes: Vec::new(),
        }
    }

    /// Refresh process metrics via `sysinfo` and rebuild the sorted/filtered [`Self::top_processes`] list.
    fn refresh_top_processes(&mut self) {
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_cpu().with_memory(),
        );
        self.rebuild_process_rows();
    }

    /// Re-filter and re-sort [`Self::top_processes`] from the currently cached `sysinfo` process table.
    fn rebuild_process_rows(&mut self) {
        let filter_lower = self.process_filter.trim().to_lowercase();
        let all_procs = self.sys.processes();
        self.total_processes = all_procs.len();

        let mut rows: Vec<ProcessRow> = all_procs
            .iter()
            .filter_map(|(pid, proc_info)| {
                let name = proc_info.name().to_string_lossy().into_owned();
                if !filter_lower.is_empty() && !name.to_lowercase().contains(&filter_lower) {
                    return None;
                }
                Some(ProcessRow {
                    pid: pid.as_u32(),
                    name,
                    cpu_usage: proc_info.cpu_usage(),
                    memory_bytes: proc_info.memory(),
                })
            })
            .collect();

        sort_process_rows(&mut rows, self.process_sort);
        rows.truncate(TOP_PROCESS_LIMIT);
        self.top_processes = rows;
    }

    /// Convert the floating-point sampling period into an `iced::time::Duration`.
    fn sample_period(&self) -> Duration {
        let ms = (self.sample_period_sec.max(0.01) * 1000.0).round() as u64;
        Duration::from_millis(ms)
    }

    /// Apply a new validated refresh rate (clamped to `MINIMUM_CPU_UPDATE_INTERVAL`).
    fn set_sample_period(&mut self, val: f32) {
        let min_sec = MINIMUM_CPU_UPDATE_INTERVAL.as_secs_f32();
        let clamped = val.max(min_sec);
        let rounded = (clamped * 100.0).round() / 100.0;
        self.sample_period_sec = rounded;
        self.sample_period_input = format!("{rounded:.2}");
        self.apply_new_capacity();
        self.rebuild_charts();
    }

    /// Resize and trim all rolling buffers to match the current period and window span.
    fn apply_new_capacity(&mut self) {
        let cap = capacity_for(self.sample_period_sec, self.window_time_span);
        trim_and_reserve(&mut self.timestamps, cap);
        for buf in &mut self.cpu_data {
            trim_and_reserve(buf, cap);
        }
        trim_and_reserve(&mut self.mem_data, cap);
        trim_and_reserve(&mut self.net_rx_data, cap);
        trim_and_reserve(&mut self.net_tx_data, cap);
    }

    /// Rebuild both `cartesius` dashboards from the current rolling buffers and display settings.
    fn rebuild_charts(&mut self) {
        let latest_t = self.timestamps.back().copied().unwrap_or(0.0);
        let x_max = latest_t;
        let x_min = x_max - self.window_time_span;

        // --- CPU chart series ---
        let mut cpu_series = Vec::new();
        let total_cpus = self.cpu_data.len();

        if !self.show_mean_only {
            for (i, buf) in self.cpu_data.iter().enumerate() {
                let pts = build_curve_points(
                    &self.timestamps,
                    buf,
                    self.show_spline,
                    self.spline_smooth,
                    Y_MIN,
                    Y_MAX,
                );
                // Empty label omits individual cores from the legend to keep it uncluttered.
                let series = Series::new(
                    "",
                    SeriesStyle::Line {
                        width: CORE_LINE_WIDTH,
                        color: Some(series_color_rgb(i, total_cpus)),
                    },
                )
                .with_points(pts);
                cpu_series.push(series);
            }
        }

        if let Some(mean_vals) = compute_mean_series(&self.cpu_data) {
            let pts = build_curve_points(
                &self.timestamps,
                &mean_vals,
                self.show_spline,
                self.spline_smooth,
                Y_MIN,
                Y_MAX,
            );
            let mean_series = Series::new(
                "Mean CPU",
                SeriesStyle::Line {
                    width: MEAN_LINE_WIDTH,
                    color: Some(MEAN_LINE_COLOR),
                },
            )
            .with_points(pts);
            cpu_series.push(mean_series);
        }

        let _ = self.cpu_mem_chart.update_chart(CPU_TILE_IDX, |chart| {
            *chart = build_single_chart(
                "CPU Usage (%)",
                "Usage (%)",
                x_min,
                x_max,
                Y_MIN,
                Y_MAX,
                LINKED_X_GROUP_SYS,
                cpu_series,
            );
        });

        // --- Memory chart series ---
        let mem_pts = build_curve_points(
            &self.timestamps,
            &self.mem_data,
            self.show_spline,
            self.spline_smooth,
            Y_MIN,
            Y_MAX,
        );
        let mem_series = vec![
            Series::new(
                "Memory",
                SeriesStyle::Line {
                    width: MEAN_LINE_WIDTH,
                    color: Some(MEAN_LINE_COLOR),
                },
            )
            .with_points(mem_pts),
        ];

        let _ = self.cpu_mem_chart.update_chart(MEM_TILE_IDX, |chart| {
            *chart = build_single_chart(
                "Memory Usage (%)",
                "Usage (%)",
                x_min,
                x_max,
                Y_MIN,
                Y_MAX,
                LINKED_X_GROUP_SYS,
                mem_series,
            );
        });

        // --- Network Download (RX) chart series ---
        let rx_pts = build_curve_points(
            &self.timestamps,
            &self.net_rx_data,
            self.show_spline,
            self.spline_smooth,
            0.0,
            f32::INFINITY,
        );
        let rx_y_max = nice_upper_bound(&self.net_rx_data, NET_MIN_Y_MAX_KBPS);
        let rx_series = vec![
            Series::new(
                "Download (RX)",
                SeriesStyle::Line {
                    width: NET_LINE_WIDTH,
                    color: Some(NET_RX_COLOR),
                },
            )
            .with_points(rx_pts),
        ];
        let _ = self.net_chart.update_chart(NET_RX_TILE_IDX, |chart| {
            *chart = build_single_chart(
                "Network Download (RX)",
                "KB/s",
                x_min,
                x_max,
                0.0,
                rx_y_max,
                LINKED_X_GROUP_NET,
                rx_series,
            );
        });

        // --- Network Upload (TX) chart series ---
        let tx_pts = build_curve_points(
            &self.timestamps,
            &self.net_tx_data,
            self.show_spline,
            self.spline_smooth,
            0.0,
            f32::INFINITY,
        );
        let tx_y_max = nice_upper_bound(&self.net_tx_data, NET_MIN_Y_MAX_KBPS);
        let tx_series = vec![
            Series::new(
                "Upload (TX)",
                SeriesStyle::Line {
                    width: NET_LINE_WIDTH,
                    color: Some(NET_TX_COLOR),
                },
            )
            .with_points(tx_pts),
        ];
        let _ = self.net_chart.update_chart(NET_TX_TILE_IDX, |chart| {
            *chart = build_single_chart(
                "Network Upload (TX)",
                "KB/s",
                x_min,
                x_max,
                0.0,
                tx_y_max,
                LINKED_X_GROUP_NET,
                tx_series,
            );
        });
    }
}

/* --------------------- update --------------------- */

/// Central update function handling all [`MonitorMessage`]s.
fn update(state: &mut MonitorState, message: MonitorMessage) -> Task<MonitorMessage> {
    match message {
        MonitorMessage::Tick => {
            state.sys.refresh_cpu_usage();
            state.sys.refresh_memory();
            state.networks.refresh(true);

            let cap = capacity_for(state.sample_period_sec, state.window_time_span);

            // Guarantee strictly increasing timestamps for spline fitting.
            let prev_t = state.timestamps.back().copied();
            let raw_t = state.start_time.elapsed().as_secs_f32();
            let t = match prev_t {
                Some(prev) if raw_t <= prev => prev + 1e-4,
                _ => raw_t,
            };
            let dt = prev_t
                .map(|prev| (t - prev).max(0.001))
                .unwrap_or_else(|| state.sample_period_sec.max(0.001));

            push_capped(&mut state.timestamps, t, cap);

            let total = state.sys.total_memory() as f32;
            let used = state.sys.used_memory() as f32;
            let mem_pct = if total > 0.0 {
                ((used / total) * 100.0).clamp(Y_MIN, Y_MAX)
            } else {
                0.0
            };
            push_capped(&mut state.mem_data, mem_pct, cap);

            let cpus = state.sys.cpus();
            for (buf, cpu) in state.cpu_data.iter_mut().zip(cpus.iter()) {
                let y = cpu.cpu_usage().clamp(Y_MIN, Y_MAX);
                push_capped(buf, y, cap);
            }

            // Sum non-loopback network traffic since last refresh and convert to KB/s.
            let mut rx_bytes: u64 = 0;
            let mut tx_bytes: u64 = 0;
            for (iface, data) in &state.networks {
                if is_loopback_interface(iface) {
                    continue;
                }
                rx_bytes = rx_bytes.saturating_add(data.received());
                tx_bytes = tx_bytes.saturating_add(data.transmitted());
            }
            let rx_kbps = (rx_bytes as f32 / 1024.0) / dt;
            let tx_kbps = (tx_bytes as f32 / 1024.0) / dt;
            push_capped(&mut state.net_rx_data, rx_kbps, cap);
            push_capped(&mut state.net_tx_data, tx_kbps, cap);

            state.rebuild_charts();

            if state.active_tab == ActiveTab::Processes {
                state.refresh_top_processes();
            }
        }

        MonitorMessage::SelectTab(tab) => {
            state.active_tab = tab;
            if tab == ActiveTab::Processes {
                state.refresh_top_processes();
            }
        }

        MonitorMessage::SetProcessSort(sort) => {
            state.process_sort = sort;
            state.rebuild_process_rows();
        }

        MonitorMessage::ProcessFilterChanged(filter) => {
            state.process_filter = filter;
            state.rebuild_process_rows();
        }

        MonitorMessage::IcedEvent(Event::Window(window::Event::Resized(size))) => {
            state.window_width = size.width as u32;
        }

        MonitorMessage::IcedEvent(Event::Keyboard(keyboard::Event::KeyPressed {
            key: keyboard::Key::Named(Named::Tab),
            modifiers,
            ..
        })) => {
            return if modifiers.shift() {
                focus_previous()
            } else {
                focus_next()
            };
        }

        MonitorMessage::ToggleMeanOnly => {
            state.show_mean_only = !state.show_mean_only;
            state.rebuild_charts();
        }

        MonitorMessage::ToggleSpline => {
            state.show_spline = !state.show_spline;
            state.rebuild_charts();
        }

        MonitorMessage::DecreaseRefreshRate => {
            state.set_sample_period(state.sample_period_sec - REFRESH_RATE_STEP_SEC);
        }

        MonitorMessage::IncreaseRefreshRate => {
            state.set_sample_period(state.sample_period_sec + REFRESH_RATE_STEP_SEC);
        }

        MonitorMessage::RefreshRateChanged(s) => {
            state.sample_period_input = s;
        }

        MonitorMessage::RefreshRateSubmit => {
            if let Ok(val) = state.sample_period_input.trim().parse::<f32>() {
                state.set_sample_period(val);
            } else {
                state.sample_period_input = format!("{:.2}", state.sample_period_sec);
            }
        }

        MonitorMessage::WindowTimeSpanChanged(s) => {
            state.window_time_span_input = s;
        }

        MonitorMessage::WindowTimeSpanSubmit => {
            if let Ok(mut w) = state.window_time_span_input.trim().parse::<f32>() {
                w = w.max(1.0);
                state.window_time_span = w;
                state.apply_new_capacity();
                state.window_time_span_input = format!("{w:.1}");
                state.rebuild_charts();
            } else {
                state.window_time_span_input = format!("{:.1}", state.window_time_span);
            }
        }

        MonitorMessage::SplineSmoothChanged(s) => {
            state.spline_smooth_input = s;
        }

        MonitorMessage::SplineSmoothSubmit => {
            if let Ok(s) = state.spline_smooth_input.trim().parse::<f32>() {
                let clamped = s.clamp(0.0, 1.0);
                state.spline_smooth = clamped;
                state.spline_smooth_input = format!("{clamped:.3}");
                state.rebuild_charts();
            } else {
                state.spline_smooth_input = format!("{:.3}", state.spline_smooth);
            }
        }

        _ => {}
    }

    Task::none()
}

/* ---------------------- view ---------------------- */

/// Active tab accent color (IDE-style underline).
const TAB_ACCENT_COLOR: Color = Color::from_rgb(0.12, 0.48, 0.92);
/// Active tab label color.
const TAB_ACTIVE_TEXT: Color = Color::from_rgb(0.10, 0.10, 0.12);
/// Inactive tab label color.
const TAB_INACTIVE_TEXT: Color = Color::from_rgb(0.45, 0.45, 0.48);
/// Inactive tab label color on mouse hover.
const TAB_HOVER_TEXT: Color = Color::from_rgb(0.20, 0.20, 0.24);

/// Build an IDE-style text-only tab (transparent background, 2px accent underline when active).
fn tab_button(
    label: &str,
    tab: ActiveTab,
    active: ActiveTab,
    width: f32,
) -> Element<'_, MonitorMessage> {
    let is_active = tab == active;

    let label_widget = text(label)
        .size(14)
        .width(Length::Fixed(width))
        .align_x(Horizontal::Center);

    let btn = button(label_widget)
        .on_press(MonitorMessage::SelectTab(tab))
        .padding([6, 4])
        .style(move |_theme: &Theme, status: button::Status| {
            let text_color = if is_active {
                TAB_ACTIVE_TEXT
            } else {
                match status {
                    button::Status::Hovered | button::Status::Pressed => TAB_HOVER_TEXT,
                    _ => TAB_INACTIVE_TEXT,
                }
            };
            button::Style {
                background: None,
                text_color,
                ..button::Style::default()
            }
        });

    let underline = container(Space::new().width(Length::Fixed(width + 8.0)).height(2)).style(
        move |_theme: &Theme| container::Style {
            background: is_active.then_some(TAB_ACCENT_COLOR.into()),
            ..container::Style::default()
        },
    );

    column![btn, underline].spacing(0).into()
}

/// Declarative UI composition: adaptive toolbar, IDE-style tab strip directly above the active
/// `cartesius` [`MultiChart`].
fn view(state: &MonitorState) -> Element<'_, MonitorMessage> {
    let tab_bar = column![
        row![
            tab_button(
                "CPU / Memory",
                ActiveTab::CpuMemory,
                state.active_tab,
                116.0
            ),
            tab_button("Network", ActiveTab::Network, state.active_tab, 84.0),
            tab_button("Processes", ActiveTab::Processes, state.active_tab, 96.0),
        ]
        .spacing(4)
        .align_y(Vertical::Center),
        rule::horizontal(1),
    ]
    .spacing(0);

    let btn_spline = button(text(if state.show_spline {
        "Spline off"
    } else {
        "Spline on"
    }))
    .on_press(MonitorMessage::ToggleSpline)
    .width(Length::Fixed(BUTTON_W))
    .height(Length::Fixed(BUTTON_H));

    let btn_rate_dec = button(text("−"))
        .on_press(MonitorMessage::DecreaseRefreshRate)
        .width(Length::Fixed(STEP_BTN_W))
        .height(Length::Fixed(BUTTON_H));

    let inp_rate = text_input("0.50", &state.sample_period_input)
        .on_input(MonitorMessage::RefreshRateChanged)
        .on_submit(MonitorMessage::RefreshRateSubmit)
        .padding(INPUT_PAD)
        .size(INPUT_FONT_PX)
        .width(Length::Fixed(INPUT_W));

    let btn_rate_inc = button(text("+"))
        .on_press(MonitorMessage::IncreaseRefreshRate)
        .width(Length::Fixed(STEP_BTN_W))
        .height(Length::Fixed(BUTTON_H));

    let refresh_control = row![btn_rate_dec, inp_rate, btn_rate_inc]
        .spacing(4)
        .align_y(Vertical::Center);

    let inp_window = text_input("60.0", &state.window_time_span_input)
        .on_input(MonitorMessage::WindowTimeSpanChanged)
        .on_submit(MonitorMessage::WindowTimeSpanSubmit)
        .padding(INPUT_PAD)
        .size(INPUT_FONT_PX)
        .width(Length::Fixed(INPUT_W));

    let inp_smooth = text_input("1.000", &state.spline_smooth_input)
        .on_input(MonitorMessage::SplineSmoothChanged)
        .on_submit(MonitorMessage::SplineSmoothSubmit)
        .padding(INPUT_PAD)
        .size(INPUT_FONT_PX)
        .width(Length::Fixed(INPUT_W));

    let lbl = |s: &str| -> Element<'static, MonitorMessage> {
        text(s.to_owned()).width(Length::Fixed(LABEL_W)).into()
    };

    // Tab-specific leading control: CPU mean toggle, live RX/TX summary, or process sort/filter.
    let tab_leading: Element<'_, MonitorMessage> = match state.active_tab {
        ActiveTab::CpuMemory => button(text(if state.show_mean_only {
            "All cpu"
        } else {
            "Mean only"
        }))
        .on_press(MonitorMessage::ToggleMeanOnly)
        .width(Length::Fixed(BUTTON_W))
        .height(Length::Fixed(BUTTON_H))
        .into(),
        ActiveTab::Network => {
            let rx = state.net_rx_data.back().copied().unwrap_or(0.0);
            let tx = state.net_tx_data.back().copied().unwrap_or(0.0);
            text(format!(
                "RX: {}   TX: {}",
                format_rate_kbps(rx),
                format_rate_kbps(tx)
            ))
            .into()
        }
        ActiveTab::Processes => {
            let btn_sort_cpu = button(text("Sort: CPU"))
                .on_press(MonitorMessage::SetProcessSort(ProcessSort::Cpu))
                .style(if state.process_sort == ProcessSort::Cpu {
                    button::primary
                } else {
                    button::secondary
                })
                .height(Length::Fixed(BUTTON_H));
            let btn_sort_mem = button(text("Sort: Mem"))
                .on_press(MonitorMessage::SetProcessSort(ProcessSort::Memory))
                .style(if state.process_sort == ProcessSort::Memory {
                    button::primary
                } else {
                    button::secondary
                })
                .height(Length::Fixed(BUTTON_H));
            let inp_filter = text_input("Filter process...", &state.process_filter)
                .on_input(MonitorMessage::ProcessFilterChanged)
                .padding(INPUT_PAD)
                .size(INPUT_FONT_PX)
                .width(Length::Fixed(160.0));
            row![
                btn_sort_cpu,
                btn_sort_mem,
                inp_filter,
                text(format!("Total: {}", state.total_processes)),
            ]
            .spacing(8)
            .align_y(Vertical::Center)
            .into()
        }
    };

    let compact = state.window_width < 980;
    let controls: Element<'_, MonitorMessage> = if state.active_tab == ActiveTab::Processes {
        row![tab_leading, text("refresh (s):"), refresh_control]
            .spacing(12)
            .align_y(Vertical::Center)
            .into()
    } else if compact {
        column![
            row![tab_leading, btn_spline]
                .spacing(8)
                .align_y(Vertical::Center),
            row![lbl("refresh rate (s):"), refresh_control]
                .spacing(8)
                .align_y(Vertical::Center),
            row![lbl("window (s):"), inp_window]
                .spacing(8)
                .align_y(Vertical::Center),
            row![lbl("smooth:"), inp_smooth]
                .spacing(8)
                .align_y(Vertical::Center),
        ]
        .spacing(8)
        .into()
    } else {
        row![
            tab_leading,
            btn_spline,
            text("refresh (s):"),
            refresh_control,
            text("window (s):"),
            inp_window,
            text("smooth:"),
            inp_smooth,
        ]
        .spacing(10)
        .align_y(Vertical::Center)
        .into()
    };

    let active_content: Element<'_, MonitorMessage> = match state.active_tab {
        ActiveTab::CpuMemory => container(state.cpu_mem_chart.to_element())
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        ActiveTab::Network => container(state.net_chart.to_element())
            .width(Length::Fill)
            .height(Length::Fill)
            .into(),
        ActiveTab::Processes => view_processes_table(state),
    };

    let main_panel = column![tab_bar, active_content]
        .spacing(4)
        .width(Length::Fill)
        .height(Length::Fill);

    column![controls, main_panel]
        .spacing(10)
        .padding(12)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Render the scrollable Top-Processes table for the Processes tab.
fn view_processes_table(state: &MonitorState) -> Element<'_, MonitorMessage> {
    let header_color = Color::from_rgb(0.35, 0.35, 0.40);
    let header = container(
        row![
            text("PID")
                .size(13)
                .color(header_color)
                .width(Length::Fixed(80.0))
                .align_x(Horizontal::Right),
            text("Process")
                .size(13)
                .color(header_color)
                .width(Length::Fill),
            text(if state.process_sort == ProcessSort::Cpu {
                "CPU % ▼"
            } else {
                "CPU %"
            })
            .size(13)
            .color(header_color)
            .width(Length::Fixed(100.0))
            .align_x(Horizontal::Right),
            text(if state.process_sort == ProcessSort::Memory {
                "Memory ▼"
            } else {
                "Memory"
            })
            .size(13)
            .color(header_color)
            .width(Length::Fixed(110.0))
            .align_x(Horizontal::Right),
        ]
        .spacing(12)
        .align_y(Vertical::Center),
    )
    .padding([8, 12]);

    let mut rows_col = column![].spacing(0);
    for (idx, proc_row) in state.top_processes.iter().enumerate() {
        let zebra = idx % 2 == 1;
        let row_bg = zebra.then_some(Color::from_rgb(0.96, 0.96, 0.97).into());
        let item = container(
            row![
                text(proc_row.pid.to_string())
                    .size(14)
                    .width(Length::Fixed(80.0))
                    .align_x(Horizontal::Right),
                text(proc_row.name.as_str()).size(14).width(Length::Fill),
                text(format!("{:.1} %", proc_row.cpu_usage))
                    .size(14)
                    .width(Length::Fixed(100.0))
                    .align_x(Horizontal::Right),
                text(format_memory_bytes(proc_row.memory_bytes))
                    .size(14)
                    .width(Length::Fixed(110.0))
                    .align_x(Horizontal::Right),
            ]
            .spacing(12)
            .align_y(Vertical::Center),
        )
        .padding([6, 12])
        .width(Length::Fill)
        .style(move |_theme: &Theme| container::Style {
            background: row_bg,
            ..container::Style::default()
        });
        rows_col = rows_col.push(item);
    }

    column![
        header,
        rule::horizontal(1),
        scrollable(rows_col)
            .width(Length::Fill)
            .height(Length::Fill),
    ]
    .spacing(0)
    .width(Length::Fill)
    .height(Length::Fill)
    .into()
}

/* -------------------- chart & buffer helpers ---------------------- */

/// Trim a [`VecDeque`] to at most `cap` elements and ensure capacity for one more push.
#[inline]
fn trim_and_reserve(buf: &mut VecDeque<f32>, cap: usize) {
    while buf.len() > cap {
        buf.pop_front();
    }
    if buf.capacity() < cap + 1 {
        buf.reserve(cap + 1 - buf.capacity());
    }
}

/// Push a sample onto a bounded [`VecDeque`], evicting the oldest element when full.
#[inline]
fn push_capped(buf: &mut VecDeque<f32>, val: f32, cap: usize) {
    while buf.len() >= cap {
        buf.pop_front();
    }
    buf.push_back(val);
}

/// Return `true` for loopback network interfaces (`lo`, `lo0`, etc.).
#[inline]
fn is_loopback_interface(name: &str) -> bool {
    name == "lo" || name.starts_with("lo0")
}

/// Format a throughput value in KB/s as a compact human-readable rate (`KB/s` or `MB/s`).
fn format_rate_kbps(kbps: f32) -> String {
    if kbps >= 1024.0 {
        format!("{:.2} MB/s", kbps / 1024.0)
    } else {
        format!("{kbps:.1} KB/s")
    }
}

/// Format a resident memory size in bytes as a compact human-readable string (`KB`, `MB`, or `GB`).
fn format_memory_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;

    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.0} KB", b / KB)
    }
}

/// Sort [`ProcessRow`] entries descending by the active [`ProcessSort`] criterion, with
/// deterministic tie-breaking by secondary metric and PID.
fn sort_process_rows(rows: &mut [ProcessRow], sort: ProcessSort) {
    rows.sort_by(|a, b| match sort {
        ProcessSort::Cpu => b
            .cpu_usage
            .total_cmp(&a.cpu_usage)
            .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
            .then_with(|| a.pid.cmp(&b.pid)),
        ProcessSort::Memory => b
            .memory_bytes
            .cmp(&a.memory_bytes)
            .then_with(|| b.cpu_usage.total_cmp(&a.cpu_usage))
            .then_with(|| a.pid.cmp(&b.pid)),
    });
}

/// Compute a padded upper Y-axis bound from the current window, floored at `min_upper`.
fn nice_upper_bound(values: &VecDeque<f32>, min_upper: f32) -> f32 {
    let peak = values
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(0.0_f32, f32::max);
    (peak * 1.15).max(min_upper)
}

/// Construct a styled [`SingleChart`] with explicit X/Y bounds and linked X-axis interaction.
#[allow(clippy::too_many_arguments)]
fn build_single_chart(
    title: &str,
    y_label: &str,
    x_min: f32,
    x_max: f32,
    y_min: f32,
    y_max: f32,
    linked_group: &str,
    series: Vec<Series>,
) -> SingleChart {
    SingleChart::new(title)
        .series(series)
        .x_label("Time (s)")
        .y_label(y_label)
        .with_x_min(x_min)
        .with_x_max(x_max)
        .with_y_min(y_min)
        .with_y_max(y_max)
        .with_linked_x_group(linked_group)
        .with_legend_position(LegendPosition::UpperLeft)
        .with_y_label_area_size(64)
        .with_minor_grid(false)
        .with_y_labels(10)
}

/// Compute the pointwise mean across all non-empty CPU series, right-aligned to the
/// shortest active buffer.
fn compute_mean_series(series_list: &[VecDeque<f32>]) -> Option<VecDeque<f32>> {
    let active: Vec<&VecDeque<f32>> = series_list.iter().filter(|s| !s.is_empty()).collect();
    if active.is_empty() {
        return None;
    }

    let min_len = active.iter().map(|s| s.len()).min()?;
    if min_len == 0 {
        return None;
    }

    let denom = active.len() as f32;
    let mut mean = VecDeque::with_capacity(min_len);
    for j in 0..min_len {
        let sum: f32 = active.iter().map(|s| s[s.len() - min_len + j]).sum();
        mean.push_back(sum / denom);
    }
    Some(mean)
}

/// Convert a `(timestamps, values)` pair into [`PointData`] points, optionally applying
/// a cubic smoothing spline via `spline-approx` and clamping `y` to `[y_min, y_max]`.
fn build_curve_points(
    timestamps: &VecDeque<f32>,
    values: &VecDeque<f32>,
    show_spline: bool,
    spline_smooth: f32,
    y_min: f32,
    y_max: f32,
) -> Vec<PointData> {
    let n = timestamps.len().min(values.len());
    if n == 0 {
        return Vec::new();
    }

    let t_offset = timestamps.len() - n;
    let v_offset = values.len() - n;

    let x: Vec<f32> = timestamps.iter().skip(t_offset).copied().collect();
    let y: Vec<f32> = values.iter().skip(v_offset).copied().collect();

    if show_spline
        && n >= SPLINE_MIN_POINTS
        && let Ok(spline) = CubicSmoothingSpline::new(&x, &y)
            .with_smooth(spline_smooth)
            .fit()
    {
        let m = ((n - 1) * SPLINE_UPSAMPLE).max(2);
        let xi = Array1::linspace(x[0], x[n - 1], m);
        if let Ok(yi) = spline.eval_1d(&xi) {
            return xi
                .iter()
                .zip(yi.iter())
                .map(|(&tx, &ty)| PointData::new(tx, ty.clamp(y_min, y_max)))
                .collect();
        }
    }

    x.into_iter()
        .zip(y)
        .map(|(tx, ty)| PointData::new(tx, ty.clamp(y_min, y_max)))
        .collect()
}

/// Convert HSL (`h` in degrees `0..360`, `s` and `l` in `0..=1`) to an `[r, g, b]` triple.
fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h as i32) / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    [
        ((r + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((g + m).clamp(0.0, 1.0) * 255.0).round() as u8,
        ((b + m).clamp(0.0, 1.0) * 255.0).round() as u8,
    ]
}

/// Generate a distinct RGB color for CPU series index `i` out of `total` series.
fn series_color_rgb(i: usize, total: usize) -> [u8; 3] {
    let hue = (i as f32) * (360.0 / (total.max(1) as f32));
    hsl_to_rgb(hue % 360.0, 0.72, 0.50)
}

/// Resolve a bundled resource path relative to the macOS `.app` bundle's
/// `Contents/Resources` directory, falling back to the relative path in dev runs.
#[allow(dead_code)]
fn resource_path(rel: impl AsRef<Path>) -> PathBuf {
    let exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(_) => return PathBuf::from(rel.as_ref()),
    };

    if let Some(macos_dir) = exe.parent()
        && macos_dir.ends_with("MacOS")
        && let Some(contents_dir) = macos_dir.parent()
    {
        return contents_dir.join("Resources").join(rel.as_ref());
    }

    PathBuf::from(rel.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capacity_covers_window_duration() {
        assert_eq!(capacity_for(0.5, 60.0), 121);
        assert_eq!(capacity_for(1.0, 10.0), 11);
    }

    #[test]
    fn curve_points_clamp_and_smooth() {
        let ts: VecDeque<f32> = [0.0, 1.0, 2.0, 3.0, 4.0].into_iter().collect();
        let ys: VecDeque<f32> = [10.0, 25.0, 40.0, 30.0, 50.0].into_iter().collect();

        let raw = build_curve_points(&ts, &ys, false, 1.0, Y_MIN, Y_MAX);
        assert_eq!(raw.len(), 5);

        let smooth = build_curve_points(&ts, &ys, true, 0.9, Y_MIN, Y_MAX);
        assert_eq!(smooth.len(), 4 * SPLINE_UPSAMPLE);
        assert!(smooth.iter().all(|p| (Y_MIN..=Y_MAX).contains(&p.y)));
    }

    #[test]
    fn mean_series_averages_active_cores() {
        let c0: VecDeque<f32> = [10.0, 20.0, 30.0].into_iter().collect();
        let c1: VecDeque<f32> = [30.0, 40.0, 50.0].into_iter().collect();
        let mean = compute_mean_series(&[c0, c1]).expect("non-empty mean");
        assert_eq!(mean, VecDeque::from([20.0, 30.0, 40.0]));
    }

    #[test]
    fn rate_formatting_switches_units() {
        assert_eq!(format_rate_kbps(512.34), "512.3 KB/s");
        assert_eq!(format_rate_kbps(2048.0), "2.00 MB/s");
    }

    #[test]
    fn upper_bound_respects_floor_and_headroom() {
        let empty = VecDeque::new();
        assert_eq!(nice_upper_bound(&empty, 10.0), 10.0);
        let peak = VecDeque::from([5.0, 100.0, 20.0]);
        assert!((nice_upper_bound(&peak, 10.0) - 115.0).abs() < 1e-4);
    }

    #[test]
    fn memory_formatting_scales_units() {
        assert_eq!(format_memory_bytes(512 * 1024), "512 KB");
        assert_eq!(format_memory_bytes(256 * 1024 * 1024), "256.0 MB");
        assert_eq!(format_memory_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
    }

    #[test]
    fn process_rows_sort_by_cpu_and_memory() {
        let mut rows = vec![
            ProcessRow {
                pid: 1,
                name: "a".into(),
                cpu_usage: 12.0,
                memory_bytes: 500,
            },
            ProcessRow {
                pid: 2,
                name: "b".into(),
                cpu_usage: 45.0,
                memory_bytes: 100,
            },
        ];

        sort_process_rows(&mut rows, ProcessSort::Cpu);
        assert_eq!(rows[0].pid, 2);

        sort_process_rows(&mut rows, ProcessSort::Memory);
        assert_eq!(rows[0].pid, 1);
    }
}
