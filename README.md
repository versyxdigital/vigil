# Vigil

Vigil is a lightweight system monitor. It watches a machine's CPU, GPU,
memory, disks, network, online services and busiest processes, and takes
very little from the machine while doing it.

![Vigil’s compact dashboard with Settings open to Logs in the foreground](./docs/hero-windows.png)

## Contents

- [Quick start](#quick-start)
- [Installing](#installing) - [Windows](#windows-install) · [macOS](#macos-install) · [Linux](#linux-install) · [Verifying checksums](#verifying-checksums)
- [What you get](#what-you-get)
- [Building](#building) - [Linux](#linux) · [Windows](#windows) · [macOS](#macos) · [Static and cross-compiled builds](#static-and-cross-compiled-builds)
- [Running](#running) - [The system tray on Windows](#the-system-tray-on-windows) · [The Vigil window](#the-vigil-window)
- [Running in the background](#running-in-the-background)
- [Configuration](#configuration)
- [HTTP endpoints](#http-endpoints) · [WebSocket](#websocket) · [Connecting from your own app](#connecting-from-your-own-app)
- [Platform notes](#platform-notes)
- [Development](#development)
- [Architecture](#architecture)
- [Roadmap](ROADMAP.md)
- [Credits](#credits)

## Quick start

Download a prebuilt binary or package from
[GitHub Releases](https://github.com/versyxdigital/vigil/releases/latest) (see
[Installing](#installing) below), or build from source:

```sh
git clone https://github.com/versyxdigital/vigil
cd vigil && cargo run --release
```

Then open <http://localhost:4500> for the dashboard, or
<http://localhost:4500/system> for the raw JSON. On Windows, Vigil moves
to the system tray (see [The system tray on Windows](#the-system-tray-on-windows)).
Building from source needs Rust and Node.js; platform-specific setup is under
[Building](#building).

## Installing

Prebuilt binaries, Debian/Ubuntu packages, package manager manifests, and a
unified `SHA256SUMS.txt` are published on every
[GitHub Release](https://github.com/versyxdigital/vigil/releases/latest).
Packaging templates live under [packaging/](packaging/README.md).

<a id="windows-install"></a>
### Windows (10 / 11 x64)

- **Direct download (recommended):** Download **`vigil.exe`** from the
  [latest release](https://github.com/versyxdigital/vigil/releases/latest) and
  run it. No installer or Visual C++ Redistributable is required — Vigil starts
  in the system tray and its built-in updater checks future releases, verifies
  the Windows PE header and `SHA256SUMS.txt` digest, and upgrades in place.
- **Scoop:** Install directly from the published Scoop manifest (which tracks
  future GitHub Releases via `checkver` and `autoupdate`):
  ```powershell
  scoop install https://github.com/versyxdigital/vigil/releases/latest/download/vigil.json

  # Upgrade later:
  scoop update vigil
  ```
- **WinGet:** Every release bundles ready-to-submit schema `1.9.0` manifests
  (`VersyxDigital.Vigil`) in `vigil-v<version>-winget.zip`. Once published in
  `microsoft/winget-pkgs`, install and upgrade with:
  ```powershell
  winget install VersyxDigital.Vigil
  winget upgrade VersyxDigital.Vigil
  ```
  To install directly from the release bundle locally before or outside
  `winget-pkgs`, extract `vigil-v<version>-winget.zip` and run (from an
  elevated terminal for the one-time setting):
  ```powershell
  winget settings --enable LocalManifestFiles
  winget install --manifest ".\manifests\v\VersyxDigital\Vigil\<version>"
  ```

<a id="macos-install"></a>
### macOS (Apple Silicon & Intel)

- **Homebrew:** Download `vigil.rb` from the
  [latest release](https://github.com/versyxdigital/vigil/releases/latest) and
  install it from a Homebrew tap (modern Homebrew requires formulae to live in
  a tap):
  ```sh
  curl -fsSLO https://github.com/versyxdigital/vigil/releases/latest/download/vigil.rb
  brew tap-new "$USER/local"
  cp vigil.rb "$(brew --repo "$USER/local")/Formula/vigil.rb"
  brew install "$USER/local/vigil"

  # Optional: run Vigil in the background via launchd:
  brew services start vigil

  # Upgrade to a newer release:
  curl -fsSLO https://github.com/versyxdigital/vigil/releases/latest/download/vigil.rb
  cp vigil.rb "$(brew --repo "$USER/local")/Formula/vigil.rb"
  brew upgrade "$USER/local/vigil"
  brew services restart vigil
  ```
- **Prebuilt `.tar.gz` archives:** Download `vigil-v<version>-macos-arm64.tar.gz`
  (Apple Silicon) or `vigil-v<version>-macos-x86_64.tar.gz` (Intel):
  ```sh
  tar -xzf vigil-v<version>-macos-arm64.tar.gz
  sudo install -m 755 vigil-v<version>-macos-arm64/vigil /usr/local/bin/vigil
  ```

<a id="linux-install"></a>
### Linux (`x86_64` & `aarch64`)

- **Debian / Ubuntu (`.deb`):** Download `vigil_<version>_amd64.deb` or
  `vigil_<version>_arm64.deb`. The package installs `/usr/bin/vigil`, adapts
  [systemd/vigil.service](systemd/vigil.service) to
  `/usr/lib/systemd/system/vigil.service` (`User=vigil`, `Group=vigil`,
  `Type=notify`, `WatchdogSec=30s`, `/etc/default/vigil`), and creates the
  `vigil` system user with home `/var/lib/vigil`. It defaults safely to
  `localhost:4500`; edit `/var/lib/vigil/.vigil/settings.json` or
  `/etc/default/vigil` (for example `VIGIL_ARGS="--address 0.0.0.0 --port 4500"`)
  and consider setting `api_token` before exposing Vigil on a LAN:
  ```sh
  sudo apt install ./vigil_<version>_amd64.deb   # or vigil_<version>_arm64.deb
  sudo systemctl enable --now vigil
  journalctl -u vigil -f

  # Upgrade (preserves /etc/default/vigil and restarts vigil.service if active):
  sudo apt install ./vigil_<new-version>_amd64.deb
  ```
- **Prebuilt `.tar.gz` archives:** Download `vigil-v<version>-linux-x86_64.tar.gz`
  or `vigil-v<version>-linux-aarch64.tar.gz` (each archive bundles `vigil`,
  `README.md`, `LICENSE`, and `systemd/vigil.service`, dynamically linked
  against glibc so NVIDIA `libnvidia-ml.so.1` telemetry works out of the box):
  ```sh
  tar -xzf vigil-v<version>-linux-x86_64.tar.gz
  sudo install -m 755 vigil-v<version>-linux-x86_64/vigil /usr/local/bin/vigil
  ```
- **Homebrew on Linux:** The published `vigil.rb` formula also includes Linux
  `x86_64` and `aarch64` blocks and installs identically to the macOS Homebrew
  instructions above.

### Verifying checksums

Download `SHA256SUMS.txt` alongside your release file and verify its digest:

```sh
# Linux
sha256sum --ignore-missing -c SHA256SUMS.txt

# macOS
shasum -a 256 --ignore-missing -c SHA256SUMS.txt
```

```powershell
# Windows (PowerShell)
(Get-FileHash .\vigil.exe -Algorithm SHA256).Hash.ToLowerInvariant()
Select-String -Path .\SHA256SUMS.txt -Pattern 'vigil\.exe$'
```

## What you get

What Vigil watches:

- **CPU**: the processor's model, overall and per-core usage, temperature (and
  active sensor source), frequency, logical and physical core counts, and (on
  Linux and macOS) load average.
- **GPU**: every readable graphics card's model, usage, temperature, video
  memory, board power draw and fan speed where reported (any card on Windows;
  AMD `amdgpu`, Intel `i915`/`xe`, and NVIDIA NVML cards on Linux; Apple
  Silicon and Intel/AMD `IOAccelerator` cards on macOS; see [GPU](#gpu)).
- **Memory**: RAM (cgroup v2 container-cap aware on Linux) and swap/pagefile
  usage, plus the kind, maker, configured speed (MT/s) and populated/total
  DIMM slots from firmware.
- **Disks**: usage of every mounted partition (every fixed or removable
  drive on Windows), with reserved-block accounting that matches `df`,
  drive temperatures where reported, and reads, writes, IOPS, mean latency
  (`avg_await_ms`), plus (on Linux and Windows) utilisation saturation
  (`busy_percent`) and queue depth for the whole machine and for each
  partition.
- **Network**: aggregate and per-adapter receive/send throughput, negotiated
  link speeds, and drop/error counters.
- **Pressure & power**: Linux Pressure Stall Information (`/proc/pressure`)
  and battery / AC power status on laptops and UPS-backed hosts.
- **Service checks**: whether each HTTP, HTTPS or `tcp://host:port` target in
  a list you choose answers, how fast, its rolling uptime percentage and recent
  latency strip, plus hourly-cached HTTPS leaf certificate expiry days and
  expiry alerts (`/probes`, deduplicated across all viewers with a 15 s cache).
- **Prometheus exporter & health check**: native `GET /metrics` endpoint
  serving Prometheus 0.0.4 text exposition lazily from the cached snapshot,
  self-footprint, cached probes and active alert state, plus an
  unauthenticated `GET /healthz` liveness/staleness endpoint for containers
  and load balancers, and Linux `systemd` `sd_notify` readiness/watchdog
  support.
- **Optional public authentication**: set `api_token` in Settings or
  `settings.json` to protect public read-only API and WebSocket endpoints with
  Bearer, HTTP Basic (for Prometheus `basic_auth`), or an `HttpOnly`
  `SameSite=Strict` browser session cookie (`POST /auth`), with zero overhead
  when unset (`GET /healthz` stays unauthenticated).
- **One-click diagnostics & CSV export**: copy a privacy-safe Markdown summary
  (or download JSON from the web dashboard navbar; copy Markdown from
  Settings → About on Windows) that omits tokens, webhook URLs and
  authorisation headers, and export the buffered live chart history straight
  to CSV in the browser.
- **Sustained alerts & incident timeline**: tracks sustained threshold breaches
  (utilisation, temperatures, swap pressure, low battery, Linux PSI stalls,
  network error/drop bursts, fast-filling disks, slow service probes, service
  outages and HTTPS TLS expiry) with per-rule enable/disable toggles, recovery
  hysteresis, cooldowns, maintenance mute/snooze (15 m to 24 h from tray,
  Settings or `/control`), Windows wake-from-sleep spike suppression, top-3
  processes captured at onset (`GET /events`), native Windows tray
  notifications and badge status, plus optional async webhooks (ntfy, Discord,
  Slack, or generic JSON POST) with an optional redacted `Authorization` header.
- **Top 10 processes**, grouped by name (with instance counts), sortable by
  CPU, GPU (on Windows and Linux) or memory. Memory is PSS when Vigil can read
  it (Linux, as root), else RSS or the working set, and the payload says which.

How you see it:

- **On Windows, a desktop app**: a tray icon with a live telemetry hover
  tooltip, opt-in CPU/RAM meter icon, Start with Windows, global show/hide
  and Click-through HUD hotkeys, alert mute/resume and HUD click-through
  toggles, and built-in GitHub Releases updater (automatic launch check, live
  progress, SHA-256 + Windows PE verification, and atomic in-place restart);
  the compact [Vigil window](#the-vigil-window) (with always-on-top pin,
  magnetic monitor-edge/corner snapping, and a slim 36 px horizontal HUD strip
  supporting `WS_EX_TOOLWINDOW` taskbar/`Alt+Tab` hiding, configurable
  `60%–100%` opacity with hover-to-brighten, click-through with momentary
  `Ctrl+Shift` hover override, 2 px utilisation micro-bars, optional GPU VRAM
  and Battery % segments, and an auto-hiding Alert / Degraded Service dot) and
  a Settings window drawn with Slint and no browser; plus the full dashboard
  in its own WebView2 window.
- **The web dashboard**, built into the binary: stat cards, gauges, live
  charts of network, disk I/O, CPU, GPU and memory (with interactive hover
  crosshair, pause/resume, Load/Temps toggle, CSV export and keyboard
  shortcuts), the service checks, the top processes and every disk. It opens
  in any browser, on the same machine or across your network.
- **An HTTP and WebSocket API** for your own clients
  ([HTTP endpoints](#http-endpoints), [WebSocket](#websocket)).

Readings are taken once a second by default (`ws_push_interval`). One
sampler serves every client, so extra dashboards don't multiply the
work: every `/system` read and WebSocket frame hands out JSON serialised
once per reading, and `/probes` deduplicates concurrent checks through a
shared single-flight runner with a 15-second cache (re-probing immediately
when checks are saved in Settings).

## Building

Vigil builds from the same source on Linux, Windows and macOS.
Every platform needs:

- **Rust 1.95 or newer.** Install it with [rustup](https://rustup.rs); if you
  already have it, run `rustup update`. Check with `rustc --version`.
- **A C compiler.** The TLS library (`ring`, used for `/probes`) compiles a
  small amount of C and assembly. There's no OpenSSL, CMake or NASM
  dependency.
- **Node.js 20.19 or newer, with npm.** The build script, [build.rs](build.rs),
  builds the dashboard in [web/](web/): `npm ci` if `web/node_modules` is
  missing, then `vite build`. `cargo check`, `clippy` and `test` run it
  too, so they need Node as well. Check with `node --version`.

The release binary is self-contained: the dashboard is embedded, and
nothing else needs to ship alongside it. It's about 15 MB on Windows,
which carries its own windows and their fonts, and smaller on Linux and
macOS, which leave them out. Node is only needed to build it, not to run
it. The web dashboard loads its fonts from Google Fonts when it opens; on
a machine with no internet access it falls back to the system's fonts.

### Linux

Install a C toolchain and Rust:

```sh
# Debian / Ubuntu
sudo apt install build-essential curl git
# Fedora / RHEL
sudo dnf install gcc make curl git
# Arch
sudo pacman -S base-devel curl git

curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Install Node.js 20.19 or newer. Distro packages are often older, so check
`node --version`; [nodejs.org](https://nodejs.org/en/download) lists
up-to-date packages and installers (or use `nvm`).

Build and run:

```sh
git clone https://github.com/versyxdigital/vigil
cd vigil && cargo build --release
./target/release/vigil
```

The binary is `target/release/vigil`. To install it system-wide:

```sh
sudo install -m 755 target/release/vigil /usr/local/bin/
```

### Windows

1. Install the **Visual Studio C++ Build Tools**, which Rust's default
   Windows toolchain uses as its linker and C compiler. Either install
   [Build Tools for Visual Studio](https://visualstudio.microsoft.com/visual-cpp-build-tools/)
   with the **Desktop development with C++** workload, or let `rustup-init`
   offer to install it for you.
2. Install Rust with
   [rustup-init.exe](https://win.rustup.rs/x86_64) (or
   `winget install Rustlang.Rustup`), accepting the default
   `x86_64-pc-windows-msvc` toolchain.
3. Install Node.js LTS from [nodejs.org](https://nodejs.org) (or
   `winget install OpenJS.NodeJS.LTS`). Open a new terminal afterwards so
   `npm` is on `PATH`.
4. Build and run from PowerShell:

```powershell
git clone https://github.com/versyxdigital/vigil
cd vigil
cargo build --release
.\target\release\vigil.exe
```

The binary is `target\release\vigil.exe`. Copy it anywhere, for
example `C:\Program Files\Vigil\` (writing there needs an elevated
PowerShell). It needs no installer, and the C runtime
is linked in statically (see [.cargo/config.toml](.cargo/config.toml)), so
it runs on machines without the Visual C++ Redistributable.

Tested on Windows 11; Windows 10 uses the same APIs. No administrator
rights are needed to run it.

### macOS

Install the Xcode command line tools, Rust and Node.js, then build as on
Linux:

```sh
xcode-select --install
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
brew install node                  # or the installer from nodejs.org

git clone https://github.com/versyxdigital/vigil
cd vigil
cargo build --release
./target/release/vigil
```

macOS is built and smoke-tested in CI without elevated privileges. It
reports disk I/O, network drop counters and link speeds, and Apple Silicon
or Intel/AMD GPU metrics via IOKit (see [Platform notes](#platform-notes)).

### Static and cross-compiled builds

**Fully static Linux binary** (runs on any x86-64 distro, including Alpine
and minimal containers; note that static musl binaries cannot `dlopen`
glibc's `libnvidia-ml.so.1`, so NVIDIA GPU readings on Linux require a
dynamically linked glibc build):

```sh
sudo apt install musl-tools        # provides musl-gcc for the C parts
rustup target add x86_64-unknown-linux-musl
cargo build --release --target x86_64-unknown-linux-musl
# -> target/x86_64-unknown-linux-musl/release/vigil
```

**Windows binary from Linux**, using the MinGW toolchain:

```sh
sudo apt install gcc-mingw-w64-x86-64
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
# -> target/x86_64-pc-windows-gnu/release/vigil.exe
```

The dashboard is plain HTML/JS, so the Linux machine's Node builds it for
any target. The `x86_64-pc-windows-msvc` target can't be cross-compiled from Linux this
way (ring needs `clang-cl` for it). Build MSVC binaries on Windows, or use
the GNU target above.

The one difference is the window for the full dashboard (see
[The Vigil window](#the-vigil-window)). The MSVC build links the WebView2
loader into the exe. MinGW can't, and would need `WebView2Loader.dll`
beside the exe to start at all, so a MinGW build leaves that window out
and stays one file: the full dashboard opens in the browser instead. The
compact window and Settings, which need no WebView2, are in every Windows
build, and Settings opens from the tray menu or the compact window's
gear. To have the full dashboard's window in a MinGW build too, add
`--features window-on-mingw` and ship `WebView2Loader.dll` (from the
WebView2 SDK) next to the exe.

## Running

```sh
vigil                                  # localhost:4500
vigil --address 0.0.0.0 --port 4500    # listen on every interface
vigil --help
```

By default Vigil listens on `localhost:4500`, so only the same
machine can reach it. Use `--address 0.0.0.0` (or set `address` in the
[settings file](#configuration)) to serve other machines on your network.
On Windows, the first time it listens on a non-local address, Windows
Defender Firewall asks whether to allow it. Allow it on private networks.

On first run it logs where the settings file was created, then the
address it's listening on:

```text
[2026-11-11 14:12:47]  INFO Created settings file at /home/you/.vigil/settings.json
[2026-11-11 14:12:47]  INFO Listening on http://127.0.0.1:4500
```

**Stopping:** `Ctrl-C`, or `SIGTERM` on Linux and macOS. On Windows,
use **Quit** in the tray menu (below) or **Quit Vigil** in Settings, or
with `--foreground`, `Ctrl-C`, `Ctrl-Break` or closing the console
window. In the tray, signing out and shutting down stop it cleanly too:
Vigil holds them up for 4.5 seconds at most while it does. A
`--foreground` copy is ended by Windows then, without a clean stop.
Connected WebSocket clients get a `1001 Going Away` close frame when
Vigil stops cleanly (see [WebSocket](#websocket)).

### The system tray on Windows

On Windows, Vigil runs in the background with an icon in the
notification area. Double-click the icon to open the Vigil window, a
compact dashboard. Right-click it for a menu:

- **Open Vigil** shows the window. **Full dashboard** opens the dashboard
  with its charts in a window of its own, and **Open in browser** opens
  that in your browser instead.
- **Click-through HUD** toggles click-through pass-through (`WS_EX_TRANSPARENT`,
  marked with a subtle violet border) while the compact window is in HUD strip
  mode, so the strip never blocks mouse clicks underneath. Hold `Ctrl+Shift`
  over the strip to momentarily interact with it, or toggle click-through from
  its dedicated global hotkey, Settings, or the tray menu.
- **Mute alerts (30 min)** / **Mute alerts (2 hours)** (or **Resume alerts**
  while muted) suppresses desktop and webhook alert notifications during
  maintenance without disabling incident tracking. Vigil also pauses alert
  breach timers for 15 seconds after Windows resumes from sleep or hibernate
  (`WM_POWERBROADCAST`) so wake spikes do not trigger false alerts.
- **Settings** opens the [Settings window](#the-vigil-window), including
  **Desktop & Tray** options under **Connections**: **Start with Windows**
  (writes the current user's `HKCU\...\Run\Vigil` entry with no administrator
  rights required), **Tray meter icon** (replaces the tray logo with a live
  8-step CPU and memory bar icon that redraws only when utilisation shifts
  buckets), **Single-click tray toggle** (switches tray activation from
  double-click open to single-left-click toggle), **Anchored tray flyout**
  (docks the compact window neatly above or beside the Windows notification
  area with optional **Dismiss on focus loss** when unpinned), a
  **Show / hide window** hotkey (`Off`, `Ctrl+Shift+V`,
  `Ctrl+Alt+V`, or `Alt+Shift+V`), and a **Toggle click-through HUD** hotkey
  (`Off`, `Ctrl+Shift+X`, `Ctrl+Alt+X`, or `Alt+Shift+X`).
- **Check for updates…** (changing to **Update available (vX.Y.Z)** or
  **Install update (vX.Y.Z)** once a newer release is found or verified) opens
  Settings → **About**, where Vigil checks `versyxdigital/vigil` on GitHub
  Releases, displays release notes and download progress, verifies both the
  Windows PE header and `SHA256SUMS.txt` SHA-256 digest, and atomically
  replaces and relaunches `vigil.exe` (or opens the verified download folder
  when running from a read-only folder or Cargo checkout). Automatic launch
  checks run once 5 seconds after start and can be toggled in Settings or
  disabled via `VIGIL_DISABLE_STARTUP_UPDATE_CHECK=1`.
- Hovering the tray icon shows a live summary of CPU, RAM, and GPU readings
  beside the server URL (throttled to at most every 2 seconds) and any active
  alert count.
- How many dashboards are connected to the server (the full dashboard's
  own window isn't counted), the address, and any active alert count. When
  sustained alerts are active, the tray icon displays an amber or red corner
  badge, the status dot changes colour to match, and native Windows
  notifications report breaches and recoveries (clicking an alert
  notification opens the Vigil compact window straight to its expanded
  Alerts drawer, leaving HUD mode if active).
- **Stop serving** closes the server to browsers and other devices while
  Vigil keeps monitoring and the window keeps working. **Start serving**
  opens it again. While it's stopped the dot is grey, the line reads
  "Stopped · not serving", there is no address or browser to open, and
  the icon's tooltip says Stopped.
- **Restart** stops the server, re-reads the settings file and starts it
  again, in the same process.
- **Quit**, and the version.

A dashboard open in a browser picks its live feed up again by itself
once the server is back after **Stop serving** or **Restart**. Meanwhile
its badge reads **RECONNECTING** and it shows the last snapshot; it
tries again after a second, then twice as long after each failed try, up
to 30 seconds. A page left on an address Vigil no longer listens on
(after a move in Settings) keeps trying that one: open the new address.
(The full dashboard's own window doesn't go through the server, so these
leave it alone.) If the Vigil window can't be opened, **Open Vigil**
shows the full dashboard instead, and if Settings can't, the
settings file opens in its usual editor; the log says why, once.

The executable has the same icon, and its Properties > Details tab shows
the version.

- **Double-clicked**, it goes straight to the tray, with no console
  window. If its port (4500 unless the settings file says otherwise) is
  already in use, it takes the next free one, up to 99 ports further on;
  hover over the icon to see which. It does the same at every **Restart**
  and **Start serving**, until you choose a port in Settings; the
  settings file keeps its own port. If it can't start at all, a message
  box says why.
- **From a terminal**, it prints its startup log, including the
  `Listening on ...` line, then gives you the prompt back while it keeps
  running in the tray. Closing the terminal doesn't stop it. Here, and
  whenever `--port` is given, the port is used exactly as set: if it's
  taken, Vigil stops with an error.
- **`--foreground`** keeps it in the console instead, with no tray icon,
  as on Linux and macOS. It also stays in the console on its own when its
  output is redirected to a file or pipe, and when it runs as a service
  or a `SYSTEM` task, which have no desktop to show an icon on.

Only one copy runs per computer, whichever account started it. Started
again while it's running, it opens the running copy's window instead
(double-clicked), or prints where it's running and exits (from a
terminal, or with `--foreground`). If the running copy has no tray icon
(it was started with `--foreground` or as a `SYSTEM` task), a
double-clicked copy can't open anything, and a message box says Vigil is
already running.

In the tray, the log is written to the log file (see
[Configuration](#configuration)) and shown in Settings.

### The Vigil window

The window is a small monitor for a corner of the screen. It shows the
platform (kernel and uptime), a slim **HISTORY** bar for switching sparkline
spans (`1m` / `5m` / `15m`, or keys `1`–`3`) and toggling CPU/GPU curves
between **Load** and **Temps** (`M`), then CPU (expandable into a per-core
grid and active temperature sensor source), GPU (on a machine with a graphics
card Vigil can read; multi-GPU hosts show an inline `#0`/`#1` switcher and
expandable adapter drawer with per-adapter usage, VRAM, power draw, fan RPM
and temperature), memory (including SMBIOS DIMM slot occupancy and
threshold-banded active swap), every disk (with drive temperature where
reported, expandable on click to show split read/write throughput, IOPS,
mean latency, queue depth and filesystem type), network (expandable per
adapter), and battery (on laptops and UPS-backed hosts). Each card's
sparkline hydrates immediately from the collector's 15-minute (900-sample)
in-memory history ring and supports hover inspection with a vertical
crosshair, curve dot(s), and a floating `avg · peak` readout pill. Then come
the service checks: one line while all is well, with a manual **Recheck**
button in the header (or key `R`) to invalidate the probe cache and run a
fresh sweep immediately, rolling uptime percentage badges, and expiring HTTPS
certificate pills (`TLS Nd` / `TLS expired`; slow, offline, or expiring-TLS
checks surface automatically even while collapsed). Press the line to list
them all, or an HTTP(S) check's name to open it in the browser. They are
checked when the window opens and every 30 seconds. Last are the busiest
programs, five at first and up to ten with **View all**. Press a heading to
sort them by CPU, GPU or memory; the GPU heading shows once Windows' counters
say which programs use the card.

Vigil draws this window itself. There is no browser in it: the layout is
written in [Slint](https://slint.dev) and painted on the processor, only
when a reading changes, into an ordinary window. Minimised, it draws
nothing. It has no separate title bar. Its top bar is the title bar: drag
it to move the window. The bolt/pause pill in the bar (or pressing `Space`
in card view) freezes or resumes live updates in place—useful when inspecting
fast-moving process rankings or a sparkline spike—and stays in sync with
**Live readings** under **Connections** in Settings. When sustained alerts
are active or muted, a slim severity-tinted Alerts banner appears at the top
of the card stack with one-click **Mute 30m / 2h / Resume** controls and
expands into an incident drawer showing peak vs threshold, elapsed duration,
and top-3 onset processes. The pin button keeps the window always on top of
other apps, and the compress button beside it collapses the stack into a slim
36 px horizontal **HUD strip** (live CPU, GPU and RAM with subtle 2 px
coloured utilisation underline bars, optional temperatures, GPU VRAM, compact
network rates, disk I/O and Battery % with charging bolt, an auto-hiding
clickable Alert / Degraded Service dot, independent remembered position,
horizontal resizing, opt-in taskbar & `Alt+Tab` hiding via `WS_EX_TOOLWINDOW`,
configurable `60%–100%` opacity with hover-to-brighten, and click-through
pass-through with momentary `Ctrl+Shift` hover override). Both the compact
window and HUD strip gently snap to monitor work-area edges, corners and
top/bottom centre while dragging (hold `Shift` alone to position freely), and
the HUD context menu adds quick **Snap to** (`Top-Left` through
`Bottom-Right`), **Opacity**, and **HUD segments** submenus. Under
**Connections** in Settings, **Live readings** chooses between following each
reading and updating every 30 seconds, **HUD strip** configures visible
segments, taskbar/`Alt+Tab` hiding, click-through mode, opacity (`60%–100%`)
and hover-to-brighten, **Compact cards** toggles individual cards,
secondary-drive grouping (**Collapse extra drives**), and **Auto-fit window
height**, **Theme** picks **Dark**, **Light**, or **Auto** (following Windows'
colour mode live via `AppsUseLightTheme` / `WM_SETTINGCHANGE`), **Temperature
unit** chooses **°C Celsius** or **°F Fahrenheit** across all Vigil windows
and the tray hover tooltip (keeping alert thresholds, API payloads,
Prometheus gauges, and diagnostics canonical in °C), and
**Desktop & Tray** configures **Start with Windows**, the **Tray meter icon**,
**Single-click tray toggle**, **Anchored tray flyout** (with **Dismiss on
focus loss**), and the **Show / hide** and **Toggle click-through
HUD** global hotkeys. The theme button beside the gear (or key `T`) cycles
between **Dark**, **Light**, and **Auto**, while the chrome context menu offers
direct selection under **Theme** and **Temperature unit**. Closing the window leaves
Vigil running in the tray. It reopens where it was last closed (or anchored to
the notification area when flyout mode is enabled), at the size and
mode it was, in the theme mode it was.

The button beside the close button opens the **full dashboard**, with its
charts and tables, in a second window. That one is the same page a
browser gets, drawn by the WebView2 runtime that comes with Windows 10
and 11, and it exists only while it is open. On a machine without
WebView2, the full dashboard opens in the browser instead.

The gear in either window's top bar, or **Settings** in the tray menu,
opens **Settings**: a small window of its own that Vigil draws itself,
like the compact one and in its style, with a tab for each of these (a
browser never sees any of it, on this computer or another):

- **Server**: where it's listening; stop, start and restart it, or open
  it in your browser; choose who can connect (this computer only, any
  device on the network, or one address) and the port, plus an optional
  **Public API token** (applied live without restarting the server) to
  require authentication on public endpoints. A change of address or port
  moves the running server straight away; if the new port can't be used,
  Vigil says why and stays where it was. If Vigil was started with
  `--address` or `--port`, the tab says so, and that value holds until you
  save another here.
- **Connections**: how many live viewers are connected (Vigil's own
  windows aren't counted), the limit, how often readings are taken,
  whether the compact window is live or static, **HUD strip** options
  (temperatures, GPU VRAM, network, disk I/O and battery toggles, hide from
  taskbar & `Alt+Tab`, click-through mode, `60%–100%` opacity slider and
  brighten on hover), and **Desktop & Tray** options (Start with Windows,
  opt-in tray meter icon, show/hide hotkey, and click-through HUD hotkey).
- **Logs**: the newest 2000 lines Vigil has logged, live, with a filter,
  the level, the on/off switch and a button that opens the log folder.
  Scrolling up, or turning **Follow** off, holds it still; back at the
  end it follows again. While `RUST_LOG` is set, the level can't be
  changed here.
- **Checks**: the service checks (a name, an `http://`, `https://` or
  `tcp://host:port` target, and an optional expected HTTP status specification
  such as `200`, `200, 204`, `200-299` or `2xx` for HTTP/HTTPS checks, up to
  50) and how long each may take.
- **Alerts**: utilisation (%) and temperature (°C) warning/critical thresholds
  (with a **Defaults** shortcut), sustained-alert enable and desktop alert
  switches, **Maintenance mute** quick-snooze buttons (30 m / 2 h and
  **Resume alerts**), sustain window and cooldown seconds, optional webhook
  URL, format (`AUTO`, `JSON`, `NTFY`, `DISCORD`, `SLACK`), masked **Webhook
  Authorization** header (with Show/Hide reveal), collapsible per-rule **Alert
  rules** toggles (all 15 rules, with an **All on** shortcut), and a **Send
  test** button.
- **About**: the version, a link to the source, how long Vigil has been
  running, Vigil's own footprint, where the settings and log files are
  (with a button that opens the settings file), **Quit Vigil** (which asks
  first), and **Diagnostics** (**Copy Markdown** copies a privacy-safe
  summary to the clipboard).

Everything in it except the local desktop controls (live/static switch,
Start with Windows, tray meter icon, and global hotkey) is saved to the
[settings file](#configuration) and takes effect without a restart. Local
window and tray preferences — including each window's remembered place (and
HUD strip place), theme, display temperature unit, always-on-top pin, HUD mode, tray meter, and global
hotkey — are kept in `window.json` beside it, while **Start with Windows**
manages `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Vigil`. The text fields are ordinary ones: Tab
moves between them, Enter saves, and Ctrl+A, C, X, V and Z do what they do
everywhere. The window is part of Vigil itself and changes it directly.
The full dashboard's window talks to Vigil over its own listener on
`127.0.0.1`, on a port other than the server's, which needs a key made
afresh each time Vigil starts. The server other devices reach has no
settings API at all.

## Running in the background

Without the tray (on Linux and macOS, and on Windows when it stays in
the console), Vigil exits with status 1 when it can't start listening,
or when its server stops by itself, so a service manager can start it
again. The systemd unit and the launchd agent below both do.

### Linux (systemd)

If you installed the `.deb` package (see [Installing](#linux-install)),
`/usr/lib/systemd/system/vigil.service` and the `vigil` system user are already
configured — simply run `sudo systemctl enable --now vigil`.

For manual or source builds, a unit file is included at
[systemd/vigil.service](systemd/vigil.service):

```sh
sudo install -m 755 target/release/vigil /usr/local/bin/
sudo cp systemd/vigil.service /etc/systemd/system/
sudo nano /etc/systemd/system/vigil.service   # set User= and Group=
sudo systemctl daemon-reload
sudo systemctl enable --now vigil
journalctl -u vigil -f                        # follow the logs
```

The unit listens on `0.0.0.0:4700`; change `ExecStart` to suit. The
settings file lives in the home folder of the `User=` you chose. Vigil
implements pure-stdlib `sd_notify(3)` (`READY=1`, `WATCHDOG=1`, `STOPPING=1`)
over `NOTIFY_SOCKET`, so you can optionally switch the unit to `Type=notify`
with `WatchdogSec=30s` (watchdog pings are sent only while the sampler is
ticking cleanly; both are inert when `NOTIFY_SOCKET` is unset).
If you installed `vigil-collector.service`, stop and disable it with
`sudo systemctl disable --now vigil-collector` before enabling
`vigil.service`. Carry over the previous unit's user and any local options.

### Windows (Task Scheduler)

To have it running whenever you're signed in, with its tray icon, switch on
**Start with Windows** under **Settings → Connections → Desktop & Tray**
(which writes `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Vigil` with
no administrator rights required), or put a shortcut to the exe in your
Startup folder (`Win+R`, `shell:startup`). If the taskbar can't take the icon
yet when Vigil starts (right after signing in, say), Vigil keeps trying every
5 seconds and adds it as soon as it can.

When upgrading, point any existing Startup shortcut, scheduled task or
firewall rule at `vigil.exe`.

To start it at boot, before anyone signs in, register a scheduled task
that runs it as `SYSTEM`. It isn't a Windows service, and a `SYSTEM` task
has no tray icon, so `--foreground` keeps it in its own (invisible)
console. From an **elevated** PowerShell:

```powershell
$exe = "C:\Program Files\Vigil\vigil.exe"   # wherever you put it
$action = New-ScheduledTaskAction -Execute $exe -Argument "--foreground --address 0.0.0.0 --port 4500"
$trigger = New-ScheduledTaskTrigger -AtStartup
$settings = New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 3 -RestartInterval (New-TimeSpan -Minutes 1)
Register-ScheduledTask -TaskName "Vigil" -Action $action -Trigger $trigger `
    -Settings $settings -User "SYSTEM" -RunLevel Highest
Start-ScheduledTask -TaskName "Vigil"
```

Running as `SYSTEM`, its home folder is
`C:\Windows\System32\config\systemprofile`, so its settings file and logs
are under that folder rather than yours.

The task and a tray copy can't run together, as only one Vigil runs per
computer: while the task runs, starting Vigil from your account (the
Startup folder shortcut, say) only says it is already running. So choose
one of the two.

A task running as `SYSTEM` has no desktop, so Windows Defender Firewall
can't ask whether to allow it, and other machines are blocked. If you
listen on `0.0.0.0`, add an inbound rule for the exe (same elevated
PowerShell):

```powershell
New-NetFirewallRule -DisplayName "Vigil" -Direction Inbound `
    -Program $exe -Action Allow -Profile Private
```

To remove the task and the rule:

```powershell
Unregister-ScheduledTask -TaskName "Vigil" -Confirm:$false
Remove-NetFirewallRule -DisplayName "Vigil"
```

### macOS (launchd)

Save this as `~/Library/LaunchAgents/app.vigil.plist`, adjusting
the binary path, then run
`launchctl load ~/Library/LaunchAgents/app.vigil.plist`:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>app.vigil</string>
  <key>ProgramArguments</key>
  <array>
    <string>/usr/local/bin/vigil</string>
    <string>--address</string><string>0.0.0.0</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict>
</plist>
```

If upgrading an existing agent, unload it with
`launchctl unload ~/Library/LaunchAgents/app.vigil.collector.plist` and
move the old plist out of `LaunchAgents` before loading the new one.

## Configuration

A settings file is created with defaults on first run. All keys are
optional; a missing key takes its default, and a file that doesn't parse is
reported in the log and ignored, so a typo never stops Vigil starting.

| | Linux / macOS | Windows |
|---|---|---|
| Settings | `~/.vigil/settings.json` | `%USERPROFILE%\.vigil\settings.json` |
| Log file | `~/.vigil-logs/app.log` | `%USERPROFILE%\.vigil-logs\app.log` |
| Window state | - | `%USERPROFILE%\.vigil\window.json` |

On upgrade, Vigil moves `~/.vigil-collector` to `~/.vigil` if the new
folder does not exist. This carries over settings and Windows window
state. Previous logs are still available under `~/.vigil-collector-logs`.
If you set `RUST_LOG`, update any `vigil_collector` targets to `vigil`.

| Key | Default | Description |
|---|---|---|
| `address` | `"localhost"` | HTTP listen address. `localhost` means `127.0.0.1` only, not `::1`. An IP address is used as given (`0.0.0.0` for every IPv4 interface, `::` for IPv6); a host name is looked up each time the server starts |
| `port_number` | `4500` | HTTP listen port |
| `max_ws_connections` | `20` | Cap on concurrent WebSocket clients of the server. The full dashboard's own window has a separate cap of 8 |
| `ws_push_interval` | `1.0` | Seconds between readings, and between WebSocket frames |
| `usage_thresholds` | CPU, memory and disk 80% / 95%, GPU 85% / 95% | `warning` and `critical` utilisation percentages for `cpu`, `gpu`, `memory` and `disk`. The disk thresholds apply to every partition |
| `temp_thresholds` | CPU 75/90 °C, GPU 80/92 °C, drive 55/65 °C | `warning` and `critical` temperature thresholds in °C for `cpu`, `gpu` and `disk` (applied to temperature badge colours across the web dashboard, compact window and HUD strip, as well as sustained temperature alerts) |
| `alerts` | enabled, desktop on, sustain 10 s, cooldown 300 s, no webhook, all 15 rules on | Sustained-breach alerting: `enabled`, `desktop_notifications` (Windows tray balloons), `sustain_seconds` (`1..=3600`), `cooldown_seconds` (`0..=86400`), optional `webhook_url` (`http://` / `https://`), `webhook_format` (`auto`, `generic`, `ntfy`, `discord`, `slack`), optional `webhook_authorization` (HTTP `Authorization` header value, up to 1024 printable ASCII chars, redacted from logs/diagnostics), and optional per-rule `rules` booleans (`cpu`, `cpu_temp`, `gpu`, `gpu_temp`, `memory`, `swap`, `disk`, `disk_temp`, `disk_growth`, `battery`, `pressure`, `net_errors`, `probe`, `probe_slow`, `probe_tls`, all `true` by default) |
| `probes` | `[]` | List of `{name, url, expected_status?}` entries checked by `/probes`. Targets accept `http://`, `https://` or `tcp://host:port` (including `tcp://[ipv6]:port`). Optional `expected_status` on HTTP/HTTPS checks accepts comma-separated 3-digit codes (`100`–`599`), inclusive ranges (`200-299`) or status classes (`1xx`–`5xx`, up to 16 items; defaults to `200..=399` when omitted). Empty by default on fresh installs (zero background polling until checks are added); existing `settings.json` entries are preserved |
| `probe_timeout` | `5.0` | Timeout for each request or TCP dial a check sends, seconds. An HTTP check whose `HEAD` is answered with 405 sends a `GET` with its own timeout (unless `405` matches `expected_status`), so it can take up to twice this |
| `api_token` | `""` | Optional read-only token protecting public API and WebSocket endpoints (`/system`, `/network`, `/history`, `/events`, `/probes`, `/metrics`, `/worker`, `/connect`). Cookie-safe printable ASCII up to 256 characters (no spaces, `"`, `,`, `;` or `\`). Empty disables public auth |
| `logging_enabled` | `true` | Logging on or off: the console, the log file and the log in Settings |
| `log_level` | `"INFO"` | `DEBUG` / `INFO` / `WARNING` / `ERROR`, in any case (`WARN` works too). Anything else means `INFO` |

Settings checks what you enter: a port from 1 to 65535, a connection
limit up to 10,000, an interval of 0.1 to 3600 seconds, a check timeout
of 0.1 to 120 seconds, up to 50 checks (each with a name, an
`http://`, `https://` or `tcp://host:port` target in any letter case,
and an optional `expected_status` for HTTP/HTTPS targets using up to 16
comma-separated codes `100`–`599`, inclusive ranges like `200-299`, or
classes `1xx`–`5xx`),
an optional cookie-safe printable-ASCII `api_token` (up to 256 characters, no
spaces, `"`, `,`, `;` or `\`), valid utilisation (`0 < warning < critical <= 100`) and temperature
(`0 < warning < critical <= 150`) threshold pairs, a sustain window of
1 to 3600 seconds, a cooldown of 0 to 86,400 seconds, an optional
`http://` or `https://` webhook URL, a known webhook format, an optional
printable-ASCII `webhook_authorization` header (up to 1024 characters without
line breaks), and optional `alerts.rules` booleans. A file
edited by hand isn't checked like that: Vigil keeps the interval between
0.1 seconds and a day, the check timeout between 0.1 and 120 seconds,
clamps alert sustain/cooldown bounds, normalises an unknown webhook
format to `"auto"`, clears an invalid `webhook_authorization` without logging
the value, defaults any omitted alert rule to `true`, and defaults any invalid
utilisation or temperature threshold pair.
A save from Settings
checks the whole file with the change laid over it, so while the file
holds a value Settings wouldn't accept, every save there is refused with
that value's error, even a save of something else, until the value is
put right.

The dashboard and compact window use violet for normal utilisation,
green for normal temperatures, amber for warning and red for critical.
A reading reaches a band inclusively at its configured threshold. You can
edit utilisation thresholds, temperature thresholds, and alert notification
settings directly in the **Alerts** tab of Settings (applied live without
restarting) or in `settings.json`. Utilisation pairs must satisfy
`0 < warning < critical <= 100` and temperature pairs
`0 < warning < critical <= 150`. Missing values take the defaults for that
metric.

Example:

```json
{
  "address": "0.0.0.0",
  "port_number": 4500,
  "ws_push_interval": 1.0,
  "usage_thresholds": {
    "disk": { "warning": 85, "critical": 95 }
  },
  "probes": [
    { "name": "my site", "url": "https://example.com" },
    { "name": "api health", "url": "https://api.example.com/health", "expected_status": "200, 204" }
  ]
}
```

- `--address` and `--port` override the file at startup, until a different
  one is saved in [Settings](#the-vigil-window).
- `RUST_LOG` (e.g. `RUST_LOG=vigil=debug`) takes the place of
  `log_level` and `logging_enabled` for the console and the log in
  Settings, and locks the level in Settings. The log file still follows
  `logging_enabled`: while it is off, nothing is written there.
- `NO_COLOR=1` turns off coloured console output. Colour is also off
  automatically when output isn't a terminal (a file, journald, a pipe).
- The log file is emptied when Vigil starts with logging on (or, if it
  started with logging off, the first time logging is turned on), and
  again whenever it reaches 4 MiB.
- On Windows, editing the file in Notepad is fine: the UTF-8 byte-order mark
  it adds is accepted.
- The probe list and `probe_timeout` are re-read on every `/probes`
  request (and by the Vigil window's own checks), so they can be changed
  without a restart. Other edits to the file take effect at the next
  start, or straight away with **Restart** in the tray menu or in
  Settings. Changes made in [Settings](#the-vigil-window) are written to
  the file and apply at once. A save there starts from the file as it is
  at that moment, so hand edits made since take effect with it, and a
  file that doesn't parse is replaced by the defaults plus the change.
- Vigil creates the file with the defaults, if it is missing, when it
  starts and at **Restart**, and writes it when you save in Settings.
  Everything else only reads it: `/probes`, the Vigil window's checks
  and Settings as it opens use the defaults while the file is missing or
  doesn't parse, and log each problem with it once, not on every read.
- `window.json`, on Windows only, remembers where each of Vigil's windows
  (including the HUD strip) was left, the Vigil window's theme, display
  temperature unit (`temp_unit`), live/static
  choice, always-on-top pin, HUD mode, HUD overlay options (click-through,
  taskbar/`Alt+Tab` hiding, opacity, hover-to-brighten and segment toggles),
  expanded drawer states (CPU cores, multi-GPU adapters, Disk I/O mountpoints,
  network interfaces, Services, and Top Processes), active GPU adapter index,
  sparkline time span and Load/Temps mode, process sort order,
  the opt-in tray meter and global hotkey preferences, and the port of
  the full dashboard's own listener. Deleting it resets them; a file Vigil
  can't read counts as empty.

## HTTP endpoints

The server speaks HTTP/1.1 and allows requests from any origin
(`Access-Control-Allow-Origin: *`). By default (`api_token` empty), it asks
for no credentials: a worker id is a ticket for one WebSocket, not a login,
and anything that can reach the port can read every endpoint, including
`/system`'s process list and user name. Keep the default `localhost`
address or set `api_token` in Settings / `settings.json` when exposing
Vigil on a LAN.

When `api_token` is set, every public API and WebSocket endpoint
(`/system`, `/network`, `/history`, `/events`, `/probes`, `/metrics`,
`/worker`, `/connect`) requires one of:

- `Authorization: Bearer <token>`
- `Authorization: Basic <base64(user:token)>` (compatible with Prometheus `basic_auth`)
- `Cookie: vigil_auth=<token>` (set by `POST /auth` with `HttpOnly; SameSite=Strict`, plus `; Secure` behind an `X-Forwarded-Proto: https` reverse proxy)

Static dashboard files (`/`, `/assets/*`), `GET /healthz`, and `/auth` /
`/auth/status` remain readable so browsers can render the sign-in gate and
orchestrators can probe liveness without sharing credentials. Vigil's local
Windows compact window, Settings window and full-dashboard WebView2 window stay
unaffected.

### `GET /`

The dashboard. Its files are baked into the binary, so there's no
extraction on startup and no static-files directory to manage. Any GET
path the API doesn't use serves the dashboard too, so its client-side
routes survive a reload, except `/control` (a 404: the settings API isn't
on this server) and a missing file under `/assets/` (also a 404). Files
under `/assets/` have the hash of their contents in their names and are
cached for a year; `index.html` and other non-hashed files send a
compile-time SHA-256 `ETag` with `Cache-Control: no-cache`, answering
`304 Not Modified` on reloads when unchanged and picking up a new version of
Vigil immediately. The dashboard connects back to whichever Vigil instance
served it.

### `GET /healthz`

Unauthenticated liveness and staleness probe for load balancers, Docker
`HEALTHCHECK`, and Kubernetes. Returns `200 OK` with `{"status":"ok"}` while
the sampler is ticking cleanly (within `max(15 s, 5 × ws_push_interval)`), or
`503 Service Unavailable` with `{"status":"stale"}` if ticks stall. Always
sends `Cache-Control: no-store`, never leaks host telemetry, and never wakes
dormant background process scans.

### `POST /worker`

Creates a worker for a WebSocket session. The request body is ignored.
An id is good for one connection and expires 5 seconds after it is
issued if it isn't used.

| Field | Type | Description |
|---|---|---|
| `id` | string | Worker ID, 43 URL-safe characters - pass to `/connect?id=...` |
| `url` | string / null | `ws://<Host header>/connect?id=…`, or `null` if the request had no `Host` header. Always `ws://` |
| `message` | string | Status text |

### `GET /system`

Current snapshot of the host. Returns a weak `ETag` keyed to the sampler's
generation (`W/"<gen>"`) with `Cache-Control: no-cache`, so pollers sending
`If-None-Match` receive `304 Not Modified` with zero body transfer until the
next tick. The WebSocket pushes the same readings with two differences: its
frames leave out `user` and `platform`, and carry `uptime` (the same string as
`platform.uptime`) at the top level instead.

| Field | Type | Description |
|---|---|---|
| `usage_thresholds` | object | The configured warning and critical utilisation percentages for `cpu`, `gpu`, `memory` and `disk` |
| `temp_thresholds` | object | The configured warning and critical temperature thresholds in °C for `cpu`, `gpu` and `disk` |
| `cpu.name` | string | Processor model, tidied: `"Intel Core i7-11700"` (`""` if it doesn't say) |
| `cpu.usage` | number | CPU utilisation, % |
| `cpu.temp` | number | CPU temperature, °C: the package sensor where Vigil finds one, else the best other reading it has (see [Platform notes](#platform-notes)). The integer `0` if there is none |
| `cpu.freq` | number | Average current frequency of the logical cores, MHz (read on the slow tier) |
| `cpu.cores` | number | Logical core count |
| `cpu.physical_cores` | number | Physical core count when the OS reports it separately from logical threads (omitted when unavailable) |
| `cpu.temp_source` | string | Active CPU temperature sensor source name (e.g. `"HWiNFO"`, `"ACPI Thermal Zone"`, `"hwmon"`; omitted when `cpu.temp` is `0`) |
| `cpu.load` | array / null | 1/5/15-minute load average (`null` on Windows) |
| `cpu.per_core[]` | array | Per-logical-core utilisation in %, rounded to 0.1 (omitted if empty) |
| `gpu` | object / null | Primary graphics card (most dedicated memory), or `null` where there is none Vigil can read (see [GPU](#gpu)) |
| `gpus[]` | array | Every graphics card Vigil can read, primary first (omitted when empty) |
| `gpu.name` | string | Its model, e.g. `"NVIDIA GeForce RTX 3070"` |
| `gpu.usage` | number | Utilisation, %: on Windows its busiest engine (the figure Task Manager shows), on Linux `amdgpu`'s `gpu_busy_percent`, Intel `i915`/`xe` GT idle-residency utilisation, or NVML utilisation, and on macOS `IOAccelerator` `PerformanceStatistics` (with `libIOReport` P-state residency fallback) |
| `gpu.temp` | number | Temperature, °C (the integer `0` if the driver doesn't report one, or while a laptop's idle discrete card is left asleep) |
| `gpu.power_watts` | number | Board / package power draw in watts when reported by the driver (Linux DRM `hwmon` / NVML, macOS Apple Silicon `libIOReport`; omitted when unavailable) |
| `gpu.fan_rpm` | number | Cooling fan speed in RPM when reported by the driver (Windows WDDM / Linux DRM `hwmon`; omitted when unavailable or stopped) |
| `gpu.mem.total` / `used` / `free` / `percent` | number | Video memory, GiB and % |
| `mem.total` / `used` / `free` | number | RAM, GiB (reflects container cgroup v2 memory cap and working-set usage when running inside a memory-limited Linux container). `free` is memory available to programs (reclaimable cache included) and `used` is the rest. Each is rounded on its own, so `used + free` can differ from `total` by 0.01 |
| `mem.percent` | number | RAM utilisation, % |
| `mem.type` | string | Kind of memory fitted, e.g. `"DDR4"`, or each kind in turn where they differ (`"DDR4 / DDR5"`). `""` if unknown; see [Memory type and manufacturer](#memory-type-and-manufacturer) |
| `mem.manufacturer` | string | Who made the modules, e.g. `"Corsair"`; each maker in turn if they differ (`""` if unknown) |
| `mem.speed_mts` | number | Configured memory speed in MT/s from SMBIOS Type 17 (omitted when unknown) |
| `mem.slots_used` / `slots_total` | number | Populated and total DIMM slot counts from SMBIOS Type 17 (omitted when unknown) |
| `mem.swap_total` / `swap_used` / `swap_percent` | number | Swap / pagefile capacity and usage in GiB and % (`0` when disabled) |
| `disk.total` / `used` / `free` | number | Primary partition (root or system drive), GiB |
| `disk.percent` | number | Primary partition utilisation, % |
| `disks[]` | array | Every mounted filesystem, one entry per mount point, the primary one first: `device` (the drive root on Windows, BSD mount source via `statfs` on macOS), `mountpoint`, `label` (the volume's name on Windows and macOS, `""` on Linux), `fstype`, plus the same usage fields. Pseudo, temporary and network filesystems are left out. The list is re-read every 60 ticks, so a drive plugged in or removed shows within about a minute at the default interval |
| `disks[].io` | object | That partition's own reads, writes, IOPS, saturation, latency and queue depth, with the same fields as `disk_io`. Left out where its counters can't be read (see [Platform notes](#platform-notes)) |
| `disks[].temp` | number | Drive temperature in °C when the storage controller reports it (refreshed every 30 ticks; omitted when unavailable) |
| `disk_io.read_bytes_per_sec` / `write_bytes_per_sec` | number | Whole-machine disk throughput, bytes/sec |
| `disk_io.read_iops` / `write_iops` | number | Whole-machine disk operations/sec |
| `disk_io.busy_percent` | number | Share of the interval the drive spent servicing I/O (`0`–`100`%; whole-machine figure is the busiest physical drive; omitted when unsupported) |
| `disk_io.avg_await_ms` | number | Mean I/O completion latency in ms across completed reads and writes (omitted when no ops completed or unsupported) |
| `disk_io.queue_depth` | number | Instantaneous in-flight I/O requests (omitted when unsupported) |
| `network.rx_bytes_per_sec` | number | Receive throughput, bytes/sec (loopback excluded) |
| `network.tx_bytes_per_sec` | number | Send throughput, bytes/sec |
| `network_interfaces[]` | array | Per-adapter live summary (non-loopback, non-filter): `name`, `rx_bytes_per_sec`, `tx_bytes_per_sec`, optional `speed_mbps`, `error_in`, `error_out`, `dropin`, `dropout` (omitted when empty) |
| `pressure` | object | Linux Pressure Stall Information (`cpu_some_avg10`, `mem_some_avg10`, `mem_full_avg10`, `io_some_avg10`, `io_full_avg10`; refreshed every 5 ticks; omitted outside Linux or when `/proc/pressure` is absent) |
| `battery` | object | Battery charge and AC power state (`percent`, `state`, `ac_plugged`, optional `time_remaining_mins`; refreshed every 15 ticks; omitted on desktops with no battery) |
| `processes[]` | array | Top 10 by memory, grouped by process name. Each has `pid` (the group's lowest), `name`, `username` (the group's owners, comma-separated; `""` if unknown), `count` (number of processes in the group, omitted when 1), `mem` (MiB, by `processes_metric`), `cpu` (percent of one core, so it can pass 100) and, where Vigil knows it, `gpu` (see [GPU](#gpu)) |
| `processes_metric` | string | `"pss"` or `"rss"` - the accounting behind every `mem` figure in the process lists (`"rss"` = working set on Windows). Vigil's own dashboards don't read it; it is there for your own clients |
| `processes_by_cpu[]` | array | Top 10 by CPU, grouped by process name, with the same fields. Here `pid` is the group's busiest member |
| `processes_by_gpu[]` | array | Top 10 by `gpu`, grouped by process name, with the same fields; after those using the card come the busiest on the CPU. Left out wherever per-process GPU use isn't known: on macOS, on hosts without readable GPU counters or DRM `fdinfo` / NVML process telemetry, and for the first few seconds after start (see [GPU](#gpu)) |
| `platform.distro` / `kernel` / `uptime` | string | OS name (os-release's `PRETTY_NAME` on Linux, the product name such as `"Windows 11 Home"` on Windows), kernel release (the build number, such as `"26100"`, on Windows) and the machine's uptime (not Vigil's), e.g. `"2 days, 3 hrs, 14 mins"` |
| `user` | string | The account Vigil runs as (`"SYSTEM"` for a `SYSTEM` task) |

Percentages and temperatures are rounded to 0.1 (`cpu.usage`, `pressure.*`
and process figures to 0.01; `gpu.usage` on Linux and Windows drive
temperatures to whole numbers); GiB, MiB and MHz to 0.01; rates are whole
numbers. The process lists are ranked
every 5th tick (every 5 seconds by default) and repeated in between, and
their `cpu` is measured over that span on Windows and macOS. On Linux it
reads about 5 times too high: sysinfo divides a process's CPU time over
the 5 ticks by the machine's over the last tick only. In the first
snapshot after Vigil starts, every rate is `0`, as there is no earlier
reading to measure against.

### `GET /network`

Supports `ETag` (`W/"<gen>"`) and `If-None-Match` (`304 Not Modified`) like
`/system`.

| Field | Type | Description |
|---|---|---|
| `interfaces[]` | array | Interface names, sorted (`eth0`, `lo`, `wlan0` on Linux; adapter names such as `Ethernet` and `WiFi` on Windows). On Linux and macOS, loopback is listed here, though `network` throughput leaves it out |
| `statistics.<iface>` | object | Per-interface counters (see below) |

Per-interface counters under `statistics.<iface>`:

| Field | Type | Description |
|---|---|---|
| `mb_sent` / `mb_received` | number | Bytes sent / received on this interface as the OS counts them (since boot, or since the interface appeared), divided by 1024², not rounded |
| `pk_sent` / `pk_received` | number | Packet counts |
| `error_in` / `error_out` | number | Error counts |
| `dropin` / `dropout` | number | Dropped / discarded packet counts (Linux `/proc/net/dev`, Windows `GetIfTable2`, macOS `sysctl` `NET_RT_IFLIST2`) |
| `rx_bytes_per_sec` / `tx_bytes_per_sec` | number | Live per-interface receive / send throughput, bytes/sec |
| `speed_mbps` | number | Negotiated link speed in Mbps when reported by the OS (omitted when unknown) |

### `GET /history`

Returns recent scalar readings from Vigil's bounded in-memory ring buffer
(up to 900 samples — 15 minutes at the default 1 s tick, zero disk writes).
Pass `?points=N` (clamped to `1..=900`) to request fewer points. The web
dashboard calls this on connect to populate its sparklines and live charts
(`30s`, `1m`, `5m`, `15m`) immediately, and the Windows compact window
hydrates its sparklines directly from the same in-memory ring.

| Field | Type | Description |
|---|---|---|
| `now_ms` | number | Collector wall-clock time when the response was built (Unix ms), used to align timestamps across clock skew |
| `interval_ms` | number | Current sampler tick interval in milliseconds |
| `points.ts_ms[]` | array | Unix epoch timestamps in milliseconds, oldest first |
| `points.cpu[]` / `gpu[]` | array | CPU utilisation (`%`) and GPU utilisation (`%` or `null`) |
| `points.cpu_temp[]` / `gpu_temp[]` | array | CPU and GPU temperatures (`°C` or `null` when absent/zero) |
| `points.mem_percent[]` / `mem_used[]` | array | RAM utilisation (`%`) and used RAM (`GiB`) |
| `points.disk_read[]` / `disk_write[]` | array | Machine-wide disk read/write throughput (bytes/sec) |
| `points.disk_read_iops[]` / `disk_write_iops[]` | array | Machine-wide disk read/write IOPS |
| `points.rx[]` / `tx[]` | array | Aggregate network receive/send throughput (bytes/sec) |
| `points.disks.<mount>[]` | array | Per-mount disk throughput (read + write bytes/sec), oldest first |

### `GET /events`

Returns recent sustained-breach and service-outage incidents from Vigil's
bounded in-memory ring buffer (up to 100 entries, newest first, zero disk
writes). Pass `?limit=N` (clamped to `1..=100`) to cap the returned list.

| Field | Type | Description |
|---|---|---|
| `now_ms` | number | Collector wall-clock time when the response was built (Unix ms), used to compensate for browser/host clock skew |
| `active_count` | number | Number of incidents currently active |
| `severity` | string | Worst active severity across the host: `"ok"`, `"warning"`, or `"critical"` |
| `snoozed_until_ms` | number | Unix epoch ms until alert notifications are muted (omitted when not muted) |
| `events[]` | array | Incident entries, newest first (`id`, `metric`, `target`, `severity`, `active`, `started_ms`, `resolved_ms`, `peak`, `threshold`, `unit`, `message`, `top_processes[]`) |

Each `top_processes[]` entry captures up to three busiest processes at the
moment a CPU, GPU or memory breach opened (`pid`, `name`, `value`, `unit`).

### `GET /probes`

Checks every target in the configured list in parallel through a shared
single-flight runner (`ProbeRunner`) with a 15-second TTL cache, so
concurrent browsers, the compact window and the background alert monitor
share one sweep rather than multiplying outbound traffic (saving checks in
Settings invalidates the cache immediately). HTTP/HTTPS targets send `HEAD`
(falling back to `GET` on `405` unless `405` matches `expected_status`,
following up to 10 redirects without
reading the body) and inspect the leaf TLS certificate expiry at most once
per hour per host (`tls_expiry_days`, raising Warning alerts at `<= 14` days
and Critical at `<= 3` days). `tcp://host:port` targets measure a raw TCP
connect handshake. Returns `{ "probes": [<entry>, ...] }` where each entry is:

| Field | Type | Description |
|---|---|---|
| `name` | string | Probe label |
| `url` | string | Probed URL or `tcp://host:port` target |
| `ok` | boolean | `true` if the HTTP check matched `expected_status` (or `200..=399` by default) or the TCP connect succeeded within the timeout |
| `status_code` | number / null | HTTP status of the final response (`null` for TCP checks or transport failure) |
| `expected_status` | string | Configured custom expected HTTP status specification (for example `"200"`, `"200, 204"`, `"200-299, 401"`, `"2xx"`); omitted when using the default `2xx`/`3xx` rule |
| `latency_ms` | number | Time for the whole check in milliseconds, including redirects and any `GET` retry |
| `error` | string / null | Error message on failure (for example `"expected 200"` on a custom status mismatch) |
| `tls_expiry_days` | number | Days until the HTTPS leaf certificate expires (negative when expired; omitted for HTTP/TCP checks or when unavailable) |
| `uptime_percent` | number | Rolling uptime percentage across up to the last 60 probe outcomes (omitted until recorded) |
| `history_ms[]` | array | Up to the last 30 latency samples in ms, newest last (`null` for failed checks; omitted if empty) |

The list and `probe_timeout` are read from the
[settings file](#configuration) via the blocking pool, without writing to
it: while the file is missing or doesn't parse, the default checks and
timeout are used.

### `GET /metrics`

Exposes current telemetry in Prometheus 0.0.4 text format
(`text/plain; version=0.0.4; charset=utf-8`), rendered lazily on scrape
from the latest cached snapshot, Vigil's own footprint, cached probe
results (never triggering outbound network I/O on scrape) and active alert
state. Metrics include `vigil_build_info`, `vigil_cpu_*`, `vigil_load_average`,
`vigil_memory_*`, `vigil_swap_*`, `vigil_pressure_avg10`, `vigil_gpu_*`
(including power draw and fan RPM where reported), `vigil_disk_*` (including
per-mount throughput, busy saturation, average await latency and queue depth),
`vigil_network_*` (including per-interface drops, errors and link speed),
`vigil_battery_*`, `vigil_probe_*` (including rolling uptime percentage),
`vigil_alerts_active`, `vigil_alert_severity`, `vigil_alerts_snoozed`, and
`vigil_self_*`.

### `GET /auth/status`, `POST /auth` & `DELETE /auth`

Supports the web dashboard's optional sign-in gate when `api_token` is set
(all responses send `Cache-Control: no-store`):

- `GET /auth/status` — returns `{ "required": bool, "authenticated": bool }`.
- `POST /auth` — accepts `{ "token": "..." }`, validates it in constant time,
  sets `Set-Cookie: vigil_auth=<token>; Path=/; HttpOnly; SameSite=Strict`
  (adding `; Secure` when `X-Forwarded-Proto: https` is present) and returns
  `200 OK` with `{ "required": bool, "authenticated": true }` (or `401` on
  mismatch).
- `DELETE /auth` — clears the `vigil_auth` cookie and returns `200 OK` with
  `{ "required": bool, "authenticated": bool }`.

Enabling or rotating `api_token` live closes already-open public WebSocket
sessions with Close `1008` (`authentication required`) so viewers must
re-authenticate.

## WebSocket

### `GET /connect?id=<worker_id>`

Requires a worker ID from `POST /worker`. Once connected, the server
sends a frame at once and then one every `ws_push_interval` seconds (1 s
by default) until either side closes. Each session keeps its own timer,
not in step with the readings, so two frames can carry the same reading.
A frame is the [`/system`](#get-system) payload without `user` and
`platform`, with `uptime` at the top level. Anything the client sends is
ignored.

| Answer | When |
|---|---|
| `400 missing worker id` | There is no `id` |
| `503 Server is at full capacity...` | `max_ws_connections` clients are already connected. The id isn't used up, so it can be tried again within its 5 seconds |
| `403 Invalid worker id` | The id is unknown, expired or already used |

When the server stops (Quit, a signal, **Stop serving**, **Restart**, or
a move to another address or port from Settings), each client gets a
`1001 Going Away` close frame. Setting or rotating a non-empty `api_token`
closes open public WebSockets with Close `1008` (`authentication required`).
Worker ids belong to one run of the
server, so ids issued before a Stop, a Restart or a move no longer
work. Lowering `max_ws_connections` turns away new clients only.

## Connecting from your own app

```js
// 1. Get a worker id from the HTTP endpoint
const worker = await fetch("http://localhost:4500/worker", { method: "POST" })
  .then((r) => r.json());

// 2. Open the websocket using that id
const ws = new WebSocket(`ws://localhost:4500/connect?id=${worker.id}`);
ws.onmessage = (event) => {
  const snapshot = JSON.parse(event.data);
  // { cpu, gpu, gpus, mem, disk, disks, disk_io, network, network_interfaces,
  //   pressure (Linux), battery (laptops/UPS), uptime, processes, processes_metric,
  //   processes_by_cpu, processes_by_gpu (Windows & Linux) }
};
```

Fetch a new worker id for every connection, each try at reconnecting
included (see [`POST /worker`](#post-worker)). Closing the WebSocket
frees its place under `max_ws_connections`. The client has to reconnect
by itself after a `1001` close or a refused connection, and should wait
between tries: Vigil's own dashboard waits 1 second, then twice as long
after each failed try, up to 30 seconds. A connection can also be lost
without a close (the machine sleeps, or the network drops), and a
browser may not notice for minutes. Frames come every
`ws_push_interval`, so a long silence means the same: the dashboard
takes the feed as lost when no frame has come for three times the
longest of the last three gaps between frames, and never sooner than 10
seconds, then closes it and reconnects.

## Platform notes

| Metric | Linux | Windows | macOS |
|---|---|---|---|
| Disk usage | `statvfs`, `df`-exact | `GetDiskFreeSpaceExW` | `statvfs` |
| Disk I/O + IOPS | `/proc/diskstats` | `IOCTL_DISK_PERFORMANCE` per physical drive | IOKit `IOBlockStorageDriver` (bytes, IOPS & `avg_await_ms`) |
| Disk I/O per partition | `/proc/diskstats`, the partition's own row | `IOCTL_DISK_PERFORMANCE` per drive letter; not for a volume mounted in a folder | backing physical `IOBlockStorageDriver` (resolving APFS containers) |
| Drive temperature | `/sys/block/<dev>/device/hwmon` (NVMe & `drivetemp`) | `IOCTL_STORAGE_QUERY_PROPERTY` (`StorageDeviceTemperatureProperty`, admin-free on NVMe) | not reported |
| CPU temperature | hwmon / thermal zones (see below) | from a monitoring app or a live ACPI thermal zone, else `0` (see below) | sysinfo's sensors (SMC on Intel Macs, IOHID on Apple silicon) |
| GPU | AMD (`amdgpu`), Intel (`i915`/`xe` DRM sysfs) & NVIDIA (`dlopen` `libnvidia-ml.so.1`), multi-GPU | any card, from Windows' own counters, multi-GPU | IOKit `IOAccelerator` (`AGXAccelerator` / AMD / Intel) + optional `libIOReport` & `IOHID` |
| GPU use per process | yes (DRM `fdinfo` + NVML) | yes | not reported |
| Memory type and maker | as root only, else `""` | yes | `""` |
| Swap / pagefile | yes | yes | yes |
| Pressure Stall (PSI) | `/proc/pressure/{cpu,memory,io}` | omitted | omitted |
| Battery / AC power | `/sys/class/power_supply` (omitted on desktops) | `GetSystemPowerStatus` (omitted on desktops) | IOKit power sources (omitted on desktops) |
| Load average | yes | `null` | yes |
| Process memory | PSS when Vigil runs as root, else RSS | working set | RSS |
| Dropped packets & link speed | `/proc/net/dev` & `/sys/class/net/*/speed` | `GetIfTable2` (`InDiscards`/`OutDiscards`, link speed) | `sysctl` `NET_RT_IFLIST2` (`ifi_iqdrops`, `ifm_snd_drops`, 64-bit link speed) |

Nothing needs admin/root to run on any platform. Running as root on
Linux adds two things: process memory as PSS (run as any other user,
every process is measured by RSS and `processes_metric` is `"rss"`), and
the memory's type and maker.

On Linux and macOS, `cpu.temp` comes from the first sensor with a
plausible reading (5–125 °C) whose name mentions the package or the CPU
(`package`, `tctl`, `tdie` or `cpu`, in any case). Where none does, it is
the first sensor that reports a plausible temperature, which may not be
the CPU's. Only where no sensor reports a plausible temperature does
Linux fall back to the CPU's thermal zone.

On Windows, network throughput and `/network` leave out NDIS filter
interfaces (such as "WiFi-VirtualBox NDIS Light-Weight Filter-0000"),
which mirror the adapter underneath them and would otherwise count its
traffic twice. Hyper-V / WSL virtual switches are kept, like `docker0` on
Linux. Windows lists only connected adapters, so an unplugged or
disconnected one is absent rather than at zero. An adapter that comes
back (Wi-Fi reconnecting, say) counts towards `network` from its second
reading, so its running total never shows up as one tick's traffic.

### GPU

On **Windows** Vigil reads the counters Windows' own graphics scheduler
keeps, the ones behind Task Manager's GPU figures ("GPU Engine" and "GPU
Adapter Memory", Windows 10 1709 and later). They cover every make of
card, with no vendor library, driver or admin rights:

- `gpu.usage` is the busiest engine (3D, video decode, compute, ...), each
  added up over the processes using it. A card decoding video flat out
  reads as busy even while its 3D engine idles.
- `gpu` in the process lists comes from the same counters, by process:
  each process's busiest engine, on any card, added up over the group and
  held to 100.
- `gpu.mem` is the card's own video memory. Integrated graphics have only
  a token amount of their own (under 512 MiB), so for those it is the
  system memory they share instead.
- `gpu.temp` is what the card's driver reports to Windows (WDDM 2.4 and
  later). Most integrated graphics report none, and it reads `0`.

With more than one card (integrated graphics and a card, say) the one with
the most memory of its own is shown. Windows' software renderer and the
display-only adapters that remote desktops add are never chosen as the
card shown. The per-process figures count every card's engines,
integrated graphics included. A laptop's discrete card is left asleep
while nothing uses it: its temperature is only asked for once something
does.

The counters are read once a second on a thread of their own. Right after
Vigil starts, `gpu` is `null` for about a second, and the per-process
`gpu` figures and `processes_by_gpu` appear at the next process scan
after that (the 5th tick). A counter that can't be opened is tried again
every 30 seconds, so a "GPU Adapter Memory" counter that fails at first
doesn't leave `gpu.mem.used` at `0` for good. On a PC whose "GPU Engine"
counters can't be opened at all, `gpu` stays `null` and the per-process
figures never appear.

On **Linux**, Vigil reads every `/sys/class/drm/card*` device exposing
`gpu_busy_percent` (AMD cards on `amdgpu`) or Intel `i915`/`xe` GT idle
residency counters (`gt/gt*/rc6_residency_ms`, `power/rc6_residency_ms`, or
`device/tile*/gt*/gtidle/idle_residency_ms`, plus `hwmon` temperature, power
or `energy1_input` deltas, and fan RPM), and on hosts with an NVIDIA display
controller (PCI vendor `0x10de`, display class `0x03xxxx`), loads
`libnvidia-ml.so.1` dynamically on a dedicated background thread (`gpu-nvml`,
with zero compile-time CUDA dependency). Both readers check each card's
kernel runtime-PM status (`power/runtime_status == "suspended"`) before
querying it — and NVML initialisation itself is deferred while every NVIDIA
GPU is suspended — so sleeping laptop dGPUs are never woken. Per-process GPU
utilisation (`Process.gpu` and `processes_by_gpu`) combines DRM `fdinfo`
(`amdgpu`, `i915`, `xe`, scanned only on the slow process-scan cadence while
an awake DRM card exists) with NVML `nvmlDeviceGetProcessUtilization`. All
readable cards are returned in `gpus[]` sorted by video memory descending
(lowest card number on ties), with `gpu` carrying the primary card; on
machines with no readable card, `gpu` is `null` and `gpus` is omitted.

On **macOS**, Vigil enumerates unprivileged IOKit `IOAccelerator` entries
(`AGXAccelerator` on Apple Silicon; AMD/Intel accelerators on Intel Macs)
for model name, utilisation, temperature (where reported directly), and
discrete VRAM or Apple Silicon unified memory (against `hw.memsize`). On
Apple Silicon it lazily loads `/usr/lib/libIOReport.dylib` via `dlopen` (no
private link-time dependency) for GPU power draw (`Energy Model`) and
P-state active-residency fallback (`GPU Stats`), and reads Apple Silicon GPU
die temperature sensors via `IOHIDEventSystemClient`. Virtualised or
unsupported hosts without GPU telemetry degrade cleanly to `gpu: null`.

### Memory type and manufacturer

`mem.type` and `mem.manufacturer` come from the machine's firmware (the
SMBIOS "Memory Device" record of each fitted module), read when Vigil
starts. Windows hands that table to any program. Linux only lets root
read it (`/sys/firmware/dmi/tables/DMI`), so there both are `""` unless
Vigil runs as root. Empty slots are skipped. Each kind and each maker is
listed once, in slot order; the kinds recognised are DDR to DDR5 and
LPDDR to LPDDR5. Some modules give their maker as a JEDEC number
instead of a name; the common ones are turned back into names, and the
rest are shown as they come. Firmware that says nothing useful ("Unknown",
"To Be Filled By O.E.M.") leaves them `""`.

### CPU temperature on Windows

Windows has no built-in way for a program to read the CPU's own
temperature sensor without a kernel driver, which is why Task Manager
doesn't show it. Vigil doesn't ship a driver. Instead it checks
these once a second and uses the first that has a reading:

1. **HWiNFO**, with *Shared Memory Support* turned on in its settings. The
   free version switches this off again after 12 hours.
2. **MSI Afterburner**. It has to run in the same Windows session as
   Vigil, so this doesn't work when Vigil runs as a `SYSTEM` task.
3. **LibreHardwareMonitor** (or OpenHardwareMonitor), through its WMI
   sensors.
4. **The ACPI thermal zone** Windows exposes itself. Many desktops report a
   fixed placeholder there (often 27.85 °C), so a zone is only used once
   its value has moved (by 0.05 °C or more) since Vigil began reading it.
   A zone named for the CPU is preferred, else the hottest. On laptops it
   is often real, but it may be a board or chassis sensor rather than the
   CPU package.

A reading counts only between 5 and 125 °C, from any source (HWiNFO's and
Afterburner's are converted if they are set to °F). While neither
LibreHardwareMonitor nor OpenHardwareMonitor is found, Vigil looks for
them only every 30 seconds, so one started after Vigil can take up to
half a minute to be used.

If none of these is available, `cpu.temp` is `0`. The log names the
source in use, and says when it changes.

## Development

```sh
cargo fmt                                   # format
cargo clippy --all-targets -- -D warnings   # lint (warnings are errors in CI)
cargo test                                  # unit tests
RUST_LOG=vigil=debug cargo run -- --foreground   # run with debug logging
```

On Windows, keep `--foreground`: a plain `cargo run` hands over to a tray
copy and returns, and that copy keeps running until you quit it from the
tray, holding the exe so the next build can't replace it. Only one Vigil
runs per computer, so a running copy, an installed one included, also
stops `cargo run`. (`--foreground` is ignored on Linux and macOS.)

A debug build reads the dashboard from `web/dist` on disk at each
request, so a fresh `npm run build-only` in `web/` shows without
rebuilding the Rust. Only release builds carry it inside the binary.

The dashboard has its own tools in [web/](web/):

```sh
cd web
npm run dev          # dashboard on :8888 with hot reload
npm run type-check   # vue-tsc
npx vitest run --environment jsdom --root src/   # unit tests
npm run test:e2e     # the dashboard in a real browser
```

`npm run test:e2e` is a Playwright smoke test in Chromium (run
`npx playwright install chromium` once first). It starts the dev server
on :8888, or uses one already running there, and answers every API call
itself, so no collector is needed. CI runs it in headless Chromium as
part of the `dashboard` job on `main`, `develop` and pull requests.

`npm run dev` forwards `/system`, `/worker`, `/connect` and the other API
paths to Vigil on `127.0.0.1:4500`, so run it alongside
(`cargo run -- --foreground`), or point it elsewhere with
`VIGIL_COLLECTOR_URL` in `web/.env` (see
[web/.env.example](web/.env.example)). Set
`VIGIL_SKIP_WEB_BUILD` (to any value, even `0`) to make cargo reuse an
existing `web/dist` instead of rebuilding it; the build stops if
`web/dist/index.html` isn't there.

The same settings also exist as a page of the web dashboard, over an API
(`/control/...`, see
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#the-window-and-the-control-api))
that normally exists only for the full dashboard's window on Windows. To
work on them on any platform, give the collector a port and a key for that
listener, and give `npm run dev` the same two:

```sh
VIGIL_CONTROL_PORT=4501 VIGIL_CONTROL_TOKEN=dev cargo run -- --foreground
# then either open http://127.0.0.1:4501/control/session?token=dev&next=settings
# or, for hot reload:
cd web && VIGIL_CONTROL_PORT=4501 VIGIL_CONTROL_TOKEN=dev npm run dev   # :8888/settings
```

CI ([.github/workflows/ci.yml](.github/workflows/ci.yml)) runs on `main`,
`develop` and pull requests: it runs the dashboard's checks (including
Playwright E2E) and, on Linux, Windows and macOS, `cargo fmt --check`, clippy,
the Rust and packaging Python tests, a release build, and a live binary smoke
test via [.github/scripts/smoke_test.py](.github/scripts/smoke_test.py) (plus
Linux `.deb` install/purge and Homebrew formula syntax verification); what it
checks is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#tests).

Releases are automated through two companion workflows:

- **[Prepare Release PR](.github/workflows/release-pr.yml)** runs on pushes
  to `develop` (and via `workflow_dispatch`), computes the next semantic
  version from conventional commits since `main` (or an explicit manual
  override) using [.github/scripts/bump_version.py](.github/scripts/bump_version.py),
  updates the manifests, lockfiles and version references on the
  `release/next` branch, and opens or updates a pull request into `main`.
- **[Release](.github/workflows/release.yml)** runs when changes reach `main`
  (and via `workflow_dispatch`): it builds the embedded Vue dashboard once,
  compiles and smoke-tests native release binaries in parallel across Windows
  x64 (`vigil.exe`), Linux `x86_64` and `aarch64` (`.tar.gz` archives and
  `xz`-compressed `.deb` packages verified live with `dpkg -i` / `dpkg --purge`),
  and macOS `arm64` and `x86_64` (`.tar.gz` archives), writes a unified
  `SHA256SUMS.txt` verified via `sha256sum -c`, renders Scoop (`vigil.json`),
  Homebrew (`vigil.rb`, syntax-checked via `ruby -c`), and WinGet
  (`vigil-v<version>-winget.zip`) manifests from [packaging/](packaging/README.md),
  tags `v<version>`, and atomically publishes the GitHub Release (skipping
  publication if that tag already exists).

Platform-specific code is picked with `#[cfg(...)]`; which modules build
where is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#platform-support),
and `grep -rnE 'cfg.*(windows|unix|target_os)' src` finds every block.
If you change Windows code, cross-check the MinGW target too. It needs
`rustup target add x86_64-pc-windows-gnu` and the MinGW gcc (see
[Static and cross-compiled builds](#static-and-cross-compiled-builds)):

```sh
cargo clippy --all-targets --target x86_64-pc-windows-gnu -- -D warnings
# the same again with the window compiled in:
cargo clippy --all-targets --target x86_64-pc-windows-gnu --features window-on-mingw -- -D warnings
```

Code for Linux and macOS only is checked by plain `cargo clippy` there,
and by CI's Linux and macOS jobs.

The compact window's layout is [ui/compact.slint](ui/compact.slint) and
Settings' is [ui/settings.slint](ui/settings.slint); the rest of `ui/` and
the Rust behind them are mapped in
[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md#component-map). Only Windows
opens the windows, but their tests draw them on every platform, without a
screen, and press and type on them. To see
what a change looks like, have them save what they draw into a folder
that already exists:

```sh
mkdir -p /tmp/vigil
VIGIL_PREVIEW_DIR=/tmp/vigil cargo test compact    # writes /tmp/vigil/compact-*.png
VIGIL_PREVIEW_DIR=/tmp/vigil cargo test settings   # writes /tmp/vigil/settings-*.png
```

How Vigil fits together is in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md),
with step-by-step traces in [docs/how-it-flows.md](docs/how-it-flows.md),
the async runtime in [docs/runtime-semantics.md](docs/runtime-semantics.md)
and each metric's collector in [docs/the-sampler.md](docs/the-sampler.md).
The web dashboard's design is in [docs/the-dashboard.md](docs/the-dashboard.md),
and [web/README.md](web/README.md) is its quick start.

## Architecture

A single tokio task ticks every `ws_push_interval` seconds and runs the
metric collection on the blocking pool, so sysinfo's `/proc` reads, or
Win32 calls on Windows, don't hold up the runtime's one thread. The
sampler publishes the newest reading and its generation through
`arc_swap::ArcSwap`; whichever reader first requests HTTP `/system`, a
WebSocket frame or `/network` in that generation lazily serialises that
view once into its cached `Bytes` slot. Every subsequent reader in the
same generation simply loads and clones that refcounted `Bytes` buffer
without touching sysinfo or serialising again (so an idle daemon with no
HTTP/WS viewers skips JSON serialisation altogether). On
Windows the reading itself also goes, over a `watch` channel, to the
Vigil window, which draws it without a trip through JSON.

Each WebSocket session sends on its own timer of `ws_push_interval`. Per
client per frame that is an atomic load, a refcount bump, a UTF-8 check
that copies nothing, and `socket.send()`: no per-client serialisation or
copying.

### Runtime layout

The memory and CPU footprints come from three deliberate choices:

- **`#[tokio::main(flavor = "current_thread")]`** - the workload is one
  sampler (ticking once a second by default) plus a low double-digit
  number of cooperative tasks. Default
  multi-threaded tokio would spawn one worker thread per CPU core (each with
  a 2 MB virtual stack), which on a 16-core box accounts for ~30 MB of idle
  virtual memory we'd never touch.
- **`sysinfo` with `default-features = false`** (drops the `multithread`
  feature) - sysinfo's default build pulls in rayon and parallelises process
  scanning across a global thread pool sized to `num_cpus`. For a
  once-a-second tick scanning a few hundred processes that's wasted: rayon's idle pool was the
  source of ~16 background threads in early builds.
- **Lazy cached `Bytes` per endpoint** - at most one allocation per sampler
  tick for each of `/system`, the WS frame, and `/network` (and zero when no
  viewer requests that view), shared by refcount with every reader. Old
  buffers are freed as readers release their clones, so steady-state heap is
  bounded by one tick's worth of buffers regardless of concurrent client
  count.

We tried `mimalloc` as the global allocator: it raised throughput slightly
(+5%) but increased steady-state RSS by ~1 MB and reserved a 1 GB virtual
region. Default ptmalloc fragments less for our small working set, so we
stayed on it.

### Idle CPU usage

For a monitoring agent the agent itself shouldn't be a top consumer in its
own output, so the per-tick budget got profiled and trimmed.

Profiling a baseline tick on Linux (sampler running, no clients) showed:

| Step | Time | % of tick |
|---|---|---|
| `processes_refresh` (sysinfo walks `/proc/*/{stat,status,statm}`) | ~7,000 µs | 63% |
| `cpu_all` (per-core frequency reads) | ~2,000 µs | 18% |
| `disks_refresh` (per-mount `statvfs` we then redo ourselves) | ~1,500 µs | 13% |
| Everything else (mem, network, components, json, ...) | ~500 µs | 5% |
| **Total** | **~11,000 µs** | |

Three rate-limit decisions cut that to ~3,000 µs/tick on average:

- **Top-N processes scanned every 5 sampler ticks while active, stretched to
  30 ticks while dormant.** Memory rankings are stable second-to-second; the
  previous top-N is reused on the in-between ticks (`PROCESS_SCAN_EVERY` /
  `DORMANT_PROCESS_SCAN_EVERY` in `sampler.rs`). When no live viewer, recent
  HTTP caller, or near-threshold alert condition is present, Vigil stretches
  the full process scan to every 30 ticks (while still updating its own PID
  footprint) and wakes immediately when a viewer connects or load rises. This
  step alone was 63% of a tick.
- **CPU frequency rolls into the same slow cadence.** `refresh_cpu_usage()`
  reads only `/proc/stat` (cheap) and runs every tick; the per-core
  frequency files live behind `refresh_cpu_frequency()` and are read on the
  5-tick cycle. Frequency is a display value with no delta semantics, so
  freshness is irrelevant here.
- **Mount table re-scanned every 60 ticks** (`DISK_LIST_REFRESH_EVERY`),
  once a minute at the default interval, instead of every tick. Per-disk
  usage is read directly every tick (`statvfs` on Unix for the
  `df`-compatible `(f_blocks - f_bfree)` accounting, `GetDiskFreeSpaceExW`
  on Windows), so sysinfo only needs to re-list the disks to catch
  mount/unmount events.

Both cadences count ticks, so they follow `ws_push_interval`: at 0.1 s the
process scan runs every half second and the mount re-scan every 6
seconds. A new interval applies from the next tick, which comes one new
interval after the last (at once if that time has passed), and nothing
is rebuilt: the tick count and the readings the rates are measured from
carry on, so neither cadence starts over and no rate drops to `0`.

What stays at every-tick cadence, because each is a counter delta that
needs a fresh window every tick:

- CPU usage % (from `/proc/stat` global counters; PDH counters on Windows)
- Disk I/O bytes/sec and IOPS, for the machine and for each listed
  partition (from `/proc/diskstats` deltas on Linux, `IOCTL_DISK_PERFORMANCE`
  on Windows, and IOKit `IOBlockStorageDriver` counters on macOS)
- Network rx/tx bytes/sec (each interface's change in sysinfo's running
  totals since the last tick, added up over the interfaces in both
  readings)

Memory used/free is a plain reading, not a delta, but cheap enough to
take every tick. The per-disk usage walk runs every tick too, but it's
only ~30 µs total - cheap enough that the dashboard always sees fresh
values.

End result: idle CPU usage settles around ~0.23% of a single core, and stays
there regardless of how many clients connect, because the per-tick work
doesn't scale with client count.

## Credits

Vigil is MIT licensed. It is built on, among others:

- [Slint](https://slint.dev), which lays out and paints the Vigil window
  and Settings on Windows, under its royalty-free licence.

  [![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-whitebg.png)](https://slint.dev)

- [Montserrat](https://github.com/JulietaUla/Montserrat),
  [IBM Plex Mono](https://github.com/IBM/plex) and
  [Lato](https://www.latofonts.com), under the SIL Open Font License
  ([ui/fonts/](ui/fonts/README.md)).
- Icons from [Font Awesome Free](https://fontawesome.com) (CC BY 4.0),
  except the graphics card, which is Vigil's own.
