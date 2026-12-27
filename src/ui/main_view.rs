use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_channel::Receiver;
use gpui::{
    App, Bounds, ClipboardItem, Context, Entity, FocusHandle, Focusable, FontWeight,
    Hsla, KeyBinding, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels,
    ScrollStrategy, SharedString, Subscription, Task, UniformListScrollHandle, Window, actions,
    canvas, div, prelude::*, px, relative, uniform_list,
};
#[cfg(not(feature = "offline"))]
use gpui::CursorStyle;

use crate::demo::DemoStreamGenerator;
use crate::i18n::{Language, tr};
use crate::macros::{
    DEFAULT_MACRO_REPEAT_MS, MACRO_REPEAT_OPTIONS_MS, MacroItem, MacroPayloadFormat,
    default_macros, encode_macro_payload,
};
use crate::plot::{
    CsvHeaderTracker, CsvLogger, DetectedFormat, DisplayPaneMode, POLL_INTERVAL_OPTIONS_MS,
    PlotScaleMode, PlotStore, PlotTimeWindow, PollController, PollTickAction, format_axis_value,
    format_poll_interval, import_log_or_csv_file, parse_telemetry_line,
};
use crate::protocol::{
    LogCategory, LogEntry, LogStore, ReceiveDelimiterMode, ReceiveFrameAssembler, SequenceStep,
    TextEncoding, TxDelimiter, ViewMode, format_delta_ms, is_idn_query, parse_command_sequence,
    parse_hex_bytes, parse_idn_display_name, parse_mixed_text, sanitize_single_line_log,
    should_visa_read_after_send, to_hex,
};
use crate::sendto;
use crate::settings::{
    AppSettings, CommandPreset, ConnectionProfile, MIN_WINDOW_HEIGHT, MIN_WINDOW_WIDTH,
    StoredWindowBounds, default_presets_for_mode, save_settings,
};
use crate::transport::serial::{
    BAUD_RATES, DATA_BITS_OPTIONS, SerialConfig, SerialConnection, SerialFlowControl, SerialParity,
    SerialPortEntry, SerialStopBits, list_serial_ports,
};
use crate::transport::tcp::TcpConnection;
use crate::transport::visa::{
    VISA_TIMEOUT_OPTIONS, VisaBackend, VisaDllStatus, VisaError, VisaSession, create_visa_backend,
};
use crate::transport::{CommMode, TransportEvent};
use crate::trigger::{
    NumericOp, TriggerEngine, TriggerKind, default_snapshots_dir,
};
use crate::ui::command_palette::{
    CommandPaletteState, PaletteItem, PaletteLabels, PaletteSelectNext, PaletteSelectPrev,
    filter_items, keycap, render_command_palette,
};
use crate::ui::plot_view::{PlotCanvasData, render_plot_canvas, screen_x_to_time};
use crate::ui::text_input::{TextInput, TextInputEvent};
use crate::ui::theme::Theme;
#[cfg(not(feature = "offline"))]
use crate::updater::{self, CURRENT_VERSION, CheckOutcome, UpdateInfo, UpdateProgress};
#[cfg(feature = "offline")]
const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
use crate::win32::{HwndHandle, extract_hwnd};

const MAX_HISTORY_ENTRIES: usize = 100;
const TRANSPORT_CHANNEL_CAP: usize = 512;

actions!(
    wb_main,
    [
        ToggleSidebar,
        FocusSearch,
        ClearLogs,
        SaveLogs,
        PaneLog,
        PanePlot,
        PaneSplit,
        ToggleConnect,
        TogglePlotPause,
        DismissOverlay,
        ToggleCommandPalette,
        ImportFile,
        ToggleDemoStream,
        ToggleTrigger,
        ToggleMacroShelf,
    ]
);

pub fn register_key_bindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-b", ToggleSidebar, None),
        KeyBinding::new("ctrl-f", FocusSearch, None),
        KeyBinding::new("ctrl-l", ClearLogs, None),
        KeyBinding::new("ctrl-s", SaveLogs, None),
        KeyBinding::new("ctrl-k", ToggleCommandPalette, None),
        KeyBinding::new("ctrl-o", ImportFile, None),
        KeyBinding::new("ctrl-d", ToggleDemoStream, None),
        KeyBinding::new("ctrl-t", ToggleTrigger, None),
        KeyBinding::new("ctrl-m", ToggleMacroShelf, None),
        KeyBinding::new("ctrl-1", PaneLog, None),
        KeyBinding::new("ctrl-2", PanePlot, None),
        KeyBinding::new("ctrl-3", PaneSplit, None),
        KeyBinding::new("f5", ToggleConnect, None),
        KeyBinding::new("escape", DismissOverlay, None),
        KeyBinding::new("space", TogglePlotPause, Some("WbMainView")),
    ]);
}

