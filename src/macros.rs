use serde::{Deserialize, Serialize};

use crate::protocol::{TextEncoding, TxDelimiter, parse_hex_bytes, parse_mixed_text, to_hex};

pub const MACRO_REPEAT_OPTIONS_MS: [u64; 5] = [100, 250, 500, 1000, 2000];
pub const DEFAULT_MACRO_REPEAT_MS: u64 = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MacroPayloadFormat {
    #[default]
    #[serde(rename = "ascii")]
    Ascii,
    #[serde(rename = "hex")]
    Hex,
}

impl MacroPayloadFormat {
    pub const ALL: [Self; 2] = [Self::Ascii, Self::Hex];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ascii => "ASCII",
            Self::Hex => "HEX",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MacroItem {
    pub id: u64,
    pub name: String,
    pub payload: String,
    pub format: MacroPayloadFormat,
    pub delimiter: TxDelimiter,
    pub repeat_ms: u64,
}

impl Default for MacroItem {
    fn default() -> Self {
        Self {
            id: 1,
            name: "Macro".into(),
            payload: String::new(),
            format: MacroPayloadFormat::Ascii,
            delimiter: TxDelimiter::CrLf,
            repeat_ms: DEFAULT_MACRO_REPEAT_MS,
        }
    }
}

impl MacroItem {
    pub fn format_badge(&self) -> String {
        match self.format {
            MacroPayloadFormat::Hex => "HEX".into(),
            MacroPayloadFormat::Ascii => {
                if self.delimiter == TxDelimiter::None {
                    "TXT".into()
                } else {
                    format!("TXT+{}", self.delimiter.label())
                }
            }
        }
    }

