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

### 4. Top-Composer UI & Log Viewer
- **Top-mounted composer layout**: Groups the command input, `TXT/HEX` toggle, `Send` / `Read`, SCPI quick presets (`*IDN?`, `*RST`, `SYST:ERR?`, `*CLS`, `MEAS:VOLT:DC?`), control code insert buttons (`[STX]`, `[ETX]`, `[CR]`, `[LF]`, `[0xFF]`), and TX delimiter at the top to minimize mouse travel from connection settings and mode switches. Incoming and outgoing logs stream directly below.
- **Keyboard workflow**: Press `Enter` to send immediately, `↑` / `↓` to recall command history (up to 100 entries), and `Esc` to clear the search box.
- **Protocol & Display Options**:
  - Character encoding: `UTF-8` / `ASCII` / `Shift-JIS`
  - Display / send mode: `Text` / `Hex` (supports mixed control-code tokens such as `[STX]` and `[0xFF]`)
  - RX delimiter: `None` / `Auto` / `CR` / `LF` / `CRLF` (handles split-packet reassembly, timeout flush, and delimiter tags like `[CRLF]`)
  - TX delimiter: `None` / `CR` / `LF` / `CRLF`
- **High-speed Log Viewer**: Virtual scrolling (`uniform_list`) + O(1) ring buffer (up to 2,000 lines / 16 MiB cap), `RX` / `TX` / `SYS` / `ERR` filters, incremental search, auto-scroll, asynchronous file save (`Save`), and TX/RX byte counters (click to reset).
- **Themes & Persistent Settings**: One-click Dark / Light theme toggle. Connection settings and window position/size are automatically saved to `%APPDATA%\WireBench\settings.json`.

### 5. Real-Time Waveform Plotter, Streaming CSV Logger & Auto-Query Polling (v0.2.0)
- **Opt-in Waveform Plotter (`Log` | `Plot` | `Split`)**: Switch views from the log toolbar to plot incoming numeric data in real time (zero parsing/rendering overhead when in default `Log` mode with CSV recording off). Features an O(1) ring buffer (up to 16 channels × 2,000 points), auto Y-axis scaling with clean grid ticks, interactive channel legend (`latest / min / max`, click to toggle visibility), and `Pause` / `Clear`.
- **Multi-Format Numeric Parser**: Automatically parses Arduino plotter format (`temp:25.4, v:3.31` / `key=value`), flat JSON lines (`{"temp": 25.4, "v": 3.31}`), plain numeric CSV, and VISA scientific notation (`+3.3012E+00` -> `CH1`, `CH2`, ...), safely ignoring non-numeric lines, `NaN`, and `Inf`.
- **Streaming CSV Logger (`REC CSV`)**: Writes ISO-8601 timestamps, elapsed seconds, and ordered/dynamic channel columns via `BufWriter`, with guaranteed flush and clean close on Stop, Disconnect, or app exit.
- **Auto-Query Polling**: Periodically sends the current composer command (e.g. `MEAS:VOLT:DC?`) at `200ms` / `500ms` / `1s` / `2s` while connected without overlapping in-flight VISA queries, automatically stopping on disconnect or error.

![WireBench Real-Time Waveform Plotter](docs/images/wirebench-plot-dark.png)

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
    ├── main.rs           # App startup, window restoration, save on exit
    ├── settings.rs       # JSON settings I/O & multi-monitor bounds check
    ├── win32.rs          # Win32 HWND extraction (native dialog parent integration)
    ├── plot/             # Numeric parser, O(1) ring buffer, streaming CSV logger, poll controller
    ├── protocol/         # Delimiter reassembly, control-code/Hex parser, SCPI detection, log store
    ├── transport/        # Serial / TCP / VISA (dynamic DLL loader & Mock backend)
    └── ui/               # GPUI main view, waveform plotter, custom TextInput, Dark/Light themes
```

---

## License

This project is licensed under the **MIT License** — Copyright (c) 2026 deku. See [LICENSE](LICENSE) for details.
