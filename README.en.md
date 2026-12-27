# WireBench

[日本語](README.md) | English | [简体中文](README.zh-CN.md)

A fast, native **Serial / TCP / VISA** communication monitor and instrument test workbench for Windows, built with **Rust + GPUI**.

Manage serial devices (COM ports), TCP sockets, and SCPI / VISA instruments (such as NI-VISA and Keysight IO Libraries) in a single lightweight desktop app, handling everything from command transmission to log inspection with minimal mouse movement and full keyboard control.

![WireBench Dark Theme](docs/images/wirebench-dark.png)

<details>
<summary>Light Theme Screenshot</summary>

![WireBench Light Theme](docs/images/wirebench-light.png)

</details>

---

## Key Features

### 1. Serial Communication
- Auto-detects COM port numbers and friendly device names (e.g. `COM3 — Silicon Labs CP210x...`) using Windows SetupAPI (`SetupDiGetClassDevsW`), sorted numerically.
- Configurable baud rate (`1200`–`921600` bps), data bits (`5/6/7/8`), parity (`None/Odd/Even`), stop bits (`1/2`), and flow control (`None` / `XON/XOFF` / `RTS/CTS`).
- Real-time **DTR / RTS** control line toggling while connected (RTS is automatically protected when hardware flow control is active).

### 2. TCP Client
- Asynchronous connection with timeout using host/IP address and port (never blocks the UI thread).
- Enables `TCP_NODELAY` for low-latency send/receive with a background receive loop.

### 3. VISA (Version-Independent Dynamic Native DLL Loader + Built-in Mock)
- **No static linking, version-independent**: Requires no VISA SDK or `.lib` at build time. At runtime, it uses `libloading` to dynamically load native `visa64.dll` C API symbols (`viOpenDefaultRM` / `viFindRsrc` / `viOpen` / `viWrite` / `viRead`, etc.).
- **DLL Search Priority**:
  1. Custom DLL path selected by the user in the UI (`Select DLL...`) or configuration
  2. `%SYSTEMROOT%\System32\visa64.dll` (standard IVI Shared Components location)
  3. Windows Registry (`HKLM\SOFTWARE\IVI Foundation\VISA`, NI-VISA, Keysight / Agilent IO Libraries Suite) and standard IVI / vendor paths (NI / Keysight / R&S, etc.)
  4. OS default DLL search path (`visa64.dll`)
- **Safe startup without a VISA driver**: Launches cleanly without crashing even on PCs with no VISA driver installed. Switch to the built-in **Mock VISA simulator (`Mock Sim`)** to test `*IDN?` / `*RST` / `*OPC?` / `SYST:ERR?` / `MEAS:VOLT:DC?` / `MEAS:CURR:DC?` as well as timeout and error responses.
- **Safe instrument session control**: Skips auto-read immediately after connecting; supports toggling auto-read after queries (`?`), manual `Read`, model identification via `*IDN? Check`, and adjustable timeout (`500`–`10000 ms`).

