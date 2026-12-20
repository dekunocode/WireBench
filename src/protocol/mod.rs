pub mod control_code;
pub mod frame;
pub mod scpi;

use std::collections::VecDeque;

use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};

pub use control_code::{parse_hex_bytes, parse_mixed_text, to_hex};
pub use frame::{ReceiveDelimiterMode, ReceiveFrameAssembler};
pub use scpi::{is_idn_query, parse_idn_display_name, should_visa_read_after_send};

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

/// Keeps raw RX chunks single-line so fixed-height log rows never clip subsequent lines.
pub fn sanitize_single_line_log(text: &str, show_delimiter_tags: bool) -> String {
    if !text.contains(['\r', '\n']) {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + 8);
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                    out.push_str(if show_delimiter_tags { "[CRLF]" } else { " " });
                } else {
                    out.push_str(if show_delimiter_tags { "[CR]" } else { " " });
                }
            }
            '\n' => out.push_str(if show_delimiter_tags { "[LF]" } else { " " }),
            _ => out.push(ch),
        }
    }
    out
}

pub const MAX_LOG_ENTRIES: usize = 2000;
pub const MAX_LOG_BYTES: usize = 16 * 1024 * 1024;

pub fn contains_ascii_case_insensitive(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle_lower.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len())
        .any(|win| win.iter().zip(n).all(|(&a, &b)| a.to_ascii_lowercase() == b))
}

/// Bounded log ring buffer with O(1) eviction and synchronized filtered view.
pub struct LogStore {
    entries: VecDeque<LogEntry>,
    visible_seqs: VecDeque<u64>,
    base_seq: u64,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
    pub filter_rx: bool,
    pub filter_tx: bool,
    pub filter_sys: bool,
    pub filter_err: bool,
    query_lower: String,
}

impl Default for LogStore {
    fn default() -> Self {
        Self::new(MAX_LOG_ENTRIES, MAX_LOG_BYTES)
    }
}

impl LogStore {
    pub fn new(max_entries: usize, max_bytes: usize) -> Self {
        let cap = max_entries.max(1);
        Self {
            entries: VecDeque::with_capacity(cap.min(MAX_LOG_ENTRIES)),
            visible_seqs: VecDeque::with_capacity(cap.min(MAX_LOG_ENTRIES)),
            base_seq: 0,
            total_bytes: 0,
            max_entries: cap,
            max_bytes: max_bytes.max(64),
            filter_rx: true,
            filter_tx: true,
            filter_sys: true,
            filter_err: true,
            query_lower: String::new(),
        }
    }

    pub fn push(&mut self, entry: LogEntry) -> bool {
        let incoming_len = entry.message.len();
        while self.entries.len() >= self.max_entries
            || (!self.entries.is_empty() && self.total_bytes.saturating_add(incoming_len) > self.max_bytes)
        {
            if let Some(evicted) = self.entries.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.message.len());
                if self.visible_seqs.front() == Some(&self.base_seq) {
                    self.visible_seqs.pop_front();
                }
                self.base_seq = self.base_seq.wrapping_add(1);
            }
        }

        let seq = self.base_seq.wrapping_add(self.entries.len() as u64);
        let matched = self.matches_filters(&entry);
        self.total_bytes = self.total_bytes.saturating_add(incoming_len);
        self.entries.push_back(entry);
        if matched {
            self.visible_seqs.push_back(seq);
        }
        matched
    }

    pub fn set_query(&mut self, query: &str) {
        let lowered = query.to_ascii_lowercase();
        if self.query_lower != lowered {
            self.query_lower = lowered;
            self.rebuild_visible();
        }
    }

    pub fn rebuild_visible(&mut self) {
        self.visible_seqs.clear();
        for (idx, entry) in self.entries.iter().enumerate() {
            if self.matches_filters(entry) {
                self.visible_seqs
                    .push_back(self.base_seq.wrapping_add(idx as u64));
            }
        }
    }

    pub fn visible_len(&self) -> usize {
        self.visible_seqs.len()
    }

    pub fn get_visible(&self, row: usize) -> Option<&LogEntry> {
        let seq = *self.visible_seqs.get(row)?;
        let offset = seq.wrapping_sub(self.base_seq) as usize;
        self.entries.get(offset)
    }

    pub fn visible_lines_text(&self) -> String {
        self.visible_seqs
            .iter()
            .filter_map(|&seq| self.entries.get(seq.wrapping_sub(self.base_seq) as usize))
            .map(LogEntry::to_display_line)
            .collect::<Vec<_>>()
            .join("\r\n")
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.visible_seqs.clear();
        self.total_bytes = 0;
    }

    fn matches_filters(&self, entry: &LogEntry) -> bool {
        let cat_ok = match entry.category {
            LogCategory::Receive => self.filter_rx,
            LogCategory::Transmit => self.filter_tx,
            LogCategory::System => self.filter_sys,
            LogCategory::Error => self.filter_err,
        };
        if !cat_ok {
            return false;
        }
        if self.query_lower.is_empty() {
            return true;
        }
        contains_ascii_case_insensitive(&entry.message, &self.query_lower)
            || contains_ascii_case_insensitive(entry.category.label(), &self.query_lower)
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

    #[test]
    fn log_store_evicts_in_o1_while_keeping_filter_view_consistent() {
        let mut store = LogStore::new(3, 1024);
        store.set_query("idn");
        assert!(store.push(LogEntry::new(LogCategory::Transmit, "*IDN?")));
        assert!(!store.push(LogEntry::new(LogCategory::Receive, "OK")));
        assert!(store.push(LogEntry::new(LogCategory::Receive, "Keysight IDN")));
        assert_eq!(store.visible_len(), 2);
        assert_eq!(store.get_visible(0).unwrap().message, "*IDN?");
        assert_eq!(store.get_visible(1).unwrap().message, "Keysight IDN");

        // Pushing a 4th item evicts "*IDN?" from both entries and visible_seqs.
        assert!(!store.push(LogEntry::new(LogCategory::System, "Other")));
        assert_eq!(store.visible_len(), 1);
        assert_eq!(store.get_visible(0).unwrap().message, "Keysight IDN");
    }

    #[test]
    fn sanitize_single_line_log_prevents_multiline_row_clipping() {
        assert_eq!(sanitize_single_line_log("PLAIN", true), "PLAIN");
        assert_eq!(
            sanitize_single_line_log("A\r\nB\nC\r", true),
            "A[CRLF]B[LF]C[CR]"
        );
        assert_eq!(sanitize_single_line_log("A\r\nB\nC\r", false), "A B C ");
    }

    #[test]
    fn log_store_enforces_byte_budget() {
        let mut store = LogStore::new(100, 128);
        store.push(LogEntry::new(LogCategory::Receive, "A".repeat(80)));
        store.push(LogEntry::new(LogCategory::Receive, "B".repeat(80)));
        assert_eq!(store.visible_len(), 1);
        assert_eq!(store.get_visible(0).unwrap().message, "B".repeat(80));
    }
}
