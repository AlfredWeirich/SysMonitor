//! CPU & Memory usage monitor built with `iced`.
//!
//! This program samples per‑CPU utilization and overall memory usage using
//! `sysinfo`, then renders two real‑time charts (CPU and Memory) using
//! `iced::widget::canvas`. The UI provides controls for:
//!
//! - Toggling between showing all CPU cores vs. only the mean
//! - Enabling/disabling cubic smoothing splines for prettier lines
//! - Adjusting the sampling period (refresh rate)
//! - Adjusting the visible time window length
//! - Adjusting the spline smoothness parameter
//!
//! The charts are right‑aligned over a sliding window. X‑axis ticks are time‑
//! based and automatically derived from the current sampling period; Y‑axis is
//! fixed to 0–100%. The mean CPU usage line is highlighted with a thicker
//! stroke. When splines are enabled, cubic smoothing splines are computed for
//! smoother visualization without altering the underlying data buffers.

use iced::alignment::{Horizontal, Vertical};
use iced::keyboard;
use iced::keyboard::key::Named;
use iced::time;
use iced::time::Duration;
use iced::widget::canvas::{Canvas, Frame, Geometry, Path, Program, Stroke, Style, Text};
use iced::widget::focus_next;
use iced::widget::focus_previous;
use iced::widget::{button, column, row, text, text_input};
use iced::{Element, Length, Task, Theme};
use iced::{Event, Subscription, window};
use iced_fonts::REQUIRED_FONT_BYTES;

use iced_aw::number_input;

use std::collections::VecDeque;

use sysinfo::{MINIMUM_CPU_UPDATE_INTERVAL, System};

use ndarray::Array1;

use tiny_spline_approx::CubicSmoothingSpline;

/* ---------------- configuration ---------------- */

// number of lines / CPUs is dynamic (from sysinfo)
/// Lower bound of the charted Y‑axis (percentage).
const Y_MIN: f32 = 0.0;
/// Upper bound of the charted Y‑axis (percentage).
const Y_MAX: f32 = 100.0;

// time & ticks (window and sampling period are dynamic)
/// Minor X‑axis tick cadence in seconds.
const MINOR_TICK_EVERY_S: usize = 1; // minor tick every 1s
/// Major X‑axis tick cadence in seconds.
const MAJOR_TICK_EVERY_S: usize = 5; // major tick every 5s
/// Default visible time span of the sliding window, in seconds.
const DEFAULT_WINDOW_TIME_SPAN_SEC: f32 = 60.0; // default visible time span in seconds

// --- spline rendering tweaks (view-time only) ---
/// Minimum sample count required before attempting a spline fit.
const SPLINE_MIN_POINTS: usize = 4; // need at least this many to fit a spline
/// Number of upsampled segments per original step (visual smoothness).
const SPLINE_UPSAMPLE: usize = 4; // segments per original step (higher = smoother)
/// Spline smoothness in [0, 1]: 1.0 = interpolation; 0.0 = least‑squares.
const DEFAULT_SPLINE_SMOOTH: f32 = 1.0; // 1.0: interpolation, 0.0: least-squares approx.
/// Thickness of the mean CPU usage line.
const MEAN_LINE_WIDTH: f32 = 3.0; // width of the mean line

// --- UI sizing ---
/// Default button width in logical pixels.
const BUTTON_W: f32 = 140.0;
/// Default button height in logical pixels.
const BUTTON_H: f32 = 32.0;
/// Text input width in logical pixels.
const INPUT_W: f32 = 120.0;
/// Text input inner padding.
const INPUT_PAD: u16 = 6;
/// Text input font size in device‑independent pixels.
const INPUT_FONT_PX: f32 = 16.0;
/// Fixed label width for compact alignment.
const LABEL_W: f32 = 110.0; // tweak to taste

/// Compute the ring buffer capacity given a sampling period and a visible window
/// length. The `+1` ensures that `CAPACITY-1` intervals exactly cover the
/// requested window duration.
#[inline(always)]
fn capacity_for(sample_period_sec: f32, window_sec: f32) -> usize {
    // +1 so that CAPACITY-1 spacing covers window_sec exactly
    let cap = (window_sec / sample_period_sec.max(0.001)).ceil() as usize + 1;
    cap
}

