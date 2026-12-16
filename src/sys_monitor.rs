//! CPU & Memory usage monitor built with `iced` 0.14 and `cartesius`.
//!
//! This program samples per-CPU utilization and overall memory usage using
//! `sysinfo`, then renders two real-time interactive 2D charts (CPU and Memory)
//! stacked vertically inside a `cartesius::MultiChart` with synchronized X axes.
//!
//! The UI provides controls for:
//! - Toggling between showing all CPU cores vs. only the mean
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
use iced::alignment::Vertical;
use iced::keyboard;
use iced::keyboard::key::Named;
use iced::time::{self, Duration};
use iced::widget::operation::{focus_next, focus_previous};
use iced::widget::{button, column, container, row, text, text_input};
use iced::{Element, Event, Length, Subscription, Task, window};
use ndarray::Array1;
use spline_approx::CubicSmoothingSpline;
use sysinfo::{MINIMUM_CPU_UPDATE_INTERVAL, System};

/* ---------------- configuration ---------------- */

/// Lower bound of the charted Y-axis (percentage).
const Y_MIN: f32 = 0.0;
/// Upper bound of the charted Y-axis (percentage).
const Y_MAX: f32 = 100.0;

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
/// RGB color used for emphasized mean CPU and memory lines.
const MEAN_LINE_COLOR: [u8; 3] = [30, 30, 30];
/// Shared X-axis synchronization group connecting the CPU and Memory charts.
const LINKED_X_GROUP: &str = "sys_monitor_time";

/// Tile index of the CPU chart inside [`MultiChart`].
const CPU_TILE_IDX: usize = 0;
/// Tile index of the Memory chart inside [`MultiChart`].
const MEM_TILE_IDX: usize = 1;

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
    // Initialize Apple's Unified Logging System
    let _ = oslog::OsLogger::new("eu.aweirich.sysmonitor")
        .level_filter(log::LevelFilter::Debug)
        .init();

    iced::application(MonitorState::new, update, view)
        .title("CPU/Memory Usage Monitor")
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

/// Messages representing all user and system events that mutate [`MonitorState`].
#[derive(Debug, Clone)]
enum MonitorMessage {
    /// Periodic sampling tick for CPU and memory usage.
    Tick,
    /// Relay of raw `iced` window and keyboard events.
    IcedEvent(Event),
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

/// Application state holding `sysinfo` handle, rolling time-series buffers,
/// UI controls, and the `cartesius` [`MultiChart`] widget.
struct MonitorState {
    /// `sysinfo` system inspector.
    sys: System,
    /// Monotonic start instant used to derive elapsed sample timestamps (seconds).
    start_time: Instant,
    /// Elapsed timestamps (in seconds) corresponding to each sample column.
    timestamps: VecDeque<f32>,
    /// Per-CPU rolling buffers of utilization percentages (`0..=100`).
    cpu_data: Vec<VecDeque<f32>>,
    /// Memory utilization rolling buffer (`0..=100`).
    mem_data: VecDeque<f32>,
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
    /// Two-tile vertical `cartesius` dashboard (CPU top, Memory bottom).
    multi_chart: MultiChart,
}

impl MonitorState {
    /// Initialize the state, warm up `sysinfo`, and build the initial [`MultiChart`].
    fn new() -> Self {
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        std::thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL);
        sys.refresh_cpu_usage();
        sys.refresh_memory();

        let sample_period_sec = DEFAULT_SAMPLE_PERIOD_SEC;
        let window_time_span = DEFAULT_WINDOW_TIME_SPAN_SEC;
        let spline_smooth = DEFAULT_SPLINE_SMOOTH;
        let cap = capacity_for(sample_period_sec, window_time_span);

        let cpu_count = sys.cpus().len();
        let cpu_data = (0..cpu_count)
            .map(|_| VecDeque::with_capacity(cap + 1))
            .collect();

        let cpu_chart = build_single_chart("CPU Usage (%)", -window_time_span, 0.0, Vec::new());
        let mem_chart = build_single_chart("Memory Usage (%)", -window_time_span, 0.0, Vec::new());
        let multi_chart = MultiChart::new(vec![
            GridItem::from(cpu_chart),
            GridItem::from(mem_chart),
        ])
        .with_grid(2, 1)
        .with_theme(ChartTheme::light());

        Self {
            sys,
            start_time: Instant::now(),
            timestamps: VecDeque::with_capacity(cap + 1),
            cpu_data,
            mem_data: VecDeque::with_capacity(cap + 1),
            show_mean_only: false,
            show_spline: true,
            sample_period_sec,
            sample_period_input: format!("{sample_period_sec:.2}"),
            window_time_span,
            window_time_span_input: format!("{window_time_span:.1}"),
            spline_smooth,
            spline_smooth_input: format!("{spline_smooth:.3}"),
            window_width: 1000,
            multi_chart,
        }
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
        while self.timestamps.len() > cap {
            self.timestamps.pop_front();
        }
        if self.timestamps.capacity() < cap + 1 {
            self.timestamps.reserve(cap + 1 - self.timestamps.capacity());
        }

