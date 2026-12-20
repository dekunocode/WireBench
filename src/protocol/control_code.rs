use super::TextEncoding;

fn lookup_control_code(token: &str) -> Option<u8> {
    let upper = token.to_ascii_uppercase();
    let code = match upper.as_str() {
        "NUL" => 0x00,
        "SOH" => 0x01,
        "STX" => 0x02,
        "ETX" => 0x03,
        "EOT" => 0x04,
        "ENQ" => 0x05,
        "ACK" => 0x06,
        "BEL" => 0x07,
        "BS" => 0x08,
        "TAB" => 0x09,
        "LF" => 0x0A,
        "VT" => 0x0B,
        "FF" => 0x0C,
        "CR" => 0x0D,
        "SO" => 0x0E,
        "SI" => 0x0F,
        "DLE" => 0x10,
        "DC1" => 0x11,
        "DC2" => 0x12,
        "DC3" => 0x13,
        "DC4" => 0x14,
        "NAK" => 0x15,
        "SYN" => 0x16,
        "ETB" => 0x17,
        "CAN" => 0x18,
        "EM" => 0x19,
        "SUB" => 0x1A,
        "ESC" => 0x1B,
        "FS" => 0x1C,
        "GS" => 0x1D,
        "RS" => 0x1E,
        "US" => 0x1F,
        "DEL" => 0x7F,
        _ => {
            if upper.len() == 4 && upper.starts_with("0X") {
                return u8::from_str_radix(&upper[2..], 16).ok();
            }
            return None;
        }
    };
    Some(code)
}

/// Parses mixed text containing control tokens like `[STX]`, `[ETX]`, `[0xFF]`.
/// Unrecognized bracket sequences are preserved verbatim.
pub fn parse_mixed_text(input: &str, encoding: TextEncoding) -> Vec<u8> {
    if input.is_empty() {
        return Vec::new();
    }

    let mut output = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut text_start = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'['
            && let Some(rel_end) = input[i + 1..].find(']')
        {
            let token_end = i + 1 + rel_end;
            let token = &input[i + 1..token_end];
            if !token.is_empty()
                && token.bytes().all(|b| b.is_ascii_alphanumeric())
                && let Some(ctrl_byte) = lookup_control_code(token)
            {
                if text_start < i {
                    output.extend_from_slice(&encoding.encode(&input[text_start..i]));
                }
                output.push(ctrl_byte);
                i = token_end + 1;
                text_start = i;
                continue;
            }
        }
        // Advance to next UTF-8 char boundary.
        i += input[i..].chars().next().map_or(1, char::len_utf8);
    }

    if text_start < input.len() {
        output.extend_from_slice(&encoding.encode(&input[text_start..]));
    }
    output
}

/// Parses space/comma/hyphen-separated 2-digit hex tokens (with optional `0x` prefix).
pub fn parse_hex_bytes(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for raw in input.split(|c: char| c.is_whitespace() || c == ',' || c == '-') {
        if raw.is_empty() {
            continue;
        }
        let hex = raw
            .strip_prefix("0x")
            .or_else(|| raw.strip_prefix("0X"))
            .unwrap_or(raw);
        if hex.len() != 2 {
            return Err(format!("'{raw}' is not a 2-digit hex byte."));
        }
        let value = u8::from_str_radix(hex, 16)
            .map_err(|_| format!("'{raw}' is not a valid hex byte."))?;
        out.push(value);
    }
    Ok(out)
}

/// Formats bytes as uppercase space-separated hex (`"02 41 03"`).
pub fn to_hex(data: &[u8]) -> String {
    if data.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(data.len() * 3 - 1);
    for (idx, &b) in data.iter().enumerate() {
        if idx > 0 {
            out.push(' ');
        }
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02X}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_text_parses_control_codes_and_hex_tokens() {
        let bytes = parse_mixed_text("[STX]CMD[0xFF][etx]", TextEncoding::Utf8);
        assert_eq!(bytes, vec![0x02, b'C', b'M', b'D', 0xFF, 0x03]);
    }

    #[test]
    fn mixed_text_preserves_unknown_brackets() {
        let bytes = parse_mixed_text("A[UNKNOWN]B[0x1]", TextEncoding::Utf8);
        assert_eq!(bytes, b"A[UNKNOWN]B[0x1]");
    }

    #[test]
    fn hex_parser_accepts_delimiters_and_prefixes() {
        let parsed = parse_hex_bytes("0x02, 41-42 0X03").unwrap();
        assert_eq!(parsed, vec![0x02, 0x41, 0x42, 0x03]);
        assert_eq!(to_hex(&parsed), "02 41 42 03");
    }

    #[test]
    fn hex_parser_rejects_invalid_tokens() {
        assert!(parse_hex_bytes("02 F").is_err());
        assert!(parse_hex_bytes("ZZ").is_err());
        assert_eq!(parse_hex_bytes("   ").unwrap(), Vec::<u8>::new());
    }
}