/// Entry point: configures the `iced` application, including dynamic
/// subscriptions for the ticker (based on the current sampling period) and
/// event relay. The `sysinfo` font is registered for consistent rendering.
pub fn main() -> iced::Result {
    iced::application("CPU/Memory Usage Monitor", update, view)
        // dynamic subscription: follows state.sample_period()
        .subscription(|state: &MonitorState| {
            Subscription::batch([
                time::every(state.sample_period()).map(|_| MonitorMessage::Tick),
                iced::event::listen().map(MonitorMessage::IcedEvent),
            ])
        })
        .settings(iced::Settings::default())
        .font(REQUIRED_FONT_BYTES)
        .run_with(|| (MonitorState::new(), Task::none()))
}

/* ---------------- state & messages ---------------- */

/// Messages represent all user and system events that can mutate the state.
#[derive(Debug, Clone)]
enum MonitorMessage {
    /// Periodic timer tick: triggers sampling of CPU & memory.
    Tick,
    /// Toggle between showing only the mean CPU line or all cores.
    ToggleMeanOnly,
    /// Toggle spline rendering on/off.
    ToggleSpline,
    /// Text input change for window length (seconds).
    WindowTimeSpanChanged(String),
    /// Submission/enter for window length.
    WindowTimeSpanSubmit,
    /// Text input change for spline smoothness factor.
    SplineSmoothChanged(String),
    /// Submission/enter for spline smoothness.
    SplineSmoothSubmit,
    /// Raw iced event (keyboard, window resize, etc.).
    IcedEvent(Event),
    /// Number input change for refresh rate (seconds).
    RefreshRateChanged(f32),
}

/// Application state. Holds the sampled data series, UI toggles, and runtime
/// controls (sampling period, window span, spline parameters, and window size).
struct MonitorState {
    /// System handle for querying CPU/memory stats.
    sys: System,
    /// Per‑CPU usage buffers; one deque per CPU core.
    cpu_data: Vec<VecDeque<f32>>, // one deque per CPU
    /// Overall memory usage buffer (%), sampled in lockstep with CPU.
    mem_data: VecDeque<f32>, // overall memory usage (%)
    /// Monotonic sample counter; used for time labels & alignment.
    sample_idx: u64,
    /// If `true`, only the mean CPU usage line is rendered.
    show_mean_only: bool,
    /// If `true`, attempt to render series using cubic smoothing splines.
    show_spline: bool,
    /// Sampling period in seconds (updated at runtime via the number input).
    sample_period_sec: f32,
    /// Currently configured visible window span (seconds).
    window_time_span: f32,
    /// Text field mirror of `window_time_span` (for editing/validation).
    window_time_span_input: String,
    /// Spline smoothness parameter in [0, 1].
    spline_smooth: f32,
    /// Text field mirror of `spline_smooth` (for editing/validation).
    spline_smooth_input: String,
    /// Latest known window width in pixels (tracked on resize).
    window_width: u32,
    /// Latest known window height in pixels (tracked on resize).
    window_height: u32,
}

impl MonitorState {
    /// Initialize the state and warm up `sysinfo` so that the first
    /// `cpu_usage()` calls return meaningful values. Also sets up initial
    /// buffer capacities based on the default sampling period and time window.
    fn new() -> Self {
        // Warm up sysinfo so cpu_usage() returns meaningful values
        let mut sys = System::new();
        sys.refresh_cpu_usage();
        std::thread::sleep(MINIMUM_CPU_UPDATE_INTERVAL);
        sys.refresh_cpu_usage();
        sys.refresh_memory();

        // Initial settings
        let sample_period_sec = 0.5;
        let target_window_sec = DEFAULT_WINDOW_TIME_SPAN_SEC;
        let spline_smooth = DEFAULT_SPLINE_SMOOTH;

        let cap = capacity_for(sample_period_sec, target_window_sec);

        // Initialize deques to actual CPU count
        let cpu_count = sys.cpus().len();
        let data = (0..cpu_count)
            .map(|_| VecDeque::with_capacity(cap + 1))
            .collect();

        Self {
            sys,
            cpu_data: data,
            mem_data: VecDeque::with_capacity(cap + 1),
            sample_idx: 0,
            show_mean_only: false,
            show_spline: true, // start with spline ON
            sample_period_sec,
            window_time_span: target_window_sec,
            window_time_span_input: format!("{:.1}", target_window_sec),
            spline_smooth,
            spline_smooth_input: format!("{:.3}", spline_smooth),
            window_width: 800,
            window_height: 800,
        }
    }

    /// Convert the floating‑point sampling period into an `iced::time::Duration`
    /// for scheduling the ticker subscription.
    fn sample_period(&self) -> Duration {
        let ms = (self.sample_period_sec.max(0.01) * 1000.0).round() as u64;
        Duration::from_millis(ms)
    }

