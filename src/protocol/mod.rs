pub mod control_code;
pub mod frame;
pub mod scpi;

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

pub use control_code::{parse_hex_bytes, parse_mixed_text, to_hex};
pub use frame::{ReceiveDelimiterMode, ReceiveFrameAssembler};
pub use scpi::{is_scpi_query, parse_idn_display_name};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TextEncoding {
    #[default]
    #[serde(rename = "UTF-8")]
    Utf8,
    #[serde(rename = "ASCII")]
    Ascii,
    #[serde(rename = "Shift-JIS")]
    ShiftJis,
}

impl TextEncoding {
    pub const ALL: [Self; 3] = [Self::Utf8, Self::Ascii, Self::ShiftJis];

    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Ascii => "ASCII",
            Self::ShiftJis => "Shift-JIS",
        }
    }

    pub fn encode(self, text: &str) -> Vec<u8> {
        match self {
            Self::Utf8 => text.as_bytes().to_vec(),
            Self::Ascii => text
                .chars()
                .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
                .collect(),
            Self::ShiftJis => {
                let (bytes, _, _) = encoding_rs::SHIFT_JIS.encode(text);
                bytes.into_owned()
            }
        }
    }

    pub fn decode(self, bytes: &[u8]) -> String {
        match self {
            Self::Utf8 => String::from_utf8_lossy(bytes).into_owned(),
            Self::Ascii => bytes
                .iter()
                .map(|&b| if b < 0x80 { b as char } else { '?' })
                .collect(),
            Self::ShiftJis => {
                let (text, _, _) = encoding_rs::SHIFT_JIS.decode(bytes);
                text.into_owned()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ViewMode {
    #[default]
    Text,
    Hex,
}

impl ViewMode {
    pub const ALL: [Self; 2] = [Self::Text, Self::Hex];

    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Hex => "Hex",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TxDelimiter {
    None,
    #[serde(rename = "CR")]
    Cr,
    #[serde(rename = "LF")]
    Lf,
    #[default]
    #[serde(rename = "CRLF")]
    CrLf,
}

impl TxDelimiter {
    pub const ALL: [Self; 4] = [Self::None, Self::Cr, Self::Lf, Self::CrLf];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Cr => "CR",
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
        }
    }

    pub fn bytes(self) -> &'static [u8] {
        match self {
            Self::None => b"",
            Self::Cr => b"\r",
            Self::Lf => b"\n",
            Self::CrLf => b"\r\n",
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Self::None => "",
            Self::Cr => "[CR]",
            Self::Lf => "[LF]",
            Self::CrLf => "[CRLF]",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogCategory {
    Receive,
    Transmit,
    System,
    Error,
}

impl LogCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Receive => "RX",
            Self::Transmit => "TX",
            Self::System => "SYSTEM",
            Self::Error => "ERROR",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LogEntry {
    pub timestamp: DateTime<Local>,
    pub category: LogCategory,
    pub message: String,
}

impl LogEntry {
    pub fn new(category: LogCategory, message: impl Into<String>) -> Self {
        Self {
            timestamp: Local::now(),
            category,
            message: message.into(),
        }
    }

    pub fn timestamp_text(&self) -> String {
        self.timestamp.format("%H:%M:%S%.3f").to_string()
    }

    pub fn to_display_line(&self) -> String {
        format!(
            "[{}] [{}] {}",
            self.timestamp_text(),
            self.category.label(),
            self.message
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_jis_roundtrip() {
        let encoded = TextEncoding::ShiftJis.encode("計測器テスト");
        assert_ne!(encoded, "計測器テスト".as_bytes());
        assert_eq!(TextEncoding::ShiftJis.decode(&encoded), "計測器テスト");
    }

    #[test]
    fn ascii_replaces_non_ascii() {
        assert_eq!(TextEncoding::Ascii.encode("OKあ"), b"OK?");
        assert_eq!(TextEncoding::Ascii.decode(&[b'A', 0xFF, b'B']), "A?B");
    }

    #[test]
    fn tx_delimiters_match_spec() {
        assert_eq!(TxDelimiter::None.bytes(), b"");
        assert_eq!(TxDelimiter::Cr.bytes(), b"\r");
        assert_eq!(TxDelimiter::Lf.bytes(), b"\n");
        assert_eq!(TxDelimiter::CrLf.bytes(), b"\r\n");
    }
}