type VisaIoOutcome = Result<(usize, Option<Result<Vec<u8>, VisaError>>), VisaError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveDropdown {
    SerialPort,
    SerialBaud,
    VisaResource,
    PollInterval,
    Profiles,
    PresetEditor,
    Settings,
    TriggerEditor,
    MacroEditor,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaletteAction {
    ToggleConnect,
    ToggleDemoStream,
    ToggleTrigger,
    OpenTriggerEditor,
    ToggleMacroShelf,
    OpenMacroEditor,
    ImportFile,
    PaneSplit,
    PanePlot,
    PaneLog,
    TogglePlotPause,
    SaveLogs,
    ClearAll,
    ToggleTheme,
    ToggleLanguage,
    ToggleSendTo,
    OpenSettings,
    #[cfg(not(feature = "offline"))]
    CheckUpdates,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
struct ToastMessage {
    kind: ToastKind,
    text: String,
}

#[cfg(not(feature = "offline"))]
#[derive(Debug, Clone)]
enum UpdateUiState {
    Idle,
    Checking,
    UpToDate,
    Available(UpdateInfo),
    Downloading { downloaded: u64, total: Option<u64> },
    Verifying,
    Installing,
    Error(String),
}

enum ActiveConnection {
    None,
    Demo,
    Serial(SerialConnection),
    Tcp(TcpConnection),
    Visa {
        resource: String,
        session: Arc<Mutex<Option<Box<dyn VisaSession>>>>,
    },
}

pub struct MainView {
    focus_handle: FocusHandle,
    settings: AppSettings,
    theme: Theme,
    main_hwnd: Option<HwndHandle>,

    // Transport & VISA state
    connection: ActiveConnection,
    connection_gen: u64,
    is_connecting: bool,
    visa_backend: Arc<dyn VisaBackend>,
    visa_backend_gen: u64,
    visa_status: VisaDllStatus,
    visa_resources: Vec<String>,
    visa_idn_name: Option<String>,
    visa_busy: bool,
    serial_ports: Vec<SerialPortEntry>,

    // Event pump & frame assembler
    frame_assembler: ReceiveFrameAssembler,
    flush_generation: u64,
    flush_task: Option<Task<()>>,
    pump_task: Option<Task<()>>,

    // Counters
    rx_bytes: u64,
    tx_bytes: u64,

    // Logs & filtering
    logs: LogStore,
    log_scroll: UniformListScrollHandle,
    selected_log_seq: Option<u64>,

    // Plotter, auto-inference, CSV logger & auto-query polling
    pane_mode: DisplayPaneMode,
    plot_store: PlotStore,
    plot_canvas_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    plot_hover_t: Option<f64>,
    plot_cursor_a_t: Option<f64>,
    plot_cursor_b_t: Option<f64>,
    plot_trigger_marker: Option<(f64, String)>,
    split_container_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    split_dragging: bool,
    csv_logger: Option<CsvLogger>,
    poll_ctrl: PollController,
    poll_commands: Vec<String>,
    poll_cmd_index: usize,
    poll_task: Option<Task<()>>,
    sequence_task: Option<Task<()>>,
    has_received_any_data: bool,
    user_chose_log_only: bool,
    detected_format: Option<DetectedFormat>,
    csv_header_tracker: CsvHeaderTracker,

    // Demo stream (v0.4.0)
    demo_gen: DemoStreamGenerator,
    demo_task: Option<Task<()>>,

    // Protocol Trigger & Anomaly Snapshot (v0.4.0)
    trigger_engine: TriggerEngine,
    trigger_channel_input: Entity<TextInput>,
    trigger_threshold_input: Entity<TextInput>,
    trigger_pattern_input: Entity<TextInput>,

    // Macro Shelf & Periodic Send (v0.4.0)
    macro_name_input: Entity<TextInput>,
    macro_payload_input: Entity<TextInput>,
    macro_edit_id: Option<u64>,
    macro_edit_format: MacroPayloadFormat,
    macro_edit_delim: TxDelimiter,
    macro_edit_repeat_ms: u64,
    active_macro_repeat_id: Option<u64>,
    macro_repeat_gen: u64,
    macro_repeat_task: Option<Task<()>>,

    // Inputs & history
    tcp_host_input: Entity<TextInput>,
    tcp_port_input: Entity<TextInput>,
    visa_resource_input: Entity<TextInput>,
    search_input: Entity<TextInput>,
    composer_input: Entity<TextInput>,
    profile_name_input: Entity<TextInput>,
    preset_label_input: Entity<TextInput>,
    preset_cmd_input: Entity<TextInput>,
    history: Vec<String>,
    history_index: usize,
    _subscriptions: Vec<Subscription>,

    // deku-ux-kit: Command Palette, SendTo & Toast
    palette: CommandPaletteState,
    sendto_registered: bool,
    toast: Option<ToastMessage>,
    toast_gen: u64,
    _toast_task: Option<Task<()>>,

    // UI overlays & modal guard
    active_dropdown: Option<ActiveDropdown>,
    is_dialog_open: bool,

    // Self-updater
    #[cfg(not(feature = "offline"))]
    update_available: Option<UpdateInfo>,
    #[cfg(not(feature = "offline"))]
    update_modal_open: bool,
    #[cfg(not(feature = "offline"))]
    update_busy: bool,
    #[cfg(not(feature = "offline"))]
    update_state: UpdateUiState,
}

impl Focusable for MainView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MainView {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        settings: AppSettings,
        initial_import_paths: Vec<PathBuf>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        let theme = settings.theme.to_theme();
        let lang = settings.language;
        let main_hwnd = extract_hwnd(window);

        let tcp_host_input = cx.new(|cx| {
            TextInput::new(
                "tcp-host-input",
                "127.0.0.1",
                settings.tcp_host.clone(),
                30.0,
                true,
                theme,
                cx,
            )
        });
        let tcp_port_input = cx.new(|cx| {
            TextInput::new(
                "tcp-port-input",
                "23",
                settings.tcp_port.to_string(),
                30.0,
                true,
                theme,
                cx,
            )
        });
        let visa_resource_input = cx.new(|cx| {
            TextInput::new(
                "visa-resource-input",
                "TCPIP0::192.168.1.10::inst0::INSTR",
                settings.visa_resource.clone(),
                30.0,
                true,
                theme,
                cx,
            )
        });
        let search_input = cx.new(|cx| {
            TextInput::new(
                "log-search-input",
                tr(lang, "log.search_ph"),
                "",
                28.0,
                false,
                theme,
                cx,
            )
        });
        let composer_placeholder = if settings.view_mode == ViewMode::Hex {
            tr(lang, "composer.ph_hex")
        } else {
            tr(lang, "composer.ph_text")
        };
        let composer_input = cx.new(|cx| {
            TextInput::new(
                "composer-input",
                composer_placeholder,
                "",
                34.0,
                true,
                theme,
                cx,
            )
        });

        let profile_name_input = cx.new(|cx| {
            TextInput::new(
                "profile-name-input",
                "Profile name (e.g. ESP32 COM4)",
                "",
                30.0,
                false,
                theme,
                cx,
            )
        });
        let preset_label_input = cx.new(|cx| {
            TextInput::new(
                "preset-label-input",
                "Label (e.g. Init+Read)",
                "",
                28.0,
                false,
                theme,
                cx,
            )
        });
        let preset_cmd_input = cx.new(|cx| {
            TextInput::new(
                "preset-cmd-input",
                "Cmd or seq: *RST ;; WAIT 200 ;; MEAS:VOLT:DC?",
                "",
                28.0,
                true,
                theme,
                cx,
            )
        });

        let trigger_channel_input = cx.new(|cx| {
            TextInput::new(
                "trigger-channel-input",
                "temp",
                settings.trigger.channel.clone(),
                28.0,
                true,
                theme,
                cx,
            )
        });
        let trigger_threshold_input = cx.new(|cx| {
            TextInput::new(
                "trigger-threshold-input",
                "80.0",
                format!("{}", settings.trigger.threshold),
                28.0,
                true,
                theme,
                cx,
            )
        });
        let trigger_pattern_input = cx.new(|cx| {
            TextInput::new(
                "trigger-pattern-input",
                "ERROR|FAULT",
                settings.trigger.pattern.clone(),
                28.0,
                true,
                theme,
                cx,
            )
        });

        let macro_name_input = cx.new(|cx| {
            TextInput::new(
                "macro-name-input",
                tr(lang, "macro.name_placeholder"),
                "",
                28.0,
                false,
                theme,
                cx,
            )
        });
        let macro_payload_input = cx.new(|cx| {
            TextInput::new(
                "macro-payload-input",
                tr(lang, "macro.payload_ascii_ph"),
                "",
                28.0,
                true,
                theme,
                cx,
            )
        });

        let palette = CommandPaletteState::new(tr(lang, "palette.placeholder"), theme, cx);

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &palette.input,
            window,
            |this, _, ev: &TextInputEvent, window, cx| match ev {
                TextInputEvent::Changed => {
                    this.palette.selected_index = 0;
                    cx.notify();
                }
                TextInputEvent::HistoryUp => {
                    let len = this.filtered_palette_len(cx);
                    this.palette.move_selection(-1, len);
                    cx.notify();
                }
                TextInputEvent::HistoryDown => {
                    let len = this.filtered_palette_len(cx);
                    this.palette.move_selection(1, len);
                    cx.notify();
                }
                TextInputEvent::Submit => {
                    this.execute_selected_palette_item(window, cx);
                }
                TextInputEvent::Escape => {
                    this.close_command_palette(window, cx);
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &search_input,
            |this, _, ev: &TextInputEvent, cx| {
                if matches!(ev, TextInputEvent::Changed) {
                    let query = this.search_input.read(cx).text().to_string();
                    this.logs.set_query(&query);
                    this.scroll_log_to_bottom_if_auto();
                    cx.notify();
                } else if matches!(ev, TextInputEvent::Escape) {
                    this.search_input.update(cx, |inp, cx| inp.clear(cx));
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &composer_input,
            |this, _, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Submit => this.send_composer_command(cx),
                TextInputEvent::HistoryUp => this.navigate_history(-1, cx),
                TextInputEvent::HistoryDown => this.navigate_history(1, cx),
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &tcp_host_input,
            |this, _, ev: &TextInputEvent, cx| {
                if matches!(ev, TextInputEvent::Changed) {
                    this.settings.tcp_host = this.tcp_host_input.read(cx).text().to_string();
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &tcp_port_input,
            |this, _, ev: &TextInputEvent, cx| {
                if matches!(ev, TextInputEvent::Changed)
                    && let Ok(p) = this.tcp_port_input.read(cx).text().trim().parse::<u16>()
                {
                    this.settings.tcp_port = p;
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &visa_resource_input,
            |this, _, ev: &TextInputEvent, cx| {
                if matches!(ev, TextInputEvent::Changed) {
                    this.settings.visa_resource =
                        this.visa_resource_input.read(cx).text().to_string();
                }
            },
        ));
        subscriptions.push(cx.subscribe(
            &profile_name_input,
            |this, _, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Submit => this.save_current_as_profile(cx),
                TextInputEvent::Escape => {
                    this.active_dropdown = None;
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &preset_label_input,
            |this, _, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Submit => this.add_custom_preset(cx),
                TextInputEvent::Escape => {
                    this.active_dropdown = None;
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &preset_cmd_input,
            |this, _, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Submit => this.add_custom_preset(cx),
                TextInputEvent::Escape => {
                    this.active_dropdown = None;
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &trigger_channel_input,
            |this, _, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Changed => {
                    this.settings.trigger.channel =
                        this.trigger_channel_input.read(cx).text().trim().to_string();
                }
                TextInputEvent::Submit => this.apply_trigger_inputs(true, cx),
                TextInputEvent::Escape => {
                    this.active_dropdown = None;
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &trigger_threshold_input,
            |this, _, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Changed => {
                    if let Ok(v) = this
                        .trigger_threshold_input
                        .read(cx)
                        .text()
                        .trim()
                        .parse::<f64>()
                        && v.is_finite()
                    {
                        this.settings.trigger.threshold = v;
                    }
                }
                TextInputEvent::Submit => this.apply_trigger_inputs(true, cx),
                TextInputEvent::Escape => {
                    this.active_dropdown = None;
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &trigger_pattern_input,
            |this, _, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Changed => {
                    this.settings.trigger.pattern =
                        this.trigger_pattern_input.read(cx).text().trim().to_string();
                }
                TextInputEvent::Submit => this.apply_trigger_inputs(true, cx),
                TextInputEvent::Escape => {
                    this.active_dropdown = None;
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &macro_name_input,
            |this, _, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Submit => this.save_macro_editor(cx),
                TextInputEvent::Escape => {
                    this.active_dropdown = None;
                    cx.notify();
                }
                _ => {}
            },
        ));
        subscriptions.push(cx.subscribe(
            &macro_payload_input,
            |this, _, ev: &TextInputEvent, cx| match ev {
                TextInputEvent::Submit => this.save_macro_editor(cx),
                TextInputEvent::Escape => {
                    this.active_dropdown = None;
                    cx.notify();
                }
                _ => {}
            },
        ));

        let visa_backend: Arc<dyn VisaBackend> = Arc::from(create_visa_backend(
            settings.visa_use_mock,
            &settings.visa_dll_path,
        ));
        let visa_status = visa_backend.status();
        let sendto_registered = sendto::is_registered();

        let mut view = Self {
            focus_handle,
            settings,
            theme,
            main_hwnd,
            connection: ActiveConnection::None,
            connection_gen: 0,
            is_connecting: false,
            visa_backend,
            visa_backend_gen: 0,
            visa_status,
            visa_resources: Vec::new(),
            visa_idn_name: None,
            visa_busy: false,
            serial_ports: Vec::new(),
            frame_assembler: ReceiveFrameAssembler::default(),
            flush_generation: 0,
            flush_task: None,
            pump_task: None,
            rx_bytes: 0,
            tx_bytes: 0,
            logs: LogStore::default(),
            log_scroll: UniformListScrollHandle::new(),
            selected_log_seq: None,
            pane_mode: DisplayPaneMode::Log,
            plot_store: PlotStore::default(),
            plot_canvas_bounds: Rc::new(Cell::new(None)),
            plot_hover_t: None,
            plot_cursor_a_t: None,
            plot_cursor_b_t: None,
            plot_trigger_marker: None,
            split_container_bounds: Rc::new(Cell::new(None)),
            split_dragging: false,
            csv_logger: None,
            poll_ctrl: PollController::default(),
            poll_commands: Vec::new(),
            poll_cmd_index: 0,
            poll_task: None,
            sequence_task: None,
            has_received_any_data: false,
            user_chose_log_only: false,
            detected_format: None,
            csv_header_tracker: CsvHeaderTracker::default(),
            demo_gen: DemoStreamGenerator::new(),
            demo_task: None,
            trigger_engine: TriggerEngine::new(),
            trigger_channel_input,
            trigger_threshold_input,
            trigger_pattern_input,
            macro_name_input,
            macro_payload_input,
            macro_edit_id: None,
            macro_edit_format: MacroPayloadFormat::Ascii,
            macro_edit_delim: TxDelimiter::CrLf,
            macro_edit_repeat_ms: DEFAULT_MACRO_REPEAT_MS,
            active_macro_repeat_id: None,
            macro_repeat_gen: 0,
            macro_repeat_task: None,
            tcp_host_input,
            tcp_port_input,
            visa_resource_input,
            search_input,
            composer_input,
            profile_name_input,
            preset_label_input,
            preset_cmd_input,
            history: Vec::new(),
            history_index: 0,
            _subscriptions: subscriptions,
            palette,
            sendto_registered,
            toast: None,
            toast_gen: 0,
            _toast_task: None,
            active_dropdown: None,
            is_dialog_open: false,
            #[cfg(not(feature = "offline"))]
            update_available: None,
            #[cfg(not(feature = "offline"))]
            update_modal_open: false,
            #[cfg(not(feature = "offline"))]
            update_busy: false,
            #[cfg(not(feature = "offline"))]
            update_state: UpdateUiState::Idle,
        };

        view.append_log(
            LogCategory::System,
            format!("WireBench v{CURRENT_VERSION} ready — VISA: {}", view.visa_status.detail_text()),
            cx,
        );
        view.refresh_serial_ports(cx);
        if view.settings.mode == CommMode::Visa {
            view.refresh_visa_resources(cx);
        }
        #[cfg(not(feature = "offline"))]
        if updater::should_auto_check(
            view.settings.auto_check_updates,
            view.settings.last_update_check_epoch,
            updater::current_epoch_secs(),
        ) {
            view.start_update_check(false, cx);
        }
        if let Some(first_path) = initial_import_paths.first() {
            view.import_file_path(first_path, cx);
        }
        window.focus(&view.focus_handle, cx);
        view
    }

    fn t(&self, key: &str) -> &'static str {
        tr(self.settings.language, key)
    }

    fn show_toast(&mut self, kind: ToastKind, text: impl Into<String>, cx: &mut Context<Self>) {
        self.toast = Some(ToastMessage {
            kind,
            text: text.into(),
        });
        self.toast_gen = self.toast_gen.wrapping_add(1);
        let toast_id = self.toast_gen;
        self._toast_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_secs(5))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.toast_gen == toast_id {
                    view.toast = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn toggle_language(&mut self, cx: &mut Context<Self>) {
        self.settings.language = self.settings.language.toggle();
        let lang = self.settings.language;
        let composer_ph = if self.settings.view_mode == ViewMode::Hex {
            tr(lang, "composer.ph_hex")
        } else {
            tr(lang, "composer.ph_text")
        };
        self.composer_input
            .update(cx, |i, cx| i.set_placeholder(composer_ph, cx));
        self.search_input
            .update(cx, |i, cx| i.set_placeholder(tr(lang, "log.search_ph"), cx));
        self.palette
            .set_placeholder(tr(lang, "palette.placeholder"), cx);
        self.macro_name_input
            .update(cx, |i, cx| i.set_placeholder(tr(lang, "macro.name_placeholder"), cx));
        let macro_ph = if self.macro_edit_format == MacroPayloadFormat::Hex {
            tr(lang, "macro.payload_hex_ph")
        } else {
            tr(lang, "macro.payload_ascii_ph")
        };
        self.macro_payload_input
            .update(cx, |i, cx| i.set_placeholder(macro_ph, cx));
        save_settings(&self.settings);
        cx.notify();
    }

    fn toggle_sendto(&mut self, cx: &mut Context<Self>) {
        let was_reg = sendto::is_registered();
        if was_reg {
            match sendto::unregister() {
                Ok(_) => {
                    self.sendto_registered = sendto::is_registered();
                    let msg = self.t("sendto.toast_unregistered");
                    self.show_toast(ToastKind::Info, msg, cx);
                }
                Err(err) => {
                    self.sendto_registered = sendto::is_registered();
                    self.show_toast(
                        ToastKind::Error,
                        format!("{}: {err}", self.t("sendto.toast_failed")),
                        cx,
                    );
                }
            }
        } else {
            match sendto::register() {
                Ok(_) => {
                    self.sendto_registered = sendto::is_registered();
                    let msg = self.t("sendto.toast_registered");
                    self.show_toast(ToastKind::Success, msg, cx);
                }
                Err(err) => {
                    self.sendto_registered = sendto::is_registered();
                    self.show_toast(
                        ToastKind::Error,
                        format!("{}: {err}", self.t("sendto.toast_failed")),
                        cx,
                    );
                }
            }
        }
    }

    fn toggle_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_dialog_open {
            return;
        }
        #[cfg(not(feature = "offline"))]
        if self.is_update_in_progress() {
            return;
        }
        if self.palette.open {
            self.close_command_palette(window, cx);
        } else {
            self.active_dropdown = None;
            #[cfg(not(feature = "offline"))]
            {
                self.update_modal_open = false;
            }
            self.sendto_registered = sendto::is_registered();
            self.palette.open(window, cx);
            cx.notify();
        }
    }

    fn close_command_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.palette.close(&self.focus_handle, window, cx);
        cx.notify();
    }

    fn build_palette_items(&self) -> Vec<PaletteItem<PaletteAction>> {
        let lang = self.settings.language;
        let demo_active = matches!(self.connection, ActiveConnection::Demo);
        let trig_on = self.settings.trigger.enabled;
        let sendto_reg = self.sendto_registered;
        #[cfg_attr(feature = "offline", allow(unused_mut))]
        let mut items = vec![
            PaletteItem {
                action: PaletteAction::ToggleDemoStream,
                title: tr(
                    lang,
                    if demo_active {
                        "palette.cmd.demo_stop"
                    } else {
                        "palette.cmd.demo_start"
                    },
                )
                .into(),
                subtitle: Some(tr(lang, "palette.cmd.demo_sub").into()),
                shortcut: Some("Ctrl+D"),
                keywords: "demo stream sample wave test sensor デモ 波形 ストリーム 試す サンプル"
                    .into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::ToggleConnect,
                title: tr(lang, "palette.cmd.connect").into(),
                subtitle: Some(tr(lang, "palette.cmd.connect_sub").into()),
                shortcut: Some("F5"),
                keywords: "connect disconnect serial tcp visa port 接続 切断".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::ToggleTrigger,
                title: tr(
                    lang,
                    if trig_on {
                        "palette.cmd.trigger_off"
                    } else {
                        "palette.cmd.trigger_on"
                    },
                )
                .into(),
                subtitle: Some(self.settings.trigger.summary()),
                shortcut: Some("Ctrl+T"),
                keywords: "trigger watch anomaly snapshot pause トリガー 異常 監視 スナップショット"
                    .into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::OpenTriggerEditor,
                title: tr(lang, "palette.cmd.trigger_cfg").into(),
                subtitle: Some(tr(lang, "palette.cmd.trigger_cfg_sub").into()),
                shortcut: None,
                keywords: "trigger config rule threshold error fault トリガー 設定 閾値 条件".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::ToggleMacroShelf,
                title: tr(lang, "palette.cmd.macro_toggle").into(),
                subtitle: None,
                shortcut: Some("Ctrl+M"),
                keywords: "macro shelf buttons hex periodic repeat マクロ 棚 ボタン 送信".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::OpenMacroEditor,
                title: tr(lang, "palette.cmd.macro_edit").into(),
                subtitle: None,
                shortcut: None,
                keywords: "macro edit add hex ascii periodic マクロ 編集 追加 周期".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::ImportFile,
                title: tr(lang, "palette.cmd.import").into(),
                subtitle: Some(tr(lang, "palette.cmd.import_sub").into()),
                shortcut: Some("Ctrl+O"),
                keywords: "open import csv log file plot 開く インポート ファイル 波形".into(),
                enabled: !self.is_dialog_open,
            },
            PaletteItem {
                action: PaletteAction::PaneSplit,
                title: tr(lang, "palette.cmd.pane_split").into(),
                subtitle: None,
                shortcut: Some("Ctrl+3"),
                keywords: "split view plot log 分割 表示".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::PanePlot,
                title: tr(lang, "palette.cmd.pane_plot").into(),
                subtitle: None,
                shortcut: Some("Ctrl+2"),
                keywords: "plot graph waveform 波形 グラフ".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::PaneLog,
                title: tr(lang, "palette.cmd.pane_log").into(),
                subtitle: None,
                shortcut: Some("Ctrl+1"),
                keywords: "log terminal text ログ".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::TogglePlotPause,
                title: tr(lang, "palette.cmd.pause_plot").into(),
                subtitle: None,
                shortcut: Some("Space"),
                keywords: "pause resume freeze waveform 一時停止 再開".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::SaveLogs,
                title: tr(lang, "palette.cmd.save_log").into(),
                subtitle: None,
                shortcut: Some("Ctrl+S"),
                keywords: "save export log file 保存 ログ".into(),
                enabled: !self.is_dialog_open,
            },
            PaletteItem {
                action: PaletteAction::ClearAll,
                title: tr(lang, "palette.cmd.clear").into(),
                subtitle: None,
                shortcut: Some("Ctrl+L"),
                keywords: "clear reset logs plot クリア 消去".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::ToggleTheme,
                title: tr(lang, "palette.cmd.theme").into(),
                subtitle: Some(self.settings.theme.label().into()),
                shortcut: None,
                keywords: "theme dark light appearance テーマ ダーク ライト 外観".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::ToggleLanguage,
                title: tr(lang, "palette.cmd.language").into(),
                subtitle: Some(lang.display_name().into()),
                shortcut: None,
                keywords: "language ja en japanese english locale 言語 日本語 英語".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::ToggleSendTo,
                title: tr(
                    lang,
                    if sendto_reg {
                        "palette.cmd.sendto_unreg"
                    } else {
                        "palette.cmd.sendto_reg"
                    },
                )
                .into(),
                subtitle: Some(tr(lang, "palette.cmd.sendto_sub").into()),
                shortcut: None,
                keywords: "sendto explorer shell shortcut right click 送る 登録 解除".into(),
                enabled: true,
            },
            PaletteItem {
                action: PaletteAction::OpenSettings,
                title: tr(lang, "palette.cmd.settings").into(),
                subtitle: None,
                shortcut: None,
                keywords: "settings preferences sendto 設定".into(),
                enabled: true,
            },
        ];
        #[cfg(not(feature = "offline"))]
        items.push(PaletteItem {
            action: PaletteAction::CheckUpdates,
            title: tr(lang, "palette.cmd.updates").into(),
            subtitle: Some(format!("v{CURRENT_VERSION}")),
            shortcut: None,
            keywords: "update version release check 更新 アップデート".into(),
            enabled: !self.is_dialog_open,
        });
        items
    }

    fn filtered_palette_len(&self, cx: &App) -> usize {
        let items = self.build_palette_items();
        filter_items(&items, self.palette.query(cx)).len()
    }

    fn execute_selected_palette_item(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.build_palette_items();
        let filtered = filter_items(&items, self.palette.query(cx));
        if filtered.is_empty() {
            return;
        }
        let pos = self.palette.selected_index.min(filtered.len() - 1);
        let item = &items[filtered[pos]];
        if item.enabled {
            let action = item.action;
            self.execute_palette_action(action, window, cx);
        }
    }

    fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_command_palette(window, cx);
        match action {
            PaletteAction::ToggleConnect => self.toggle_connect(cx),
            PaletteAction::ToggleDemoStream => self.toggle_demo_stream(cx),
            PaletteAction::ToggleTrigger => self.toggle_trigger_enabled(cx),
            PaletteAction::OpenTriggerEditor => self.open_trigger_editor(cx),
            PaletteAction::ToggleMacroShelf => self.toggle_macro_shelf(cx),
            PaletteAction::OpenMacroEditor => self.open_macro_editor(cx),
            PaletteAction::ImportFile => self.open_import_file_dialog(cx),
            PaletteAction::PaneSplit => self.set_pane_mode(DisplayPaneMode::Split, cx),
            PaletteAction::PanePlot => self.set_pane_mode(DisplayPaneMode::Plot, cx),
            PaletteAction::PaneLog => self.set_pane_mode(DisplayPaneMode::Log, cx),
            PaletteAction::TogglePlotPause => {
                self.plot_store.toggle_paused();
                cx.notify();
            }
            PaletteAction::SaveLogs => self.save_logs_dialog(cx),
            PaletteAction::ClearAll => {
                self.clear_logs(cx);
                self.plot_store.clear();
                self.trigger_engine.clear();
                self.plot_trigger_marker = None;
                self.detected_format = None;
                self.csv_header_tracker.reset();
                cx.notify();
            }
            PaletteAction::ToggleTheme => self.toggle_theme(cx),
            PaletteAction::ToggleLanguage => self.toggle_language(cx),
            PaletteAction::ToggleSendTo => self.toggle_sendto(cx),
            PaletteAction::OpenSettings => {
                self.sendto_registered = sendto::is_registered();
                self.active_dropdown = Some(ActiveDropdown::Settings);
                cx.notify();
            }
            #[cfg(not(feature = "offline"))]
            PaletteAction::CheckUpdates => {
                let should_check = self.update_available.is_none();
                self.open_update_modal(should_check, window, cx);
            }
        }
    }

    fn toggle_demo_stream(&mut self, cx: &mut Context<Self>) {
        if matches!(self.connection, ActiveConnection::Demo) {
            self.disconnect(cx);
        } else {
            self.start_demo_stream(cx);
        }
    }

    fn start_demo_stream(&mut self, cx: &mut Context<Self>) {
        if self.is_connected() || self.is_connecting {
            self.close_active_connection();
        }
        self.active_dropdown = None;
        self.flush_generation = self.flush_generation.wrapping_add(1);
        self.flush_task = None;
        self.frame_assembler.clear();
        self.csv_header_tracker.reset();
        self.rx_bytes = 0;
        self.tx_bytes = 0;
        self.has_received_any_data = true;
        self.user_chose_log_only = false;
        self.plot_store.clear();
        self.plot_store.set_paused(false);
        self.plot_trigger_marker = None;
        self.trigger_engine.clear();
        self.demo_gen = DemoStreamGenerator::new();
        self.connection_gen = self.connection_gen.wrapping_add(1);
        let demo_gen_id = self.connection_gen;
        self.connection = ActiveConnection::Demo;
        self.sync_input_disabled_states(cx);

        if self.pane_mode == DisplayPaneMode::Log {
            self.pane_mode = DisplayPaneMode::Split;
        }

        let start_msg = match self.settings.language {
            Language::Ja => {
                "デモ波形ストリーム開始 (4ch: temp, hum, volt, curr · 周期異常スパイク付)"
            }
            Language::En => {
                "Demo waveform stream started (4ch: temp, hum, volt, curr + periodic anomaly spike)"
            }
        };
        self.append_log(LogCategory::System, start_msg, cx);
        self.show_toast(ToastKind::Info, start_msg, cx);

        // Emit first 2 samples immediately so graph appears within 1 frame!
        for _ in 0..2 {
            let lines = self.demo_gen.next_lines();
            for line in lines {
                self.rx_bytes = self.rx_bytes.saturating_add(line.len() as u64 + 2);
                self.emit_received_frame(line.as_bytes(), "[CRLF]", cx);
            }
        }
        self.scroll_log_to_bottom_if_auto();

        self.demo_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(120))
                    .await;
                let keep_going = this.update(cx, |view, cx| -> bool {
                    if view.connection_gen != demo_gen_id
                        || !matches!(view.connection, ActiveConnection::Demo)
                    {
                        return false;
                    }
                    let lines = view.demo_gen.next_lines();
                    for line in lines {
                        view.rx_bytes = view.rx_bytes.saturating_add(line.len() as u64 + 2);
                        view.emit_received_frame(line.as_bytes(), "[CRLF]", cx);
                    }
                    view.scroll_log_to_bottom_if_auto();
                    cx.notify();
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn import_file_path(&mut self, path: &Path, cx: &mut Context<Self>) {
        match import_log_or_csv_file(path) {
            Ok(data) => {
                self.plot_store.clear();
                self.plot_store.set_paused(false);
                self.plot_trigger_marker = None;
                self.trigger_engine.clear();
                self.csv_header_tracker.reset();
                self.has_received_any_data = true;
                self.user_chose_log_only = false;
                self.detected_format = data.detected_format;

                for row in &data.rows {
                    let (seq, _) = self
                        .logs
                        .push_with_seq(LogEntry::new(LogCategory::Receive, row.raw_line.clone()));
                    if !row.pairs.is_empty() {
                        self.plot_store
                            .push_pairs_at_with_log_seq(row.elapsed_s, &row.pairs, Some(seq));
                    }
                }
                if data.total_points > 0 {
                    self.pane_mode = DisplayPaneMode::Split;
                }
                self.scroll_log_to_bottom_if_auto();

                let file_name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.display().to_string());
                let ch_count = self.plot_store.channels().len();
                let msg = match self.settings.language {
                    Language::Ja => format!(
                        "インポート完了: {file_name} ({} 点 / {ch_count} ch)",
                        data.total_points
                    ),
                    Language::En => format!(
                        "Imported {file_name} ({} pts / {ch_count} ch)",
                        data.total_points
                    ),
                };
                self.push_log_no_notify(LogCategory::System, msg.clone());
                self.scroll_log_to_bottom_if_auto();
                self.show_toast(ToastKind::Success, msg, cx);
            }
            Err(err) => {
                self.append_log(LogCategory::Error, err.clone(), cx);
                self.show_toast(ToastKind::Error, err, cx);
            }
        }
    }

    fn open_import_file_dialog(&mut self, cx: &mut Context<Self>) {
        if self.is_dialog_open {
            return;
        }
        self.active_dropdown = None;
        self.is_dialog_open = true;
        cx.notify();

        let mut dialog = rfd::AsyncFileDialog::new()
            .set_title("Import Log / CSV")
            .add_filter("Log / CSV / Text", &["csv", "log", "txt", "json"]);
        if let Some(hwnd) = self.main_hwnd.as_ref() {
            dialog = dialog.set_parent(hwnd);
        }

        cx.spawn(async move |this, cx| {
            let picked = dialog.pick_file().await.map(|h| h.path().to_path_buf());
            let _ = this.update(cx, |view, cx| {
                view.is_dialog_open = false;
                if let Some(path) = picked {
                    view.import_file_path(&path, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_trigger_enabled(&mut self, cx: &mut Context<Self>) {
        self.settings.trigger.enabled = !self.settings.trigger.enabled;
        if self.settings.trigger.enabled {
            self.trigger_engine.rearm();
            self.plot_trigger_marker = None;
            let msg = format!(
                "{}: {}",
                self.t("trigger.status_armed"),
                self.settings.trigger.summary()
            );
            self.show_toast(ToastKind::Info, msg, cx);
        } else {
            self.trigger_engine.finalize_pending_post();
            let msg = self.t("trigger.status_off");
            self.show_toast(ToastKind::Info, msg, cx);
        }
        save_settings(&self.settings);
        cx.notify();
    }

    fn open_trigger_editor(&mut self, cx: &mut Context<Self>) {
        let ch = self.settings.trigger.channel.clone();
        let thr = format!("{}", self.settings.trigger.threshold);
        let pat = self.settings.trigger.pattern.clone();
        self.trigger_channel_input
            .update(cx, |i, cx| i.set_text_silent(ch, cx));
        self.trigger_threshold_input
            .update(cx, |i, cx| i.set_text_silent(thr, cx));
        self.trigger_pattern_input
            .update(cx, |i, cx| i.set_text_silent(pat, cx));
        self.active_dropdown = Some(ActiveDropdown::TriggerEditor);
        cx.notify();
    }

    fn apply_trigger_inputs(&mut self, close_modal: bool, cx: &mut Context<Self>) {
        self.settings.trigger.channel = self
            .trigger_channel_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        if let Ok(v) = self
            .trigger_threshold_input
            .read(cx)
            .text()
            .trim()
            .parse::<f64>()
            && v.is_finite()
        {
            self.settings.trigger.threshold = v;
        }
        self.settings.trigger.pattern = self
            .trigger_pattern_input
            .read(cx)
            .text()
            .trim()
            .to_string();
        self.settings.trigger = self.settings.trigger.sanitized();
        self.trigger_engine.rearm();
        save_settings(&self.settings);
        if close_modal {
            self.active_dropdown = None;
        }
        let msg = format!(
            "Trigger: {} ({})",
            if self.settings.trigger.enabled { "ON" } else { "OFF" },
            self.settings.trigger.summary()
        );
        self.show_toast(ToastKind::Info, msg, cx);
        cx.notify();
    }

    fn rearm_trigger_and_resume(&mut self, cx: &mut Context<Self>) {
        self.trigger_engine.rearm();
        self.plot_trigger_marker = None;
        self.plot_store.set_paused(false);
        let msg = match self.settings.language {
            Language::Ja => "トリガーを再監視し、波形を再開しました",
            Language::En => "Trigger re-armed and waveform resumed",
        };
        self.show_toast(ToastKind::Info, msg, cx);
        cx.notify();
    }

    fn toggle_macro_shelf(&mut self, cx: &mut Context<Self>) {
        self.settings.macro_shelf_open = !self.settings.macro_shelf_open;
        save_settings(&self.settings);
        cx.notify();
    }

    fn open_macro_editor(&mut self, cx: &mut Context<Self>) {
        self.macro_edit_id = None;
        self.macro_edit_format = MacroPayloadFormat::Ascii;
        self.macro_edit_delim = TxDelimiter::CrLf;
        self.macro_edit_repeat_ms = DEFAULT_MACRO_REPEAT_MS;
        self.macro_name_input
            .update(cx, |i, cx| i.set_text_silent("", cx));
        let ph = self.t("macro.payload_ascii_ph");
        self.macro_payload_input.update(cx, |i, cx| {
            i.set_text_silent("", cx);
            i.set_placeholder(ph, cx);
        });
        self.active_dropdown = Some(ActiveDropdown::MacroEditor);
        cx.notify();
    }

    fn start_edit_macro(&mut self, item: &MacroItem, cx: &mut Context<Self>) {
        self.macro_edit_id = Some(item.id);
        self.macro_edit_format = item.format;
        self.macro_edit_delim = item.delimiter;
        self.macro_edit_repeat_ms = item.repeat_ms;
        let name = item.name.clone();
        let payload = item.payload.clone();
        let ph = if item.format == MacroPayloadFormat::Hex {
            self.t("macro.payload_hex_ph")
        } else {
            self.t("macro.payload_ascii_ph")
        };
        self.macro_name_input
            .update(cx, |i, cx| i.set_text_silent(name, cx));
        self.macro_payload_input.update(cx, |i, cx| {
            i.set_text_silent(payload, cx);
            i.set_placeholder(ph, cx);
        });
        cx.notify();
    }

    fn save_macro_editor(&mut self, cx: &mut Context<Self>) {
        let payload = self.macro_payload_input.read(cx).text().trim().to_string();
        if payload.is_empty() {
            return;
        }
        let raw_name = self.macro_name_input.read(cx).text().trim().to_string();
        let name = if raw_name.is_empty() {
            truncate_chars(&payload, 14)
        } else {
            raw_name
        };

        let candidate = MacroItem {
            id: self.macro_edit_id.unwrap_or(0),
            name,
            payload,
            format: self.macro_edit_format,
            delimiter: self.macro_edit_delim,
            repeat_ms: self.macro_edit_repeat_ms,
        };
        if let Err(err) = encode_macro_payload(
            &candidate,
            self.settings.encoding,
            self.settings.show_delimiter_tags,
        ) {
            self.show_toast(ToastKind::Error, err, cx);
            return;
        }

        let list = self.settings.macros.get_or_insert_with(default_macros);
        if let Some(edit_id) = self.macro_edit_id
            && let Some(existing) = list.iter_mut().find(|m| m.id == edit_id)
        {
            *existing = candidate;
        } else {
            let next_id = list.iter().map(|m| m.id).max().unwrap_or(0) + 1;
            let mut item = candidate;
            item.id = next_id;
            list.push(item);
        }

        self.macro_edit_id = None;
        self.macro_name_input
            .update(cx, |i, cx| i.set_text_silent("", cx));
        self.macro_payload_input
            .update(cx, |i, cx| i.set_text_silent("", cx));
        save_settings(&self.settings);
        cx.notify();
    }

    fn delete_macro_item(&mut self, id: u64, cx: &mut Context<Self>) {
        if self.active_macro_repeat_id == Some(id) {
            self.stop_macro_repeat(cx);
        }
        let list = self.settings.macros.get_or_insert_with(default_macros);
        list.retain(|m| m.id != id);
        if self.macro_edit_id == Some(id) {
            self.macro_edit_id = None;
        }
        save_settings(&self.settings);
        cx.notify();
    }

    fn reset_macros_to_default(&mut self, cx: &mut Context<Self>) {
        self.stop_macro_repeat(cx);
        self.settings.macros = None;
        self.macro_edit_id = None;
        save_settings(&self.settings);
        cx.notify();
    }

    fn send_macro_item(&mut self, item: &MacroItem, cx: &mut Context<Self>) -> bool {
        if !self.is_connected() {
            let msg = match self.settings.language {
                Language::Ja => "未接続です（接続するかデモ波形を開始してください）",
                Language::En => "Not connected (connect or start Demo stream first)",
            };
            self.append_log(LogCategory::Error, msg, cx);
            self.show_toast(ToastKind::Warning, msg, cx);
            return false;
        }
        let (payload, display_tx) = match encode_macro_payload(
            item,
            self.settings.encoding,
            self.settings.show_delimiter_tags,
        ) {
            Ok(v) => v,
            Err(err) => {
                self.append_log(LogCategory::Error, err.clone(), cx);
                self.show_toast(ToastKind::Error, err, cx);
                return false;
            }
        };
        let is_hex = item.format == MacroPayloadFormat::Hex;
        self.send_raw_bytes(payload, display_tx, &item.payload, is_hex, false, cx)
    }

    fn toggle_macro_repeat(&mut self, macro_id: u64, cx: &mut Context<Self>) {
        if self.active_macro_repeat_id == Some(macro_id) {
            self.stop_macro_repeat(cx);
            return;
        }
        if !self.is_connected() {
            let msg = match self.settings.language {
                Language::Ja => "周期送信を開始するには接続またはデモ波形を開始してください",
                Language::En => "Connect or start Demo stream before starting periodic macro send",
            };
            self.show_toast(ToastKind::Warning, msg, cx);
            return;
        }
        let Some(item) = self
            .settings
            .active_macros()
            .into_iter()
            .find(|m| m.id == macro_id)
        else {
            return;
        };

        self.macro_repeat_gen = self.macro_repeat_gen.wrapping_add(1);
        let loop_gen = self.macro_repeat_gen;
        let conn_gen = self.connection_gen;
        self.active_macro_repeat_id = Some(macro_id);
        let interval_ms = item.repeat_ms.max(50);

        let start_msg = match self.settings.language {
            Language::Ja => format!("周期マクロ送信開始: {} ({})", item.name, item.repeat_label()),
            Language::En => format!("Periodic macro started: {} ({})", item.name, item.repeat_label()),
        };
        self.append_log(LogCategory::System, start_msg.clone(), cx);
        self.show_toast(ToastKind::Info, start_msg, cx);

        // Send immediately on toggle ON
        if !self.send_macro_item(&item, cx) {
            self.stop_macro_repeat(cx);
            return;
        }

        self.macro_repeat_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(interval_ms))
                    .await;
                let keep_going = this.update(cx, |view, cx| -> bool {
                    if view.macro_repeat_gen != loop_gen
                        || view.connection_gen != conn_gen
                        || view.active_macro_repeat_id != Some(macro_id)
                        || !view.is_connected()
                    {
                        return false;
                    }
                    let Some(cur) = view
                        .settings
                        .active_macros()
                        .into_iter()
                        .find(|m| m.id == macro_id)
                    else {
                        view.stop_macro_repeat(cx);
                        return false;
                    };
                    if matches!(view.connection, ActiveConnection::Visa { .. }) && view.visa_busy {
                        return true;
                    }
                    if !view.send_macro_item(&cur, cx) {
                        view.stop_macro_repeat(cx);
                        return false;
                    }
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn stop_macro_repeat(&mut self, cx: &mut Context<Self>) {
        let was_active = self.active_macro_repeat_id.take().is_some();
        self.macro_repeat_gen = self.macro_repeat_gen.wrapping_add(1);
        self.macro_repeat_task = None;
        if was_active {
            let msg = match self.settings.language {
                Language::Ja => "周期マクロ送信を停止しました",
                Language::En => "Periodic macro stopped",
            };
            self.push_log_no_notify(LogCategory::System, msg);
            self.scroll_log_to_bottom_if_auto();
            cx.notify();
        }
    }

    #[cfg(not(feature = "offline"))]
    fn is_update_in_progress(&self) -> bool {
        matches!(
            self.update_state,
            UpdateUiState::Downloading { .. }
                | UpdateUiState::Verifying
                | UpdateUiState::Installing
        )
    }

    #[cfg(not(feature = "offline"))]
    fn open_update_modal(
        &mut self,
        trigger_check: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_dialog_open {
            return;
        }
        self.active_dropdown = None;
        self.update_modal_open = true;
        if self.update_busy {
            if matches!(self.update_state, UpdateUiState::Idle) {
                self.update_state = UpdateUiState::Checking;
            }
        } else if trigger_check {
            self.start_update_check(true, cx);
        } else if let Some(info) = self.update_available.clone() {
            self.update_state = UpdateUiState::Available(info);
        }
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    #[cfg(not(feature = "offline"))]
    fn close_update_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_update_in_progress() {
            return;
        }
        self.update_modal_open = false;
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    #[cfg(not(feature = "offline"))]
    fn toggle_auto_check_updates(&mut self, cx: &mut Context<Self>) {
        self.settings.auto_check_updates = !self.settings.auto_check_updates;
        save_settings(&self.settings);
        cx.notify();
    }

    #[cfg(not(feature = "offline"))]
    fn open_update_fallback_page(&mut self, cx: &mut Context<Self>) {
        if let Err(err) = updater::open_fallback_url() {
            self.append_log(LogCategory::Error, err, cx);
        }
    }

    #[cfg(not(feature = "offline"))]
    fn start_update_check(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.update_busy {
            return;
        }
        self.update_busy = true;
        if manual {
            self.update_state = UpdateUiState::Checking;
            cx.notify();
        }

        let (tx, rx) = async_channel::bounded::<Result<CheckOutcome, String>>(1);
        let spawn_res = std::thread::Builder::new()
            .name("wirebench-updater-check".into())
            .spawn(move || {
                let res = updater::check_latest_release();
                let _ = tx.send_blocking(res);
            });
        if let Err(err) = spawn_res {
            self.update_busy = false;
            if manual {
                self.update_state =
                    UpdateUiState::Error(format!("Failed to start update check thread: {err}"));
                cx.notify();
            }
            return;
        }

        cx.spawn(async move |this, cx| {
            let result = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err("Update check was interrupted.".into()));
            let _ = this.update(cx, |view, cx| {
                view.update_busy = false;
                match result {
                    Ok(CheckOutcome::UpdateAvailable(info)) => {
                        view.settings.last_update_check_epoch = updater::current_epoch_secs();
                        save_settings(&view.settings);
                        view.update_available = Some(info.clone());
                        if manual || view.update_modal_open {
                            view.update_state = UpdateUiState::Available(info);
                        }
                        cx.notify();
                    }
                    Ok(CheckOutcome::UpToDate) => {
                        view.settings.last_update_check_epoch = updater::current_epoch_secs();
                        save_settings(&view.settings);
                        view.update_available = None;
                        if manual || view.update_modal_open {
                            view.update_state = UpdateUiState::UpToDate;
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        if manual || view.update_modal_open {
                            view.update_state = UpdateUiState::Error(err);
                            cx.notify();
                        }
                    }
                }
            });
        })
        .detach();
    }

    #[cfg(not(feature = "offline"))]
    fn start_self_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.update_busy {
            return;
        }
        let Some(info) = self.update_available.clone() else {
            return;
        };
        if !info.can_self_update() {
            self.update_state = UpdateUiState::Error(
                "This release does not include the auto-update binary or SHA256SUMS.txt. Please download it manually from the releases page."
                    .into(),
            );
            cx.notify();
            return;
        }

        self.update_busy = true;
        self.update_state = UpdateUiState::Downloading {
            downloaded: 0,
            total: info.asset_size,
        };
        cx.notify();

        let (tx, rx) = async_channel::unbounded::<UpdateProgress>();
        let spawn_res = std::thread::Builder::new()
            .name("wirebench-updater-dl".into())
            .spawn(move || {
                let tx_prog = tx.clone();
                match updater::download_and_verify_update(&info, |p| {
                    let _ = tx_prog.send_blocking(p);
                }) {
                    Ok(verified) => {
                        let _ = tx.send_blocking(UpdateProgress::Ready(verified));
                    }
                    Err(err) => {
                        let _ = tx.send_blocking(UpdateProgress::Failed(err));
                    }
                }
            });
        if let Err(err) = spawn_res {
            self.update_busy = false;
            self.update_state =
                UpdateUiState::Error(format!("Failed to start update thread: {err}"));
            cx.notify();
            return;
        }

        cx.spawn_in(window, async move |this, cx| {
            let mut finished = false;
            while let Ok(progress) = rx.recv().await {
                match progress {
                    UpdateProgress::Downloading { downloaded, total } => {
                        let _ = this.update(cx, |view, cx| {
                            view.update_state = UpdateUiState::Downloading { downloaded, total };
                            cx.notify();
                        });
                    }
                    UpdateProgress::Verifying => {
                        let _ = this.update(cx, |view, cx| {
                            view.update_state = UpdateUiState::Verifying;
                            cx.notify();
                        });
                    }
                    UpdateProgress::Failed(err) => {
                        finished = true;
                        let _ = this.update(cx, |view, cx| {
                            view.update_busy = false;
                            view.update_state = UpdateUiState::Error(err);
                            cx.notify();
                        });
                        break;
                    }
                    UpdateProgress::Ready(verified) => {
                        finished = true;
                        let _ = this.update_in(cx, |view, window, cx| {
                            view.update_state = UpdateUiState::Installing;
                            let bounds = crate::capture_window_bounds(window);
                            view.shutdown_and_save(bounds);
                            if let Err(err) = updater::swap_executable(
                                &verified.exe_path,
                                &verified.part_path,
                                &verified.old_path,
                            ) {
                                view.update_busy = false;
                                view.update_state = UpdateUiState::Error(err);
                                cx.notify();
                                return;
                            }
                            if let Err(err) = updater::launch_updated_executable(&verified.exe_path)
                            {
                                view.update_busy = false;
                                view.update_state = UpdateUiState::Error(err);
                                cx.notify();
                                return;
                            }
                            cx.quit();
                        });
                        break;
                    }
                }
            }
            if !finished {
                let _ = this.update(cx, |view, cx| {
                    view.update_busy = false;
                    view.update_state = UpdateUiState::Error(
                        "The update was interrupted unexpectedly. Please download it manually from the releases page."
                            .into(),
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn spawn_event_pump(
        rx: Receiver<TransportEvent>,
        conn_gen: u64,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Ok(evt) = rx.recv().await {
                let mut batch = vec![evt];
                while let Ok(more) = rx.try_recv() {
                    batch.push(more);
                    if batch.len() >= 64 {
                        break;
                    }
                }
                let ok = this.update(cx, |view, cx| {
                    if view.connection_gen != conn_gen {
                        return;
                    }
                    for event in batch {
                        view.handle_transport_event(event, cx);
                        if view.connection_gen != conn_gen {
                            break;
                        }
                    }
                    view.scroll_log_to_bottom_if_auto();
                    cx.notify();
                });
                if ok.is_err() {
                    break;
                }
            }
        })
    }

    fn close_active_connection(&mut self) {
        self.connection_gen = self.connection_gen.wrapping_add(1);
        self.is_connecting = false;
        self.visa_busy = false;
        self.poll_ctrl.stop();
        self.poll_commands.clear();
        self.poll_cmd_index = 0;
        self.poll_task = None;
        self.sequence_task = None;
        self.demo_task = None;
        self.active_macro_repeat_id = None;
        self.macro_repeat_gen = self.macro_repeat_gen.wrapping_add(1);
        self.macro_repeat_task = None;
        self.trigger_engine.finalize_pending_post();
        self.flush_generation = self.flush_generation.wrapping_add(1);
        self.flush_task = None;
        // Drop the receiver task BEFORE closing Serial/TCP so any blocked send_blocking
        // in the reader thread unblocks immediately instead of deadlocking join().
        self.pump_task = None;
        let prev = std::mem::replace(&mut self.connection, ActiveConnection::None);
        if let ActiveConnection::Visa { session, .. } = prev {
            // Drop VISA session off the UI thread so viClose cannot stall rendering.
            let _ = std::thread::Builder::new()
                .name("visa-close".into())
                .spawn(move || {
                    if let Ok(mut guard) = session.lock() {
                        guard.take();
                    }
                });
        }
    }

    pub fn shutdown_and_save(&mut self, bounds: StoredWindowBounds) {
        if self.settings.view_mode != ViewMode::Hex
            && self.csv_logger.is_some()
            && let Some(frame) = self.frame_assembler.flush_pending(self.settings.rx_delimiter)
        {
            let decoded = self.settings.encoding.decode(&frame.payload);
            self.ingest_numeric_text_without_ui(&decoded, None);
        }
        self.close_active_connection();
        if let Some(mut logger) = self.csv_logger.take() {
            let _ = logger.finish();
        }
        if bounds.width >= MIN_WINDOW_WIDTH * 0.5 && bounds.height >= MIN_WINDOW_HEIGHT * 0.5 {
            self.settings.window_bounds = Some(bounds);
        }
        save_settings(&self.settings);
    }

    fn is_connected(&self) -> bool {
        !matches!(self.connection, ActiveConnection::None)
    }

    fn is_session_locked(&self) -> bool {
        self.is_connected() || self.is_connecting
    }

    fn connection_label(&self) -> String {
        if self.is_connecting {
            return self.t("top.connecting").into();
        }
        match &self.connection {
            ActiveConnection::None => self.t("top.disconnected").into(),
            ActiveConnection::Demo => self.t("top.demo_connected").into(),
            ActiveConnection::Serial(_) => format!(
                "{} @ {}",
                self.settings.serial_port, self.settings.serial_baud_rate
            ),
            ActiveConnection::Tcp(conn) => conn.endpoint().to_string(),
            ActiveConnection::Visa { resource, .. } => resource.clone(),
        }
    }

    fn handle_transport_event(&mut self, event: TransportEvent, cx: &mut Context<Self>) {
        match event {
            TransportEvent::Data(bytes) => {
                self.rx_bytes = self.rx_bytes.saturating_add(bytes.len() as u64);
                self.process_received_bytes(&bytes, cx);
            }
            TransportEvent::Error(msg) => {
                self.push_log_no_notify(LogCategory::Error, msg);
                if self.poll_ctrl.on_transport_error() {
                    self.poll_task = None;
                    self.push_log_no_notify(
                        LogCategory::System,
                        "Auto-Query polling stopped due to transport error.",
                    );
                }
            }
            TransportEvent::Disconnected(msg) => {
                self.flush_pending_frame(cx);
                let was_polling = self.poll_ctrl.is_active();
                self.stop_csv_recording_no_notify();
                self.close_active_connection();
                self.visa_idn_name = None;
                self.sync_input_disabled_states(cx);
                if was_polling {
                    self.push_log_no_notify(
                        LogCategory::System,
                        "Auto-Query polling stopped (disconnected).",
                    );
                }
                self.push_log_no_notify(LogCategory::System, msg);
            }
        }
    }

    fn process_received_bytes(&mut self, bytes: &[u8], cx: &mut Context<Self>) {
        if self.settings.view_mode == ViewMode::Hex {
            self.push_log_no_notify(LogCategory::Receive, to_hex(bytes));
            return;
        }

        let mode = self.settings.rx_delimiter;
        let frames = self.frame_assembler.append(bytes, mode);
        if self.frame_assembler.was_trimmed {
            self.frame_assembler.was_trimmed = false;
            self.push_log_no_notify(
                LogCategory::Error,
                "RX frame buffer exceeded 256 KiB; oldest bytes were trimmed.",
            );
        }
        for frame in frames {
            self.emit_received_frame(&frame.payload, frame.delimiter_tag, cx);
        }

        if self.frame_assembler.has_pending() && mode == ReceiveDelimiterMode::Auto {
            self.schedule_auto_frame_flush(cx);
        }
    }

    fn schedule_auto_frame_flush(&mut self, cx: &mut Context<Self>) {
        self.flush_generation = self.flush_generation.wrapping_add(1);
        let flush_gen = self.flush_generation;
        self.flush_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.flush_generation == flush_gen {
                    view.flush_task = None;
                    view.flush_pending_frame(cx);
                }
            });
        }));
    }

    fn flush_pending_frame(&mut self, cx: &mut Context<Self>) {
        self.flush_generation = self.flush_generation.wrapping_add(1);
        self.flush_task = None;
        if let Some(frame) = self.frame_assembler.flush_pending(self.settings.rx_delimiter) {
            self.emit_received_frame(&frame.payload, frame.delimiter_tag, cx);
            self.scroll_log_to_bottom_if_auto();
            cx.notify();
        }
    }

    fn ingest_numeric_text_without_ui(&mut self, decoded: &str, log_seq: Option<u64>) {
        for raw_line in decoded.split(['\r', '\n']) {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if self.csv_header_tracker.try_consume_header(trimmed) {
                continue;
            }
            let pairs = if let Some(row) = self.csv_header_tracker.parse_csv_row(trimmed) {
                row.pairs
            } else if let Some(parsed) = parse_telemetry_line(trimmed) {
                parsed.pairs
            } else {
                continue;
            };
            if pairs.is_empty() {
                continue;
            }
            self.plot_store.push_pairs_with_log_seq(&pairs, log_seq);
            if let Some(logger) = self.csv_logger.as_mut()
                && let Err(err) = logger.write_sample(&pairs)
            {
                let mut failed = self.csv_logger.take();
                if let Some(l) = failed.as_mut() {
                    let _ = l.finish();
                }
                self.push_log_no_notify(
                    LogCategory::Error,
                    format!("CSV recording stopped: {err}"),
                );
            }
        }
    }

    fn ingest_telemetry_and_trigger(
        &mut self,
        decoded: &str,
        log_seq: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        let snap_dir = default_snapshots_dir();
        for raw_line in decoded.split(['\r', '\n']) {
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if self.csv_header_tracker.try_consume_header(trimmed) {
                self.detected_format = Some(DetectedFormat::Csv);
                continue;
            }
            let (fmt_opt, pairs) =
                if let Some(row) = self.csv_header_tracker.parse_csv_row(trimmed) {
                    (Some(DetectedFormat::Csv), row.pairs)
                } else if let Some(parsed) = parse_telemetry_line(trimmed) {
                    (Some(parsed.format), parsed.pairs)
                } else {
                    (None, Vec::new())
                };

            let elapsed_s = self.plot_store.elapsed_since_start();

            if !pairs.is_empty() {
                if let Some(fmt) = fmt_opt {
                    self.detected_format = Some(fmt);
                }
                self.plot_store
                    .push_pairs_at_with_log_seq(elapsed_s, &pairs, log_seq);

                // Auto-open Split waveform plot on the very first telemetry sample ("繋いだ瞬間にもうグラフが出る")
                if self.pane_mode == DisplayPaneMode::Log && !self.user_chose_log_only {
                    self.pane_mode = DisplayPaneMode::Split;
                }

                if let Some(logger) = self.csv_logger.as_mut()
                    && let Err(err) = logger.write_sample(&pairs)
                {
                    let mut failed = self.csv_logger.take();
                    if let Some(l) = failed.as_mut() {
                        let _ = l.finish();
                    }
                    self.push_log_no_notify(
                        LogCategory::Error,
                        format!("CSV recording stopped: {err}"),
                    );
                }
            }

            // Record into ±5s ring buffer and evaluate protocol trigger
            match self.trigger_engine.record_and_check(
                elapsed_s,
                trimmed,
                &pairs,
                &self.settings.trigger,
                &snap_dir,
            ) {
                Ok(Some(snap)) => {
                    if self.settings.trigger.auto_pause {
                        self.plot_store.set_paused(true);
                    }
                    self.plot_trigger_marker = Some((snap.fired_at_s, snap.reason.clone()));
                    let csv_name = snap
                        .csv_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| snap.csv_path.display().to_string());
                    let toast_msg = match self.settings.language {
                        Language::Ja => format!(
                            "トリガー発火 ({}) — 波形を一時停止し {} を保存しました",
                            snap.reason, csv_name
                        ),
                        Language::En => format!(
                            "Trigger fired ({}) — Paused & saved {} + .log",
                            snap.reason, csv_name
                        ),
                    };
                    let log_name = snap
                        .log_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| snap.log_path.display().to_string());
                    self.push_log_no_notify(
                        LogCategory::System,
                        format!(
                            "TRIGGER FIRED ({}) -> {} + {}",
                            snap.reason, csv_name, log_name
                        ),
                    );
                    self.show_toast(ToastKind::Warning, toast_msg, cx);
                }
                Ok(None) => {}
                Err(err) => {
                    self.push_log_no_notify(
                        LogCategory::Error,
                        format!("Trigger snapshot failed: {err}"),
                    );
                }
            }
        }
    }

    fn emit_received_frame(&mut self, payload: &[u8], tag: &str, cx: &mut Context<Self>) {
        self.has_received_any_data = true;
        let decoded = self.settings.encoding.decode(payload);
        let mut text = sanitize_single_line_log(&decoded, self.settings.show_delimiter_tags);
        if self.settings.show_delimiter_tags && !tag.is_empty() {
            text.push_str(tag);
        }
        let (seq, _) = self.logs.push_with_seq(LogEntry::new(LogCategory::Receive, text));
        self.ingest_telemetry_and_trigger(&decoded, Some(seq), cx);
    }

    fn push_log_no_notify(&mut self, category: LogCategory, message: impl Into<String>) -> bool {
        self.logs.push(LogEntry::new(category, message))
    }

    fn scroll_log_to_bottom_if_auto(&self) {
        let len = self.logs.visible_len();
        if self.settings.auto_scroll && len > 0 {
            self.log_scroll
                .scroll_to_item(len - 1, ScrollStrategy::Bottom);
        }
    }

    fn append_log(&mut self, category: LogCategory, message: impl Into<String>, cx: &mut Context<Self>) {
        if self.push_log_no_notify(category, message) {
            self.scroll_log_to_bottom_if_auto();
        }
        cx.notify();
    }

    fn rebuild_visible_logs(&mut self, cx: &mut Context<Self>) {
        self.logs.rebuild_visible();
        self.scroll_log_to_bottom_if_auto();
        cx.notify();
    }

    fn sync_input_disabled_states(&self, cx: &mut Context<Self>) {
        let locked = self.is_session_locked();
        self.tcp_host_input
            .update(cx, |inp, cx| inp.set_disabled(locked, cx));
        self.tcp_port_input
            .update(cx, |inp, cx| inp.set_disabled(locked, cx));
        self.visa_resource_input
            .update(cx, |inp, cx| inp.set_disabled(locked, cx));
    }

    fn set_mode(&mut self, mode: CommMode, cx: &mut Context<Self>) {
        if self.is_session_locked() || self.settings.mode == mode {
            return;
        }
        self.active_dropdown = None;
        self.flush_generation = self.flush_generation.wrapping_add(1);
        self.flush_task = None;
        self.frame_assembler.clear();
        self.settings.mode = mode;
        save_settings(&self.settings);
        if mode == CommMode::Serial && self.serial_ports.is_empty() {
            self.refresh_serial_ports(cx);
        } else if mode == CommMode::Visa && self.visa_resources.is_empty() {
            self.refresh_visa_resources(cx);
        }
        cx.notify();
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.settings.theme = self.settings.theme.toggle();
        self.theme = self.settings.theme.to_theme();
        let theme = self.theme;
        self.tcp_host_input.update(cx, |i, cx| i.set_theme(theme, cx));
        self.tcp_port_input.update(cx, |i, cx| i.set_theme(theme, cx));
        self.visa_resource_input
            .update(cx, |i, cx| i.set_theme(theme, cx));
        self.search_input.update(cx, |i, cx| i.set_theme(theme, cx));
        self.composer_input.update(cx, |i, cx| i.set_theme(theme, cx));
        self.profile_name_input
            .update(cx, |i, cx| i.set_theme(theme, cx));
        self.preset_label_input
            .update(cx, |i, cx| i.set_theme(theme, cx));
        self.preset_cmd_input
            .update(cx, |i, cx| i.set_theme(theme, cx));
        self.trigger_channel_input
            .update(cx, |i, cx| i.set_theme(theme, cx));
        self.trigger_threshold_input
            .update(cx, |i, cx| i.set_theme(theme, cx));
        self.trigger_pattern_input
            .update(cx, |i, cx| i.set_theme(theme, cx));
        self.macro_name_input
            .update(cx, |i, cx| i.set_theme(theme, cx));
        self.macro_payload_input
            .update(cx, |i, cx| i.set_theme(theme, cx));
        self.palette.set_theme(theme, cx);
        save_settings(&self.settings);
        cx.notify();
    }

    fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;
        save_settings(&self.settings);
        cx.notify();
    }

    fn clear_logs(&mut self, cx: &mut Context<Self>) {
        self.logs.clear();
        self.selected_log_seq = None;
        self.flush_generation = self.flush_generation.wrapping_add(1);
        self.flush_task = None;
        self.frame_assembler.clear();
        cx.notify();
    }

    fn jump_to_log_seq(&mut self, seq: u64, cx: &mut Context<Self>) {
        self.selected_log_seq = Some(seq);
        if let Some(row) = self.logs.visible_row_for_seq(seq) {
            self.settings.auto_scroll = false;
            self.log_scroll.scroll_to_item(row, ScrollStrategy::Center);
        }
        cx.notify();
    }

    fn apply_profile(&mut self, profile: &ConnectionProfile, cx: &mut Context<Self>) {
        if self.is_session_locked() {
            self.append_log(
                LogCategory::Error,
                "Disconnect before switching profiles.",
                cx,
            );
            return;
        }
        let prev_visa_mock = self.settings.visa_use_mock;
        let prev_view_mode = self.settings.view_mode;
        self.flush_generation = self.flush_generation.wrapping_add(1);
        self.flush_task = None;
        self.frame_assembler.clear();
        profile.apply_to_settings(&mut self.settings);
        let tcp_host = self.settings.tcp_host.clone();
        let tcp_port = self.settings.tcp_port.to_string();
        let visa_res = self.settings.visa_resource.clone();
        self.tcp_host_input.update(cx, |i, cx| i.set_text(tcp_host, cx));
        self.tcp_port_input.update(cx, |i, cx| i.set_text(tcp_port, cx));
        self.visa_resource_input.update(cx, |i, cx| i.set_text(visa_res, cx));
        if self.settings.view_mode != prev_view_mode {
            let placeholder = if self.settings.view_mode == ViewMode::Hex {
                "Hex bytes e.g. 02 41 03 0xFF (Enter to send)"
            } else {
                "Command or [STX]DATA[ETX] (Enter to send, Up/Down for history)"
            };
            self.composer_input
                .update(cx, |i, cx| i.set_placeholder(placeholder, cx));
        }
        if self.settings.visa_use_mock != prev_visa_mock {
            self.reload_visa_backend(cx);
        } else if self.settings.mode == CommMode::Visa && self.visa_resources.is_empty() {
            self.refresh_visa_resources(cx);
        }
        if self.settings.mode == CommMode::Serial && self.serial_ports.is_empty() {
            self.refresh_serial_ports(cx);
        }
        save_settings(&self.settings);
        self.active_dropdown = None;
        self.append_log(
            LogCategory::System,
            format!("Profile loaded: '{}' ({})", profile.name, profile.mode.label()),
            cx,
        );
    }

    fn save_current_as_profile(&mut self, cx: &mut Context<Self>) {
        let name = self.profile_name_input.read(cx).text().trim().to_string();
        if name.is_empty() {
            return;
        }
        let profile = ConnectionProfile::from_settings(name.clone(), &self.settings);
        if let Some(existing) = self.settings.profiles.iter_mut().find(|p| p.name == name) {
            *existing = profile;
        } else {
            self.settings.profiles.push(profile);
        }
        self.settings.active_profile = Some(name.clone());
        self.profile_name_input.update(cx, |i, cx| i.clear(cx));
        save_settings(&self.settings);
        self.append_log(LogCategory::System, format!("Profile saved: '{name}'"), cx);
    }

    fn delete_profile(&mut self, name: &str, cx: &mut Context<Self>) {
        self.settings.profiles.retain(|p| p.name != name);
        if self.settings.active_profile.as_deref() == Some(name) {
            self.settings.active_profile = None;
        }
        save_settings(&self.settings);
        cx.notify();
    }

    fn add_custom_preset(&mut self, cx: &mut Context<Self>) {
        let cmd = self.preset_cmd_input.read(cx).text().trim().to_string();
        if cmd.is_empty() {
            return;
        }
        let raw_label = self.preset_label_input.read(cx).text().trim().to_string();
        let label = if raw_label.is_empty() {
            truncate_chars(&cmd, 14)
        } else {
            raw_label
        };
        let mode = self.settings.mode;
        let list = self
            .settings
            .custom_presets
            .get_or_insert_with(|| default_presets_for_mode(mode));
        list.push(CommandPreset { label, command: cmd });
        self.preset_label_input.update(cx, |i, cx| i.clear(cx));
        self.preset_cmd_input.update(cx, |i, cx| i.clear(cx));
        save_settings(&self.settings);
        cx.notify();
    }

    fn delete_custom_preset(&mut self, idx: usize, cx: &mut Context<Self>) {
        let mode = self.settings.mode;
        let list = self
            .settings
            .custom_presets
            .get_or_insert_with(|| default_presets_for_mode(mode));
        if idx < list.len() {
            list.remove(idx);
            save_settings(&self.settings);
            cx.notify();
        }
    }

    fn reset_presets_to_default(&mut self, cx: &mut Context<Self>) {
        self.settings.custom_presets = None;
        save_settings(&self.settings);
        cx.notify();
    }

    // Global action handlers
    fn on_toggle_sidebar(&mut self, _: &ToggleSidebar, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_sidebar(cx);
    }

    fn on_focus_search(&mut self, _: &FocusSearch, window: &mut Window, cx: &mut Context<Self>) {
        if self.pane_mode == DisplayPaneMode::Plot {
            self.set_pane_mode(DisplayPaneMode::Split, cx);
        }
        let handle = self.search_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
    }

    fn on_clear_logs(&mut self, _: &ClearLogs, _: &mut Window, cx: &mut Context<Self>) {
        self.clear_logs(cx);
    }

    fn on_save_logs(&mut self, _: &SaveLogs, _: &mut Window, cx: &mut Context<Self>) {
        self.save_logs_dialog(cx);
    }

    fn on_pane_log(&mut self, _: &PaneLog, _: &mut Window, cx: &mut Context<Self>) {
        self.set_pane_mode(DisplayPaneMode::Log, cx);
    }

    fn on_pane_plot(&mut self, _: &PanePlot, _: &mut Window, cx: &mut Context<Self>) {
        self.set_pane_mode(DisplayPaneMode::Plot, cx);
    }

    fn on_pane_split(&mut self, _: &PaneSplit, _: &mut Window, cx: &mut Context<Self>) {
        self.set_pane_mode(DisplayPaneMode::Split, cx);
    }

    fn on_toggle_connect(&mut self, _: &ToggleConnect, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_connect(cx);
    }

    fn on_toggle_plot_pause(&mut self, _: &TogglePlotPause, _: &mut Window, cx: &mut Context<Self>) {
        if self.pane_mode != DisplayPaneMode::Log {
            self.plot_store.toggle_paused();
            cx.notify();
        }
    }

    fn on_toggle_command_palette(
        &mut self,
        _: &ToggleCommandPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_command_palette(window, cx);
    }

    fn on_import_file(&mut self, _: &ImportFile, _: &mut Window, cx: &mut Context<Self>) {
        self.open_import_file_dialog(cx);
    }

    fn on_toggle_demo_stream(
        &mut self,
        _: &ToggleDemoStream,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_demo_stream(cx);
    }

    fn on_toggle_trigger(&mut self, _: &ToggleTrigger, _: &mut Window, cx: &mut Context<Self>) {
        self.toggle_trigger_enabled(cx);
    }

    fn on_toggle_macro_shelf(
        &mut self,
        _: &ToggleMacroShelf,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_macro_shelf(cx);
    }

    fn on_dismiss_overlay(&mut self, _: &DismissOverlay, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.open {
            self.close_command_palette(window, cx);
        } else {
            #[cfg(not(feature = "offline"))]
            if self.update_modal_open {
                self.close_update_modal(window, cx);
                return;
            }
            if self.active_dropdown.is_some() {
                self.active_dropdown = None;
                cx.notify();
            } else if self.plot_cursor_a_t.is_some() || self.plot_cursor_b_t.is_some() {
                self.plot_cursor_a_t = None;
                self.plot_cursor_b_t = None;
                cx.notify();
            } else if self.selected_log_seq.is_some() {
                self.selected_log_seq = None;
                cx.notify();
            }
        }
    }

    fn set_view_mode(&mut self, mode: ViewMode, cx: &mut Context<Self>) {
        if self.settings.view_mode == mode {
            return;
        }
        self.flush_pending_frame(cx);
        self.settings.view_mode = mode;
        let lang = self.settings.language;
        let placeholder = if mode == ViewMode::Hex {
            tr(lang, "composer.ph_hex")
        } else {
            tr(lang, "composer.ph_text")
        };
        self.composer_input
            .update(cx, |i, cx| i.set_placeholder(placeholder, cx));
        save_settings(&self.settings);
        cx.notify();
    }

    fn refresh_serial_ports(&mut self, cx: &mut Context<Self>) {
        let (tx, rx) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("serial-discover".into())
            .spawn(move || {
                let _ = tx.send_blocking(list_serial_ports());
            });

        cx.spawn(async move |this, cx| {
            if let Ok(ports) = rx.recv().await {
                let _ = this.update(cx, |view, cx| {
                    view.serial_ports = ports;
                    if (view.settings.serial_port.is_empty()
                        || !view
                            .serial_ports
                            .iter()
                            .any(|p| p.port_name == view.settings.serial_port))
                        && let Some(first) = view.serial_ports.first()
                    {
                        view.settings.serial_port = first.port_name.clone();
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn reload_visa_backend(&mut self, cx: &mut Context<Self>) {
        if self.is_session_locked() {
            return;
        }
        self.visa_backend_gen = self.visa_backend_gen.wrapping_add(1);
        self.visa_busy = false;
        let use_mock = self.settings.visa_use_mock;
        let custom_path = self.settings.visa_dll_path.clone();
        self.visa_backend = Arc::from(create_visa_backend(use_mock, &custom_path));
        self.visa_status = self.visa_backend.status();
        self.visa_resources.clear();
        self.visa_idn_name = None;
        save_settings(&self.settings);
        self.append_log(
            LogCategory::System,
            format!("VISA backend updated — {}", self.visa_status.detail_text()),
            cx,
        );
        self.refresh_visa_resources(cx);
        cx.notify();
    }

    fn refresh_visa_resources(&mut self, cx: &mut Context<Self>) {
        if self.visa_busy || self.is_session_locked() {
            return;
        }
        let backend = Arc::clone(&self.visa_backend);
        if !backend.status().is_available() {
            self.visa_resources.clear();
            cx.notify();
            return;
        }

        let scan_gen = self.visa_backend_gen;
        self.visa_busy = true;
        cx.notify();

        let (tx, rx) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("visa-discover".into())
            .spawn(move || {
                let _ = tx.send_blocking(backend.find_resources());
            });

        cx.spawn(async move |this, cx| {
            let res = rx.recv().await;
            let _ = this.update(cx, |view, cx| {
                if view.visa_backend_gen != scan_gen {
                    return;
                }
                view.visa_busy = false;
                match res {
                    Ok(Ok(list)) => {
                        let count = list.len();
                        view.visa_resources = list;
                        if view.settings.visa_resource.is_empty()
                            && let Some(first) = view.visa_resources.first()
                        {
                            view.settings.visa_resource = first.clone();
                            let first_clone = first.clone();
                            view.visa_resource_input
                                .update(cx, |inp, cx| inp.set_text(first_clone, cx));
                        }
                        view.append_log(
                            LogCategory::System,
                            format!("VISA scan complete: {count} resource(s) found."),
                            cx,
                        );
                    }
                    Ok(Err(err)) => {
                        view.append_log(LogCategory::Error, err.to_string(), cx);
                    }
                    Err(_) => {
                        view.append_log(
                            LogCategory::Error,
                            "VISA discovery worker terminated unexpectedly.",
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn browse_visa_dll(&mut self, cx: &mut Context<Self>) {
        if self.is_dialog_open || self.is_session_locked() {
            return;
        }
        self.active_dropdown = None;
        self.is_dialog_open = true;
        cx.notify();

        let mut dialog = rfd::AsyncFileDialog::new()
            .set_title("Select VISA DLL (visa64.dll)")
            .add_filter("VISA Dynamic Library", &["dll"]);
        if let Some(hwnd) = self.main_hwnd.as_ref() {
            dialog = dialog.set_parent(hwnd);
        }

        cx.spawn(async move |this, cx| {
            let picked = dialog.pick_file().await.map(|h| h.path().to_path_buf());
            let _ = this.update(cx, |view, cx| {
                view.is_dialog_open = false;
                if let Some(path) = picked
                    && !view.is_session_locked()
                {
                    view.settings.visa_dll_path = path.to_string_lossy().into_owned();
                    view.settings.visa_use_mock = false;
                    view.reload_visa_backend(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_logs_dialog(&mut self, cx: &mut Context<Self>) {
        if self.is_dialog_open {
            return;
        }
        self.active_dropdown = None;
        self.is_dialog_open = true;
        cx.notify();

        let snapshot = self.logs.visible_lines_text();

        let default_name = format!(
            "wirebench_{}.log",
            chrono::Local::now().format("%Y%m%d_%H%M%S")
        );
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_title("Save Communication Log")
            .set_file_name(default_name)
            .add_filter("Log / Text", &["log", "txt"]);
        if let Some(hwnd) = self.main_hwnd.as_ref() {
            dialog = dialog.set_parent(hwnd);
        }

        cx.spawn(async move |this, cx| {
            let picked = dialog.save_file().await.map(|h| h.path().to_path_buf());
            let write_result = picked.map(|path| {
                let res = std::fs::write(&path, snapshot.as_bytes())
                    .map_err(|e| format!("Failed to save log: {e}"));
                (path, res)
            });

            let _ = this.update(cx, |view, cx| {
                view.is_dialog_open = false;
                if let Some((path, res)) = write_result {
                    match res {
                        Ok(()) => view.append_log(
                            LogCategory::System,
                            format!("Saved log to {}", path.display()),
                            cx,
                        ),
                        Err(err) => view.append_log(LogCategory::Error, err, cx),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn set_pane_mode(&mut self, mode: DisplayPaneMode, cx: &mut Context<Self>) {
        if self.pane_mode == mode {
            return;
        }
        self.user_chose_log_only = mode == DisplayPaneMode::Log;
        self.pane_mode = mode;
        if mode != DisplayPaneMode::Plot {
            self.scroll_log_to_bottom_if_auto();
        }
        cx.notify();
    }

    fn stop_csv_recording_no_notify(&mut self) {
        if let Some(mut logger) = self.csv_logger.take() {
            let path_disp = logger.path().display().to_string();
            match logger.finish() {
                Ok(rows) => self.push_log_no_notify(
                    LogCategory::System,
                    format!("CSV recording saved ({rows} rows) to {path_disp}"),
                ),
                Err(err) => self.push_log_no_notify(LogCategory::Error, err),
            };
        }
    }

    fn stop_csv_recording(&mut self, cx: &mut Context<Self>) {
        if self.csv_logger.is_some() {
            self.stop_csv_recording_no_notify();
            self.scroll_log_to_bottom_if_auto();
            cx.notify();
        }
    }

    fn toggle_csv_recording(&mut self, cx: &mut Context<Self>) {
        if self.csv_logger.is_some() {
            self.stop_csv_recording(cx);
            return;
        }
        if self.is_dialog_open {
            return;
        }
        self.active_dropdown = None;
        self.is_dialog_open = true;
        cx.notify();

        let default_name = format!(
            "wirebench_plot_{}.csv",
            chrono::Local::now().format("%Y%m%d_%H%M%S")
        );
        let mut dialog = rfd::AsyncFileDialog::new()
            .set_title("Record Waveform CSV")
            .set_file_name(default_name)
            .add_filter("CSV File", &["csv"]);
        if let Some(hwnd) = self.main_hwnd.as_ref() {
            dialog = dialog.set_parent(hwnd);
        }

        cx.spawn(async move |this, cx| {
            let picked = dialog.save_file().await.map(|h| h.path().to_path_buf());
            let _ = this.update(cx, |view, cx| {
                view.is_dialog_open = false;
                if let Some(path) = picked {
                    let initial_cols = view.plot_store.channel_names();
                    match CsvLogger::start(path.clone(), initial_cols) {
                        Ok(logger) => {
                            view.csv_logger = Some(logger);
                            view.append_log(
                                LogCategory::System,
                                format!("CSV recording started: {}", path.display()),
                                cx,
                            );
                        }
                        Err(err) => {
                            view.append_log(LogCategory::Error, err, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_polling(&mut self, cx: &mut Context<Self>) {
        if self.poll_ctrl.is_active() {
            self.stop_polling(Some("Auto-Query polling stopped."), cx);
        } else {
            self.start_polling(cx);
        }
    }

    fn start_polling(&mut self, cx: &mut Context<Self>) {
        if !self.is_connected() {
            self.append_log(
                LogCategory::Error,
                "Connect first before starting Auto-Query polling.",
                cx,
            );
            return;
        }
        let raw = self.composer_input.read(cx).text().trim().to_string();
        let commands: Vec<String> = parse_command_sequence(&raw)
            .into_iter()
            .filter_map(|step| match step {
                SequenceStep::Send(s) => Some(s),
                SequenceStep::WaitMs(_) => None,
            })
            .collect();
        if commands.is_empty() {
            self.append_log(
                LogCategory::Error,
                "Enter command(s) in the composer (use ';;' for round-robin, e.g. MEAS:VOLT:DC? ;; MEAS:CURR:DC?) before starting Poll.",
                cx,
            );
            return;
        }
        let Some(tick_gen) = self.poll_ctrl.start(true) else {
            return;
        };
        self.poll_commands = commands;
        self.poll_cmd_index = 0;
        let interval_ms = self.settings.poll_interval_ms.max(50);
        let summary = self.poll_commands.join(" ;; ");
        self.append_log(
            LogCategory::System,
            format!(
                "Auto-Query polling started: '{summary}' every {}.",
                format_poll_interval(interval_ms)
            ),
            cx,
        );

        self.poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                let next_delay = this.update(cx, |view, cx| -> Option<u64> {
                    let in_flight = matches!(view.connection, ActiveConnection::Visa { .. })
                        && view.visa_busy;
                    match view
                        .poll_ctrl
                        .evaluate_tick(tick_gen, view.is_connected(), in_flight)
                    {
                        PollTickAction::Stop => {
                            if !view.poll_ctrl.is_active() {
                                view.poll_task = None;
                            }
                            cx.notify();
                            None
                        }
                        PollTickAction::SkipInFlight => Some(view.settings.poll_interval_ms.max(50)),
                        PollTickAction::Send => {
                            if view.poll_commands.is_empty() {
                                view.stop_polling(
                                    Some("Auto-Query polling stopped (no commands)."),
                                    cx,
                                );
                                return None;
                            }
                            let idx = view.poll_cmd_index % view.poll_commands.len();
                            let cur_cmd = view.poll_commands[idx].clone();
                            view.poll_cmd_index = idx.wrapping_add(1);
                            if !view.send_payload_string(&cur_cmd, false, false, cx) {
                                view.stop_polling(
                                    Some("Auto-Query polling stopped due to send error."),
                                    cx,
                                );
                                return None;
                            }
                            Some(view.settings.poll_interval_ms.max(50))
                        }
                    }
                });

                match next_delay {
                    Ok(Some(ms)) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(ms))
                            .await;
                    }
                    _ => break,
                }
            }
        }));
        cx.notify();
    }

    fn stop_polling(&mut self, reason: Option<&str>, cx: &mut Context<Self>) {
        let was_active = self.poll_ctrl.stop();
        self.poll_commands.clear();
        self.poll_cmd_index = 0;
        self.poll_task = None;
        if was_active {
            if let Some(msg) = reason {
                self.push_log_no_notify(LogCategory::System, msg);
                self.scroll_log_to_bottom_if_auto();
            }
            cx.notify();
        }
    }

    fn stop_polling_on_error(&mut self, cx: &mut Context<Self>) {
        if self.poll_ctrl.on_transport_error() {
            self.poll_commands.clear();
            self.poll_cmd_index = 0;
            self.poll_task = None;
            self.push_log_no_notify(
                LogCategory::System,
                "Auto-Query polling stopped due to query error.",
            );
            self.scroll_log_to_bottom_if_auto();
            cx.notify();
        }
    }

    fn toggle_connect(&mut self, cx: &mut Context<Self>) {
        if self.is_connected() || self.is_connecting {
            self.disconnect(cx);
        } else {
            self.connect(cx);
        }
    }

    fn connect(&mut self, cx: &mut Context<Self>) {
        if self.is_connected()
            || self.is_connecting
            || (self.settings.mode == CommMode::Visa && self.visa_busy)
        {
            return;
        }
        self.active_dropdown = None;
        self.flush_generation = self.flush_generation.wrapping_add(1);
        self.flush_task = None;
        self.frame_assembler.clear();
        self.rx_bytes = 0;
        self.tx_bytes = 0;
        self.visa_idn_name = None;
        self.connection_gen = self.connection_gen.wrapping_add(1);
        let attempt_gen = self.connection_gen;

        match self.settings.mode {
            CommMode::Serial => {
                let cfg = SerialConfig {
                    port_name: self.settings.serial_port.clone(),
                    baud_rate: self.settings.serial_baud_rate,
                    parity: self.settings.serial_parity,
                    data_bits: self.settings.serial_data_bits,
                    stop_bits: self.settings.serial_stop_bits,
                    flow_control: self.settings.serial_flow_control,
                    dtr_enable: self.settings.serial_dtr_enable,
                    rts_enable: self.settings.serial_rts_enable,
                };
                let (tx_evt, rx_evt) = async_channel::bounded(TRANSPORT_CHANNEL_CAP);
                match SerialConnection::open(&cfg, tx_evt) {
                    Ok(conn) => {
                        self.pump_task = Some(Self::spawn_event_pump(rx_evt, attempt_gen, cx));
                        self.connection = ActiveConnection::Serial(conn);
                        self.sync_input_disabled_states(cx);
                        save_settings(&self.settings);
                        self.append_log(
                            LogCategory::System,
                            format!(
                                "Connected Serial {} ({} {}-{}-{}, Flow: {})",
                                cfg.port_name,
                                cfg.baud_rate,
                                cfg.data_bits,
                                cfg.parity.label(),
                                cfg.stop_bits.label(),
                                cfg.flow_control.label()
                            ),
                            cx,
                        );
                    }
                    Err(err) => self.append_log(LogCategory::Error, err, cx),
                }
            }
            CommMode::Tcp => {
                let host = self.tcp_host_input.read(cx).text().trim().to_string();
                let port_str = self.tcp_port_input.read(cx).text().trim().to_string();
                let Some(port) = port_str.parse::<u16>().ok().filter(|&p| p > 0) else {
                    self.append_log(
                        LogCategory::Error,
                        format!("Invalid TCP port: '{port_str}'"),
                        cx,
                    );
                    return;
                };
                self.settings.tcp_host = host.clone();
                self.settings.tcp_port = port;
                self.is_connecting = true;
                self.sync_input_disabled_states(cx);

                let (tx_evt, rx_evt) = async_channel::bounded(TRANSPORT_CHANNEL_CAP);
                let (res_tx, res_rx) = async_channel::bounded(1);
                let _ = std::thread::Builder::new()
                    .name("tcp-connect".into())
                    .spawn(move || {
                        let res = TcpConnection::connect(&host, port, Duration::from_secs(5), tx_evt);
                        let _ = res_tx.send_blocking(res);
                    });

                self.append_log(
                    LogCategory::System,
                    format!(
                        "Connecting TCP {}:{}...",
                        self.settings.tcp_host, self.settings.tcp_port
                    ),
                    cx,
                );
                cx.spawn(async move |this, cx| {
                    let outcome = res_rx.recv().await;
                    let _ = this.update(cx, |view, cx| {
                        if view.connection_gen != attempt_gen {
                            // User cancelled or switched before connect finished; drop rx before conn.
                            drop(rx_evt);
                            drop(outcome);
                            return;
                        }
                        view.is_connecting = false;
                        match outcome {
                            Ok(Ok(conn)) => {
                                let ep = conn.endpoint().to_string();
                                view.pump_task =
                                    Some(Self::spawn_event_pump(rx_evt, attempt_gen, cx));
                                view.connection = ActiveConnection::Tcp(conn);
                                view.sync_input_disabled_states(cx);
                                save_settings(&view.settings);
                                view.append_log(
                                    LogCategory::System,
                                    format!("Connected TCP {ep}"),
                                    cx,
                                );
                            }
                            Ok(Err(err)) => {
                                view.sync_input_disabled_states(cx);
                                view.append_log(LogCategory::Error, err, cx);
                            }
                            Err(_) => {
                                view.sync_input_disabled_states(cx);
                                view.append_log(
                                    LogCategory::Error,
                                    "TCP connect worker failed.",
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            CommMode::Visa => {
                let resource = self
                    .visa_resource_input
                    .read(cx)
                    .text()
                    .trim()
                    .to_string();
                self.settings.visa_resource = resource.clone();
                let timeout_ms = self.settings.visa_timeout_ms;
                let backend = Arc::clone(&self.visa_backend);

                self.is_connecting = true;
                self.visa_busy = true;
                self.sync_input_disabled_states(cx);
                cx.notify();

                let (res_tx, res_rx) = async_channel::bounded(1);
                let _ = std::thread::Builder::new()
                    .name("visa-open".into())
                    .spawn(move || {
                        let _ = res_tx.send_blocking(backend.open(&resource, timeout_ms));
                    });

                cx.spawn(async move |this, cx| {
                    let outcome = res_rx.recv().await;
                    let _ = this.update(cx, |view, cx| {
                        if view.connection_gen != attempt_gen {
                            if let Ok(Ok(session)) = outcome {
                                let _ = std::thread::Builder::new()
                                    .name("visa-close".into())
                                    .spawn(move || drop(session));
                            }
                            return;
                        }
                        view.is_connecting = false;
                        view.visa_busy = false;
                        match outcome {
                            Ok(Ok(session)) => {
                                let rsrc = session.resource().to_string();
                                view.connection = ActiveConnection::Visa {
                                    resource: rsrc.clone(),
                                    session: Arc::new(Mutex::new(Some(session))),
                                };
                                view.sync_input_disabled_states(cx);
                                save_settings(&view.settings);
                                view.append_log(
                                    LogCategory::System,
                                    format!(
                                        "Connected VISA {rsrc} (timeout {} ms; no auto-read on connect)",
                                        view.settings.visa_timeout_ms
                                    ),
                                    cx,
                                );
                            }
                            Ok(Err(err)) => {
                                view.sync_input_disabled_states(cx);
                                view.append_log(LogCategory::Error, err.to_string(), cx);
                            }
                            Err(_) => {
                                view.sync_input_disabled_states(cx);
                                view.append_log(
                                    LogCategory::Error,
                                    "VISA open worker failed.",
                                    cx,
                                );
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
        }
        cx.notify();
    }

    fn disconnect(&mut self, cx: &mut Context<Self>) {
        let was_connecting = self.is_connecting && !self.is_connected();
        let was_polling = self.poll_ctrl.is_active();
        self.flush_pending_frame(cx);
        self.stop_csv_recording_no_notify();
        let label = self.connection_label();
        self.close_active_connection();
        self.visa_idn_name = None;
        self.sync_input_disabled_states(cx);
        if was_polling {
            self.push_log_no_notify(
                LogCategory::System,
                "Auto-Query polling stopped (disconnected).",
            );
        }
        let msg = if was_connecting {
            "Connection attempt cancelled.".to_string()
        } else {
            format!("Disconnected ({label})")
        };
        self.append_log(LogCategory::System, msg, cx);
        cx.notify();
    }

    fn toggle_dtr(&mut self, cx: &mut Context<Self>) {
        self.settings.serial_dtr_enable = !self.settings.serial_dtr_enable;
        if let ActiveConnection::Serial(conn) = &self.connection
            && let Err(e) = conn.set_dtr(self.settings.serial_dtr_enable)
        {
            self.append_log(LogCategory::Error, e, cx);
        }
        save_settings(&self.settings);
        cx.notify();
    }

    fn toggle_rts(&mut self, cx: &mut Context<Self>) {
        if self.settings.serial_flow_control == SerialFlowControl::Hardware {
            return;
        }
        self.settings.serial_rts_enable = !self.settings.serial_rts_enable;
        if let ActiveConnection::Serial(conn) = &self.connection
            && let Err(e) = conn.set_rts(self.settings.serial_rts_enable)
        {
            self.append_log(LogCategory::Error, e, cx);
        }
        save_settings(&self.settings);
        cx.notify();
    }

    fn navigate_history(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.history.is_empty() {
            return;
        }
        let next = (self.history_index as isize + delta)
            .clamp(0, self.history.len() as isize) as usize;
        self.history_index = next;
        let text = if next < self.history.len() {
            self.history[next].clone()
        } else {
            String::new()
        };
        self.composer_input.update(cx, |inp, cx| inp.set_text(text, cx));
    }

    fn push_history(&mut self, cmd: &str) {
        if cmd.is_empty() {
            return;
        }
        if self.history.last().map(String::as_str) != Some(cmd) {
            self.history.push(cmd.to_string());
            if self.history.len() > MAX_HISTORY_ENTRIES {
                self.history.remove(0);
            }
        }
        self.history_index = self.history.len();
    }

    fn send_composer_command(&mut self, cx: &mut Context<Self>) {
        let raw = self.composer_input.read(cx).text().to_string();
        if raw.is_empty() && self.settings.tx_delimiter == TxDelimiter::None {
            return;
        }
        if self.settings.view_mode != ViewMode::Hex && raw.contains(";;") {
            if self.is_connected() {
                self.send_preset(&raw, cx);
                self.composer_input.update(cx, |inp, cx| inp.clear(cx));
            } else {
                self.append_log(LogCategory::Error, "Not connected.", cx);
            }
            return;
        }
        if self.send_payload_string(&raw, false, false, cx) {
            self.push_history(&raw);
            self.composer_input.update(cx, |inp, cx| inp.clear(cx));
        }
    }

    fn send_preset(&mut self, preset: &str, cx: &mut Context<Self>) {
        if !self.is_connected() {
            self.composer_input
                .update(cx, |inp, cx| inp.set_text(preset.to_string(), cx));
            return;
        }
        let steps = parse_command_sequence(preset);
        if steps.is_empty() {
            return;
        }
        if steps.len() == 1
            && let SequenceStep::Send(cmd) = &steps[0]
        {
            if self.send_payload_string(cmd, true, false, cx) {
                self.push_history(cmd);
            }
            return;
        }
        self.push_history(preset);
        let conn_gen = self.connection_gen;
        let max_wait_ticks = (self.settings.visa_timeout_ms / 25).clamp(20, 480);
        self.sequence_task = Some(cx.spawn(async move |this, cx| {
            for step in steps {
                match step {
                    SequenceStep::WaitMs(ms) => {
                        cx.background_executor()
                            .timer(Duration::from_millis(ms))
                            .await;
                    }
                    SequenceStep::Send(cmd) => {
                        // Wait for any in-flight VISA I/O to finish before sending the next step.
                        for _ in 0..max_wait_ticks {
                            let state = this.update(cx, |view, _| -> (bool, bool) {
                                let alive = view.connection_gen == conn_gen && view.is_connected();
                                let busy = matches!(view.connection, ActiveConnection::Visa { .. })
                                    && view.visa_busy;
                                (alive, busy)
                            });
                            match state {
                                Ok((true, true)) => {
                                    cx.background_executor()
                                        .timer(Duration::from_millis(25))
                                        .await;
                                }
                                Ok((true, false)) => break,
                                _ => return,
                            }
                        }
                        let ok = this.update(cx, |view, cx| -> bool {
                            if view.connection_gen != conn_gen || !view.is_connected() {
                                return false;
                            }
                            view.send_payload_string(&cmd, true, false, cx)
                        });
                        if !matches!(ok, Ok(true)) {
                            break;
                        }
                    }
                }
            }
        }));
    }

    fn send_idn_check(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.connection, ActiveConnection::Visa { .. }) || self.visa_busy {
            return;
        }
        let _ = self.send_payload_string("*IDN?", true, true, cx);
    }

    fn send_payload_string(
        &mut self,
        raw: &str,
        force_text: bool,
        force_read: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_connected() {
            self.append_log(LogCategory::Error, "Not connected.", cx);
            return false;
        }

        let (payload, display_tx, is_hex_send) =
            if self.settings.view_mode == ViewMode::Hex && !force_text {
                match parse_hex_bytes(raw) {
                    Ok(bytes) if !bytes.is_empty() => {
                        let hex_str = to_hex(&bytes);
                        (bytes, hex_str, true)
                    }
                    Ok(_) => return false,
                    Err(err) => {
                        self.append_log(LogCategory::Error, err, cx);
                        return false;
                    }
                }
            } else {
                let mut bytes = parse_mixed_text(raw, self.settings.encoding);
                bytes.extend_from_slice(self.settings.tx_delimiter.bytes());
                let mut disp = raw.to_string();
                if self.settings.show_delimiter_tags {
                    disp.push_str(self.settings.tx_delimiter.tag());
                }
                (bytes, disp, false)
            };

        self.send_raw_bytes(payload, display_tx, raw, is_hex_send, force_read, cx)
    }

    fn send_raw_bytes(
        &mut self,
        payload: Vec<u8>,
        display_tx: String,
        raw_cmd: &str,
        is_hex_send: bool,
        force_read: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        match &self.connection {
            ActiveConnection::None => false,
            ActiveConnection::Demo => {
                self.tx_bytes = self.tx_bytes.saturating_add(payload.len() as u64);
                let reply = self.demo_gen.reply_for_command(&payload, &display_tx);
                self.append_log(LogCategory::Transmit, display_tx, cx);
                self.rx_bytes = self.rx_bytes.saturating_add(reply.len() as u64 + 2);
                self.emit_received_frame(reply.as_bytes(), "[CRLF]", cx);
                self.scroll_log_to_bottom_if_auto();
                cx.notify();
                true
            }
            ActiveConnection::Serial(conn) => match conn.write(&payload) {
                Ok(n) => {
                    self.tx_bytes = self.tx_bytes.saturating_add(n as u64);
                    self.append_log(LogCategory::Transmit, display_tx, cx);
                    true
                }
                Err(e) => {
                    self.append_log(LogCategory::Error, e, cx);
                    false
                }
            },
            ActiveConnection::Tcp(conn) => match conn.write(&payload) {
                Ok(n) => {
                    self.tx_bytes = self.tx_bytes.saturating_add(n as u64);
                    self.append_log(LogCategory::Transmit, display_tx, cx);
                    true
                }
                Err(e) => {
                    self.append_log(LogCategory::Error, e, cx);
                    false
                }
            },
            ActiveConnection::Visa { session, .. } => {
                if self.visa_busy {
                    self.append_log(
                        LogCategory::Error,
                        "VISA I/O is busy; wait for current operation to finish.",
                        cx,
                    );
                    return false;
                }
                let read_after = should_visa_read_after_send(
                    raw_cmd,
                    force_read,
                    is_hex_send,
                    self.settings.visa_read_after_send,
                );
                let parse_idn = !is_hex_send && (force_read || is_idn_query(raw_cmd));
                let session_arc = Arc::clone(session);
                let op_gen = self.connection_gen;
                self.visa_busy = true;
                cx.notify();

                let (res_tx, res_rx) = async_channel::bounded(1);
                let _ = std::thread::Builder::new()
                    .name("visa-io".into())
                    .spawn(move || {
                        let outcome = (|| -> VisaIoOutcome {
                            let mut guard = session_arc
                                .lock()
                                .map_err(|_| VisaError::Io("VISA session lock poisoned".into()))?;
                            let Some(sess) = guard.as_mut() else {
                                return Err(VisaError::Io("VISA session closed".into()));
                            };
                            let written = sess.write(&payload)?;
                            let read_res = if read_after { Some(sess.read()) } else { None };
                            Ok((written, read_res))
                        })();
                        let _ = res_tx.send_blocking(outcome);
                    });

                cx.spawn(async move |this, cx| {
                    let res = res_rx.recv().await;
                    let _ = this.update(cx, |view, cx| {
                        if view.connection_gen != op_gen {
                            return;
                        }
                        view.visa_busy = false;
                        match res {
                            Ok(Ok((written, read_opt))) => {
                                view.tx_bytes = view.tx_bytes.saturating_add(written as u64);
                                view.append_log(LogCategory::Transmit, display_tx, cx);
                                if let Some(read_res) = read_opt {
                                    view.handle_visa_read_result(read_res, parse_idn, cx);
                                }
                            }
                            Ok(Err(err)) => {
                                view.append_log(LogCategory::Error, err.to_string(), cx);
                                view.stop_polling_on_error(cx);
                            }
                            Err(_) => {
                                view.append_log(
                                    LogCategory::Error,
                                    "VISA I/O worker terminated unexpectedly.",
                                    cx,
                                );
                                view.stop_polling_on_error(cx);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
                true
            }
        }
    }

    fn visa_manual_read(&mut self, cx: &mut Context<Self>) {
        let ActiveConnection::Visa { session, .. } = &self.connection else {
            return;
        };
        if self.visa_busy {
            return;
        }
        let session_arc = Arc::clone(session);
        let op_gen = self.connection_gen;
        self.visa_busy = true;
        cx.notify();

        let (res_tx, res_rx) = async_channel::bounded(1);
        let _ = std::thread::Builder::new()
            .name("visa-read".into())
            .spawn(move || {
                let outcome = match session_arc.lock() {
                    Ok(mut guard) => match guard.as_mut() {
                        Some(sess) => sess.read(),
                        None => Err(VisaError::Io("VISA session closed".into())),
                    },
                    Err(_) => Err(VisaError::Io("VISA session lock poisoned".into())),
                };
                let _ = res_tx.send_blocking(outcome);
            });

        cx.spawn(async move |this, cx| {
            let res = res_rx.recv().await;
            let _ = this.update(cx, |view, cx| {
                if view.connection_gen != op_gen {
                    return;
                }
                view.visa_busy = false;
                match res {
                    Ok(read_res) => view.handle_visa_read_result(read_res, false, cx),
                    Err(_) => view.append_log(
                        LogCategory::Error,
                        "VISA read worker terminated unexpectedly.",
                        cx,
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn handle_visa_read_result(
        &mut self,
        result: Result<Vec<u8>, VisaError>,
        parse_idn: bool,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(bytes) => {
                self.rx_bytes = self.rx_bytes.saturating_add(bytes.len() as u64);
                if parse_idn {
                    let decoded = self.settings.encoding.decode(&bytes);
                    if let Some(name) = parse_idn_display_name(&decoded) {
                        self.visa_idn_name = Some(name.clone());
                        self.push_log_no_notify(
                            LogCategory::System,
                            format!("Instrument identified: {name}"),
                        );
                    }
                }
                self.process_received_bytes(&bytes, cx);
                // VISA responses are complete messages, so flush any trailing bytes immediately.
                self.flush_pending_frame(cx);
                self.scroll_log_to_bottom_if_auto();
                cx.notify();
            }
            Err(VisaError::Timeout) => {
                // Timeout is non-fatal for VISA: keep the session open.
                self.append_log(
                    LogCategory::System,
                    "VISA read timed out (no response; session remains open).",
                    cx,
                );
                self.stop_polling_on_error(cx);
            }
            Err(err) => {
                self.append_log(LogCategory::Error, err.to_string(), cx);
                self.stop_polling_on_error(cx);
            }
        }
    }

    fn set_visa_timeout(&mut self, timeout_ms: u32, cx: &mut Context<Self>) {
        if self.visa_busy || self.is_connecting {
            return;
        }
        self.settings.visa_timeout_ms = timeout_ms;
        save_settings(&self.settings);

        if let ActiveConnection::Visa { session, .. } = &self.connection {
            let session_arc = Arc::clone(session);
            let op_gen = self.connection_gen;
            self.visa_busy = true;
            cx.notify();

            let (res_tx, res_rx) = async_channel::bounded(1);
            let _ = std::thread::Builder::new()
                .name("visa-timeout".into())
                .spawn(move || {
                    let outcome = match session_arc.lock() {
                        Ok(mut guard) => match guard.as_mut() {
                            Some(sess) => sess.set_timeout_ms(timeout_ms),
                            None => Ok(()),
                        },
                        Err(_) => Err(VisaError::Io("VISA session lock poisoned".into())),
                    };
                    let _ = res_tx.send_blocking(outcome);
                });

            cx.spawn(async move |this, cx| {
                let res = res_rx.recv().await;
                let _ = this.update(cx, |view, cx| {
                    if view.connection_gen != op_gen {
                        return;
                    }
                    view.visa_busy = false;
                    if let Ok(Err(err)) = res {
                        view.append_log(LogCategory::Error, err.to_string(), cx);
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        cx.notify();
    }

    fn render_top_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let lang = self.settings.language;
        let connected = self.is_connected();
        let demo_active = matches!(self.connection, ActiveConnection::Demo);
        let locked = self.is_session_locked();
        let collapsed = self.settings.sidebar_collapsed;
        let profile_label = self
            .settings
            .active_profile
            .as_deref()
            .map(|n| truncate_chars(n, 14))
            .unwrap_or_else(|| tr(lang, "top.profiles").to_string());

        let tip_bg = t.bar_bg;
        let tip_border = t.border_subtle;
        let tip_text = t.text_primary;
        let pal_tip: SharedString = tr(lang, "top.palette_tooltip").into();
        let set_tip: SharedString = tr(lang, "top.settings_tooltip").into();
        let lang_tip: SharedString = tr(lang, "top.lang_tooltip").into();

        div()
            .w_full()
            .h(px(46.0))
            .px(px(10.0))
            .bg(t.bar_bg)
            .border_b_1()
            .border_color(t.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .child(
                        div()
                            .id("sidebar-toggle-btn")
                            .flex_shrink_0()
                            .w(px(26.0))
                            .h(px(26.0))
                            .rounded(px(5.0))
                            .bg(t.card_bg)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .font_family("Consolas")
                            .text_size(px(12.0))
                            .text_color(t.text_secondary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.card_hover).border_color(t.border_hover))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_sidebar(cx)))
                            .child(if collapsed { ">" } else { "<" }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(14.5))
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.text_primary)
                            .child("WireBench"),
                    )
                    .child(
                        div()
                            .id("profile-picker-btn")
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded(px(5.0))
                            .bg(t.card_bg)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(11.0))
                            .text_color(t.text_secondary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.card_hover).border_color(t.border_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_dropdown = Some(ActiveDropdown::Profiles);
                                cx.notify();
                            }))
                            .child(profile_label)
                            .child(div().text_size(px(9.0)).text_color(t.text_muted).child("v")),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        // Mode switcher
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .p(px(2.0))
                            .rounded(px(7.0))
                            .bg(t.bg)
                            .border_1()
                            .border_color(t.border)
                            .gap(px(2.0))
                            .children(CommMode::ALL.into_iter().map(|mode| {
                                let active = self.settings.mode == mode;
                                let id = SharedString::from(format!("mode-{}", mode.label()));
                                div()
                                    .id(id)
                                    .px(px(9.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .text_size(px(11.5))
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .bg(if active {
                                        t.accent
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .text_color(if active {
                                        t.accent_text
                                    } else if locked {
                                        t.text_muted
                                    } else {
                                        t.text_secondary
                                    })
                                    .when(!locked && !active, |el| {
                                        el.cursor_pointer().hover(move |s| s.bg(t.card_hover))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_mode(mode, cx);
                                    }))
                                    .child(mode.label())
                            })),
                    )
                    .child(
                        // Pane switcher (Log | Plot | Split)
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .p(px(2.0))
                            .rounded(px(7.0))
                            .bg(t.bg)
                            .border_1()
                            .border_color(t.border)
                            .gap(px(2.0))
                            .children(DisplayPaneMode::ALL.into_iter().map(|pm| {
                                let active = self.pane_mode == pm;
                                let pane_label = match pm {
                                    DisplayPaneMode::Log => tr(lang, "pane.log"),
                                    DisplayPaneMode::Plot => tr(lang, "pane.plot"),
                                    DisplayPaneMode::Split => tr(lang, "pane.split"),
                                };
                                div()
                                    .id(SharedString::from(format!("pane-mode-{}", pm.label())))
                                    .px(px(8.0))
                                    .py(px(4.0))
                                    .rounded(px(5.0))
                                    .text_size(px(11.5))
                                    .font_weight(if active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::NORMAL
                                    })
                                    .bg(if active {
                                        t.accent_soft
                                    } else {
                                        gpui::transparent_black()
                                    })
                                    .text_color(if active { t.accent } else { t.text_secondary })
                                    .cursor_pointer()
                                    .when(!active, |el| el.hover(move |s| s.bg(t.card_hover)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_pane_mode(pm, cx);
                                    }))
                                    .child(pane_label)
                            })),
                    )
                    .child(
                        // Quick Demo toggle button
                        div()
                            .id("top-demo-toggle-btn")
                            .flex_shrink_0()
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(if demo_active { t.danger_bg } else { t.accent_soft })
                            .border_1()
                            .border_color(if demo_active { t.danger } else { t.accent_border })
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if demo_active { t.danger } else { t.accent })
                            .cursor_pointer()
                            .hover(move |s| {
                                if demo_active {
                                    s.bg(t.danger).text_color(t.accent_text)
                                } else {
                                    s.bg(t.accent).text_color(t.accent_text)
                                }
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_demo_stream(cx)))
                            .child(if demo_active {
                                tr(lang, "top.demo_stop")
                            } else {
                                tr(lang, "top.demo_btn")
                            }),
                    ),
            )
            .child(
                // Right cluster: Status pill + RX/TX + Palette + Settings + Lang + Update + Theme
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(99.0))
                            .bg(if connected { t.success_bg } else { t.card_bg })
                            .border_1()
                            .border_color(if connected { t.success } else { t.border })
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .w(px(6.5))
                                    .h(px(6.5))
                                    .rounded(px(99.0))
                                    .bg(if connected { t.success } else { t.text_muted }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if connected {
                                        t.success
                                    } else {
                                        t.text_muted
                                    })
                                    .child(truncate_chars(&self.connection_label(), 18)),
                            ),
                    )
                    .child(
                        div()
                            .id("counters-reset-btn")
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(t.card_bg)
                            .border_1()
                            .border_color(t.border)
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.card_hover).border_color(t.border_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.rx_bytes = 0;
                                this.tx_bytes = 0;
                                cx.notify();
                            }))
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .font_family("Consolas")
                            .text_size(px(11.0))
                            .child(
                                div()
                                    .text_color(t.rx_color)
                                    .child(format!("RX {}", format_bytes(self.rx_bytes))),
                            )
                            .child(
                                div()
                                    .text_color(t.tx_color)
                                    .child(format!("TX {}", format_bytes(self.tx_bytes))),
                            ),
                    )
                    .child(
                        // Command Palette (Ctrl+K) trigger button
                        div()
                            .id("btn-command-palette")
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(t.card_bg)
                            .border_1()
                            .border_color(t.border)
                            .font_family("Consolas")
                            .text_size(px(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(t.accent)
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.card_hover).border_color(t.accent))
                            .tooltip(move |_window, cx| {
                                cx.new(|_| SimpleTooltip {
                                    text: pal_tip.clone(),
                                    bg: tip_bg,
                                    border: tip_border,
                                    text_color: tip_text,
                                })
                                .into()
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.toggle_command_palette(window, cx);
                            }))
                            .child(">_"),
                    )
                    .child(
                        // Settings / SendTo button
                        div()
                            .id("btn-settings-modal")
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(t.card_bg)
                            .border_1()
                            .border_color(t.border)
                            .text_size(px(11.5))
                            .text_color(t.text_secondary)
                            .cursor_pointer()
                            .hover(move |s| {
                                s.bg(t.card_hover)
                                    .border_color(t.border_hover)
                                    .text_color(t.text_primary)
                            })
                            .tooltip(move |_window, cx| {
                                cx.new(|_| SimpleTooltip {
                                    text: set_tip.clone(),
                                    bg: tip_bg,
                                    border: tip_border,
                                    text_color: tip_text,
                                })
                                .into()
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sendto_registered = sendto::is_registered();
                                this.active_dropdown = Some(ActiveDropdown::Settings);
                                cx.notify();
                            }))
                            .child("⚙"),
                    )
                    .child(
                        // Language toggle (JA / EN)
                        div()
                            .id("btn-language-toggle")
                            .flex_shrink_0()
                            .px(px(7.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(t.card_bg)
                            .border_1()
                            .border_color(t.border)
                            .font_family("Consolas")
                            .text_size(px(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.text_secondary)
                            .cursor_pointer()
                            .hover(move |s| {
                                s.bg(t.card_hover)
                                    .border_color(t.border_hover)
                                    .text_color(t.text_primary)
                            })
                            .tooltip(move |_window, cx| {
                                cx.new(|_| SimpleTooltip {
                                    text: lang_tip.clone(),
                                    bg: tip_bg,
                                    border: tip_border,
                                    text_color: tip_text,
                                })
                                .into()
                            })
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_language(cx)))
                            .child(lang.short_label()),
                    )
                    .when_some(
                        {
                            #[cfg(not(feature = "offline"))]
                            {
                                Some(self.render_update_button(lang, t, tip_bg, tip_border, tip_text, cx))
                            }
                            #[cfg(feature = "offline")]
                            {
                                Option::<gpui::AnyElement>::None
                            }
                        },
                        |el, btn| el.child(btn),
                    )
                    .child(
                        div()
                            .id("theme-toggle-btn")
                            .flex_shrink_0()
                            .px(px(8.0))
                            .py(px(4.0))
                            .rounded(px(6.0))
                            .bg(t.card_bg)
                            .border_1()
                            .border_color(t.border)
                            .text_size(px(11.0))
                            .text_color(t.text_secondary)
                            .cursor_pointer()
                            .hover(move |s| s.bg(t.card_hover).border_color(t.border_hover))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx)))
                            .child(self.settings.theme.label()),
                    ),
            )
    }

    fn render_toast_banner(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let toast = self.toast.as_ref()?;
        let t = self.theme;
        let (fg, bg, border) = match toast.kind {
            ToastKind::Info => (t.accent, t.accent_soft, t.accent_border),
            ToastKind::Success => (t.success, t.success_bg, t.success),
            ToastKind::Warning => (t.warning, t.warning_bg, t.warning),
            ToastKind::Error => (t.danger, t.danger_bg, t.danger),
        };
        let text = toast.text.clone();
        Some(
            div()
                .id("inline-toast-banner")
                .w_full()
                .px(px(12.0))
                .py(px(5.0))
                .bg(bg)
                .border_b_1()
                .border_color(border)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(fg)
                        .truncate()
                        .child(text),
                )
                .child(
                    div()
                        .id("toast-dismiss-btn")
                        .flex_shrink_0()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .text_size(px(11.0))
                        .text_color(fg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(t.card_hover))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.toast = None;
                            cx.notify();
                        }))
                        .child("×"),
                ),
        )
    }

    fn render_onboarding_card(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.is_connected()
            || self.has_received_any_data
            || !self.plot_store.channels().is_empty()
        {
            return None;
        }
        let t = self.theme;
        let lang = self.settings.language;

        Some(
            div()
                .id("onboarding-banner")
                .w_full()
                .px(px(14.0))
                .py(px(12.0))
                .bg(t.panel_bg)
                .border_b_1()
                .border_color(t.accent_border)
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(260.0))
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.0))
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(6.0))
                                                .py(px(1.5))
                                                .rounded(px(4.0))
                                                .bg(t.accent_soft)
                                                .border_1()
                                                .border_color(t.accent_border)
                                                .text_size(px(10.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(t.accent)
                                                .child(tr(lang, "onboarding.badge")),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(13.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(t.text_primary)
                                                .child(tr(lang, "onboarding.title")),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.text_secondary)
                                        .child(tr(lang, "onboarding.subtitle")),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("onboarding-demo-btn")
                                        .flex_shrink_0()
                                        .h(px(32.0))
                                        .px(px(13.0))
                                        .rounded(px(6.0))
                                        .bg(t.accent)
                                        .text_color(t.accent_text)
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(t.accent_hover))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.start_demo_stream(cx);
                                        }))
                                        .child(tr(lang, "onboarding.try_demo")),
                                )
                                .child(
                                    div()
                                        .id("onboarding-import-btn")
                                        .flex_shrink_0()
                                        .h(px(32.0))
                                        .px(px(10.0))
                                        .rounded(px(6.0))
                                        .bg(t.card_bg)
                                        .border_1()
                                        .border_color(t.border_subtle)
                                        .text_color(t.text_primary)
                                        .text_size(px(11.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(!self.is_dialog_open, |el| {
                                            el.cursor_pointer()
                                                .hover(move |s| {
                                                    s.bg(t.card_hover).border_color(t.accent)
                                                })
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.open_import_file_dialog(cx);
                                                }))
                                        })
                                        .child(tr(lang, "onboarding.open_file")),
                                ),
                        ),
                )
                .child(
                    // 3 primary shortcut keycaps
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(14.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(keycap("F5", t))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.text_muted)
                                        .child(tr(lang, "onboarding.shortcut_connect")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(keycap("Ctrl+K", t))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.text_muted)
                                        .child(tr(lang, "onboarding.shortcut_palette")),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .child(keycap("Ctrl+O", t))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .text_color(t.text_muted)
                                        .child(tr(lang, "onboarding.shortcut_open")),
                                ),
                        ),
                ),
        )
    }

    fn render_macro_shelf(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.settings.macro_shelf_open {
            return None;
        }
        let t = self.theme;
        let lang = self.settings.language;
        let macros = self.settings.active_macros();
        let active_repeat = self.active_macro_repeat_id;

        Some(
            div()
                .id("macro-shelf-bar")
                .w_full()
                .px(px(12.0))
                .py(px(5.0))
                .bg(t.bar_bg)
                .border_b_1()
                .border_color(t.border)
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(5.0))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(t.text_muted)
                        .child(tr(lang, "macro.shelf_title")),
                )
                .children(macros.into_iter().map(|item| {
                    let item_for_send = item.clone();
                    let macro_id = item.id;
                    let is_looping = active_repeat == Some(macro_id);
                    let is_hex = item.format == MacroPayloadFormat::Hex;
                    let badge = item.format_badge();
                    let repeat_txt = item.repeat_label();

                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .rounded(px(5.0))
                        .bg(t.card_bg)
                        .border_1()
                        .border_color(if is_looping { t.success } else { t.border })
                        .overflow_hidden()
                        .child(
                            div()
                                .id(SharedString::from(format!("macro-send-{macro_id}")))
                                .h(px(24.0))
                                .px(px(6.0))
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(t.card_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send_macro_item(&item_for_send, cx);
                                }))
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.text_primary)
                                        .child(item.name.clone()),
                                )
                                .child(
                                    div()
                                        .px(px(3.5))
                                        .py(px(0.5))
                                        .rounded(px(3.0))
                                        .bg(if is_hex { t.warning_bg } else { t.accent_soft })
                                        .font_family("Consolas")
                                        .text_size(px(9.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(if is_hex { t.warning } else { t.accent })
                                        .child(badge),
                                ),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("macro-loop-{macro_id}")))
                                .h(px(24.0))
                                .px(px(6.0))
                                .border_l_1()
                                .border_color(t.border)
                                .bg(if is_looping { t.success_bg } else { t.bar_bg })
                                .flex()
                                .items_center()
                                .font_family("Consolas")
                                .text_size(px(9.5))
                                .font_weight(if is_looping {
                                    FontWeight::BOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if is_looping { t.success } else { t.text_muted })
                                .cursor_pointer()
                                .hover(move |s| s.bg(t.card_hover).text_color(t.text_primary))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.toggle_macro_repeat(macro_id, cx);
                                }))
                                .child(if is_looping {
                                    format!("■ {repeat_txt}")
                                } else {
                                    format!("↻ {repeat_txt}")
                                }),
                        )
                }))
                .child(div().flex_1())
                .child(
                    small_button("macro-shelf-edit-btn", tr(lang, "macro.edit_btn"), false, true, t)
                        .h(px(24.0))
                        .on_click(cx.listener(|this, _, _, cx| this.open_macro_editor(cx))),
                )
                .child(
                    small_button("macro-shelf-hide-btn", "×", false, true, t)
                        .h(px(24.0))
                        .px(px(6.0))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_macro_shelf(cx))),
                ),
        )
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let lang = self.settings.language;
        let connected = self.is_connected();
        let connecting = self.is_connecting;
        let active_or_connecting = connected || connecting;

        let connect_btn = div()
            .id("connect-toggle-btn")
            .w_full()
            .h(px(34.0))
            .flex_shrink_0()
            .rounded(px(6.0))
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(12.5))
            .font_weight(FontWeight::SEMIBOLD)
            .cursor_pointer()
            .bg(if active_or_connecting { t.danger_bg } else { t.accent })
            .border_1()
            .border_color(if active_or_connecting { t.danger } else { t.accent })
            .text_color(if active_or_connecting { t.danger } else { t.accent_text })
            .hover(move |s| {
                if active_or_connecting {
                    s.bg(t.danger).text_color(t.accent_text)
                } else {
                    s.bg(t.accent_hover)
                }
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle_connect(cx)))
            .child(if connecting {
                tr(lang, "sidebar.cancel_connect")
            } else if connected {
                tr(lang, "sidebar.disconnect")
            } else {
                tr(lang, "sidebar.connect")
            });

        div()
            .id("sidebar-scroll")
            .w(px(304.0))
            .flex_shrink_0()
            .h_full()
            .bg(t.panel_bg)
            .border_r_1()
            .border_color(t.border)
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .overflow_y_scroll()
            .child(match self.settings.mode {
                CommMode::Serial => self.render_serial_panel(cx).into_any_element(),
                CommMode::Tcp => self.render_tcp_panel(cx).into_any_element(),
                CommMode::Visa => self.render_visa_panel(cx).into_any_element(),
            })
            .child(connect_btn)
            .when(self.settings.mode == CommMode::Visa, |el| {
                el.child(self.render_visa_status_card(cx))
            })
    }

    fn render_serial_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let connected = self.is_connected();
        let selected_port_label = self
            .serial_ports
            .iter()
            .find(|p| p.port_name == self.settings.serial_port)
            .map(|p| p.display_name.clone())
            .unwrap_or_else(|| {
                if self.settings.serial_port.is_empty() {
                    "No COM port found".into()
                } else {
                    self.settings.serial_port.clone()
                }
            });

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title("SERIAL PORT", t))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .id("serial-port-dropdown-btn")
                            .flex_1()
                            .min_w_0()
                            .h(px(30.0))
                            .px(px(8.0))
                            .rounded(px(6.0))
                            .bg(if connected { t.card_elevated } else { t.bg })
                            .border_1()
                            .border_color(t.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .text_size(px(12.0))
                            .text_color(if connected {
                                t.text_muted
                            } else {
                                t.text_primary
                            })
                            .when(!connected, |el| {
                                el.cursor_pointer()
                                    .hover(move |s| s.border_color(t.border_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_dropdown = Some(ActiveDropdown::SerialPort);
                                        cx.notify();
                                    }))
                            })
                            .child(
                                div()
                                    .overflow_hidden()
                                    .child(truncate_chars(&selected_port_label, 24)),
                            )
                            .child(div().text_color(t.text_muted).text_size(px(10.0)).child("v")),
                    )
                    .child(
                        small_button("serial-refresh-btn", "Scan", false, !connected, t)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.is_connected() {
                                    this.refresh_serial_ports(cx);
                                }
                            })),
                    ),
            )
            .child(
                // Baud rate selector
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(field_label("Baud Rate", t))
                    .child(
                        div()
                            .id("serial-baud-dropdown-btn")
                            .w(px(140.0))
                            .h(px(28.0))
                            .px(px(8.0))
                            .rounded(px(5.0))
                            .bg(if connected { t.card_elevated } else { t.bg })
                            .border_1()
                            .border_color(t.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .font_family("Consolas")
                            .text_size(px(12.0))
                            .text_color(if connected {
                                t.text_muted
                            } else {
                                t.text_primary
                            })
                            .when(!connected, |el| {
                                el.cursor_pointer()
                                    .hover(move |s| s.border_color(t.border_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_dropdown = Some(ActiveDropdown::SerialBaud);
                                        cx.notify();
                                    }))
                            })
                            .child(self.settings.serial_baud_rate.to_string())
                            .child(div().text_color(t.text_muted).text_size(px(10.0)).child("v")),
                    ),
            )
            .child(
                // Data bits
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(field_label("Data Bits", t))
                    .child(div().flex().gap(px(4.0)).children(
                        DATA_BITS_OPTIONS.into_iter().map(|bits| {
                            let active = self.settings.serial_data_bits == bits;
                            small_button(
                                format!("databits-{bits}"),
                                bits.to_string(),
                                active,
                                !connected,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.is_connected() {
                                    this.settings.serial_data_bits = bits;
                                    save_settings(&this.settings);
                                    cx.notify();
                                }
                            }))
                        }),
                    )),
            )
            .child(
                // Parity
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(field_label("Parity", t))
                    .child(div().flex().gap(px(4.0)).children(
                        SerialParity::ALL.into_iter().map(|p| {
                            let active = self.settings.serial_parity == p;
                            small_button(
                                format!("parity-{}", p.label()),
                                p.label(),
                                active,
                                !connected,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.is_connected() {
                                    this.settings.serial_parity = p;
                                    save_settings(&this.settings);
                                    cx.notify();
                                }
                            }))
                        }),
                    )),
            )
            .child(
                // Stop bits
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(field_label("Stop Bits", t))
                    .child(div().flex().gap(px(4.0)).children(
                        SerialStopBits::ALL.into_iter().map(|sb| {
                            let active = self.settings.serial_stop_bits == sb;
                            small_button(
                                format!("stopbits-{}", sb.label()),
                                sb.label(),
                                active,
                                !connected,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.is_connected() {
                                    this.settings.serial_stop_bits = sb;
                                    save_settings(&this.settings);
                                    cx.notify();
                                }
                            }))
                        }),
                    )),
            )
            .child(
                // Flow control
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(field_label("Flow Control", t))
                    .child(div().flex().gap(px(4.0)).children(
                        SerialFlowControl::ALL.into_iter().map(|fc| {
                            let active = self.settings.serial_flow_control == fc;
                            small_button(
                                format!("flow-{}", fc.label()),
                                fc.label(),
                                active,
                                !connected,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.is_connected() {
                                    this.settings.serial_flow_control = fc;
                                    save_settings(&this.settings);
                                    cx.notify();
                                }
                            }))
                        }),
                    )),
            )
            .child(
                // DTR / RTS live controls
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(field_label("Control Lines", t))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(
                                small_button(
                                    "toggle-dtr-btn",
                                    if self.settings.serial_dtr_enable {
                                        "DTR: ON"
                                    } else {
                                        "DTR: OFF"
                                    },
                                    self.settings.serial_dtr_enable,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_dtr(cx))),
                            )
                            .child(
                                small_button(
                                    "toggle-rts-btn",
                                    if self.settings.serial_rts_enable {
                                        "RTS: ON"
                                    } else {
                                        "RTS: OFF"
                                    },
                                    self.settings.serial_rts_enable
                                        && self.settings.serial_flow_control
                                            != SerialFlowControl::Hardware,
                                    self.settings.serial_flow_control != SerialFlowControl::Hardware,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_rts(cx))),
                            ),
                    ),
            )
    }

    fn render_tcp_panel(&self, _cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title("TCP CLIENT", t))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(field_label("Host / IP Address", t))
                    .child(self.tcp_host_input.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(field_label("Port", t))
                    .child(self.tcp_port_input.clone()),
            )
    }

    fn render_visa_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let connected = self.is_connected();
        let locked = self.is_session_locked();

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title("VISA INSTRUMENT", t))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(field_label("Resource String", t))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(4.0))
                                    .child(
                                        small_button(
                                            "visa-pick-btn",
                                            format!("List ({})", self.visa_resources.len()),
                                            false,
                                            !locked && !self.visa_resources.is_empty(),
                                            t,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if !this.is_session_locked()
                                                && !this.visa_resources.is_empty()
                                            {
                                                this.active_dropdown =
                                                    Some(ActiveDropdown::VisaResource);
                                                cx.notify();
                                            }
                                        })),
                                    )
                                    .child(
                                        small_button(
                                            "visa-scan-btn",
                                            if self.visa_busy { "..." } else { "Scan" },
                                            false,
                                            !locked && !self.visa_busy,
                                            t,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            if !this.is_session_locked() && !this.visa_busy {
                                                this.refresh_visa_resources(cx);
                                            }
                                        })),
                                    ),
                            ),
                    )
                    .child(self.visa_resource_input.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .child(field_label("Timeout (ms)", t))
                    .child(div().flex().flex_wrap().gap(px(4.0)).children(
                        VISA_TIMEOUT_OPTIONS.into_iter().map(|ms| {
                            let active = self.settings.visa_timeout_ms == ms;
                            small_button(
                                format!("visa-tmo-{ms}"),
                                ms.to_string(),
                                active,
                                !self.visa_busy && !self.is_connecting,
                                t,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_visa_timeout(ms, cx);
                            }))
                        }),
                    )),
            )
            .child(
                small_button(
                    "visa-read-after-btn",
                    if self.settings.visa_read_after_send {
                        "[x] Auto-read after ? query"
                    } else {
                        "[ ] Auto-read after ? query"
                    },
                    self.settings.visa_read_after_send,
                    true,
                    t,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings.visa_read_after_send = !this.settings.visa_read_after_send;
                    save_settings(&this.settings);
                    cx.notify();
                })),
            )
            .when(connected, |el| {
                el.child(
                    div()
                        .flex()
                        .gap(px(6.0))
                        .child(
                            small_button(
                                "visa-idn-check-btn",
                                "*IDN? Check",
                                false,
                                !self.visa_busy,
                                t,
                            )
                            .flex_1()
                            .on_click(cx.listener(|this, _, _, cx| this.send_idn_check(cx))),
                        )
                        .child(
                            small_button("visa-manual-read-btn", "Read", false, !self.visa_busy, t)
                                .flex_1()
                                .on_click(cx.listener(|this, _, _, cx| this.visa_manual_read(cx))),
                        ),
                )
            })
            .when_some(self.visa_idn_name.clone(), |el, idn| {
                el.child(
                    div()
                        .p(px(8.0))
                        .rounded(px(6.0))
                        .bg(t.success_bg)
                        .border_1()
                        .border_color(t.success)
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.success)
                        .child(format!("IDN: {idn}")),
                )
            })
    }

    fn render_visa_status_card(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let locked = self.is_session_locked();
        let (badge_fg, badge_bg) = match &self.visa_status {
            VisaDllStatus::Loaded { .. } => (t.success, t.success_bg),
            VisaDllStatus::Mock => (t.accent, t.accent_soft),
            VisaDllStatus::NotFound { .. } => (t.warning, t.warning_bg),
        };

        div()
            .mt_auto()
            .flex_shrink_0()
            .p(px(10.0))
            .rounded(px(7.0))
            .bg(t.card_bg)
            .border_1()
            .border_color(t.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_title("VISA RUNTIME", t))
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(4.0))
                            .bg(badge_bg)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(badge_fg)
                            .child(self.visa_status.short_label()),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.0))
                    .text_color(t.text_muted)
                    .child(self.visa_status.detail_text()),
            )
            .child(
                // Native vs Mock toggle
                div()
                    .flex()
                    .gap(px(4.0))
                    .child(
                        small_button(
                            "visa-backend-native",
                            "Native DLL",
                            !self.settings.visa_use_mock,
                            !locked,
                            t,
                        )
                        .flex_1()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.is_session_locked() && this.settings.visa_use_mock {
                                this.settings.visa_use_mock = false;
                                this.reload_visa_backend(cx);
                            }
                        })),
                    )
                    .child(
                        small_button(
                            "visa-backend-mock",
                            "Mock Sim",
                            self.settings.visa_use_mock,
                            !locked,
                            t,
                        )
                        .flex_1()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.is_session_locked() && !this.settings.visa_use_mock {
                                this.settings.visa_use_mock = true;
                                this.reload_visa_backend(cx);
                            }
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap(px(4.0))
                    .child(
                        small_button(
                            "visa-browse-dll-btn",
                            "Select DLL...",
                            false,
                            !locked && !self.is_dialog_open,
                            t,
                        )
                        .flex_1()
                        .on_click(cx.listener(|this, _, _, cx| this.browse_visa_dll(cx))),
                    )
                    .child(
                        small_button("visa-reload-dll-btn", "Reload", false, !locked, t)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if !this.is_session_locked() {
                                    this.reload_visa_backend(cx);
                                }
                            })),
                    )
                    .when(!self.settings.visa_dll_path.is_empty(), |el| {
                        el.child(
                            small_button("visa-clear-dll-btn", "Auto", false, !locked, t)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.is_session_locked() {
                                        this.settings.visa_dll_path.clear();
                                        this.reload_visa_backend(cx);
                                    }
                                })),
                        )
                    }),
            )
    }

    fn render_log_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        div()
            .w_full()
            .px(px(12.0))
            .py(px(8.0))
            .bg(t.bar_bg)
            .border_b_1()
            .border_color(t.border)
            .flex()
            .flex_col()
            .gap(px(7.0))
            .child(
                // Row 1: Search + Category filters + Pane switch (Log|Plot|Split) + Auto-scroll + Save + Clear
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(110.0))
                            .max_w(px(180.0))
                            .child(self.search_input.clone()),
                    )
                    .child(
                        filter_chip("flt-rx", "RX", self.logs.filter_rx, t.rx_color, t.rx_bg, t)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.logs.filter_rx = !this.logs.filter_rx;
                                this.rebuild_visible_logs(cx);
                            })),
                    )
                    .child(
                        filter_chip("flt-tx", "TX", self.logs.filter_tx, t.tx_color, t.tx_bg, t)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.logs.filter_tx = !this.logs.filter_tx;
                                this.rebuild_visible_logs(cx);
                            })),
                    )
                    .child(
                        filter_chip(
                            "flt-sys",
                            "SYS",
                            self.logs.filter_sys,
                            t.sys_color,
                            t.sys_bg,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.logs.filter_sys = !this.logs.filter_sys;
                            this.rebuild_visible_logs(cx);
                        })),
                    )
                    .child(
                        filter_chip(
                            "flt-err",
                            "ERR",
                            self.logs.filter_err,
                            t.err_color,
                            t.err_bg,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.logs.filter_err = !this.logs.filter_err;
                            this.rebuild_visible_logs(cx);
                        })),
                    )
                    .when(self.pane_mode == DisplayPaneMode::Log && self.csv_logger.is_some(), |el| {
                        let rows = self
                            .csv_logger
                            .as_ref()
                            .map(|l| l.rows_written())
                            .unwrap_or(0);
                        el.child(
                            div()
                                .id("toolbar-stop-csv-btn")
                                .flex_shrink_0()
                                .h(px(26.0))
                                .px(px(8.0))
                                .rounded(px(5.0))
                                .bg(t.danger_bg)
                                .border_1()
                                .border_color(t.danger)
                                .text_color(t.danger)
                                .text_size(px(11.0))
                                .font_weight(FontWeight::BOLD)
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(t.danger).text_color(t.accent_text))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.stop_csv_recording(cx);
                                }))
                                .child(format!("REC {rows}")),
                        )
                    })
                    .child(div().flex_1())
                    .child(
                        small_button(
                            "delta-time-btn",
                            "Δt",
                            self.settings.show_delta_time,
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.show_delta_time = !this.settings.show_delta_time;
                            save_settings(&this.settings);
                            cx.notify();
                        })),
                    )
                    .child(
                        small_button(
                            "autoscroll-btn",
                            tr(self.settings.language, "log.autoscroll"),
                            self.settings.auto_scroll,
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.auto_scroll = !this.settings.auto_scroll;
                            save_settings(&this.settings);
                            cx.notify();
                        })),
                    )
                    .child(
                        small_button(
                            "save-log-btn",
                            tr(self.settings.language, "log.save"),
                            false,
                            !self.is_dialog_open,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.save_logs_dialog(cx))),
                    )
                    .child(
                        small_button(
                            "clear-log-btn",
                            tr(self.settings.language, "log.clear"),
                            false,
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.clear_logs(cx))),
                    ),
            )
            .child(
                // Row 2: ViewMode (Text/Hex) + Encoding + RX Delimiter + Show Tags
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(field_label(tr(self.settings.language, "log.view"), t))
                            .children(ViewMode::ALL.into_iter().map(|vm| {
                                small_button(
                                    format!("vm-{}", vm.label()),
                                    vm.label(),
                                    self.settings.view_mode == vm,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.set_view_mode(vm, cx);
                                }))
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(field_label(tr(self.settings.language, "log.enc"), t))
                            .children(TextEncoding::ALL.into_iter().map(|enc| {
                                small_button(
                                    format!("enc-{}", enc.label()),
                                    enc.label(),
                                    self.settings.encoding == enc,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.settings.encoding = enc;
                                    save_settings(&this.settings);
                                    cx.notify();
                                }))
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(field_label(tr(self.settings.language, "log.rx_delim"), t))
                            .children(ReceiveDelimiterMode::ALL.into_iter().map(|delim| {
                                small_button(
                                    format!("rxdelim-{}", delim.label()),
                                    delim.label(),
                                    self.settings.rx_delimiter == delim,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.flush_pending_frame(cx);
                                    this.settings.rx_delimiter = delim;
                                    save_settings(&this.settings);
                                    cx.notify();
                                }))
                            })),
                    )
                    .child(
                        small_button(
                            "show-tags-btn",
                            tr(self.settings.language, "log.tags"),
                            self.settings.show_delimiter_tags,
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.show_delimiter_tags = !this.settings.show_delimiter_tags;
                            save_settings(&this.settings);
                            cx.notify();
                        })),
                    ),
            )
    }

    fn render_log_viewport(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let count = self.logs.visible_len();
        let selected_entry = self
            .selected_log_seq
            .and_then(|seq| self.logs.get_by_seq(seq).cloned());

        let body = if count == 0 {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.5))
                .text_color(t.text_muted)
                .child("No log entries match the current filter.")
                .into_any_element()
        } else {
            uniform_list(
                "wirebench-log-list",
                count,
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let t = this.theme;
                    let show_delta = this.settings.show_delta_time;
                    let mut rows = Vec::with_capacity(range.len());
                    for vis_row in range {
                        let Some(entry) = this.logs.get_visible(vis_row) else {
                            continue;
                        };
                        let seq = this.logs.get_visible_seq(vis_row);
                        let is_selected = seq.is_some() && seq == this.selected_log_seq;
                        let (badge_fg, badge_bg) = match entry.category {
                            LogCategory::Receive => (t.rx_color, t.rx_bg),
                            LogCategory::Transmit => (t.tx_color, t.tx_bg),
                            LogCategory::System => (t.sys_color, t.sys_bg),
                            LogCategory::Error => (t.err_color, t.err_bg),
                        };
                        let row_bg = if is_selected {
                            t.accent_soft
                        } else if vis_row % 2 == 1 {
                            t.log_alt_row
                        } else {
                            gpui::transparent_black()
                        };
                        let ts_text = if show_delta {
                            if vis_row == 0 {
                                "0ms".to_string()
                            } else if let Some(prev) = this.logs.get_visible(vis_row - 1) {
                                format_delta_ms(prev.timestamp, entry.timestamp)
                            } else {
                                entry.timestamp_text()
                            }
                        } else {
                            entry.timestamp_text()
                        };
                        rows.push(
                            div()
                                .id(SharedString::from(format!("log-row-{vis_row}")))
                                .w_full()
                                .h(px(23.0))
                                .px(px(10.0))
                                .bg(row_bg)
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .font_family("Consolas")
                                .text_size(px(12.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(t.card_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.selected_log_seq == seq {
                                        this.selected_log_seq = None;
                                    } else {
                                        this.selected_log_seq = seq;
                                    }
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .w(px(86.0))
                                        .text_color(if show_delta {
                                            t.accent
                                        } else {
                                            t.text_muted
                                        })
                                        .child(ts_text),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .w(px(46.0))
                                        .h(px(17.0))
                                        .rounded(px(3.0))
                                        .bg(badge_bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(badge_fg)
                                        .child(entry.category.label()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .text_color(if entry.category == LogCategory::Error {
                                            t.err_color
                                        } else {
                                            t.text_primary
                                        })
                                        .child(entry.message.clone()),
                                ),
                        );
                    }
                    rows
                }),
            )
            .track_scroll(&self.log_scroll)
            .flex_1()
            .w_full()
            .h_full()
            .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(t.log_bg)
            .flex()
            .flex_col()
            .child(body)
            .when_some(selected_entry, |el, entry| {
                let copy_msg = entry.message.clone();
                let copy_line = entry.to_display_line();
                let to_composer = entry.message.clone();
                let meta = format!(
                    "{} [{}] ({} bytes)",
                    entry.timestamp_text(),
                    entry.category.label(),
                    entry.message.len()
                );
                el.child(
                    div()
                        .w_full()
                        .px(px(12.0))
                        .py(px(7.0))
                        .bg(t.bar_bg)
                        .border_t_1()
                        .border_color(t.accent)
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .font_family("Consolas")
                                        .text_size(px(11.0))
                                        .text_color(t.text_secondary)
                                        .child(meta),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .child(
                                            small_button("ins-copy-msg", "Copy Payload", false, true, t)
                                                .on_click(cx.listener(move |_, _, _, cx| {
                                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                                        copy_msg.clone(),
                                                    ));
                                                })),
                                        )
                                        .child(
                                            small_button("ins-copy-line", "Copy Line", false, true, t)
                                                .on_click(cx.listener(move |_, _, _, cx| {
                                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                                        copy_line.clone(),
                                                    ));
                                                })),
                                        )
                                        .child(
                                            small_button("ins-to-comp", "To Composer", false, true, t)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let text = to_composer.clone();
                                                    this.composer_input
                                                        .update(cx, |i, cx| i.set_text(text, cx));
                                                })),
                                        )
                                        .child(
                                            small_button("ins-close", "Close", false, true, t)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.selected_log_seq = None;
                                                    cx.notify();
                                                })),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .id("log-inspector-body")
                                .w_full()
                                .max_h(px(72.0))
                                .overflow_y_scroll()
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(4.0))
                                .bg(t.bg)
                                .border_1()
                                .border_color(t.border)
                                .font_family("Consolas")
                                .text_size(px(11.5))
                                .text_color(t.text_primary)
                                .child(entry.message),
                        ),
                )
            })
    }

    fn render_plot_panel(&self, split: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let lang = self.settings.language;
        let paused = self.plot_store.is_paused();
        let is_recording = self.csv_logger.is_some();
        let csv_rows = self
            .csv_logger
            .as_ref()
            .map(|l| l.rows_written())
            .unwrap_or(0);
        let channels = self.plot_store.channels();
        let scale_mode = self.settings.plot_scale_mode;
        let time_window = self.settings.plot_time_window;
        let has_data = self
            .plot_store
            .visible_bounds_in_window(time_window.seconds())
            .is_some();
        let has_cursors = self.plot_cursor_a_t.is_some() || self.plot_cursor_b_t.is_some();
        let trig_on = self.settings.trigger.enabled;
        let trig_fired = self.trigger_engine.is_fired();
        let trig_summary = self.settings.trigger.summary();
        let detected_badge = self.detected_format.map(|f| {
            format!("{}: {}", tr(lang, "plot.auto_fmt_prefix"), f.badge_label())
        });

        let canvas_data = PlotCanvasData::from_store(
            &self.plot_store,
            scale_mode,
            time_window,
            self.plot_hover_t,
            self.plot_cursor_a_t,
            self.plot_cursor_b_t,
            self.plot_trigger_marker.clone(),
            t,
            self.plot_canvas_bounds.clone(),
        );

        let status_summary = if channels.is_empty() {
            if paused {
                format!("{} · {}", tr(lang, "plot.paused"), tr(lang, "plot.waiting"))
            } else {
                tr(lang, "plot.waiting").to_string()
            }
        } else {
            format!(
                "{} ch · {} pts{}",
                channels.len(),
                self.plot_store.total_samples(),
                if paused {
                    format!(" · {}", tr(lang, "plot.paused"))
                } else {
                    String::new()
                }
            )
        };

        let csv_btn = div()
            .id("plot-csv-toggle-btn")
            .flex_shrink_0()
            .h(px(24.0))
            .px(px(8.0))
            .rounded(px(5.0))
            .border_1()
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(px(11.0))
            .font_weight(if is_recording {
                FontWeight::BOLD
            } else {
                FontWeight::MEDIUM
            })
            .bg(if is_recording {
                t.danger_bg
            } else {
                t.card_bg
            })
            .border_color(if is_recording { t.danger } else { t.border })
            .text_color(if is_recording {
                t.danger
            } else if self.is_dialog_open {
                t.text_muted
            } else {
                t.text_secondary
            })
            .when(is_recording || !self.is_dialog_open, |el| {
                el.cursor_pointer()
                    .hover(move |s| {
                        if is_recording {
                            s.bg(t.danger).text_color(t.accent_text)
                        } else {
                            s.bg(t.card_hover).border_color(t.border_hover)
                        }
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.toggle_csv_recording(cx);
                    }))
            })
            .child(
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded(px(99.0))
                    .bg(if is_recording {
                        t.danger
                    } else {
                        t.text_muted
                    }),
            )
            .child(if is_recording {
                format!("{} ({csv_rows})", tr(lang, "plot.stop_csv"))
            } else {
                tr(lang, "plot.rec_csv").into()
            });

        let trigger_btn_label = if trig_fired {
            format!("⚡ {}", tr(lang, "trigger.btn_fired"))
        } else if trig_on {
            format!("⚡ {}: {}", tr(lang, "trigger.btn_armed"), truncate_chars(&trig_summary, 14))
        } else {
            tr(lang, "trigger.btn_off").to_string()
        };

        let trigger_pill = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .rounded(px(5.0))
            .border_1()
            .border_color(if trig_fired {
                t.danger
            } else if trig_on {
                t.warning
            } else {
                t.border
            })
            .bg(if trig_fired {
                t.danger_bg
            } else if trig_on {
                t.warning_bg
            } else {
                t.card_bg
            })
            .overflow_hidden()
            .child(
                div()
                    .id("plot-trigger-toggle-btn")
                    .h(px(22.0))
                    .px(px(7.0))
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .font_weight(if trig_on || trig_fired {
                        FontWeight::BOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if trig_fired {
                        t.danger
                    } else if trig_on {
                        t.warning
                    } else {
                        t.text_secondary
                    })
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.card_hover))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.trigger_engine.is_fired() {
                            this.rearm_trigger_and_resume(cx);
                        } else {
                            this.toggle_trigger_enabled(cx);
                        }
                    }))
                    .child(trigger_btn_label),
            )
            .child(
                div()
                    .id("plot-trigger-cfg-btn")
                    .h(px(22.0))
                    .px(px(5.5))
                    .border_l_1()
                    .border_color(t.border)
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .text_color(t.text_muted)
                    .cursor_pointer()
                    .hover(move |s| s.bg(t.card_hover).text_color(t.text_primary))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_trigger_editor(cx);
                    }))
                    .child("⚙"),
            );

        let mut panel = div()
            .flex_1()
            .min_h(px(if split { 140.0 } else { 220.0 }))
            .w_full()
            .bg(t.panel_bg)
            .flex()
            .flex_col();

        if split {
            panel = panel.border_b_1().border_color(t.border);
        }

        panel
            .child(
                // Compact Plot header bar
                div()
                    .w_full()
                    .min_h(px(32.0))
                    .px(px(12.0))
                    .py(px(4.0))
                    .bg(t.bar_bg)
                    .border_b_1()
                    .border_color(t.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .min_w_0()
                            .overflow_hidden()
                            .child(div().flex_shrink_0().child(section_title(tr(lang, "plot.title"), t)))
                            .when_some(detected_badge, |el, badge| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .px(px(5.5))
                                        .py(px(1.0))
                                        .rounded(px(4.0))
                                        .bg(t.accent_soft)
                                        .border_1()
                                        .border_color(t.accent_border)
                                        .font_family("Consolas")
                                        .text_size(px(10.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(t.accent)
                                        .child(badge),
                                )
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .font_family("Consolas")
                                    .text_size(px(10.5))
                                    .text_color(if paused { t.warning } else { t.text_muted })
                                    .child(status_summary),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(4.0))
                            .child(trigger_pill)
                            .children(PlotScaleMode::ALL.into_iter().map(|sm| {
                                small_button(
                                    format!("plot-scale-{}", sm.label()),
                                    sm.label(),
                                    scale_mode == sm,
                                    true,
                                    t,
                                )
                                .h(px(22.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.settings.plot_scale_mode = sm;
                                    save_settings(&this.settings);
                                    cx.notify();
                                }))
                            }))
                            .children(PlotTimeWindow::ALL.into_iter().map(|tw| {
                                small_button(
                                    format!("plot-win-{}", tw.label()),
                                    tw.label(),
                                    time_window == tw,
                                    true,
                                    t,
                                )
                                .h(px(22.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.settings.plot_time_window = tw;
                                    save_settings(&this.settings);
                                    cx.notify();
                                }))
                            }))
                            .when(has_cursors, |el| {
                                el.child(
                                    small_button(
                                        "plot-clear-cur-btn",
                                        tr(lang, "plot.clear_ab"),
                                        false,
                                        true,
                                        t,
                                    )
                                    .h(px(22.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.plot_cursor_a_t = None;
                                        this.plot_cursor_b_t = None;
                                        cx.notify();
                                    })),
                                )
                            })
                            .child(
                                small_button(
                                    "plot-pause-btn",
                                    if paused {
                                        tr(lang, "plot.resume")
                                    } else {
                                        tr(lang, "plot.pause")
                                    },
                                    paused,
                                    true,
                                    t,
                                )
                                .h(px(24.0))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.plot_store.toggle_paused();
                                    if !this.plot_store.is_paused() && this.trigger_engine.is_fired() {
                                        this.trigger_engine.rearm();
                                        this.plot_trigger_marker = None;
                                    }
                                    cx.notify();
                                })),
                            )
                            .child(
                                small_button(
                                    "plot-clear-btn",
                                    tr(lang, "plot.clear"),
                                    false,
                                    true,
                                    t,
                                )
                                .h(px(24.0))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.plot_store.clear();
                                    this.plot_hover_t = None;
                                    this.plot_cursor_a_t = None;
                                    this.plot_cursor_b_t = None;
                                    this.plot_trigger_marker = None;
                                    this.detected_format = None;
                                    this.csv_header_tracker.reset();
                                    this.trigger_engine.clear();
                                    cx.notify();
                                })),
                            )
                            .child(csv_btn),
                    ),
            )
            .child(
                // Interactive plot canvas container (crosshair hover, A/B cursors & log sync)
                div()
                    .id("plot-canvas-container")
                    .relative()
                    .flex_1()
                    .min_h(px(90.0))
                    .w_full()
                    .px(px(4.0))
                    .py(px(2.0))
                    .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                        if !*hovered && this.plot_hover_t.is_some() {
                            this.plot_hover_t = None;
                            cx.notify();
                        }
                    }))
                    .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                        let Some(pb) = this.plot_canvas_bounds.get() else {
                            return;
                        };
                        if !pb.contains(&event.position) {
                            if this.plot_hover_t.is_some() {
                                this.plot_hover_t = None;
                                cx.notify();
                            }
                            return;
                        }
                        let Some((x_min, x_max, _, _)) = this
                            .plot_store
                            .visible_bounds_in_window(this.settings.plot_time_window.seconds())
                        else {
                            if this.plot_hover_t.is_some() {
                                this.plot_hover_t = None;
                                cx.notify();
                            }
                            return;
                        };
                        let next_t = screen_x_to_time(f32::from(event.position.x), pb, x_min, x_max);
                        if this.plot_hover_t != next_t {
                            this.plot_hover_t = next_t;
                            cx.notify();
                        }
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, _, cx| {
                            let Some(pb) = this.plot_canvas_bounds.get() else {
                                return;
                            };
                            let Some((x_min, x_max, _, _)) = this
                                .plot_store
                                .visible_bounds_in_window(this.settings.plot_time_window.seconds())
                            else {
                                return;
                            };
                            let Some(clicked_t) = screen_x_to_time(
                                f32::from(event.position.x),
                                pb,
                                x_min,
                                x_max,
                            ) else {
                                return;
                            };
                            if event.modifiers.shift {
                                this.plot_cursor_b_t = Some(clicked_t);
                                cx.notify();
                            } else {
                                this.plot_cursor_a_t = Some(clicked_t);
                                if let Some(seq) = this.plot_store.nearest_log_seq(clicked_t) {
                                    this.jump_to_log_seq(seq, cx);
                                } else {
                                    cx.notify();
                                }
                            }
                        }),
                    )
                    .child(render_plot_canvas(canvas_data))
                    .when(!has_data, |el| {
                        el.child(
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_size(px(12.0))
                                .text_color(t.text_muted)
                                .child(if channels.is_empty() {
                                    tr(lang, "plot.empty_hint")
                                } else {
                                    tr(lang, "plot.all_hidden")
                                }),
                        )
                    }),
            )
            .when(!channels.is_empty(), |el| {
                el.child(
                    // Interactive channel legend strip (bounded height for many channels)
                    div()
                        .id("plot-legend-scroll")
                        .w_full()
                        .max_h(px(64.0))
                        .overflow_y_scroll()
                        .px(px(12.0))
                        .py(px(5.0))
                        .bg(t.bar_bg)
                        .border_t_1()
                        .border_color(t.border)
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(6.0))
                        .children(channels.iter().enumerate().map(|(idx, ch)| {
                            let color = t.plot_palette[ch.color_idx % t.plot_palette.len()];
                            let visible = ch.visible;
                            let stats = format!(
                                "{}  [{} .. {}]",
                                format_axis_value(ch.latest),
                                format_axis_value(ch.min),
                                format_axis_value(ch.max)
                            );
                            div()
                                .id(SharedString::from(format!("plot-legend-{idx}")))
                                .px(px(7.0))
                                .py(px(2.0))
                                .rounded(px(4.0))
                                .bg(if visible { t.card_bg } else { t.bg })
                                .border_1()
                                .border_color(if visible { t.border_subtle } else { t.border })
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .cursor_pointer()
                                .hover(move |s| s.border_color(t.border_hover))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.plot_store.toggle_channel(idx);
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .w(px(8.0))
                                        .h(px(8.0))
                                        .rounded(px(99.0))
                                        .bg(if visible { color } else { t.border_subtle }),
                                )
                                .child(
                                    div()
                                        .font_family("Consolas")
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if visible {
                                            t.text_primary
                                        } else {
                                            t.text_muted
                                        })
                                        .child(ch.name.clone()),
                                )
                                .child(
                                    div()
                                        .font_family("Consolas")
                                        .text_size(px(10.5))
                                        .text_color(if visible {
                                            t.text_secondary
                                        } else {
                                            t.text_muted
                                        })
                                        .child(stats),
                                )
                        })),
                )
            })
    }

    fn render_composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let connected = self.is_connected();
        let is_visa_connected = matches!(self.connection, ActiveConnection::Visa { .. });
        let can_send = connected && !(is_visa_connected && self.visa_busy);
        let is_hex = self.settings.view_mode == ViewMode::Hex;

        let active_presets = self.settings.active_presets();
        let ctrl_tokens = ["[STX]", "[ETX]", "[CR]", "[LF]", "[0xFF]"];

        div()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .bg(t.panel_bg)
            .border_b_1()
            .border_color(t.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                // Row 1: Mode toggle badge + Command input + Send / Read actions
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("composer-view-mode-btn")
                            .flex_shrink_0()
                            .px(px(8.0))
                            .h(px(34.0))
                            .rounded(px(6.0))
                            .bg(if is_hex { t.warning_bg } else { t.accent_soft })
                            .border_1()
                            .border_color(if is_hex { t.warning } else { t.accent })
                            .flex()
                            .items_center()
                            .font_family("Consolas")
                            .text_size(px(11.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(if is_hex { t.warning } else { t.accent })
                            .cursor_pointer()
                            .hover(move |s| s.border_color(t.border_hover))
                            .on_click(cx.listener(|this, _, _, cx| {
                                let next = if this.settings.view_mode == ViewMode::Hex {
                                    ViewMode::Text
                                } else {
                                    ViewMode::Hex
                                };
                                this.set_view_mode(next, cx);
                            }))
                            .child(if is_hex { "HEX" } else { "TXT" }),
                    )
                    .child(div().flex_1().min_w_0().child(self.composer_input.clone()))
                    .child(
                        // Compact Auto-Query Poll interval selector + Start/Stop toggle
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .id("poll-interval-btn")
                                    .h(px(34.0))
                                    .px(px(8.0))
                                    .rounded(px(6.0))
                                    .bg(t.card_bg)
                                    .border_1()
                                    .border_color(t.border_subtle)
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .font_family("Consolas")
                                    .text_size(px(11.5))
                                    .text_color(t.text_secondary)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(t.card_hover).border_color(t.border_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_dropdown = Some(ActiveDropdown::PollInterval);
                                        cx.notify();
                                    }))
                                    .child(format_poll_interval(self.settings.poll_interval_ms))
                                    .child(
                                        div()
                                            .text_size(px(9.5))
                                            .text_color(t.text_muted)
                                            .child("v"),
                                    ),
                            )
                            .child({
                                let polling = self.poll_ctrl.is_active();
                                div()
                                    .id("poll-toggle-btn")
                                    .h(px(34.0))
                                    .px(px(10.0))
                                    .rounded(px(6.0))
                                    .border_1()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .gap(px(5.0))
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .bg(if polling {
                                        t.success_bg
                                    } else if connected {
                                        t.card_bg
                                    } else {
                                        t.card_elevated
                                    })
                                    .border_color(if polling {
                                        t.success
                                    } else if connected {
                                        t.border_subtle
                                    } else {
                                        t.border
                                    })
                                    .text_color(if polling {
                                        t.success
                                    } else if connected {
                                        t.text_primary
                                    } else {
                                        t.text_muted
                                    })
                                    .when(connected || polling, |el| {
                                        el.cursor_pointer()
                                            .hover(move |s| {
                                                if polling {
                                                    s.bg(t.danger_bg)
                                                        .border_color(t.danger)
                                                        .text_color(t.danger)
                                                } else {
                                                    s.bg(t.card_hover)
                                                        .border_color(t.border_hover)
                                                }
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.toggle_polling(cx);
                                            }))
                                    })
                                    .when(polling, |el| {
                                        el.child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded(px(99.0))
                                                .bg(t.success),
                                        )
                                    })
                                    .child(if polling {
                                        tr(self.settings.language, "composer.stop")
                                    } else {
                                        tr(self.settings.language, "composer.poll")
                                    })
                            }),
                    )
                    .child(
                        div()
                            .id("composer-send-btn")
                            .flex_shrink_0()
                            .h(px(34.0))
                            .px(px(16.0))
                            .rounded(px(6.0))
                            .bg(if can_send { t.accent } else { t.card_elevated })
                            .text_color(if can_send { t.accent_text } else { t.text_muted })
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(can_send, |el| {
                                el.cursor_pointer()
                                    .hover(move |s| s.bg(t.accent_hover))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.send_composer_command(cx);
                                    }))
                            })
                            .child(tr(self.settings.language, "composer.send")),
                    )
                    .when(is_visa_connected, |el| {
                        let busy = self.visa_busy;
                        el.child(
                            div()
                                .id("composer-visa-read-btn")
                                .flex_shrink_0()
                                .h(px(34.0))
                                .px(px(12.0))
                                .rounded(px(6.0))
                                .bg(t.card_bg)
                                .border_1()
                                .border_color(t.border_subtle)
                                .text_color(if busy { t.text_muted } else { t.text_primary })
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(!busy, |el| {
                                    el.cursor_pointer()
                                        .hover(move |s| {
                                            s.bg(t.card_hover).border_color(t.border_hover)
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.visa_manual_read(cx);
                                        }))
                                })
                                .child("Read"),
                        )
                    }),
            )
            .child(
                // Row 2: Quick SCPI presets + Control codes + TX delimiter
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(
                        // Macro shelf toggle + Quick SCPI presets + Control codes + TX delimiter
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(4.0))
                            .child(
                                small_button(
                                    "composer-macro-shelf-btn",
                                    tr(self.settings.language, "macro.show"),
                                    self.settings.macro_shelf_open,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_macro_shelf(cx);
                                })),
                            )
                            .children(active_presets.into_iter().enumerate().map(|(idx, preset)| {
                                let cmd = preset.command.clone();
                                small_button(
                                    format!("preset-{idx}"),
                                    preset.label,
                                    false,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.send_preset(&cmd, cx);
                                }))
                            }))
                            .child(
                                small_button("preset-edit-btn", "+", false, true, t).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.active_dropdown = Some(ActiveDropdown::PresetEditor);
                                        cx.notify();
                                    }),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(4.0))
                            .child(field_label("Ctrl:", t))
                            .children(ctrl_tokens.into_iter().map(|tok| {
                                small_button(format!("ctrl-{tok}"), tok, false, true, t).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.composer_input
                                            .update(cx, |inp, cx| inp.insert_at_cursor(tok, cx));
                                    }),
                                )
                            })),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .child(field_label("TX:", t))
                            .children(TxDelimiter::ALL.into_iter().map(|d| {
                                small_button(
                                    format!("txdelim-{}", d.label()),
                                    d.label(),
                                    self.settings.tx_delimiter == d,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.settings.tx_delimiter = d;
                                    save_settings(&this.settings);
                                    cx.notify();
                                }))
                            })),
                    ),
            )
    }

    fn render_dropdown_overlay(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let active = self.active_dropdown?;
        let t = self.theme;

        let modal_body = match active {
            ActiveDropdown::Profiles => {
                let locked = self.is_session_locked();
                let profiles = self.settings.profiles.clone();
                let active_name = self.settings.active_profile.clone();
                div()
                    .w(px(440.0))
                    .max_h(px(460.0))
                    .p(px(14.0))
                    .rounded(px(10.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.border_subtle)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb(px(4.0))
                            .border_b_1()
                            .border_color(t.border)
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .child("Connection Profiles"),
                            )
                            .child(
                                small_button("dropdown-close-btn", "Close", false, true, t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_dropdown = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(div().flex_1().min_w_0().child(self.profile_name_input.clone()))
                            .child(
                                small_button("save-profile-btn", "Save Current", true, true, t)
                                    .h(px(30.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.save_current_as_profile(cx);
                                    })),
                            ),
                    )
                    .child(if profiles.is_empty() {
                        div()
                            .py(px(14.0))
                            .text_size(px(12.0))
                            .text_color(t.text_muted)
                            .child("No saved profiles yet. Enter a name above to save current connection & presets.")
                            .into_any_element()
                    } else {
                        div()
                            .id("profiles-list-scroll")
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .overflow_y_scroll()
                            .children(profiles.into_iter().enumerate().map(|(idx, prof)| {
                                let is_cur = active_name.as_deref() == Some(prof.name.as_str());
                                let del_name = prof.name.clone();
                                let summary = format!("{} · {}", prof.mode.label(), prof.encoding.label());
                                let prof_for_load = prof.clone();
                                div()
                                    .px(px(8.0))
                                    .py(px(6.0))
                                    .rounded(px(5.0))
                                    .bg(if is_cur { t.accent_soft } else { t.bg })
                                    .border_1()
                                    .border_color(if is_cur { t.accent } else { t.border })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .child(
                                                div()
                                                    .text_size(px(12.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.text_primary)
                                                    .child(prof.name),
                                            )
                                            .child(
                                                div()
                                                    .font_family("Consolas")
                                                    .text_size(px(10.5))
                                                    .text_color(t.text_muted)
                                                    .child(summary),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                small_button(
                                                    format!("prof-load-{idx}"),
                                                    "Load",
                                                    false,
                                                    !locked,
                                                    t,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.apply_profile(&prof_for_load, cx);
                                                })),
                                            )
                                            .child(
                                                small_button(
                                                    format!("prof-del-{idx}"),
                                                    "Del",
                                                    false,
                                                    true,
                                                    t,
                                                )
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.delete_profile(&del_name, cx);
                                                })),
                                            ),
                                    )
                            }))
                            .into_any_element()
                    })
                    .into_any_element()
            }
            ActiveDropdown::PresetEditor => {
                let presets = self.settings.active_presets();
                div()
                    .w(px(480.0))
                    .max_h(px(480.0))
                    .p(px(14.0))
                    .rounded(px(10.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.border_subtle)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb(px(4.0))
                            .border_b_1()
                            .border_color(t.border)
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .child("Custom Presets & Sequences"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        small_button("preset-reset-btn", "Reset Defaults", false, true, t)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.reset_presets_to_default(cx);
                                            })),
                                    )
                                    .child(
                                        small_button("dropdown-close-btn", "Close", false, true, t)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.active_dropdown = None;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(div().w(px(140.0)).child(self.preset_label_input.clone()))
                                    .child(div().flex_1().min_w_0().child(self.preset_cmd_input.clone()))
                                    .child(
                                        small_button("preset-add-btn", "Add", true, true, t)
                                            .h(px(28.0))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.add_custom_preset(cx);
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(t.text_muted)
                                    .child("Tip: chain commands with ';;' and pauses with 'WAIT 200' (ms)."),
                            ),
                    )
                    .child(
                        div()
                            .id("presets-list-scroll")
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .overflow_y_scroll()
                            .children(presets.into_iter().enumerate().map(|(idx, preset)| {
                                div()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .bg(t.bg)
                                    .border_1()
                                    .border_color(t.border)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.accent)
                                                    .child(preset.label),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .overflow_hidden()
                                                    .font_family("Consolas")
                                                    .text_size(px(11.0))
                                                    .text_color(t.text_secondary)
                                                    .child(preset.command),
                                            ),
                                    )
                                    .child(
                                        small_button(format!("preset-del-{idx}"), "Del", false, true, t)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.delete_custom_preset(idx, cx);
                                            })),
                                    )
                            })),
                    )
                    .into_any_element()
            }
            ActiveDropdown::Settings => {
                let lang = self.settings.language;
                let sendto_reg = self.sendto_registered;
                #[cfg(not(feature = "offline"))]
                let auto_upd = self.settings.auto_check_updates;
                let snap_dir = default_snapshots_dir().display().to_string();

                div()
                    .w(px(460.0))
                    .max_h(px(480.0))
                    .p(px(14.0))
                    .rounded(px(10.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.border_subtle)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb(px(6.0))
                            .border_b_1()
                            .border_color(t.border)
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.text_primary)
                                    .child(tr(lang, "settings.title")),
                            )
                            .child(
                                small_button("dropdown-close-btn", tr(lang, "trigger.close"), false, true, t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_dropdown = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    // SendTo card
                    .child(
                        div()
                            .p(px(10.0))
                            .rounded(px(7.0))
                            .bg(t.bg)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.text_primary)
                                            .child(tr(lang, "sendto.section_title")),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .px(px(6.0))
                                            .py(px(1.5))
                                            .rounded(px(4.0))
                                            .bg(if sendto_reg { t.success_bg } else { t.card_bg })
                                            .border_1()
                                            .border_color(if sendto_reg { t.success } else { t.border })
                                            .text_size(px(10.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if sendto_reg { t.success } else { t.text_muted })
                                            .child(if sendto_reg {
                                                tr(lang, "sendto.status_registered")
                                            } else {
                                                tr(lang, "sendto.status_not_registered")
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.text_muted)
                                    .child(tr(lang, "sendto.desc")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .child(
                                        small_button(
                                            "settings-sendto-toggle-btn",
                                            if sendto_reg {
                                                tr(lang, "sendto.btn_unregister")
                                            } else {
                                                tr(lang, "sendto.btn_register")
                                            },
                                            !sendto_reg,
                                            true,
                                            t,
                                        )
                                        .h(px(28.0))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toggle_sendto(cx);
                                        })),
                                    ),
                            ),
                    )
                    // Language & Theme rows
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(field_label(tr(lang, "settings.language"), t))
                            .child(
                                small_button(
                                    "settings-lang-btn",
                                    lang.display_name(),
                                    true,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_language(cx))),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(field_label(tr(lang, "settings.theme"), t))
                            .child(
                                small_button(
                                    "settings-theme-btn",
                                    self.settings.theme.label(),
                                    true,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_theme(cx))),
                            ),
                    )
                    .when_some(
                        {
                            #[cfg(not(feature = "offline"))]
                            {
                                Some(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(field_label(tr(lang, "settings.auto_update"), t))
                                        .child(
                                            small_button(
                                                "settings-auto-update-btn",
                                                if auto_upd { "ON" } else { "OFF" },
                                                auto_upd,
                                                true,
                                                t,
                                            )
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.toggle_auto_check_updates(cx);
                                            })),
                                        ),
                                )
                            }
                            #[cfg(feature = "offline")]
                            {
                                Option::<gpui::Div>::None
                            }
                        },
                        |el, row| el.child(row),
                    )
                    .child(
                        div()
                            .pt(px(6.0))
                            .border_t_1()
                            .border_color(t.border)
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(t.text_muted)
                                    .child(format!("Snapshots: {snap_dir}")),
                            ),
                    )
                    .into_any_element()
            }
            ActiveDropdown::TriggerEditor => {
                let lang = self.settings.language;
                let cfg = &self.settings.trigger;
                let enabled = cfg.enabled;
                let kind = cfg.kind;
                let op = cfg.op;
                let auto_pause = cfg.auto_pause;
                let fired = self.trigger_engine.is_fired();
                let last_snap = self.trigger_engine.last_snapshot().cloned();

                div()
                    .w(px(500.0))
                    .max_h(px(500.0))
                    .p(px(14.0))
                    .rounded(px(10.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.border_subtle)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(9.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb(px(5.0))
                            .border_b_1()
                            .border_color(t.border)
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.text_primary)
                                    .child(tr(lang, "trigger.title")),
                            )
                            .child(
                                small_button("dropdown-close-btn", tr(lang, "trigger.close"), false, true, t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_dropdown = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    // Enable + Kind switch
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.0))
                            .child(
                                small_button(
                                    "trig-enable-btn",
                                    format!(
                                        "{}: {}",
                                        tr(lang, "trigger.enable_label"),
                                        if enabled { "ON" } else { "OFF" }
                                    ),
                                    enabled,
                                    true,
                                    t,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.toggle_trigger_enabled(cx);
                                })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(4.0))
                                    .child(
                                        small_button(
                                            "trig-kind-numeric",
                                            tr(lang, "trigger.mode_numeric"),
                                            kind == TriggerKind::Numeric,
                                            true,
                                            t,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.settings.trigger.kind = TriggerKind::Numeric;
                                            save_settings(&this.settings);
                                            cx.notify();
                                        })),
                                    )
                                    .child(
                                        small_button(
                                            "trig-kind-string",
                                            tr(lang, "trigger.mode_string"),
                                            kind == TriggerKind::StringMatch,
                                            true,
                                            t,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.settings.trigger.kind = TriggerKind::StringMatch;
                                            save_settings(&this.settings);
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    )
                    // Condition fields
                    .child(if kind == TriggerKind::Numeric {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(7.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .flex()
                                            .flex_col()
                                            .gap(px(3.0))
                                            .child(field_label(tr(lang, "trigger.channel_label"), t))
                                            .child(self.trigger_channel_input.clone()),
                                    )
                                    .child(
                                        div()
                                            .w(px(120.0))
                                            .flex()
                                            .flex_col()
                                            .gap(px(3.0))
                                            .child(field_label(tr(lang, "trigger.threshold_label"), t))
                                            .child(self.trigger_threshold_input.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(field_label(tr(lang, "trigger.operator_label"), t))
                                    .children(NumericOp::ALL.into_iter().map(|cand| {
                                        small_button(
                                            format!("trig-op-{}", cand.symbol()),
                                            cand.symbol(),
                                            op == cand,
                                            true,
                                            t,
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.settings.trigger.op = cand;
                                            save_settings(&this.settings);
                                            cx.notify();
                                        }))
                                    })),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(field_label(tr(lang, "trigger.pattern_label"), t))
                            .child(self.trigger_pattern_input.clone())
                            .into_any_element()
                    })
                    // Quick presets
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(5.0))
                            .child(field_label(tr(lang, "trigger.presets"), t))
                            .child(
                                small_button("trig-preset-temp", "temp > 80", false, true, t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.settings.trigger.kind = TriggerKind::Numeric;
                                        this.settings.trigger.channel = "temp".into();
                                        this.settings.trigger.op = NumericOp::GreaterThan;
                                        this.settings.trigger.threshold = 80.0;
                                        this.settings.trigger.enabled = true;
                                        this.trigger_channel_input
                                            .update(cx, |i, cx| i.set_text_silent("temp", cx));
                                        this.trigger_threshold_input
                                            .update(cx, |i, cx| i.set_text_silent("80", cx));
                                        this.trigger_engine.rearm();
                                        save_settings(&this.settings);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                small_button("trig-preset-volt", "volt < 3.0", false, true, t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.settings.trigger.kind = TriggerKind::Numeric;
                                        this.settings.trigger.channel = "volt".into();
                                        this.settings.trigger.op = NumericOp::LessThan;
                                        this.settings.trigger.threshold = 3.0;
                                        this.settings.trigger.enabled = true;
                                        this.trigger_channel_input
                                            .update(cx, |i, cx| i.set_text_silent("volt", cx));
                                        this.trigger_threshold_input
                                            .update(cx, |i, cx| i.set_text_silent("3.0", cx));
                                        this.trigger_engine.rearm();
                                        save_settings(&this.settings);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                small_button("trig-preset-err", "ERROR|FAULT", false, true, t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.settings.trigger.kind = TriggerKind::StringMatch;
                                        this.settings.trigger.pattern = "ERROR|FAULT".into();
                                        this.settings.trigger.enabled = true;
                                        this.trigger_pattern_input.update(cx, |i, cx| {
                                            i.set_text_silent("ERROR|FAULT", cx)
                                        });
                                        this.trigger_engine.rearm();
                                        save_settings(&this.settings);
                                        cx.notify();
                                    })),
                            ),
                    )
                    // Auto-pause + explanation
                    .child(
                        small_button(
                            "trig-autopause-btn",
                            format!(
                                "{} {}",
                                if auto_pause { "[x]" } else { "[ ]" },
                                tr(lang, "trigger.auto_pause")
                            ),
                            auto_pause,
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings.trigger.auto_pause = !this.settings.trigger.auto_pause;
                            save_settings(&this.settings);
                            cx.notify();
                        })),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.text_muted)
                            .child(tr(lang, "trigger.window_note")),
                    )
                    .when_some(last_snap, |el, snap| {
                        el.child(
                            div()
                                .p(px(7.0))
                                .rounded(px(5.0))
                                .bg(t.bg)
                                .border_1()
                                .border_color(t.border)
                                .font_family("Consolas")
                                .text_size(px(10.5))
                                .text_color(t.text_secondary)
                                .child(format!(
                                    "{} {}",
                                    tr(lang, "trigger.last_saved"),
                                    snap.csv_path.display()
                                )),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(6.0))
                            .when(fired, |el| {
                                el.child(
                                    small_button(
                                        "trig-rearm-btn",
                                        tr(lang, "trigger.rearm_resume"),
                                        true,
                                        true,
                                        t,
                                    )
                                    .h(px(28.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.rearm_trigger_and_resume(cx);
                                        this.active_dropdown = None;
                                        cx.notify();
                                    })),
                                )
                            })
                            .child(
                                small_button("trig-apply-btn", tr(lang, "trigger.apply"), true, true, t)
                                    .h(px(28.0))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.apply_trigger_inputs(true, cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }
            ActiveDropdown::MacroEditor => {
                let lang = self.settings.language;
                let macros = self.settings.active_macros();
                let editing = self.macro_edit_id.is_some();
                let cur_fmt = self.macro_edit_format;
                let cur_delim = self.macro_edit_delim;
                let cur_rep = self.macro_edit_repeat_ms;

                div()
                    .w(px(540.0))
                    .max_h(px(510.0))
                    .p(px(14.0))
                    .rounded(px(10.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.border_subtle)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb(px(4.0))
                            .border_b_1()
                            .border_color(t.border)
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.text_primary)
                                    .child(tr(lang, "macro.modal_title")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .child(
                                        small_button(
                                            "macro-reset-btn",
                                            tr(lang, "macro.reset"),
                                            false,
                                            true,
                                            t,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.reset_macros_to_default(cx);
                                        })),
                                    )
                                    .child(
                                        small_button(
                                            "dropdown-close-btn",
                                            tr(lang, "trigger.close"),
                                            false,
                                            true,
                                            t,
                                        )
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.active_dropdown = None;
                                            cx.notify();
                                        })),
                                    ),
                            ),
                    )
                    // Editor form
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .p(px(8.0))
                            .rounded(px(6.0))
                            .bg(t.bg)
                            .border_1()
                            .border_color(t.border)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(div().w(px(140.0)).child(self.macro_name_input.clone()))
                                    .child(div().flex_1().min_w_0().child(self.macro_payload_input.clone()))
                                    .child(
                                        small_button(
                                            "macro-save-btn",
                                            if editing {
                                                tr(lang, "macro.update")
                                            } else {
                                                tr(lang, "macro.add")
                                            },
                                            true,
                                            true,
                                            t,
                                        )
                                        .h(px(28.0))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.save_macro_editor(cx);
                                        })),
                                    )
                                    .when(editing, |el| {
                                        el.child(
                                            small_button(
                                                "macro-cancel-edit-btn",
                                                tr(lang, "macro.cancel_edit"),
                                                false,
                                                true,
                                                t,
                                            )
                                            .h(px(28.0))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.macro_edit_id = None;
                                                this.macro_name_input
                                                    .update(cx, |i, cx| i.set_text_silent("", cx));
                                                this.macro_payload_input
                                                    .update(cx, |i, cx| i.set_text_silent("", cx));
                                                cx.notify();
                                            })),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(field_label(tr(lang, "macro.format"), t))
                                            .children(MacroPayloadFormat::ALL.into_iter().map(|fmt| {
                                                small_button(
                                                    format!("macro-fmt-{}", fmt.label()),
                                                    fmt.label(),
                                                    cur_fmt == fmt,
                                                    true,
                                                    t,
                                                )
                                                .h(px(22.0))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.macro_edit_format = fmt;
                                                    let ph = if fmt == MacroPayloadFormat::Hex {
                                                        this.t("macro.payload_hex_ph")
                                                    } else {
                                                        this.t("macro.payload_ascii_ph")
                                                    };
                                                    this.macro_payload_input
                                                        .update(cx, |i, cx| i.set_placeholder(ph, cx));
                                                    cx.notify();
                                                }))
                                            })),
                                    )
                                    .when(cur_fmt == MacroPayloadFormat::Ascii, |el| {
                                        el.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(4.0))
                                                .child(field_label(tr(lang, "macro.delimiter"), t))
                                                .children(TxDelimiter::ALL.into_iter().map(|d| {
                                                    small_button(
                                                        format!("macro-delim-{}", d.label()),
                                                        d.label(),
                                                        cur_delim == d,
                                                        true,
                                                        t,
                                                    )
                                                    .h(px(22.0))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.macro_edit_delim = d;
                                                        cx.notify();
                                                    }))
                                                })),
                                        )
                                    })
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(field_label(tr(lang, "macro.repeat"), t))
                                            .children(MACRO_REPEAT_OPTIONS_MS.into_iter().map(|ms| {
                                                let lbl = if ms >= 1000 && ms % 1000 == 0 {
                                                    format!("{}s", ms / 1000)
                                                } else {
                                                    format!("{ms}ms")
                                                };
                                                small_button(
                                                    format!("macro-rep-{ms}"),
                                                    lbl,
                                                    cur_rep == ms,
                                                    true,
                                                    t,
                                                )
                                                .h(px(22.0))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.macro_edit_repeat_ms = ms;
                                                    cx.notify();
                                                }))
                                            })),
                                    ),
                            ),
                    )
                    // Macro list
                    .child(if macros.is_empty() {
                        div()
                            .py(px(14.0))
                            .text_size(px(12.0))
                            .text_color(t.text_muted)
                            .child(tr(lang, "macro.empty"))
                            .into_any_element()
                    } else {
                        div()
                            .id("macros-editor-scroll")
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .overflow_y_scroll()
                            .children(macros.into_iter().map(|item| {
                                let id = item.id;
                                let item_for_edit = item.clone();
                                let badge = item.format_badge();
                                let rep = item.repeat_label();
                                div()
                                    .px(px(8.0))
                                    .py(px(5.0))
                                    .rounded(px(5.0))
                                    .bg(if self.macro_edit_id == Some(id) {
                                        t.accent_soft
                                    } else {
                                        t.bg
                                    })
                                    .border_1()
                                    .border_color(if self.macro_edit_id == Some(id) {
                                        t.accent
                                    } else {
                                        t.border
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.text_primary)
                                                    .child(item.name),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(4.0))
                                                    .py(px(1.0))
                                                    .rounded(px(3.0))
                                                    .bg(t.card_bg)
                                                    .font_family("Consolas")
                                                    .text_size(px(9.5))
                                                    .text_color(t.accent)
                                                    .child(format!("{badge} · {rep}")),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_family("Consolas")
                                                    .text_size(px(11.0))
                                                    .text_color(t.text_secondary)
                                                    .child(item.payload),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .child(
                                                small_button(
                                                    format!("macro-row-edit-{id}"),
                                                    tr(lang, "macro.edit"),
                                                    false,
                                                    true,
                                                    t,
                                                )
                                                .h(px(22.0))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.start_edit_macro(&item_for_edit, cx);
                                                })),
                                            )
                                            .child(
                                                small_button(
                                                    format!("macro-row-del-{id}"),
                                                    tr(lang, "macro.delete"),
                                                    false,
                                                    true,
                                                    t,
                                                )
                                                .h(px(22.0))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.delete_macro_item(id, cx);
                                                })),
                                            ),
                                    )
                            }))
                            .into_any_element()
                    })
                    .into_any_element()
            }
            ActiveDropdown::SerialPort
            | ActiveDropdown::SerialBaud
            | ActiveDropdown::VisaResource
            | ActiveDropdown::PollInterval => {
                let (title, items): (&str, Vec<(String, String)>) = match active {
                    ActiveDropdown::SerialPort => (
                        "Select Serial Port",
                        self.serial_ports
                            .iter()
                            .map(|p| (p.port_name.clone(), p.display_name.clone()))
                            .collect(),
                    ),
                    ActiveDropdown::SerialBaud => (
                        "Select Baud Rate",
                        BAUD_RATES
                            .iter()
                            .map(|b| (b.to_string(), format!("{b} bps")))
                            .collect(),
                    ),
                    ActiveDropdown::VisaResource => (
                        "Select VISA Resource",
                        self.visa_resources
                            .iter()
                            .map(|r| (r.clone(), r.clone()))
                            .collect(),
                    ),
                    ActiveDropdown::PollInterval => (
                        "Select Auto-Query Poll Interval",
                        POLL_INTERVAL_OPTIONS_MS
                            .iter()
                            .map(|ms| {
                                (ms.to_string(), format!("{} ({ms} ms)", format_poll_interval(*ms)))
                            })
                            .collect(),
                    ),
                    ActiveDropdown::Profiles
                    | ActiveDropdown::PresetEditor
                    | ActiveDropdown::Settings
                    | ActiveDropdown::TriggerEditor
                    | ActiveDropdown::MacroEditor => unreachable!(),
                };

                div()
                    .w(px(380.0))
                    .max_h(px(420.0))
                    .p(px(12.0))
                    .rounded(px(10.0))
                    .bg(t.card_bg)
                    .border_1()
                    .border_color(t.border_subtle)
                    .shadow_lg()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .pb(px(4.0))
                            .border_b_1()
                            .border_color(t.border)
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .child(title),
                            )
                            .child(
                                small_button("dropdown-close-btn", "Close", false, true, t)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_dropdown = None;
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(if items.is_empty() {
                        div()
                            .py(px(18.0))
                            .text_size(px(12.0))
                            .text_color(t.text_muted)
                            .child("No items available.")
                            .into_any_element()
                    } else {
                        div()
                            .id("dropdown-items-scroll")
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .overflow_y_scroll()
                            .children(items.into_iter().enumerate().map(|(idx, (val, label))| {
                                div()
                                    .id(SharedString::from(format!("dd-item-{idx}")))
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(5.0))
                                    .cursor_pointer()
                                    .text_size(px(12.0))
                                    .font_family("Consolas")
                                    .text_color(t.text_primary)
                                    .hover(move |s| s.bg(t.card_hover))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        match active {
                                            ActiveDropdown::SerialPort => {
                                                this.settings.serial_port = val.clone();
                                            }
                                            ActiveDropdown::SerialBaud => {
                                                if let Ok(b) = val.parse::<u32>() {
                                                    this.settings.serial_baud_rate = b;
                                                }
                                            }
                                            ActiveDropdown::VisaResource => {
                                                this.settings.visa_resource = val.clone();
                                                let v = val.clone();
                                                this.visa_resource_input
                                                    .update(cx, |inp, cx| inp.set_text(v, cx));
                                            }
                                            ActiveDropdown::PollInterval => {
                                                if let Ok(ms) = val.parse::<u64>() {
                                                    this.settings.poll_interval_ms = ms;
                                                }
                                            }
                                            ActiveDropdown::Profiles
                                            | ActiveDropdown::PresetEditor
                                            | ActiveDropdown::Settings
                                            | ActiveDropdown::TriggerEditor
                                            | ActiveDropdown::MacroEditor => {}
                                        }
                                        save_settings(&this.settings);
                                        this.active_dropdown = None;
                                        cx.notify();
                                    }))
                                    .child(label)
                            }))
                            .into_any_element()
                    })
                    .into_any_element()
            }
        };

        // Per gpui-windows-dev rule #2: full-screen overlay MUST call .occlude()
        // so hover and mouse events never bleed through to underlying controls.
        Some(
            div()
                .id("dropdown-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .bg(t.overlay_bg)
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| {
                    this.active_dropdown = None;
                    cx.notify();
                }))
                .child(modal_body),
        )
    }

    #[cfg(not(feature = "offline"))]
    fn render_update_button(
        &self,
        lang: Language,
        t: Theme,
        tip_bg: Hsla,
        tip_border: Hsla,
        tip_text: Hsla,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let update_info = self.update_available.clone();
        let has_update = update_info.is_some();
        let is_checking = self.update_busy && matches!(self.update_state, UpdateUiState::Checking);
        let tooltip_text: SharedString = if let Some(ref info) = update_info {
            format!("Update available: v{}", info.version).into()
        } else if is_checking {
            tr(lang, "top.update_checking").into()
        } else {
            tr(lang, "top.update_check").into()
        };

        div()
            .id("btn-check-updates")
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(4.0))
            .px(if has_update { px(7.0) } else { px(6.5) })
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(if has_update { t.accent_soft } else { t.card_bg })
            .border_1()
            .border_color(if has_update { t.accent } else { t.border })
            .text_color(if has_update || is_checking {
                t.accent
            } else {
                t.text_muted
            })
            .cursor_pointer()
            .hover(move |s| {
                s.bg(t.card_hover)
                    .border_color(if has_update {
                        t.accent
                    } else {
                        t.border_hover
                    })
                    .text_color(if has_update {
                        t.accent
                    } else {
                        t.text_primary
                    })
            })
            .tooltip(move |_window, cx| {
                cx.new(|_| SimpleTooltip {
                    text: tooltip_text.clone(),
                    bg: tip_bg,
                    border: tip_border,
                    text_color: tip_text,
                })
                .into()
            })
            .on_click(cx.listener(|this, _, window, cx| {
                let should_check = this.update_available.is_none();
                this.open_update_modal(should_check, window, cx);
            }))
            .when(has_update, |el| {
                el.child(
                    div()
                        .w(px(5.5))
                        .h(px(5.5))
                        .rounded(px(99.0))
                        .bg(t.accent),
                )
            })
            .child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(14.0))
                    .child(if is_checking { "…" } else { "↻" }),
            )
            .when_some(update_info, |el, info| {
                el.child(
                    div()
                        .text_size(px(10.5))
                        .line_height(px(14.0))
                        .font_weight(FontWeight::MEDIUM)
                        .child(format!("v{}", info.version)),
                )
            })
            .into_any_element()
    }

    #[cfg(not(feature = "offline"))]
    fn render_update_modal(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !self.update_modal_open {
            return None;
        }
        let t = self.theme;
        let lang = self.settings.language;
        let auto_on = self.settings.auto_check_updates;
        let in_progress = self.is_update_in_progress();
        let state = self.update_state.clone();

        let body_section = match state {
            UpdateUiState::Available(info) => {
                let can_self_update = info.can_self_update();
                let notes_preview = summarize_release_notes(&info.release_notes);
                let size_text = info
                    .asset_size
                    .map(|s| format!(" ({})", format_bytes_mb(s)))
                    .unwrap_or_default();

                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .p(px(10.0))
                            .rounded(px(7.0))
                            .bg(t.accent_soft)
                            .border_1()
                            .border_color(t.accent)
                            .flex()
                            .flex_col()
                            .gap(px(4.0))
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .child(format!("Update Available: v{}", info.version)),
                            )
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.text_secondary)
                                    .child(format!(
                                        "Current: v{CURRENT_VERSION}  →  Latest: v{}{size_text}",
                                        info.version
                                    )),
                            ),
                    )
                    .when_some(notes_preview, |el, notes| {
                        el.child(
                            div()
                                .p(px(8.0))
                                .rounded(px(6.0))
                                .bg(t.bg)
                                .border_1()
                                .border_color(t.border)
                                .text_size(px(11.0))
                                .line_height(px(16.0))
                                .text_color(t.text_secondary)
                                .child(notes),
                        )
                    })
                    .when(!can_self_update, |el| {
                        el.child(
                            div()
                                .px(px(8.0))
                                .py(px(6.0))
                                .rounded(px(5.0))
                                .bg(t.warning_bg)
                                .text_size(px(11.0))
                                .text_color(t.warning)
                                .child("This release is missing the auto-update binary or SHA256SUMS.txt. Please download it from the releases page."),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("btn-update-later")
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(t.card_bg)
                                    .border_1()
                                    .border_color(t.border)
                                    .text_size(px(12.0))
                                    .text_color(t.text_secondary)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(move |s| s.bg(t.card_hover).text_color(t.text_primary))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_update_modal(window, cx);
                                    }))
                                    .child("Later"),
                            )
                            .child(
                                div()
                                    .id("btn-update-open-site")
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(t.card_bg)
                                    .border_1()
                                    .border_color(t.border_subtle)
                                    .text_size(px(12.0))
                                    .text_color(t.text_primary)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(move |s| s.bg(t.card_hover).border_color(t.accent))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_update_fallback_page(cx);
                                    }))
                                    .child("Download Page"),
                            )
                            .child(
                                div()
                                    .id("btn-update-install")
                                    .flex_shrink_0()
                                    .px(px(12.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(if can_self_update {
                                        t.accent
                                    } else {
                                        t.card_elevated
                                    })
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if can_self_update {
                                        t.accent_text
                                    } else {
                                        t.text_muted
                                    })
                                    .cursor(if can_self_update {
                                        CursorStyle::PointingHand
                                    } else {
                                        CursorStyle::Arrow
                                    })
                                    .when(can_self_update, |el| {
                                        el.hover(move |s| s.bg(t.accent_hover))
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if can_self_update {
                                            this.start_self_update(window, cx);
                                        }
                                    }))
                                    .child("Update & Restart"),
                            ),
                    )
                    .into_any_element()
            }
            UpdateUiState::Checking => div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(t.card_bg)
                        .border_1()
                        .border_color(t.border)
                        .text_size(px(12.0))
                        .text_color(t.text_secondary)
                        .child("Checking GitHub Releases for updates..."),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("btn-update-checking-site")
                                .flex_shrink_0()
                                .px(px(10.0))
                                .py(px(6.0))
                                .rounded(px(6.0))
                                .bg(t.card_bg)
                                .border_1()
                                .border_color(t.border)
                                .text_size(px(12.0))
                                .text_color(t.text_secondary)
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(t.card_hover).text_color(t.text_primary))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_update_fallback_page(cx);
                                }))
                                .child("Download Page"),
                        )
                        .child(
                            div()
                                .id("btn-update-checking-close")
                                .flex_shrink_0()
                                .px(px(10.0))
                                .py(px(6.0))
                                .rounded(px(6.0))
                                .bg(t.card_bg)
                                .border_1()
                                .border_color(t.border)
                                .text_size(px(12.0))
                                .text_color(t.text_secondary)
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(t.card_hover).text_color(t.text_primary))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_update_modal(window, cx);
                                }))
                                .child("Close"),
                        ),
                )
                .into_any_element(),
            UpdateUiState::Downloading { downloaded, total } => {
                let ratio = total
                    .filter(|&tot| tot > 0)
                    .map(|tot| (downloaded as f32 / tot as f32).clamp(0.0, 1.0));
                let status_line = match total {
                    Some(tot) if tot > 0 => format!(
                        "Downloading... {} / {} ({:.0}%)",
                        format_bytes_mb(downloaded),
                        format_bytes_mb(tot),
                        ratio.unwrap_or(0.0) * 100.0
                    ),
                    _ => format!("Downloading... {}", format_bytes_mb(downloaded)),
                };
                let bar_w = ratio.unwrap_or(0.25) * 380.0;

                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .p(px(10.0))
                            .rounded(px(7.0))
                            .bg(t.card_bg)
                            .border_1()
                            .border_color(t.border)
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(t.text_primary)
                                    .child(status_line),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .h(px(6.0))
                                    .rounded(px(999.0))
                                    .bg(t.bg)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(px(bar_w))
                                            .rounded(px(999.0))
                                            .bg(t.accent),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(t.text_muted)
                                    .child("Will verify SHA-256 checksum and restart automatically after download."),
                            ),
                    )
                    .into_any_element()
            }
            UpdateUiState::Verifying => div()
                .p(px(10.0))
                .rounded(px(7.0))
                .bg(t.card_bg)
                .border_1()
                .border_color(t.accent)
                .text_size(px(12.0))
                .text_color(t.text_primary)
                .child("Verifying SHA-256 checksum...")
                .into_any_element(),
            UpdateUiState::Installing => div()
                .p(px(10.0))
                .rounded(px(7.0))
                .bg(t.accent_soft)
                .border_1()
                .border_color(t.accent)
                .text_size(px(12.0))
                .text_color(t.text_primary)
                .child("Installing update and restarting...")
                .into_any_element(),
            UpdateUiState::Error(msg) => div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(
                    div()
                        .p(px(10.0))
                        .rounded(px(7.0))
                        .bg(t.danger_bg)
                        .border_1()
                        .border_color(t.danger)
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.danger)
                                .child("Update Failed"),
                        )
                        .child(
                            div()
                                .text_size(px(11.5))
                                .line_height(px(16.0))
                                .text_color(t.text_primary)
                                .child(msg),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .flex_wrap()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("btn-update-err-later")
                                .flex_shrink_0()
                                .px(px(10.0))
                                .py(px(6.0))
                                .rounded(px(6.0))
                                .bg(t.card_bg)
                                .border_1()
                                .border_color(t.border)
                                .text_size(px(12.0))
                                .text_color(t.text_secondary)
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(t.card_hover).text_color(t.text_primary))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.close_update_modal(window, cx);
                                }))
                                .child("Later"),
                        )
                        .child(
                            div()
                                .id("btn-update-err-retry")
                                .flex_shrink_0()
                                .px(px(10.0))
                                .py(px(6.0))
                                .rounded(px(6.0))
                                .bg(t.card_bg)
                                .border_1()
                                .border_color(t.border_subtle)
                                .text_size(px(12.0))
                                .text_color(t.text_primary)
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(t.card_hover).border_color(t.accent))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.start_update_check(true, cx);
                                }))
                                .child("Retry"),
                        )
                        .child(
                            div()
                                .id("btn-update-err-site")
                                .flex_shrink_0()
                                .px(px(12.0))
                                .py(px(6.0))
                                .rounded(px(6.0))
                                .bg(t.accent)
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.accent_text)
                                .cursor(CursorStyle::PointingHand)
                                .hover(move |s| s.bg(t.accent_hover))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.open_update_fallback_page(cx);
                                }))
                                .child("Download Page"),
                        ),
                )
                .into_any_element(),
            UpdateUiState::UpToDate | UpdateUiState::Idle => {
                let is_up_to_date = matches!(self.update_state, UpdateUiState::UpToDate);
                div()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .p(px(10.0))
                            .rounded(px(7.0))
                            .bg(if is_up_to_date { t.success_bg } else { t.card_bg })
                            .border_1()
                            .border_color(if is_up_to_date { t.success } else { t.border })
                            .text_size(px(12.0))
                            .text_color(if is_up_to_date {
                                t.success
                            } else {
                                t.text_secondary
                            })
                            .child(if is_up_to_date {
                                format!("You are up to date (v{CURRENT_VERSION}).")
                            } else {
                                "Check GitHub Releases for a newer version.".to_string()
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .flex_wrap()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .id("btn-update-idle-site")
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(t.card_bg)
                                    .border_1()
                                    .border_color(t.border)
                                    .text_size(px(12.0))
                                    .text_color(t.text_secondary)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(move |s| s.bg(t.card_hover).text_color(t.text_primary))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_update_fallback_page(cx);
                                    }))
                                    .child("Download Page"),
                            )
                            .child(
                                div()
                                    .id("btn-update-recheck")
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(t.card_bg)
                                    .border_1()
                                    .border_color(t.border_subtle)
                                    .text_size(px(12.0))
                                    .text_color(t.text_primary)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(move |s| s.bg(t.card_hover).border_color(t.accent))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.start_update_check(true, cx);
                                    }))
                                    .child("Check for Updates"),
                            )
                            .child(
                                div()
                                    .id("btn-update-idle-close")
                                    .flex_shrink_0()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(6.0))
                                    .bg(t.accent)
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.accent_text)
                                    .cursor(CursorStyle::PointingHand)
                                    .hover(move |s| s.bg(t.accent_hover))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_update_modal(window, cx);
                                    }))
                                    .child("Close"),
                            ),
                    )
                    .into_any_element()
            }
        };

        Some(
            div()
                .id("update-modal-backdrop")
                .absolute()
                .inset_0()
                .occlude()
                .bg(t.overlay_bg)
                .flex()
                .items_center()
                .justify_center()
                .p(px(14.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.close_update_modal(window, cx);
                    }),
                )
                .child(
                    div()
                        .id("update-modal-card")
                        .w(px(450.0))
                        .max_w_full()
                        .p(px(16.0))
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .bg(t.bar_bg)
                        .border_1()
                        .border_color(t.border_subtle)
                        .rounded(px(10.0))
                        .shadow_lg()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        // Header
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(px(14.0))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(t.text_primary)
                                                .child(tr(lang, "update.title")),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .px(px(6.0))
                                                .py(px(1.0))
                                                .rounded(px(4.0))
                                                .bg(t.card_bg)
                                                .border_1()
                                                .border_color(t.border)
                                                .text_size(px(10.5))
                                                .text_color(t.text_muted)
                                                .child(format!("v{CURRENT_VERSION}")),
                                        ),
                                )
                                .when(!in_progress, |el| {
                                    el.child(
                                        div()
                                            .id("btn-update-modal-close")
                                            .flex_shrink_0()
                                            .px(px(7.0))
                                            .py(px(2.0))
                                            .rounded(px(5.0))
                                            .text_size(px(11.0))
                                            .text_color(t.text_muted)
                                            .cursor(CursorStyle::PointingHand)
                                            .hover(move |s| {
                                                s.bg(t.card_bg).text_color(t.text_primary)
                                            })
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.close_update_modal(window, cx);
                                            }))
                                            .child("Esc"),
                                    )
                                }),
                        )
                        // Status & action body
                        .child(body_section)
                        // Auto-check toggle footer
                        .child(
                            div()
                                .pt(px(10.0))
                                .border_t_1()
                                .border_color(t.border)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(t.text_secondary)
                                        .child(tr(lang, "settings.auto_update")),
                                )
                                .child(
                                    div()
                                        .id("btn-toggle-auto-update")
                                        .flex_shrink_0()
                                        .px(px(9.0))
                                        .py(px(3.0))
                                        .rounded(px(999.0))
                                        .border_1()
                                        .border_color(if auto_on { t.accent } else { t.border })
                                        .bg(if auto_on { t.accent_soft } else { t.card_bg })
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if auto_on { t.accent } else { t.text_muted })
                                        .cursor(CursorStyle::PointingHand)
                                        .hover(move |s| s.border_color(t.accent))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.toggle_auto_check_updates(cx);
                                        }))
                                        .child(if auto_on { "ON" } else { "OFF" }),
                                ),
                        ),
                ),
        )
    }
}