    pub fn repeat_label(&self) -> String {
        if self.repeat_ms >= 1000 && self.repeat_ms.is_multiple_of(1000) {
            format!("{}s", self.repeat_ms / 1000)
        } else {
            format!("{}ms", self.repeat_ms)
        }
    }
}

pub fn default_macros() -> Vec<MacroItem> {
    vec![
        MacroItem {
            id: 1,
            name: "*IDN?".into(),
            payload: "*IDN?".into(),
            format: MacroPayloadFormat::Ascii,
            delimiter: TxDelimiter::Lf,
            repeat_ms: 1000,
        },
        MacroItem {
            id: 2,
            name: "STATUS".into(),
            payload: "STATUS".into(),
            format: MacroPayloadFormat::Ascii,
            delimiter: TxDelimiter::CrLf,
            repeat_ms: 500,
        },
        MacroItem {
            id: 3,
            name: "TEMP?".into(),
            payload: "TEMP?".into(),
            format: MacroPayloadFormat::Ascii,
            delimiter: TxDelimiter::CrLf,
            repeat_ms: 250,
        },
        MacroItem {
            id: 4,
            name: "FAULT".into(),
            payload: "FAULT".into(),
            format: MacroPayloadFormat::Ascii,
            delimiter: TxDelimiter::CrLf,
            repeat_ms: 1000,
        },
        MacroItem {
            id: 5,
            name: "PING HEX".into(),
            payload: "02 50 49 4E 47 03".into(),
            format: MacroPayloadFormat::Hex,
            delimiter: TxDelimiter::None,
            repeat_ms: 500,
        },
    ]
}

/// Encodes a `MacroItem` into raw wire bytes and a human-readable TX log display string.
pub fn encode_macro_payload(
    item: &MacroItem,
    encoding: TextEncoding,
    show_delimiter_tags: bool,
) -> Result<(Vec<u8>, String), String> {
    match item.format {
        MacroPayloadFormat::Hex => {
            let bytes = parse_hex_bytes(&item.payload)?;
            if bytes.is_empty() {
                return Err("HEX macro payload is empty.".into());
            }
            let display = to_hex(&bytes);
            Ok((bytes, display))
        }
        MacroPayloadFormat::Ascii => {
            let mut bytes = parse_mixed_text(&item.payload, encoding);
            bytes.extend_from_slice(item.delimiter.bytes());
            if bytes.is_empty() {
                return Err("ASCII macro payload is empty.".into());
            }
            let mut display = item.payload.clone();
            if show_delimiter_tags {
                display.push_str(item.delimiter.tag());
            }
            Ok((bytes, display))
        }
    }
}

pub fn sanitize_macros(macros: &mut Vec<MacroItem>) {
    let mut next_id = macros.iter().map(|m| m.id).max().unwrap_or(0) + 1;
    let mut seen_ids = std::collections::HashSet::new();
    macros.retain(|m| !m.name.trim().is_empty() && !m.payload.trim().is_empty());
    for item in macros.iter_mut() {
        if item.id == 0 || !seen_ids.insert(item.id) {
            item.id = next_id;
            next_id += 1;
            seen_ids.insert(item.id);
        }
        if !MACRO_REPEAT_OPTIONS_MS.contains(&item.repeat_ms) {
            item.repeat_ms = DEFAULT_MACRO_REPEAT_MS;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_ascii_macro_with_delimiter_and_control_tokens() {
        let item = MacroItem {
            id: 1,
            name: "Frame".into(),
            payload: "[STX]READ[ETX]".into(),
            format: MacroPayloadFormat::Ascii,
            delimiter: TxDelimiter::CrLf,
            repeat_ms: 500,
        };
        let (bytes, disp) = encode_macro_payload(&item, TextEncoding::Utf8, true).unwrap();
        assert_eq!(bytes, vec![0x02, b'R', b'E', b'A', b'D', 0x03, b'\r', b'\n']);
        assert_eq!(disp, "[STX]READ[ETX][CRLF]");

        let (_, disp_no_tag) = encode_macro_payload(&item, TextEncoding::Utf8, false).unwrap();
        assert_eq!(disp_no_tag, "[STX]READ[ETX]");
    }

    #[test]
    fn encodes_hex_macro_and_rejects_invalid_hex() {
        let ok_item = MacroItem {
            id: 2,
            name: "Ping".into(),
            payload: "0x02, 50-49 03".into(),
            format: MacroPayloadFormat::Hex,
            delimiter: TxDelimiter::CrLf, // ignored for HEX
            repeat_ms: 100,
        };
        let (bytes, disp) = encode_macro_payload(&ok_item, TextEncoding::Utf8, true).unwrap();
        assert_eq!(bytes, vec![0x02, 0x50, 0x49, 0x03]);
        assert_eq!(disp, "02 50 49 03");

        let bad_item = MacroItem {
            id: 3,
            name: "Bad".into(),
            payload: "GG 01".into(),
            format: MacroPayloadFormat::Hex,
            delimiter: TxDelimiter::None,
            repeat_ms: 100,
        };
        assert!(encode_macro_payload(&bad_item, TextEncoding::Utf8, true).is_err());

        let empty_hex = MacroItem {
            id: 4,
            name: "Empty".into(),
            payload: "   ".into(),
            format: MacroPayloadFormat::Hex,
            delimiter: TxDelimiter::None,
            repeat_ms: 100,
        };
        assert!(encode_macro_payload(&empty_hex, TextEncoding::Utf8, true).is_err());
    }

    #[test]
    fn sanitizes_duplicate_ids_and_invalid_intervals() {
        let mut items = vec![
            MacroItem {
                id: 0,
                name: "A".into(),
                payload: "AT".into(),
                repeat_ms: 9999,
                ..MacroItem::default()
            },
            MacroItem {
                id: 1,
                name: "B".into(),
                payload: "OK".into(),
                repeat_ms: 100,
                ..MacroItem::default()
            },
            MacroItem {
                id: 1,
                name: "   ".into(),
                payload: "DROP".into(),
                ..MacroItem::default()
            },
        ];
        sanitize_macros(&mut items);
        assert_eq!(items.len(), 2);
        assert_ne!(items[0].id, items[1].id);
        assert_eq!(items[0].repeat_ms, DEFAULT_MACRO_REPEAT_MS);
        assert_eq!(items[1].repeat_ms, 100);
    }
}