    /// Re‑sizes (and trims) the ring buffers to match the latest sampling
    /// period and visible window span. Keeps the memory buffer in sync with the
    /// per‑CPU buffers.
    fn apply_new_capacity(&mut self) {
        let cap = capacity_for(self.sample_period_sec, self.window_time_span);
        for buf in &mut self.cpu_data {
            while buf.len() > cap {
                buf.pop_front();
            }
            if buf.capacity() < cap + 1 {
                buf.reserve(cap + 1 - buf.capacity());
            }
        }
        // keep mem_data in sync
        while self.mem_data.len() > cap {
            self.mem_data.pop_front();
        }
        if self.mem_data.capacity() < cap + 1 {
            self.mem_data.reserve(cap + 1 - self.mem_data.capacity());
        }
    }
}

/* --------------------- update --------------------- */

/// Central update function handling all `MonitorMessage`s. Mutates state and
/// returns any follow‑up `Task` (such as focus changes); most branches return
/// `Task::none()` as the app is driven primarily by subscriptions and immediate
/// state changes.
fn update(state: &mut MonitorState, message: MonitorMessage) -> Task<MonitorMessage> {
    match message {
        MonitorMessage::RefreshRateChanged(val) => {
            // Clamp to two decimals for stable rendering & logging.
            let new_val = (val * 100.0).round() / 100.0;
            // println!("Value changed to {}", new_val);
            state.sample_period_sec = new_val;
            state.apply_new_capacity();
        }
        MonitorMessage::Tick => {
            // Sample CPUs and memory on each tick.
            state.sys.refresh_cpu_usage();
            state.sys.refresh_memory();
            let total = state.sys.total_memory() as f32; // KiB
            let used = state.sys.used_memory() as f32; // KiB
            if total > 0.0 {
                // Convert to percent and ring‑buffer it.
                let mem_pct = ((used / total) * 100.0).clamp(Y_MIN, Y_MAX);
                let cap = capacity_for(state.sample_period_sec, state.window_time_span);
                if state.mem_data.len() == cap {
                    state.mem_data.pop_front();
                }
                state.mem_data.push_back(mem_pct);
            }

            let cpus = state.sys.cpus();
            let cpu_count = cpus.len();

            let cap = capacity_for(state.sample_period_sec, state.window_time_span);
            for (i, _item) in cpus.iter().enumerate().take(cpu_count) {
                let y = cpus[i].cpu_usage().clamp(Y_MIN, Y_MAX);
                let buf = &mut state.cpu_data[i];
                if buf.len() == cap {
                    buf.pop_front();
                }
                buf.push_back(y);
            }

            state.sample_idx += 1;
        }

        MonitorMessage::IcedEvent(Event::Window(window::Event::Resized(size))) => {
            // Track latest window dimensions to adapt layout & canvas height.
            state.window_width = size.width as u32;
            state.window_height = size.height as u32;
        }

        MonitorMessage::IcedEvent(Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            modifiers,
            ..
        })) => {
            use iced::keyboard::Key;

            if key == Key::Named(Named::Tab) {
                // Cycle focus among text inputs with Tab / Shift+Tab.
                return if modifiers.shift() {
                    focus_previous()
                } else {
                    focus_next()
                };
            }
        }

        MonitorMessage::ToggleMeanOnly => {
            state.show_mean_only = !state.show_mean_only;
        }

        MonitorMessage::ToggleSpline => {
            state.show_spline = !state.show_spline;
        }

        MonitorMessage::WindowTimeSpanChanged(s) => {
            state.window_time_span_input = s;
        }

        MonitorMessage::WindowTimeSpanSubmit => {
            // Validate and apply new window length.
            if let Ok(mut w) = state.window_time_span_input.trim().parse::<f32>() {
                w = w.max(1.0); // minimal sensible window
                state.window_time_span = w;
                state.apply_new_capacity();
                state.window_time_span_input = format!("{:.1}", w);
            }
        }

        MonitorMessage::SplineSmoothChanged(s) => {
            state.spline_smooth_input = s;
        }

        MonitorMessage::SplineSmoothSubmit => {
            // Clamp smoothness to [0, 1] for the cubic smoothing spline.
            if let Ok(mut s) = state.spline_smooth_input.trim().parse::<f32>() {
                s = s.min(1.0);
                s = s.max(0.0);
                state.spline_smooth = s;
                state.spline_smooth_input = format!("{:.3}", s);
            }
        }
        _ => {}
    }
    Task::none()
}

/* ---------------------- view ---------------------- */

