# WireBench

Fast native Windows Serial / TCP / VISA communication monitor built with Rust + GPUI.

## Features (Phase 1 MVP)

- **Serial**: COM port discovery with Windows SetupAPI friendly device names, baud rate (1200–921600), parity, data bits, stop bits, flow control (`None` / `XON/XOFF` / `RTS/CTS`), and live `DTR` / `RTS` toggles.
- **TCP Client**: Host/port connect with timeout, low-latency `TCP_NODELAY`, background read loop.
- **VISA (Dynamic Runtime Loader + Mock Backend)**:
  - Loads native `visa64.dll` dynamically at runtime via `libloading` (zero link-time VISA dependency).
  - Search priority: (1) user-configured DLL path, (2) `%SYSTEMROOT%\System32\visa64.dll`, (3) Windows Registry (`HKLM\SOFTWARE\IVI Foundation\VISA` & vendor keys) and standard IVI/NI/Keysight/R&S paths.
  - Launches cleanly even when no VISA DLL is installed; includes a built-in **Mock VISA Simulator** (`*IDN?`, `*RST`, `SYST:ERR?`, `MEAS:VOLT:DC?`, timeout & error simulation).
  - Connects without auto-reading; supports query-then-read (`?`), manual `Read`, and `*IDN? Check` identification.
- **Protocol & Logs**: UTF-8 / ASCII / Shift-JIS, Text / Hex send & receive, RX delimiters (`None` / `Auto` / `CR` / `LF` / `CRLF`), TX delimiters (`None` / `CR` / `LF` / `CRLF`), control code tokens (`[STX]`, `[ETX]`, `[0xFF]`), virtualized colored RX/TX/SYSTEM/ERROR log viewport, search & category filters, auto-scroll, async log save, Enter send + Up/Down history, SCPI presets, RX/TX byte counters, Dark/Light themes, and JSON settings in `%APPDATA%\WireBench\settings.json`.

## Build & Test

```powershell
cargo test
cargo build --release
```