struct SimpleTooltip {
    text: SharedString,
    bg: Hsla,
    border: Hsla,
    text_color: Hsla,
}

impl Render for SimpleTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(5.0))
            .bg(self.bg)
            .border_1()
            .border_color(self.border)
            .shadow_md()
            .text_size(px(11.0))
            .text_color(self.text_color)
            .child(self.text.clone())
    }
}

impl Render for MainView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let lang = self.settings.language;
        let split_bounds_cell = self.split_container_bounds.clone();
        let split_ratio = self.settings.split_ratio.clamp(0.2, 0.8);

        let palette_items = if self.palette.open {
            self.build_palette_items()
        } else {
            Vec::new()
        };
        let palette_overlay = render_command_palette(
            &self.palette,
            &palette_items,
            t,
            PaletteLabels {
                empty_message: tr(lang, "palette.empty").into(),
                hint_navigate: tr(lang, "palette.hint_navigate").into(),
                hint_run: tr(lang, "palette.hint_run").into(),
                hint_close: tr(lang, "palette.hint_close").into(),
            },
            |this: &mut Self, window, cx| this.close_command_palette(window, cx),
            |this: &mut Self, _: &PaletteSelectPrev, _, cx| {
                let len = this.filtered_palette_len(cx);
                this.palette.move_selection(-1, len);
                cx.notify();
            },
            |this: &mut Self, _: &PaletteSelectNext, _, cx| {
                let len = this.filtered_palette_len(cx);
                this.palette.move_selection(1, len);
                cx.notify();
            },
            |this: &mut Self, idx, cx| {
                if this.palette.selected_index != idx {
                    this.palette.selected_index = idx;
                    cx.notify();
                }
            },
            |this: &mut Self, action, window, cx| {
                this.execute_palette_action(action, window, cx);
            },
            cx,
        );

        div()
            .key_context("WbMainView")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_toggle_sidebar))
            .on_action(cx.listener(Self::on_focus_search))
            .on_action(cx.listener(Self::on_clear_logs))
            .on_action(cx.listener(Self::on_save_logs))
            .on_action(cx.listener(Self::on_pane_log))
            .on_action(cx.listener(Self::on_pane_plot))
            .on_action(cx.listener(Self::on_pane_split))
            .on_action(cx.listener(Self::on_toggle_connect))
            .on_action(cx.listener(Self::on_toggle_plot_pause))
            .on_action(cx.listener(Self::on_toggle_command_palette))
            .on_action(cx.listener(Self::on_import_file))
            .on_action(cx.listener(Self::on_toggle_demo_stream))
            .on_action(cx.listener(Self::on_toggle_trigger))
            .on_action(cx.listener(Self::on_toggle_macro_shelf))
            .on_action(cx.listener(Self::on_dismiss_overlay))
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                if this.plot_hover_t.is_some()
                    && this
                        .plot_canvas_bounds
                        .get()
                        .is_none_or(|pb| !pb.contains(&event.position))
                {
                    this.plot_hover_t = None;
                    cx.notify();
                }
                if !this.split_dragging {
                    return;
                }
                if let Some(sb) = this.split_container_bounds.get() {
                    let h = f32::from(sb.size.height);
                    if h > 100.0 {
                        let rel = (f32::from(event.position.y) - f32::from(sb.origin.y)) / h;
                        this.settings.split_ratio = rel.clamp(0.2, 0.8);
                        cx.notify();
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| {
                    if this.split_dragging {
                        this.split_dragging = false;
                        save_settings(&this.settings);
                    }
                }),
            )
            .relative()
            .size_full()
            .bg(t.bg)
            .text_color(t.text_primary)
            .font_family("Segoe UI")
            .flex()
            .flex_col()
            .child(self.render_top_bar(cx))
            .children(self.render_toast_banner(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .when(!self.settings.sidebar_collapsed, |el| {
                        el.child(self.render_sidebar(cx))
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .flex()
                            .flex_col()
                            .child(self.render_composer(cx))
                            .children(self.render_macro_shelf(cx))
                            .children(self.render_onboarding_card(cx))
                            .when(self.pane_mode != DisplayPaneMode::Plot, |el| {
                                el.child(self.render_log_toolbar(cx))
                            })
                            .child(match self.pane_mode {
                                DisplayPaneMode::Log => self.render_log_viewport(cx).into_any_element(),
                                DisplayPaneMode::Plot => {
                                    self.render_plot_panel(false, cx).into_any_element()
                                }
                                DisplayPaneMode::Split => div()
                                    .relative()
                                    .flex_1()
                                    .min_h_0()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        canvas(
                                            |_bounds, _window, _cx| {},
                                            move |bounds, _, _, _| {
                                                split_bounds_cell.set(Some(bounds));
                                            },
                                        )
                                        .absolute()
                                        .inset_0(),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .h(relative(split_ratio))
                                            .min_h(px(140.0))
                                            .flex()
                                            .flex_col()
                                            .child(self.render_plot_panel(true, cx)),
                                    )
                                    .child(
                                        div()
                                            .id("split-resize-handle")
                                            .w_full()
                                            .h(px(6.0))
                                            .flex_shrink_0()
                                            .bg(t.bar_bg)
                                            .border_b_1()
                                            .border_color(t.border)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(t.accent_soft))
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(|this, _, _, cx| {
                                                    this.split_dragging = true;
                                                    cx.notify();
                                                }),
                                            )
                                            .child(
                                                div()
                                                    .w(px(36.0))
                                                    .h(px(2.0))
                                                    .rounded(px(1.0))
                                                    .bg(t.border_subtle),
                                            ),
                                    )
                                    .child(self.render_log_viewport(cx))
                                    .into_any_element(),
                            }),
                    ),
            )
            .children(self.render_dropdown_overlay(cx))
            .when_some(
                {
                    #[cfg(not(feature = "offline"))]
                    {
                        self.render_update_modal(cx)
                    }
                    #[cfg(feature = "offline")]
                    {
                        Option::<gpui::AnyElement>::None
                    }
                },
                |el, modal| el.child(modal),
            )
            .children(palette_overlay)
    }
}