/// Declarative UI composition. Builds the control row/column (depending on
/// width), then two `Canvas` widgets for CPU and Memory charts. The chart
/// heights scale as a fraction of the current window height with a minimum for
/// small windows.
fn view(state: &MonitorState) -> Element<'_, MonitorMessage> {
    // build the individual widgets once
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

    // fixed-width label helper
    let lbl = |s: &str| -> iced::Element<'static, MonitorMessage> {
        iced::widget::text(s.to_owned())
            .width(iced::Length::Fixed(LABEL_W))
            .into()
    };
    let label_refresh_rate = lbl("refresh rate (s):");
    let refresh_rate = number_input(
        &state.sample_period_sec,
        MINIMUM_CPU_UPDATE_INTERVAL.as_secs_f32()..,
        MonitorMessage::RefreshRateChanged,
    )
    .style(number_input::number_input::primary)
    .step(0.1);

    // layout: compact if window width is small
    let compact = state.window_width < 980;

    let controls: Element<_> = if compact {
        column![
            row![btn_mean, btn_spline]
                .spacing(8)
                .align_y(Vertical::Center),
            row![label_refresh_rate, refresh_rate]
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
            text("  refresh rate (s): "),
            refresh_rate,
            text("  window (s): "),
            inp_window,
            text("  smooth: "),
            inp_smooth,
        ]
        .spacing(12)
        .into()
    };

    let cpu_plot = CpuPlot {
        data: &state.cpu_data,
        sample_idx: state.sample_idx,
        sample_period_sec: state.sample_period_sec,
        window_time_span: state.window_time_span,
        show_mean_only: state.show_mean_only,
        show_spline: state.show_spline,
        spline_smooth: state.spline_smooth,
        title: Some("CPU Usage (%)"),
        mean_line: true,
    };

    let mem_plot = MemoryPlot {
        data: &state.mem_data,
        sample_idx: state.sample_idx,
        sample_period_sec: state.sample_period_sec,
        window_time_span: state.window_time_span,
        show_spline: state.show_spline,
        spline_smooth: state.spline_smooth,
        title: Some("Memory Usage (%)"),
    };

    column![
        controls,
        Canvas::new(cpu_plot)
            .width(Length::Fill)
            .height(Length::Fixed(
                (state.window_height as f32 * 0.45).max(200.0)
            )),
        Canvas::new(mem_plot)
            .width(Length::Fill)
            .height(Length::Fixed(
                (state.window_height as f32 * 0.45).max(200.0)
            )),
    ]
    .padding(16)
    .into()
}

/* -------------------- canvas ---------------------- */

/// Canvas program that draws the CPU usage chart. Supports rendering either all
/// cores or only the mean line, with optional spline smoothing. X‑axis ticks
/// are aligned to the global sample index so labels stay stable during scroll.
struct CpuPlot<'a> {
    /// Per‑CPU series buffers.
    data: &'a [VecDeque<f32>],
    /// Global sample counter at render time.
    sample_idx: u64,
    /// Sampling period in seconds.
    sample_period_sec: f32,
    /// Visible window length in seconds.
    window_time_span: f32,
    /// If `true`, only the mean line is drawn.
    show_mean_only: bool,
    /// If `true`, draw splines where possible; otherwise draw polylines.
    show_spline: bool,
    /// Spline smoothness parameter.
    spline_smooth: f32,
    /// Optional chart title.
    title: Option<&'static str>,
    /// Whether to draw the emphasized mean line.
    mean_line: bool,
}