        for buf in &mut self.cpu_data {
            while buf.len() > cap {
                buf.pop_front();
            }
            if buf.capacity() < cap + 1 {
                buf.reserve(cap + 1 - buf.capacity());
            }
        }

        while self.mem_data.len() > cap {
            self.mem_data.pop_front();
        }
        if self.mem_data.capacity() < cap + 1 {
            self.mem_data.reserve(cap + 1 - self.mem_data.capacity());
        }
    }

    /// Rebuild both `cartesius` tiles from the current rolling buffers and display settings.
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

        let _ = self.multi_chart.update_chart(CPU_TILE_IDX, |chart| {
            *chart = build_single_chart("CPU Usage (%)", x_min, x_max, cpu_series);
        });

        // --- Memory chart series ---
        let mem_pts = build_curve_points(
            &self.timestamps,
            &self.mem_data,
            self.show_spline,
            self.spline_smooth,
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

        let _ = self.multi_chart.update_chart(MEM_TILE_IDX, |chart| {
            *chart = build_single_chart("Memory Usage (%)", x_min, x_max, mem_series);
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

            let cap = capacity_for(state.sample_period_sec, state.window_time_span);

            // Guarantee strictly increasing timestamps for spline fitting.
            let raw_t = state.start_time.elapsed().as_secs_f32();
            let t = match state.timestamps.back().copied() {
                Some(prev) if raw_t <= prev => prev + 1e-4,
                _ => raw_t,
            };
            if state.timestamps.len() >= cap {
                state.timestamps.pop_front();
            }
            state.timestamps.push_back(t);

            let total = state.sys.total_memory() as f32;
            let used = state.sys.used_memory() as f32;
            let mem_pct = if total > 0.0 {
                ((used / total) * 100.0).clamp(Y_MIN, Y_MAX)
            } else {
                0.0
            };
            if state.mem_data.len() >= cap {
                state.mem_data.pop_front();
            }
            state.mem_data.push_back(mem_pct);

            let cpus = state.sys.cpus();
            for (buf, cpu) in state.cpu_data.iter_mut().zip(cpus.iter()) {
                let y = cpu.cpu_usage().clamp(Y_MIN, Y_MAX);
                if buf.len() >= cap {
                    buf.pop_front();
                }
                buf.push_back(y);
            }

            state.rebuild_charts();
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

/// Declarative UI composition: adaptive toolbar above the `cartesius` [`MultiChart`].
fn view(state: &MonitorState) -> Element<'_, MonitorMessage> {
    let btn_mean = button(text(if state.show_mean_only {
        "All cpu"
    } else {
        "Mean only"
    }))
    .on_press(MonitorMessage::ToggleMeanOnly)
    .width(Length::Fixed(BUTTON_W))
    .height(Length::Fixed(BUTTON_H));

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

    let compact = state.window_width < 980;
    let controls: Element<'_, MonitorMessage> = if compact {
        column![
            row![btn_mean, btn_spline]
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
            btn_mean,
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

    let charts = container(state.multi_chart.to_element())
        .width(Length::Fill)
        .height(Length::Fill);

    column![controls, charts]
        .spacing(12)
        .padding(12)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/* -------------------- chart helpers ---------------------- */

/// Construct a styled [`SingleChart`] with fixed 0–100% Y bounds, sliding X bounds,
/// and synchronized X-axis interaction.
fn build_single_chart(
    title: &str,
    x_min: f32,
    x_max: f32,
    series: Vec<Series>,
) -> SingleChart {
    SingleChart::new(title)
        .series(series)
        .x_label("Time (s)")
        .y_label("Usage (%)")
        .with_x_min(x_min)
        .with_x_max(x_max)
        .with_y_min(Y_MIN)
        .with_y_max(Y_MAX)
        .with_linked_x_group(LINKED_X_GROUP)
        .with_legend_position(LegendPosition::UpperLeft)
        .with_y_label_area_size(58)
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
/// a cubic smoothing spline via `spline-approx`.
fn build_curve_points(
    timestamps: &VecDeque<f32>,
    values: &VecDeque<f32>,
    show_spline: bool,
    spline_smooth: f32,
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
                .map(|(&tx, &ty)| PointData::new(tx, ty.clamp(Y_MIN, Y_MAX)))
                .collect();
        }
    }

    x.into_iter()
        .zip(y)
        .map(|(tx, ty)| PointData::new(tx, ty.clamp(Y_MIN, Y_MAX)))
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

        let raw = build_curve_points(&ts, &ys, false, 1.0);
        assert_eq!(raw.len(), 5);

        let smooth = build_curve_points(&ts, &ys, true, 0.9);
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
}