### 4. Workbench UI, Macro Shelf, Command Palette & SendTo Integration (v0.3.0–v0.4.0)
- **Demo Waveform Stream Onboarding (v0.4.0)**: Even without hardware or drivers, click `Demo` (`Ctrl+D`) or use the Quick Start banner on launch to stream 4-channel simulated sensor telemetry (`temp`, `hum`, `volt`, `curr` plus periodic anomaly spikes) and try auto-graphing and trigger capture immediately.
- **`Ctrl+K` Command Palette (v0.4.0)**: Search and run actions from the keyboard (Japanese and English aliases supported), including connect/disconnect, pane switching, demo start/stop, trigger toggles/settings, macro shelf editing, log/CSV import (`Ctrl+O`), theme/language switching, and Explorer SendTo registration.
- **ASCII / HEX Send Macro Shelf & Periodic Send (v0.4.0)**: In addition to the quick `Macros:` bar (`;;` sequences with `WAIT <ms>`), toggle the **Macro Shelf** (`Ctrl+M`) to manage ASCII/HEX macros with per-item delimiters, one-click send, and periodic auto-send intervals.
- **Explorer "Send to" (SendTo) Register / Unregister (v0.4.0)**: Register or remove WireBench from the Windows right-click **Send to** menu via Settings or `Ctrl+K`, allowing you to open log/CSV files directly for instant auto-inferred plotting.
- **Connection Profiles**: Save named profiles combining Serial / TCP / VISA connection parameters, protocol options, and custom presets, and switch between setups in one click from the top header.
- **Log Inspector & `Δt` Timestamps**: Click any log row to open the bottom inspector panel showing the full payload and byte count, with one-click `Copy Payload`, `Copy Line`, and `To Composer`. Toggle `Δt` to view inter-frame elapsed timestamps.
- **Keyboard Shortcuts**:
  - `Enter` (send), `↑` / `↓` (command history up to 100 entries), `F5` (Connect / Disconnect), `Space` (Pause / Resume Plot)
  - `Ctrl+K` (Command Palette), `Ctrl+D` (Start / Stop Demo Stream), `Ctrl+T` (Toggle Trigger Watch), `Ctrl+M` (Toggle Macro Shelf), `Ctrl+O` (Import Log / CSV)
  - `Ctrl+1` / `Ctrl+2` / `Ctrl+3` (`Log` / `Plot` / `Split`), `Ctrl+B` (toggle sidebar), `Ctrl+F` (focus search), `Ctrl+L` (clear logs), `Ctrl+S` (save logs), `Esc` (dismiss overlays, inspector, or cursors)
- **Protocol & Display Options**:
  - Character encoding: `UTF-8` / `ASCII` / `Shift-JIS`
  - Display / send mode: `Text` / `Hex` (supports mixed control-code tokens such as `[STX]` and `[0xFF]`)
  - RX delimiter: `None` / `Auto` / `CR` / `LF` / `CRLF` (handles split-packet reassembly, timeout flush, and delimiter tags like `[CRLF]`)
  - TX delimiter: `None` / `CR` / `LF` / `CRLF`
- **High-speed Log Viewer**: Virtual scrolling (`uniform_list`) + O(1) ring buffer (up to 2,000 lines / 16 MiB cap), `RX` / `TX` / `SYS` / `ERR` filters, incremental search, auto-scroll, asynchronous file save (`Save`), and TX/RX byte counters (click to reset).
- **Themes & Persistent Settings**: One-click Dark / Light theme toggle. Connection settings, profiles, custom presets, layout preferences, and window bounds are automatically saved to `%APPDATA%\WireBench\settings.json`.

### 5. Auto-Inferred Waveform Plotter, Condition Triggers & CSV Logger (v0.2.0–v0.4.0)
- **Auto-Inferred Real-Time Waveform Plot (CSV / `key=val` / JSON / Arduino) (v0.4.0)**: Automatically detects **CSV, `key=value`, flat JSON lines, Arduino Serial Plotter format, and VISA scientific notation** from live streams or imported files, displaying the detected format badge (e.g. `AUTO: key=val`) in the plot header while safely ignoring non-numeric lines, `NaN`, and `Inf`.
- **Numeric / String Condition Trigger & ±5s Snapshot Auto-Save Stop (v0.4.0)**: Watch numeric thresholds (`>`, `<`, `>=`, `<=`) or string matches (e.g. `FAULT`). On match, WireBench automatically saves a **±5-second snapshot** of waveform CSV and communication logs and pauses the plot (`auto_pause`).
- **Opt-in Waveform Plotter (`Log` | `Plot` | `Split`)**: Switch views from the header or `Ctrl+1/2/3` to plot incoming numeric data in real time (zero parsing/rendering overhead when in default `Log` mode with CSV recording off). Features an O(1) ring buffer (up to 16 channels × 2,000 points), interactive channel legend (`latest / min / max`, click to toggle visibility), and `Pause` / `Clear`.
- **Oscilloscope-Grade Analysis (v0.3.0)**:
  - **Scale Modes (`Auto` / `Norm` / `Stack`)**: Switch between shared Y-axis (`Auto`), per-channel normalized (`Norm`), and independent stacked lanes (**Stacked** mode).
  - **Time Windows (`All` / `10s` / `30s` / `60s`)**: Focus on recent samples with a single click.
  - **Cursor A/B Delta Measurements & Log Sync**: Click the plot to place **Cursor A** (automatically jumping to and inspecting the nearest log row) and `Shift+Click` to place **Cursor B**, displaying an overlay badge with `Δt`, equivalent frequency (`Hz`), and per-channel `ΔY`.
  - **Hover Inspection**: Move across the canvas for live crosshair tracking and instant value readouts.