impl<'a> Program<MonitorMessage> for CpuPlot<'a> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        theme: &Theme,
        bounds: iced::Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let bg = theme.palette().background;
        let fg = theme.palette().text;

        // background
        frame.fill_rectangle([0.0, 0.0].into(), frame.size(), bg);

        // plot area with padding
        let pad = 32.0;
        let origin = iced::Point::new(pad, pad);
        let size = iced::Size::new(
            (frame.width() - pad * 2.0).max(50.0),
            (frame.height() - pad * 2.0).max(50.0),
        );

        // translate to plot origin
        frame.translate(iced::Vector::new(origin.x, origin.y));

        // optional title
        if let Some(t) = self.title {
            frame.fill_text(Text {
                content: t.to_string(),
                position: iced::Point::new(0.0, -10.0),
                color: fg,
                size: iced::Pixels(14.0),
                horizontal_alignment: Horizontal::Left,
                vertical_alignment: Vertical::Bottom,
                ..Default::default()
            });
        }

        // x-axis at y=0
        let y0 = map_y(0.0, size.height);
        frame.stroke(
            &Path::line(iced::Point::new(0.0, y0), iced::Point::new(size.width, y0)),
            Stroke {
                width: 1.0,
                style: Style::Solid(iced::Color { a: 0.25, ..fg }),
                ..Default::default()
            },
        );
        // border rectangle
        frame.stroke(
            &Path::rectangle(iced::Point::ORIGIN, size),
            Stroke {
                width: 1.0,
                style: Style::Solid(iced::Color { a: 0.4, ..fg }),
                ..Default::default()
            },
        );

        // fixed spacing across dynamic capacity, right-aligned
        let w = size.width;
        let h = size.height;

        // horizontal grid lines at 20%, 40%, 60%, 80%, 100% + labels
        for pct in (20..=100).step_by(20) {
            let y = map_y(pct as f32, h);
            // grid line
            frame.stroke(
                &Path::line(iced::Point::new(0.0, y), iced::Point::new(w, y)),
                Stroke {
                    width: 1.0,
                    style: Style::Solid(iced::Color { a: 0.12, ..fg }),
                    ..Default::default()
                },
            );
            // label on the left edge
            frame.fill_text(Text {
                content: format!("{}%", pct),
                position: iced::Point::new(-6.0, y),
                color: iced::Color { a: 0.6, ..fg },
                size: iced::Pixels(11.0),
                horizontal_alignment: Horizontal::Right,
                vertical_alignment: Vertical::Center,
                ..Default::default()
            });
        }

        let cap = capacity_for(self.sample_period_sec, self.window_time_span);
        let dx = if cap > 1 { w / ((cap as f32) - 1.0) } else { w };

        // --- X-axis ticks & labels (time-based) ---
        let n = self.data.first().map(|d| d.len()).unwrap_or(0);
        if n >= 2 {
            // right-align current window of n samples
            let start_x = w - ((n as f32 - 1.0) * dx);
            let bottom_y = h;

            // absolute sample index at the leftmost visible column
            let left_index = self.sample_idx.saturating_sub((n as u64).saturating_sub(1));

            let sps = (1.0 / self.sample_period_sec).round() as u64;
            let minor_every = (MINOR_TICK_EVERY_S as u64) * sps.max(1);
            let major_every = (MAJOR_TICK_EVERY_S as u64) * sps.max(1);

            // first minor tick that aligns with a column
            let first_minor_i = {
                let rem = left_index % minor_every;
                if rem == 0 {
                    0
                } else {
                    (minor_every - rem) as usize
                }
            };

            let mut i = first_minor_i;
            while i < n {
                let global = left_index + i as u64;
                let x = start_x + (i as f32) * dx;

                // minor tick
                frame.stroke(
                    &Path::line(
                        iced::Point::new(x, bottom_y - 6.0),
                        iced::Point::new(x, bottom_y),
                    ),
                    Stroke {
                        width: 1.0,
                        style: Style::Solid(iced::Color { a: 0.35, ..fg }),
                        ..Default::default()
                    },
                );

                // major tick + grid + label
                if major_every != 0 && global % major_every == 0 {
                    frame.stroke(
                        &Path::line(
                            iced::Point::new(x, bottom_y - 10.0),
                            iced::Point::new(x, bottom_y),
                        ),
                        Stroke {
                            width: 1.0,
                            style: Style::Solid(iced::Color { a: 0.65, ..fg }),
                            ..Default::default()
                        },
                    );
                    frame.stroke(
                        &Path::line(iced::Point::new(x, 0.0), iced::Point::new(x, h)),
                        Stroke {
                            width: 1.0,
                            style: Style::Solid(iced::Color { a: 0.12, ..fg }),
                            ..Default::default()
                        },
                    );

                    let secs = (global as f32 * self.sample_period_sec).round() as u64;
                    let mm = secs / 60;
                    let ss = secs % 60;
                    frame.fill_text(Text {
                        content: format!("{:02}:{:02}", mm, ss),
                        position: iced::Point::new(x, bottom_y + 14.0),
                        color: fg,
                        size: iced::Pixels(12.0),
                        horizontal_alignment: Horizontal::Center,
                        vertical_alignment: Vertical::Top,
                        ..Default::default()
                    });
                }

                i += minor_every as usize;
            }
        }

        // --- per-CPU series (render with spline or straight) ---
        if !self.show_mean_only {
            let total_series = self.data.len().max(1);
            for (i, series) in self.data.iter().enumerate() {
                let n = series.len();
                if n < 2 {
                    continue;
                }

                let color = series_color(i, total_series);
                // right-align current series
                let start_x = w - ((n as f32 - 1.0) * dx);

                let drew_spline = if self.show_spline && n >= SPLINE_MIN_POINTS {
                    let x: Vec<f32> = (0..n).map(|k| k as f32).collect();
                    let y: Vec<f32> = series.iter().copied().collect();

                    if let Ok(spline) = CubicSmoothingSpline::new(&x, &y)
                        .with_smooth(self.spline_smooth)
                        .build()
                    {
                        let m = ((n - 1) * SPLINE_UPSAMPLE).max(2);
                        let xi = Array1::linspace(0.0, (n - 1) as f32, m);

                        if let Ok(yi) = spline.approximate(&xi) {
                            let step_x = ((n as f32 - 1.0) * dx) / ((m as f32) - 1.0);
                            let path = Path::new(|p| {
                                for j in 0..m {
                                    let x_px = start_x + (j as f32) * step_x;
                                    let y_px = map_y(yi[j].clamp(Y_MIN, Y_MAX), h);
                                    let pt = iced::Point::new(x_px, y_px);
                                    if j == 0 {
                                        p.move_to(pt);
                                    } else {
                                        p.line_to(pt);
                                    }
                                }
                            });
                            frame.stroke(
                                &path,
                                Stroke {
                                    width: 1.2,
                                    style: Style::Solid(color),
                                    ..Default::default()
                                },
                            );
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                } else {
                    false
                };

                if !drew_spline {
                    // straight polyline through samples
                    let path = Path::new(|p| {
                        let mut first = true;
                        for (idx, y) in series.iter().enumerate() {
                            let x_px = start_x + (idx as f32) * dx;
                            let y_px = map_y(*y, h);
                            let pt = iced::Point::new(x_px, y_px);
                            if first {
                                p.move_to(pt);
                                first = false;
                            } else {
                                p.line_to(pt);
                            }
                        }
                    });
                    frame.stroke(
                        &path,
                        Stroke {
                            width: 1.2,
                            style: Style::Solid(color),
                            ..Default::default()
                        },
                    );
                }
            }
        }

        // --- mean line (thicker), across all active series ---
        if self.mean_line {
            let active: Vec<&VecDeque<f32>> = self.data.iter().filter(|s| !s.is_empty()).collect();
            let k = active.len();
            if k > 0 {
                // use the common right-aligned window so points line up in time
                let min_len = active.iter().map(|s| s.len()).min().unwrap_or(0);
                if min_len >= 2 {
                    // build mean vector (f32), aligned to the right edge
                    let mut mean: Vec<f32> = Vec::with_capacity(min_len);
                    for j in 0..min_len {
                        let mut sum = 0.0f32;
                        for s in &active {
                            sum += s[s.len() - min_len + j];
                        }
                        mean.push(sum / (k as f32));
                    }

                    let start_x_mean = w - ((min_len as f32 - 1.0) * dx);

                    let drew_spline_mean = if self.show_spline && min_len >= SPLINE_MIN_POINTS {
                        let x: Vec<f32> = (0..min_len).map(|i| i as f32).collect();
                        if let Ok(spline) = CubicSmoothingSpline::new(&x, &mean)
                            .with_smooth(self.spline_smooth)
                            .build()
                        {
                            let m = ((min_len - 1) * SPLINE_UPSAMPLE).max(2);
                            let xi = Array1::linspace(0.0, (min_len - 1) as f32, m);
                            if let Ok(yi) = spline.approximate(&xi) {
                                let step_x = ((min_len as f32 - 1.0) * dx) / ((m as f32) - 1.0);
                                let path = Path::new(|p| {
                                    for j in 0..m {
                                        let x_px = start_x_mean + (j as f32) * step_x;
                                        let y_px = map_y(yi[j].clamp(Y_MIN, Y_MAX), h);
                                        let pt = iced::Point::new(x_px, y_px);
                                        if j == 0 {
                                            p.move_to(pt);
                                        } else {
                                            p.line_to(pt);
                                        }
                                    }
                                });
                                let mean_color = iced::Color { a: 0.95, ..fg };
                                frame.stroke(
                                    &path,
                                    Stroke {
                                        width: MEAN_LINE_WIDTH,
                                        style: Style::Solid(mean_color),
                                        ..Default::default()
                                    },
                                );
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        }
                    } else {
                        false
                    };

                    if !drew_spline_mean {
                        // straight polyline through mean samples
                        let path = Path::new(|p| {
                            for (j, _item) in mean.iter().enumerate().take(min_len) {
                                let x_px = start_x_mean + (j as f32) * dx;
                                let y_px = map_y(mean[j].clamp(Y_MIN, Y_MAX), h);
                                let pt = iced::Point::new(x_px, y_px);
                                if j == 0 {
                                    p.move_to(pt);
                                } else {
                                    p.line_to(pt);
                                }
                            }
                        });
                        let mean_color = iced::Color { a: 0.95, ..fg };
                        frame.stroke(
                            &path,
                            Stroke {
                                width: MEAN_LINE_WIDTH,
                                style: Style::Solid(mean_color),
                                ..Default::default()
                            },
                        );
                    }
                }
            }
        }

        vec![frame.into_geometry()]
    }
}

/* -------------------- memory canvas ---------------------- */

/// Canvas program for the memory usage chart. Nearly identical to `Plot`, but
/// with a single series and without the mean aggregation.
struct MemoryPlot<'a> {
    /// Memory usage buffer (%).
    data: &'a VecDeque<f32>,
    /// Global sample counter at render time.
    sample_idx: u64,
    /// Sampling period in seconds.
    sample_period_sec: f32,
    /// Visible window length in seconds.
    window_time_span: f32,
    /// If `true`, attempt spline rendering.
    show_spline: bool,
    /// Spline smoothness parameter.
    spline_smooth: f32,
    /// Optional chart title.
    title: Option<&'static str>,
}

