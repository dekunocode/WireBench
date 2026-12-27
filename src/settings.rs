use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::i18n::Language;
use crate::macros::{MacroItem, default_macros, sanitize_macros};
use crate::plot::{
    DEFAULT_POLL_INTERVAL_MS, POLL_INTERVAL_OPTIONS_MS, PlotScaleMode, PlotTimeWindow,
};
use crate::protocol::{ReceiveDelimiterMode, TextEncoding, TxDelimiter, ViewMode};
use crate::transport::CommMode;
use crate::transport::serial::{
    DATA_BITS_OPTIONS, SerialFlowControl, SerialParity, SerialStopBits,
};
use crate::trigger::TriggerConfig;
use crate::ui::theme::ThemeMode;

pub const MIN_WINDOW_WIDTH: f32 = 960.0;
pub const MIN_WINDOW_HEIGHT: f32 = 560.0;
pub const DEFAULT_WINDOW_WIDTH: f32 = 1240.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 660.0;
pub const DEFAULT_SPLIT_RATIO: f32 = 0.5;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandPreset {
    pub label: String,
    pub command: String,
}

pub fn default_presets_for_mode(mode: CommMode) -> Vec<CommandPreset> {
    match mode {
        CommMode::Visa => vec![
            CommandPreset { label: "*IDN?".into(), command: "*IDN?".into() },
            CommandPreset { label: "*RST".into(), command: "*RST".into() },
            CommandPreset { label: "SYST:ERR?".into(), command: "SYST:ERR?".into() },
            CommandPreset { label: "*CLS".into(), command: "*CLS".into() },
            CommandPreset { label: "MEAS:VOLT?".into(), command: "MEAS:VOLT:DC?".into() },
            CommandPreset {
                label: "Init+Read".into(),
                command: "*CLS ;; WAIT 150 ;; MEAS:VOLT:DC?".into(),
            },
        ],
        CommMode::Serial | CommMode::Tcp => vec![
            CommandPreset { label: "*IDN?".into(), command: "*IDN?".into() },
            CommandPreset { label: "AT".into(), command: "AT".into() },
            CommandPreset { label: "STATUS".into(), command: "STATUS".into() },
            CommandPreset { label: "RESET".into(), command: "RESET".into() },
            CommandPreset { label: "HELP".into(), command: "HELP".into() },
        ],
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionProfile {
    pub name: String,
    pub mode: CommMode,
    pub serial_port: String,
    pub serial_baud_rate: u32,
    pub serial_parity: SerialParity,
    pub serial_data_bits: u8,
    pub serial_stop_bits: SerialStopBits,
    pub serial_flow_control: SerialFlowControl,
    pub serial_dtr_enable: bool,
    pub serial_rts_enable: bool,
    pub tcp_host: String,
    pub tcp_port: u16,
    pub visa_resource: String,
    pub visa_timeout_ms: u32,
    pub visa_read_after_send: bool,
    pub visa_use_mock: bool,
    pub encoding: TextEncoding,
    pub view_mode: ViewMode,
    pub rx_delimiter: ReceiveDelimiterMode,
    pub tx_delimiter: TxDelimiter,
    pub poll_interval_ms: u64,
    pub presets: Vec<CommandPreset>,
}

impl Default for ConnectionProfile {
    fn default() -> Self {
        let d = AppSettings::default();
        Self::from_settings("Default", &d)
    }
}

impl ConnectionProfile {
    pub fn from_settings(name: impl Into<String>, s: &AppSettings) -> Self {
        Self {
            name: name.into(),
            mode: s.mode,
            serial_port: s.serial_port.clone(),
            serial_baud_rate: s.serial_baud_rate,
            serial_parity: s.serial_parity,
            serial_data_bits: s.serial_data_bits,
            serial_stop_bits: s.serial_stop_bits,
            serial_flow_control: s.serial_flow_control,
            serial_dtr_enable: s.serial_dtr_enable,
            serial_rts_enable: s.serial_rts_enable,
            tcp_host: s.tcp_host.clone(),
            tcp_port: s.tcp_port,
            visa_resource: s.visa_resource.clone(),
            visa_timeout_ms: s.visa_timeout_ms,
            visa_read_after_send: s.visa_read_after_send,
            visa_use_mock: s.visa_use_mock,
            encoding: s.encoding,
            view_mode: s.view_mode,
            rx_delimiter: s.rx_delimiter,
            tx_delimiter: s.tx_delimiter,
            poll_interval_ms: s.poll_interval_ms,
            presets: s.active_presets().to_vec(),
        }
    }

    pub fn apply_to_settings(&self, s: &mut AppSettings) {
        s.mode = self.mode;
        s.serial_port = self.serial_port.clone();
        s.serial_baud_rate = self.serial_baud_rate;
        s.serial_parity = self.serial_parity;
        s.serial_data_bits = self.serial_data_bits;
        s.serial_stop_bits = self.serial_stop_bits;
        s.serial_flow_control = self.serial_flow_control;
        s.serial_dtr_enable = self.serial_dtr_enable;
        s.serial_rts_enable = self.serial_rts_enable;
        s.tcp_host = self.tcp_host.clone();
        s.tcp_port = self.tcp_port;
        s.visa_resource = self.visa_resource.clone();
        s.visa_timeout_ms = self.visa_timeout_ms;
        s.visa_read_after_send = self.visa_read_after_send;
        s.visa_use_mock = self.visa_use_mock;
        s.encoding = self.encoding;
        s.view_mode = self.view_mode;
        s.rx_delimiter = self.rx_delimiter;
        s.tx_delimiter = self.tx_delimiter;
        s.poll_interval_ms = self.poll_interval_ms;
        if !self.presets.is_empty() {
            s.custom_presets = Some(self.presets.clone());
        } else {
            s.custom_presets = None;
        }
        s.active_profile = Some(self.name.clone());
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct StoredWindowBounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub maximized: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppSettings {
    pub mode: CommMode,
    pub theme: ThemeMode,
    pub language: Language,

    // Serial
    pub serial_port: String,
    pub serial_baud_rate: u32,
    pub serial_parity: SerialParity,
    pub serial_data_bits: u8,
    pub serial_stop_bits: SerialStopBits,
    pub serial_flow_control: SerialFlowControl,
    pub serial_dtr_enable: bool,
    pub serial_rts_enable: bool,

    // TCP
    pub tcp_host: String,
    pub tcp_port: u16,

    // VISA
    pub visa_resource: String,
    pub visa_timeout_ms: u32,
    pub visa_read_after_send: bool,
    pub visa_dll_path: String,
    pub visa_use_mock: bool,

    // Protocol & Display
    pub encoding: TextEncoding,
    pub view_mode: ViewMode,
    pub rx_delimiter: ReceiveDelimiterMode,
    pub tx_delimiter: TxDelimiter,
    pub show_delimiter_tags: bool,
    pub auto_scroll: bool,
    pub poll_interval_ms: u64,

    // Layout & UX Preferences
    pub sidebar_collapsed: bool,
    pub show_delta_time: bool,
    pub plot_scale_mode: PlotScaleMode,
    pub plot_time_window: PlotTimeWindow,
    pub split_ratio: f32,

    // Profiles & Custom Presets
    pub custom_presets: Option<Vec<CommandPreset>>,
    pub profiles: Vec<ConnectionProfile>,
    pub active_profile: Option<String>,

    // Protocol Trigger & Macro Shelf (v0.4.0)
    pub trigger: TriggerConfig,
    pub macros: Option<Vec<MacroItem>>,
    pub macro_shelf_open: bool,

    // Window
    pub window_bounds: Option<StoredWindowBounds>,

    // Updates
    pub auto_check_updates: bool,
    pub last_update_check_epoch: u64,
}

impl AppSettings {
    pub fn active_presets(&self) -> Vec<CommandPreset> {
        match &self.custom_presets {
            Some(list) => list.clone(),
            None => default_presets_for_mode(self.mode),
        }
    }

    pub fn active_macros(&self) -> Vec<MacroItem> {
        match &self.macros {
            Some(list) => list.clone(),
            None => default_macros(),
        }
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            mode: CommMode::Serial,
            theme: ThemeMode::Dark,
            language: Language::Ja,
            serial_port: String::new(),
            serial_baud_rate: 115_200,
            serial_parity: SerialParity::None,
            serial_data_bits: 8,
            serial_stop_bits: SerialStopBits::One,
            serial_flow_control: SerialFlowControl::None,
            serial_dtr_enable: true,
            serial_rts_enable: true,
            tcp_host: "127.0.0.1".into(),
            tcp_port: 23,
            visa_resource: String::new(),
            visa_timeout_ms: 2000,
            visa_read_after_send: true,
            visa_dll_path: String::new(),
            visa_use_mock: false,
            encoding: TextEncoding::Utf8,
            view_mode: ViewMode::Text,
            rx_delimiter: ReceiveDelimiterMode::Auto,
            tx_delimiter: TxDelimiter::CrLf,
            show_delimiter_tags: true,
            auto_scroll: true,
            poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
            sidebar_collapsed: false,
            show_delta_time: false,
            plot_scale_mode: PlotScaleMode::Shared,
            plot_time_window: PlotTimeWindow::All,
            split_ratio: DEFAULT_SPLIT_RATIO,
            custom_presets: None,
            profiles: Vec::new(),
            active_profile: None,
            trigger: TriggerConfig::default(),
            macros: None,
            macro_shelf_open: true,
            window_bounds: None,
            auto_check_updates: true,
            last_update_check_epoch: 0,
        }
    }
}

pub fn default_settings_path() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("WireBench").join("settings.json")
}

pub fn load_settings_from(path: &Path) -> AppSettings {
    let Ok(raw) = fs::read_to_string(path) else {
        return AppSettings::default();
    };
    let clean_raw = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let mut settings: AppSettings = serde_json::from_str(clean_raw).unwrap_or_default();
    let defaults = AppSettings::default();
    settings.trigger = settings.trigger.sanitized();
    if let Some(ref mut macros) = settings.macros {
        sanitize_macros(macros);
    }
    if settings.serial_baud_rate == 0 {
        settings.serial_baud_rate = defaults.serial_baud_rate;
    }
    if !DATA_BITS_OPTIONS.contains(&settings.serial_data_bits) {
        settings.serial_data_bits = defaults.serial_data_bits;
    }
    if settings.tcp_port == 0 {
        settings.tcp_port = defaults.tcp_port;
    }
    if settings.visa_timeout_ms == 0 {
        settings.visa_timeout_ms = defaults.visa_timeout_ms;
    }
    if !POLL_INTERVAL_OPTIONS_MS.contains(&settings.poll_interval_ms) {
        settings.poll_interval_ms = DEFAULT_POLL_INTERVAL_MS;
    }
    if !settings.split_ratio.is_finite() {
        settings.split_ratio = DEFAULT_SPLIT_RATIO;
    } else {
        settings.split_ratio = settings.split_ratio.clamp(0.2, 0.8);
    }
    settings.profiles.retain(|p| !p.name.trim().is_empty());
    for p in &mut settings.profiles {
        if p.serial_baud_rate == 0 {
            p.serial_baud_rate = defaults.serial_baud_rate;
        }
        if !DATA_BITS_OPTIONS.contains(&p.serial_data_bits) {
            p.serial_data_bits = defaults.serial_data_bits;
        }
        if p.tcp_port == 0 {
            p.tcp_port = defaults.tcp_port;
        }
        if p.visa_timeout_ms == 0 {
            p.visa_timeout_ms = defaults.visa_timeout_ms;
        }
        if !POLL_INTERVAL_OPTIONS_MS.contains(&p.poll_interval_ms) {
            p.poll_interval_ms = DEFAULT_POLL_INTERVAL_MS;
        }
    }
    settings
}

pub fn save_settings_to(path: &Path, settings: &AppSettings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Failed to create settings dir: {e}"))?;
    }
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| format!("Failed to serialize settings: {e}"))?;
    let mut tmp_os = path.as_os_str().to_os_string();
    tmp_os.push(".tmp");
    let tmp = PathBuf::from(tmp_os);
    if let Err(e) = fs::write(&tmp, json) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Failed to write temp settings: {e}"));
    }
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("Failed to commit settings: {e}"));
    }
    Ok(())
}