- **Streaming CSV Logger (`REC CSV`)**: Writes ISO-8601 timestamps, elapsed seconds, and ordered/dynamic channel columns via `BufWriter`, with guaranteed flush and clean close on Stop, Disconnect, or app exit.
- **Auto-Query Polling**: Periodically sends the current composer command (e.g. `MEAS:VOLT:DC?`) at `200ms` / `500ms` / `1s` / `2s` while connected without overlapping in-flight VISA queries, automatically stopping on disconnect or error.

![WireBench Real-Time Waveform Plotter](docs/images/wirebench-plot-dark.png)

![WireBench Command Palette](docs/images/wirebench-palette-dark.png)

---

## Requirements

- **OS**: Windows 10 / 11 (x64)
- **Physical VISA instruments**: 64-bit `visa64.dll` from NI-VISA, Keysight IO Libraries Suite, R&S VISA, etc. (Serial, TCP, and Mock VISA work without it)
- **Build environment**: Rust toolchain (Edition 2024, MSVC target `x86_64-pc-windows-msvc`) and Windows SDK (resource compiler `rc.exe`)

---

## Download (Windows x64)

Download `wirebench.exe` from [Releases](https://github.com/dekunocode/WireBench/releases) and run it directly — a single standalone executable with no installation required.

---

## Build, Test, and Run

```powershell
# Run unit tests
cargo test

# Static analysis (fail on any warning)
cargo clippy --all-targets -- -D warnings

# Release build (with embedded icon and version metadata)
cargo build --release

# Run
.\target\release\wirebench.exe
```

---

## Project Structure

```text
├── resources/            # Win32 application icon & version info (.rc / .ico)
├── docs/images/          # README screenshots (Dark / Light)
└── src/
    ├── main.rs           # App startup, window restoration, CLI file import, save on exit
    ├── demo.rs           # 4ch demo waveform stream generator (onboarding trial)
    ├── i18n.rs           # Japanese / English UI localization strings
    ├── macros.rs         # ASCII / HEX macro shelf & periodic send model
    ├── sendto.rs         # Windows Explorer "Send to" (SendTo) register / unregister
    ├── settings.rs       # JSON settings I/O & multi-monitor bounds check
    ├── trigger.rs        # Numeric / string condition trigger & ±5s snapshot auto-save
    ├── win32.rs          # Win32 HWND extraction (native dialog parent integration)
    ├── plot/             # Auto-inferred numeric parser, O(1) ring buffer, streaming CSV logger, poll controller
    ├── protocol/         # Delimiter reassembly, control-code/Hex parser, SCPI detection, log store
    ├── transport/        # Serial / TCP / VISA (dynamic DLL loader & Mock backend)
    └── ui/               # GPUI main view, waveform plotter, Ctrl+K command palette, TextInput, Dark/Light themes
```

---

## License

This project is licensed under the **MIT License** — Copyright (c) 2026 deku. See [LICENSE](LICENSE) for details.
