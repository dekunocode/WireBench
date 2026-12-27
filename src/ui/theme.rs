use gpui::{Hsla, rgb, rgba};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ThemeMode {
    #[default]
    #[serde(rename = "dark")]
    Dark,
    #[serde(rename = "light")]
    Light,
}

impl ThemeMode {
    pub fn toggle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }

    pub fn to_theme(self) -> Theme {
        match self {
            Self::Dark => Theme::dark(),
            Self::Light => Theme::light(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub is_dark: bool,
    pub bg: Hsla,
    pub bar_bg: Hsla,
    pub panel_bg: Hsla,
    pub card_bg: Hsla,
    pub card_selected_bg: Hsla,
    pub card_elevated: Hsla,
    pub card_hover: Hsla,
    pub log_bg: Hsla,
    pub log_alt_row: Hsla,
    pub border: Hsla,
    pub border_subtle: Hsla,
    pub border_hover: Hsla,
    pub accent: Hsla,
    pub accent_hover: Hsla,
    pub accent_soft: Hsla,
    pub accent_border: Hsla,
    pub accent_text: Hsla,
    pub text_primary: Hsla,
    pub text_secondary: Hsla,
    pub text_muted: Hsla,
    pub success: Hsla,
    pub success_bg: Hsla,
    pub warning: Hsla,
    pub warning_bg: Hsla,
    pub danger: Hsla,
    pub danger_bg: Hsla,
    pub rx_color: Hsla,
    pub rx_bg: Hsla,
    pub tx_color: Hsla,
    pub tx_bg: Hsla,
    pub sys_color: Hsla,
    pub sys_bg: Hsla,
    pub err_color: Hsla,
    pub err_bg: Hsla,
    pub selection_bg: Hsla,
    pub overlay_bg: Hsla,
    pub plot_grid: Hsla,
    pub plot_palette: [Hsla; 8],
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            bg: rgb(0x131518).into(),
            bar_bg: rgb(0x181b20).into(),
            panel_bg: rgb(0x1a1d23).into(),
            card_bg: rgb(0x20242c).into(),
            card_selected_bg: rgba(0x38bdf822).into(),
            card_elevated: rgb(0x272c36).into(),
            card_hover: rgb(0x2d3340).into(),
            log_bg: rgb(0x0f1115).into(),
            log_alt_row: rgba(0xffffff06).into(),
            border: rgb(0x2e3440).into(),
            border_subtle: rgb(0x3b4252).into(),
            border_hover: rgb(0x64748b).into(),
            accent: rgb(0x38bdf8).into(),
            accent_hover: rgb(0x56ccf2).into(),
            accent_soft: rgba(0x38bdf826).into(),
            accent_border: rgba(0x38bdf888).into(),
            accent_text: rgb(0x08131d).into(),
            text_primary: rgb(0xf1f5f9).into(),
            text_secondary: rgb(0xcbd5e1).into(),
            text_muted: rgb(0x8b9bb0).into(),
            success: rgb(0x4ade80).into(),
            success_bg: rgba(0x4ade8022).into(),
            warning: rgb(0xfbbf24).into(),
            warning_bg: rgba(0xfbbf2422).into(),
            danger: rgb(0xf87171).into(),
            danger_bg: rgba(0xf8717124).into(),
            rx_color: rgb(0x34d399).into(),
            rx_bg: rgba(0x34d39922).into(),
            tx_color: rgb(0x60a5fa).into(),
            tx_bg: rgba(0x60a5fa22).into(),
            sys_color: rgb(0xc084fc).into(),
            sys_bg: rgba(0xc084fc20).into(),
            err_color: rgb(0xf87171).into(),
            err_bg: rgba(0xf8717124).into(),
            selection_bg: rgba(0x38bdf848).into(),
            overlay_bg: rgba(0x00000055).into(),
            plot_grid: rgba(0x94a3b826).into(),
            plot_palette: [
                rgb(0x38bdf8).into(), // sky/cyan
                rgb(0x34d399).into(), // emerald
                rgb(0xfbbf24).into(), // amber
                rgb(0xf87171).into(), // coral/rose
                rgb(0xc084fc).into(), // violet
                rgb(0xfb923c).into(), // orange
                rgb(0xa3e635).into(), // lime
                rgb(0xf472b6).into(), // pink
            ],
        }
    }

    pub fn light() -> Self {
        Self {
            is_dark: false,
            bg: rgb(0xf1f5f9).into(),
            bar_bg: rgb(0xe2e8f0).into(),
            panel_bg: rgb(0xf8fafc).into(),
            card_bg: rgb(0xffffff).into(),
            card_selected_bg: rgba(0x0284c71a).into(),
            card_elevated: rgb(0xf1f5f9).into(),
            card_hover: rgb(0xe2e8f0).into(),
            log_bg: rgb(0xffffff).into(),
            log_alt_row: rgba(0x0f172a06).into(),
            border: rgb(0xcbd5e1).into(),
            border_subtle: rgb(0x94a3b8).into(),
            border_hover: rgb(0x475569).into(),
            accent: rgb(0x0284c7).into(),
            accent_hover: rgb(0x0369a1).into(),
            accent_soft: rgba(0x0284c71f).into(),
            accent_border: rgba(0x0284c770).into(),
            accent_text: rgb(0xffffff).into(),
            text_primary: rgb(0x0f172a).into(),
            text_secondary: rgb(0x334155).into(),
            text_muted: rgb(0x64748b).into(),
            success: rgb(0x15803d).into(),
            success_bg: rgba(0x15803d1a).into(),
            warning: rgb(0xb45309).into(),
            warning_bg: rgba(0xb453091a).into(),
            danger: rgb(0xb91c1c).into(),
            danger_bg: rgba(0xdc262618).into(),
            rx_color: rgb(0x047857).into(),
            rx_bg: rgba(0x04785718).into(),
            tx_color: rgb(0x1d4ed8).into(),
            tx_bg: rgba(0x1d4ed818).into(),
            sys_color: rgb(0x6d28d9).into(),
            sys_bg: rgba(0x6d28d916).into(),
            err_color: rgb(0xb91c1c).into(),
            err_bg: rgba(0xb91c1c18).into(),
            selection_bg: rgba(0x0284c736).into(),
            overlay_bg: rgba(0x0f172a40).into(),
            plot_grid: rgba(0x64748b2b).into(),
            plot_palette: [
                rgb(0x0284c7).into(), // sky-600
                rgb(0x059669).into(), // emerald-600
                rgb(0xd97706).into(), // amber-600
                rgb(0xdc2626).into(), // red-600
                rgb(0x7c3aed).into(), // violet-600
                rgb(0xea580c).into(), // orange-600
                rgb(0x65a30d).into(), // lime-600
                rgb(0xdb2777).into(), // pink-600
            ],
        }
    }
}
