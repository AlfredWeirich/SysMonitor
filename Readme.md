# SysMonitor

![SysMonitor demo](https://raw.githubusercontent.com/AlfredWeirich/SysMonitor/master/assets/Monitor.gif)

A lightweight, real-time **CPU, Memory & Network usage monitor** written in Rust, built on top of [`iced`](https://github.com/iced-rs/iced) (`0.14`), [`cartesius`](https://github.com/AlfredWeirich/cartesius) (`0.3.4`), [`spline-approx`](https://github.com/AlfredWeirich/spline-approx) (`0.4`), and [`sysinfo`](https://github.com/GuillaumeGomez/sysinfo).

## Features

- **IDE-style tabbed views:** Switch seamlessly between **CPU / Memory**, **Network**, and **Processes** directly above the charts while CPU, memory, and network dashboards keep sampling in the background.
- **Real-time CPU & Memory charts:** Stacked 2D charts showing individual CPU cores, an emphasized **Mean CPU** line, and overall **Memory** utilization (`0–100%`) in a right-aligned sliding time window.
- **Real-time Network throughput charts:** Stacked **Download (RX)** and **Upload (TX)** charts in KB/s (excluding loopback interfaces) with auto-scaled Y axes and a live RX/TX readout in the toolbar.
- **Top Processes table:** Scrollable top-25 process list (`PID`, `Process`, `CPU %`, `Memory`) with live CPU/Memory sorting and instant name filtering.
- **Interactive charts (`cartesius`):** Hover crosshairs with nearest-point tooltips, click-and-drag panning, scroll-wheel zoom (`Shift` = X only, `Alt`/`Option` = Y only), `Cmd`/`Ctrl` + drag box zoom, and double-click reset. Each tab's charts share a synchronized X axis.
- **Cubic smoothing splines (`spline-approx`):** Optional view-time curve smoothing with a live smoothness control (`0.0` = linear least-squares, `1.0` = exact natural cubic interpolation).
- **Live controls:** Adjust refresh rate, sliding window duration, spline smoothing, and toggle between all CPU cores and mean-only view without restarting.
- **macOS `.app` bundling:** Includes [`build_mac.sh`](build_mac.sh) and [`assets/Entitlements.plist`](assets/Entitlements.plist) for building a signed macOS app bundle (single-architecture or Universal Binary).

## Quick Start

Requires Rust **1.88+** (Edition 2024).

```bash
# Run in release mode
cargo run --release

# Run unit tests
cargo test
```

## Controls & Interaction

| Control | Description |
| :--- | :--- |
| **CPU / Memory \| Network \| Processes** | Switch between the CPU/Memory charts, Network throughput charts, and Top Processes table. |
| **Mean only / All cpu** | *(CPU / Memory tab)* Show only the mean CPU line or all individual cores plus mean. |
| **RX / TX readout** | *(Network tab)* Live aggregate download and upload throughput (`KB/s` or `MB/s`). |
| **Sort: CPU / Mem & Filter** | *(Processes tab)* Sort top 25 processes by CPU % or Memory and filter by name. |
| **Spline off / Spline on** | Toggle cubic smoothing spline rendering (`spline-approx`). |
| **refresh (s)** (`−` / input / `+`) | Sampling interval in seconds (clamped to `sysinfo`'s minimum CPU update interval). |
| **window (s)** | Visible sliding time window length in seconds. |
| **smooth** | Smoothing factor in `[0.0, 1.0]` for the cubic smoothing spline. |
| **Tab / Shift+Tab** | Cycle keyboard focus between input fields. |

**Chart mouse controls (provided by `cartesius`):**
- **Hover:** Crosshair and nearest-point tooltip (synchronized across CPU & Memory).
- **Drag:** Pan viewport.
- **Scroll wheel:** Zoom around cursor (`Shift` for X-axis only, `Alt`/`Option` for Y-axis only).
- **`Cmd`/`Ctrl` + drag:** Box zoom.
- **Double-click:** Reset zoom and pan.

---

## Building a macOS `.app` Bundle

### Prerequisites

```bash
cargo install cargo-bundle
```

For Universal Binaries (`x86_64` + `aarch64`), install both Apple targets first:

```bash
rustup target add x86_64-apple-darwin aarch64-apple-darwin
```

### Build with `build_mac.sh`

```bash
# Debug bundle
./build_mac.sh

# Release bundle
./build_mac.sh --release

# Release Universal Binary (Intel + Apple Silicon)
./build_mac.sh --release --universal
```

The script bundles the app via `cargo-bundle`, optionally combines both architectures with `lipo`, and applies ad-hoc code signing with [`assets/Entitlements.plist`](assets/Entitlements.plist).

Launch the bundled app:

```bash
open target/release/bundle/osx/SysMonitor.app
```

Stream macOS Unified Logs for the app:

```bash
log stream --predicate 'subsystem == "eu.aweirich.sysmonitor"' --level debug | grep ":monitor"
```

Install into Applications (for Launchpad, Spotlight, and Dock):

```bash
# System-wide
cp -R target/release/bundle/osx/SysMonitor.app /Applications/

# Or user-local
cp -R target/release/bundle/osx/SysMonitor.app ~/Applications/
```

---

## macOS Packaging Notes

### Creating an `.icns` Icon from a 1024×1024 PNG

```bash
mkdir SysMonitor.iconset
sips -z 16 16     icon.png --out SysMonitor.iconset/icon_16x16.png
sips -z 32 32     icon.png --out SysMonitor.iconset/icon_16x16@2x.png
sips -z 32 32     icon.png --out SysMonitor.iconset/icon_32x32.png
sips -z 64 64     icon.png --out SysMonitor.iconset/icon_32x32@2x.png
sips -z 128 128   icon.png --out SysMonitor.iconset/icon_128x128.png
sips -z 256 256   icon.png --out SysMonitor.iconset/icon_128x128@2x.png
sips -z 256 256   icon.png --out SysMonitor.iconset/icon_256x256.png
sips -z 512 512   icon.png --out SysMonitor.iconset/icon_256x256@2x.png
sips -z 512 512   icon.png --out SysMonitor.iconset/icon_512x512.png
cp icon.png SysMonitor.iconset/icon_512x512@2x.png
iconutil -c icns SysMonitor.iconset -o assets/SysMonitor.icns
```

Reference the icon and read-only resources in `Cargo.toml`:

```toml
[package.metadata.bundle]
name = "SysMonitor"
identifier = "eu.aweirich.sysmonitor"
icon = ["assets/SysMonitor.icns"]
resources = ["assets/files"]
```

### Inspecting `Info.plist` & Bundle Contents

macOS often stores `Info.plist` in binary format (`bplist00`). Use `plutil` or `PlistBuddy` to inspect or convert it:

```bash
# Print human-readable plist
plutil -p target/release/bundle/osx/SysMonitor.app/Contents/Info.plist

# Convert to readable XML
plutil -convert xml1 target/release/bundle/osx/SysMonitor.app/Contents/Info.plist

# Check icon entry and bundled resources
/usr/libexec/PlistBuddy -c "Print :CFBundleIconFile" target/release/bundle/osx/SysMonitor.app/Contents/Info.plist
ls -l target/release/bundle/osx/SysMonitor.app/Contents/Resources
```

### Read-Only Resources vs. Writable Data

- Put read-only assets in `resources = [...]` (copied into `SysMonitor.app/Contents/Resources/`).
- For user-writable files (logs, settings), never write inside the `.app` bundle — use a per-user directory such as `~/Library/Application Support/SysMonitor/`.

### Running Transferred / Downloaded `.app` Bundles (Gatekeeper Quarantine)

If you transfer an ad-hoc signed `.app` bundle via email, AirDrop, or download, macOS attaches the `com.apple.quarantine` extended attribute and may strip execute permissions. Gatekeeper will then block or crash the app unless it is notarized through the Apple Developer Program.

To run an unnotarized local bundle:

```bash
# Remove the quarantine attribute
xattr -d com.apple.quarantine /path/to/SysMonitor.app

# Ensure the binary is executable
chmod +x /path/to/SysMonitor.app/Contents/MacOS/monitor
```

---

## License

Dual-licensed under either of:

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.