pub fn load_settings() -> AppSettings {
    load_settings_from(&default_settings_path())
}

pub fn save_settings(settings: &AppSettings) {
    let _ = save_settings_to(&default_settings_path(), settings);
}

pub fn resolve_window_bounds(
    stored: Option<StoredWindowBounds>,
    displays: &[(f32, f32, f32, f32)],
) -> Option<StoredWindowBounds> {
    let mut b = stored?;
    if !b.x.is_finite()
        || !b.y.is_finite()
        || !b.width.is_finite()
        || !b.height.is_finite()
        || b.width <= 0.0
        || b.height <= 0.0
        || b.width > 16_384.0
        || b.height > 16_384.0
    {
        return None;
    }
    b.width = b.width.max(MIN_WINDOW_WIDTH);
    b.height = b.height.max(MIN_WINDOW_HEIGHT);
    if displays.is_empty() {
        return Some(b);
    }
    let cx = b.x + b.width * 0.5;
    let cy = b.y + b.height * 0.5;
    let visible = displays
        .iter()
        .any(|&(dx, dy, dw, dh)| cx >= dx && cx <= dx + dw && cy >= dy && cy <= dy + dh);
    if visible { Some(b) } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_json() {
        let dir = std::env::temp_dir().join(format!("wirebench_test_{}", std::process::id()));
        let path = dir.join("settings.json");
        let s = AppSettings {
            tcp_host: "192.168.1.50".into(),
            tcp_port: 5025,
            visa_dll_path: r"C:\custom\visa64.dll".into(),
            theme: ThemeMode::Light,
            encoding: TextEncoding::ShiftJis,
            auto_check_updates: false,
            last_update_check_epoch: 1_750_000_000,
            ..AppSettings::default()
        };
        save_settings_to(&path, &s).unwrap();

        let loaded = load_settings_from(&path);
        assert_eq!(loaded, s);

        // Backward compatibility: legacy JSON (including UTF-8 BOM) without v0.4.0 fields uses defaults.
        let legacy_json = "\u{FEFF}{\"tcp_host\":\"10.0.0.5\",\"theme\":\"light\"}";
        fs::write(&path, legacy_json).unwrap();
        let legacy = load_settings_from(&path);
        assert_eq!(legacy.tcp_host, "10.0.0.5");
        assert_eq!(legacy.theme, ThemeMode::Light);
        assert_eq!(legacy.language, Language::Ja);
        assert!(!legacy.trigger.enabled);
        assert!(legacy.macro_shelf_open);
        assert!(!legacy.active_macros().is_empty());
        assert!(legacy.auto_check_updates);
        assert_eq!(legacy.last_update_check_epoch, 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn invalid_json_falls_back_to_default() {
        let dir = std::env::temp_dir().join(format!("wirebench_bad_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        fs::write(&path, "{not valid json").unwrap();
        let loaded = load_settings_from(&path);
        assert_eq!(loaded, AppSettings::default());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn out_of_range_settings_and_extreme_bounds_are_sanitized() {
        let dir = std::env::temp_dir().join(format!("wirebench_range_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        fs::write(
            &path,
            r#"{
                "serial_baud_rate": 0,
                "serial_data_bits": 99,
                "tcp_port": 0,
                "visa_timeout_ms": 0,
                "poll_interval_ms": 0
            }"#,
        )
        .unwrap();
        let loaded = load_settings_from(&path);
        let defaults = AppSettings::default();
        assert_eq!(loaded.serial_baud_rate, defaults.serial_baud_rate);
        assert_eq!(loaded.serial_data_bits, defaults.serial_data_bits);
        assert_eq!(loaded.tcp_port, defaults.tcp_port);
        assert_eq!(loaded.visa_timeout_ms, defaults.visa_timeout_ms);
        assert_eq!(loaded.poll_interval_ms, DEFAULT_POLL_INTERVAL_MS);

        let displays = [(0.0, 0.0, 1920.0, 1080.0)];
        let huge = StoredWindowBounds {
            x: -1e9,
            y: 0.0,
            width: 2e9,
            height: 800.0,
            maximized: false,
        };
        assert_eq!(resolve_window_bounds(Some(huge), &displays), None);
        let neg = StoredWindowBounds {
            x: 100.0,
            y: 100.0,
            width: -500.0,
            height: 600.0,
            maximized: false,
        };
        assert_eq!(resolve_window_bounds(Some(neg), &displays), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn connection_profile_roundtrip_and_apply() {
        let mut s = AppSettings {
            mode: CommMode::Visa,
            visa_resource: "TCPIP0::192.168.1.50::inst0::INSTR".into(),
            serial_baud_rate: 921_600,
            ..AppSettings::default()
        };
        let prof = ConnectionProfile::from_settings("Bench DMM", &s);
        let mut target = AppSettings::default();
        prof.apply_to_settings(&mut target);
        assert_eq!(target.mode, CommMode::Visa);
        assert_eq!(target.visa_resource, "TCPIP0::192.168.1.50::inst0::INSTR");
        assert_eq!(target.active_profile.as_deref(), Some("Bench DMM"));
        s.profiles.push(prof);
        assert_eq!(s.profiles.len(), 1);
    }

    #[test]
    fn empty_custom_presets_persist_without_resurrecting_defaults_and_profiles_sanitize() {
        let dir = std::env::temp_dir().join(format!("wirebench_presets_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("settings.json");
        let s = AppSettings {
            custom_presets: Some(Vec::new()),
            profiles: vec![
                ConnectionProfile {
                    name: "   ".into(),
                    ..ConnectionProfile::default()
                },
                ConnectionProfile {
                    name: "BadParams".into(),
                    serial_baud_rate: 0,
                    serial_data_bits: 99,
                    tcp_port: 0,
                    visa_timeout_ms: 0,
                    poll_interval_ms: 0,
                    ..ConnectionProfile::default()
                },
            ],
            ..AppSettings::default()
        };
        save_settings_to(&path, &s).unwrap();

        let loaded = load_settings_from(&path);
        assert_eq!(loaded.custom_presets, Some(Vec::new()));
        assert!(loaded.active_presets().is_empty());

        let defaults = AppSettings::default();
        assert_eq!(loaded.profiles.len(), 1);
        let p = &loaded.profiles[0];
        assert_eq!(p.name, "BadParams");
        assert_eq!(p.serial_baud_rate, defaults.serial_baud_rate);
        assert_eq!(p.serial_data_bits, defaults.serial_data_bits);
        assert_eq!(p.tcp_port, defaults.tcp_port);
        assert_eq!(p.visa_timeout_ms, defaults.visa_timeout_ms);
        assert_eq!(p.poll_interval_ms, DEFAULT_POLL_INTERVAL_MS);
        let _ = fs::remove_dir_all(&dir);
    }
}