fn section_title(label: &'static str, t: Theme) -> impl IntoElement {
    div()
        .text_size(px(10.5))
        .font_weight(FontWeight::BOLD)
        .text_color(t.text_muted)
        .child(label)
}

fn field_label(label: &'static str, t: Theme) -> impl IntoElement {
    div()
        .text_size(px(11.5))
        .text_color(t.text_secondary)
        .child(label)
}

fn small_button(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    enabled: bool,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    let mut el = div()
        .id(id.into())
        .flex_shrink_0()
        .h(px(26.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .border_1()
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(11.5))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .bg(if active {
            t.accent_soft
        } else {
            t.card_bg
        })
        .border_color(if active { t.accent } else { t.border })
        .text_color(if !enabled {
            t.text_muted
        } else if active {
            t.accent
        } else {
            t.text_secondary
        });
    if enabled {
        el = el
            .cursor_pointer()
            .hover(move |s| s.bg(t.card_hover).border_color(t.border_hover));
    }
    el.child(label.into())
}

fn filter_chip(
    id: &'static str,
    label: &'static str,
    active: bool,
    fg: Hsla,
    bg: Hsla,
    t: Theme,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .h(px(26.0))
        .px(px(8.0))
        .rounded(px(5.0))
        .border_1()
        .bg(if active { bg } else { t.card_bg })
        .border_color(if active { fg } else { t.border })
        .text_color(if active { fg } else { t.text_muted })
        .text_size(px(11.0))
        .font_weight(FontWeight::BOLD)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.border_color(t.border_hover))
        .child(label)
}

fn format_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MiB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(not(feature = "offline"))]
fn format_bytes_mb(bytes: u64) -> String {
    let mb = bytes as f64 / (1024.0 * 1024.0);
    if mb >= 0.1 {
        format!("{mb:.1} MB")
    } else {
        format!("{} KB", (bytes / 1024).max(1))
    }
}

#[cfg(not(feature = "offline"))]
fn summarize_release_notes(notes: &str) -> Option<String> {
    let lines: Vec<&str> = notes
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(4)
        .collect();
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join("\n");
    let mut chars = joined.chars();
    let prefix: String = chars.by_ref().take(220).collect();
    if chars.next().is_some() {
        Some(format!("{prefix}…"))
    } else {
        Some(prefix)
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}...")
    } else {
        prefix
    }
}