impl<'a> Program<MonitorMessage> for MemoryPlot<'a> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        theme: &Theme,
        bounds: iced::Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let bg = theme.palette().background;
        let fg = theme.palette().text;

        frame.fill_rectangle([0.0, 0.0].into(), frame.size(), bg);

        let pad = 32.0;
        let origin = iced::Point::new(pad, pad);
        let size = iced::Size::new(
            (frame.width() - pad * 2.0).max(50.0),
            (frame.height() - pad * 2.0).max(50.0),
        );
        frame.translate(iced::Vector::new(origin.x, origin.y));

        if let Some(t) = self.title {
            frame.fill_text(Text {
                content: t.to_string(),
                position: iced::Point::new(0.0, -10.0),
                color: fg,
                size: iced::Pixels(14.0),
                horizontal_alignment: Horizontal::Left,
                vertical_alignment: Vertical::Bottom,
                ..Default::default()
            });
        }

        // axes and border
        let y0 = map_y(0.0, size.height);
        frame.stroke(
            &Path::line(iced::Point::new(0.0, y0), iced::Point::new(size.width, y0)),
            Stroke {
                width: 1.0,
                style: Style::Solid(iced::Color { a: 0.25, ..fg }),
                ..Default::default()
            },
        );
        frame.stroke(
            &Path::rectangle(iced::Point::ORIGIN, size),
            Stroke {
                width: 1.0,
                style: Style::Solid(iced::Color { a: 0.4, ..fg }),
                ..Default::default()
            },
        );

        let w = size.width;
        let h = size.height;

        // horizontal grid lines at 20%, 40%, 60%, 80%, 100% + labels
        for pct in (20..=100).step_by(20) {
            let y = map_y(pct as f32, h);
            // grid line
            frame.stroke(
                &Path::line(iced::Point::new(0.0, y), iced::Point::new(w, y)),
                Stroke {
                    width: 1.0,
                    style: Style::Solid(iced::Color { a: 0.12, ..fg }),
                    ..Default::default()
                },
            );
            // label on the left edge
            frame.fill_text(Text {
                content: format!("{}%", pct),
                position: iced::Point::new(-6.0, y),
                color: iced::Color { a: 0.6, ..fg },
                size: iced::Pixels(11.0),
                horizontal_alignment: Horizontal::Right,
                vertical_alignment: Vertical::Center,
                ..Default::default()
            });
        }

        let cap = capacity_for(self.sample_period_sec, self.window_time_span);
        let dx = if cap > 1 { w / ((cap as f32) - 1.0) } else { w };

        let n = self.data.len();
        if n >= 2 {
            // ticks
            let start_x = w - ((n as f32 - 1.0) * dx);
            let bottom_y = h;
            let left_index = self.sample_idx.saturating_sub((n as u64).saturating_sub(1));

            let sps = (1.0 / self.sample_period_sec).round() as u64;
            let minor_every = (MINOR_TICK_EVERY_S as u64) * sps.max(1);
            let major_every = (MAJOR_TICK_EVERY_S as u64) * sps.max(1);

            let first_minor_i = {
                let rem = left_index % minor_every;
                if rem == 0 {
                    0
                } else {
                    (minor_every - rem) as usize
                }
            };

            let mut i = first_minor_i;
            while i < n {
                let global = left_index + i as u64;
                let x = start_x + (i as f32) * dx;

                frame.stroke(
                    &Path::line(
                        iced::Point::new(x, bottom_y - 6.0),
                        iced::Point::new(x, bottom_y),
                    ),
                    Stroke {
                        width: 1.0,
                        style: Style::Solid(iced::Color { a: 0.35, ..fg }),
                        ..Default::default()
                    },
                );

                if major_every != 0 && global % major_every == 0 {
                    frame.stroke(
                        &Path::line(
                            iced::Point::new(x, bottom_y - 10.0),
                            iced::Point::new(x, bottom_y),
                        ),
                        Stroke {
                            width: 1.0,
                            style: Style::Solid(iced::Color { a: 0.65, ..fg }),
                            ..Default::default()
                        },
                    );
                    frame.stroke(
                        &Path::line(iced::Point::new(x, 0.0), iced::Point::new(x, h)),
                        Stroke {
                            width: 1.0,
                            style: Style::Solid(iced::Color { a: 0.12, ..fg }),
                            ..Default::default()
                        },
                    );

                    let secs = (global as f32 * self.sample_period_sec).round() as u64;
                    let mm = secs / 60;
                    let ss = secs % 60;
                    frame.fill_text(Text {
                        content: format!("{:02}:{:02}", mm, ss),
                        position: iced::Point::new(x, bottom_y + 14.0),
                        color: fg,
                        size: iced::Pixels(12.0),
                        horizontal_alignment: Horizontal::Center,
                        vertical_alignment: Vertical::Top,
                        ..Default::default()
                    });
                }

                i += minor_every as usize;
            }

            // line (spline or straight)
            let start_x = w - ((n as f32 - 1.0) * dx);
            let color = iced::Color { a: 0.95, ..fg };

            let drew_spline = if self.show_spline && n >= SPLINE_MIN_POINTS {
                let x: Vec<f32> = (0..n).map(|k| k as f32).collect();
                let y: Vec<f32> = self.data.iter().copied().collect();
                if let Ok(spline) = CubicSmoothingSpline::new(&x, &y)
                    .with_smooth(self.spline_smooth)
                    .build()
                {
                    let m = ((n - 1) * SPLINE_UPSAMPLE).max(2);
                    let xi = Array1::linspace(0.0, (n - 1) as f32, m);
                    if let Ok(yi) = spline.approximate(&xi) {
                        let step_x = ((n as f32 - 1.0) * dx) / ((m as f32) - 1.0);
                        let path = Path::new(|p| {
                            for j in 0..m {
                                let x_px = start_x + (j as f32) * step_x;
                                let y_px = map_y(yi[j].clamp(Y_MIN, Y_MAX), h);
                                let pt = iced::Point::new(x_px, y_px);
                                if j == 0 {
                                    p.move_to(pt);
                                } else {
                                    p.line_to(pt);
                                }
                            }
                        });
                        frame.stroke(
                            &path,
                            Stroke {
                                width: MEAN_LINE_WIDTH,
                                style: Style::Solid(color),
                                ..Default::default()
                            },
                        );
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };

            if !drew_spline {
                let path = Path::new(|p| {
                    for (idx, &v) in self.data.iter().enumerate() {
                        let x_px = start_x + (idx as f32) * dx;
                        let y_px = map_y(v, h);
                        let pt = iced::Point::new(x_px, y_px);
                        if idx == 0 {
                            p.move_to(pt);
                        } else {
                            p.line_to(pt);
                        }
                    }
                });
                frame.stroke(
                    &path,
                    Stroke {
                        width: MEAN_LINE_WIDTH,
                        style: Style::Solid(color),
                        ..Default::default()
                    },
                );
            }
        }

        vec![frame.into_geometry()]
    }
}

/* -------------------- helpers ---------------------- */

/// Map a data value in `[Y_MIN, Y_MAX]` to canvas Y‑pixels with origin at the
/// top‑left; higher values map closer to the top border.
fn map_y(v: f32, height: f32) -> f32 {
    let t = (v - Y_MIN) / (Y_MAX - Y_MIN);
    (1.0 - t) * height
}

/// Generate a visually distinct color for series `i` among `total` series using
/// HSV hue rotation and fixed saturation/value.
fn series_color(i: usize, total: usize) -> iced::Color {
    let denom = total.max(1) as f32;
    let h = (i as f32) / denom;
    let s = 0.85;
    let v = 0.95;
    hsv_to_rgb(h, s, v)
}

/// Convert HSV to `iced::Color` in RGB space. Hue is in `[0,1)`.
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> iced::Color {
    let hf = h * 6.0;
    let c = v * s;
    let x = c * (1.0 - ((hf % 2.0) - 1.0).abs());
    let (r1, g1, b1) = match hf as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    iced::Color::from_rgb(r1 + m, g1 + m, b1 + m)
}
