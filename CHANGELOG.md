# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]


## [0.3.0] - 2026-12-16

### Added
- IDE-style text-only tab bar (`CPU / Memory`, `Network`, `Processes`) directly above the view content.
- **Network** tab displaying live Download (RX) and Upload (TX) throughput in KB/s via `sysinfo::Networks` (excluding loopback interfaces), with auto-scaled Y axes, synchronized X axes, optional spline smoothing, and a live `RX / TX` readout in the toolbar.
- **Processes** tab displaying a scrollable Top-25 process table (`PID`, `Process`, `CPU %`, `Memory`) with CPU/Memory sorting and live substring filtering (sampled only while the tab is active).
- Unit tests for throughput formatting, memory formatting, process sorting, and chart upper-bound scaling.

### Added
- Interactive 2D charting powered by `cartesius` (`0.3.4`) with synchronized X axes, hover crosshairs, nearest-point tooltips, pan/zoom, box zoom, disabled minor grids, and 10 Y-axis labels.
- macOS bundling script (`build_mac.sh`) supporting debug, release, and Universal Binary (`x86_64` + `aarch64`) builds with ad-hoc signing (`assets/Entitlements.plist`).
- Unit tests for buffer capacity, curve smoothing, and mean series calculation.

### Changed
- Upgraded UI framework from `iced` `0.13` to `iced` `0.14`.
- Migrated cubic smoothing splines from `tiny_spline_approx` to `spline-approx` `0.4` (`ndarray` `0.17`).
- Replaced `iced_aw::number_input` with native `iced` controls (`−` / `text_input` / `+`), removing `iced_aw` and `iced_fonts` dependencies.
- Rewrote `Readme.md` with project overview, controls, interactive chart usage, and macOS packaging documentation.

### Removed
- Removed temporary debug/sandbox file-writing code from `main()` and untracked `.DS_Store` files.

## [0.1.0] - 2025-11-03

### Added
- Initial real-time CPU & Memory usage monitor built with `iced` `0.13`, `sysinfo`, and `tiny_spline_approx`.
- Custom `iced::widget::canvas` line chart with right-aligned sliding window, optional cubic smoothing splines, and mean CPU line.
- macOS `.app` icon generation (`SysMonitor.icns`) and `cargo-bundle` metadata.
