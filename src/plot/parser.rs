/// Parses a single received text line into `(channel_name, value)` pairs.
///
/// Supported formats:
/// 1. Flat JSON object line: `{"temp": 25.4, "v": 3.31}` (finite numeric fields only)
/// 2. Arduino plotter style: `key:value` / `key=value` (comma, semicolon, space, or tab separated)
/// 3. Plain numeric CSV / whitespace-separated numbers & VISA scientific notation (`+3.3012E+00`)
///    -> auto-named `CH1`, `CH2`, ...
///
/// Non-numeric text lines, `NaN`, and `Inf` are safely ignored.
pub fn parse_numeric_line(line: &str) -> Vec<(String, f64)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }

    // 1. Flat JSON object line
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        return parse_flat_json(trimmed);
    }

    // 2. Arduino plotter style `key:value` or `key=value`
    if let Some(pairs) = try_parse_key_value(trimmed) {
        return pairs;
    }

    // 3. Plain numeric CSV / whitespace / VISA scientific notation
    parse_plain_numeric(trimmed)
}

fn parse_flat_json(trimmed: &str) -> Vec<(String, f64)> {
    let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(trimmed)
    else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for (k, v) in map {
        let key = k.trim();
        if key.is_empty() || key.chars().any(char::is_control) {
            continue;
        }
        if let Some(num) = v.as_f64()
            && num.is_finite()
        {
            out.push((key.to_string(), num));
        }
    }
    out
}

fn is_valid_channel_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
}

fn try_parse_key_value(trimmed: &str) -> Option<Vec<(String, f64)>> {
    if !trimmed.contains(':') && !trimmed.contains('=') {
        return None;
    }

    // Tokenize on `,`, `;`, or whitespace, then join `key:` + `value` when separated by space.
    let raw_tokens: Vec<&str> = trimmed
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();

    if raw_tokens.is_empty() {
        return None;
    }

    let mut pairs: Vec<(String, f64)> = Vec::new();
    let mut i = 0;
    while i < raw_tokens.len() {
        let tok = raw_tokens[i];
        let (key_raw, val_raw) = if let Some(pos) = tok.find([':', '=']) {
            let k = &tok[..pos];
            let v = &tok[pos + 1..];
            if v.is_empty() {
                if i + 1 >= raw_tokens.len() {
                    return None;
                }
                i += 1;
                (k, raw_tokens[i])
            } else {
                (k, v)
            }
        } else if i + 1 < raw_tokens.len()
            && matches!(raw_tokens[i + 1], ":" | "=")
            && i + 2 < raw_tokens.len()
        {
            let k = tok;
            let v = raw_tokens[i + 2];
            i += 2;
            (k, v)
        } else {
            // Unstructured prose mixed with a colon/equals (e.g. "Error: timeout occurred").
            return None;
        };

        if !is_valid_channel_key(key_raw) {
            return None;
        }

        if let Ok(num) = val_raw.parse::<f64>()
            && num.is_finite()
        {
            if let Some(existing) = pairs.iter_mut().find(|(k, _)| k == key_raw) {
                existing.1 = num;
            } else {
                pairs.push((key_raw.to_string(), num));
            }
        }
        i += 1;
    }

    Some(pairs)
}

fn parse_plain_numeric(trimmed: &str) -> Vec<(String, f64)> {
    // Split by comma/semicolon if present; otherwise by whitespace.
    let uses_delim = trimmed.contains(',') || trimmed.contains(';');
    let tokens: Vec<&str> = if uses_delim {
        trimmed
            .split([',', ';'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect()
    } else {
        trimmed.split_whitespace().collect()
    };

    if tokens.is_empty() {
        return Vec::new();
    }

    let mut out = Vec::with_capacity(tokens.len());
    for (idx, tok) in tokens.iter().enumerate() {
        // Reject non-numeric lines as a whole (e.g. `+0,"No error"` or `Keysight,34461A`).
        match tok.parse::<f64>() {
            Ok(v) if v.is_finite() => out.push((format!("CH{}", idx + 1), v)),
            Ok(_) => {
                // Skip NaN/Inf without shifting subsequent channel column numbers.
                continue;
            }
            Err(_) => return Vec::new(),
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_arduino_key_value_formats() {
        assert_eq!(
            parse_numeric_line("temp:25.4, v:3.31"),
            vec![("temp".into(), 25.4), ("v".into(), 3.31)]
        );
        assert_eq!(
            parse_numeric_line("temp: 25.4, v = 3.31\ti_load=-0.125"),
            vec![
                ("temp".into(), 25.4),
                ("v".into(), 3.31),
                ("i_load".into(), -0.125),
            ]
        );
        assert_eq!(
            parse_numeric_line("ch1:1.0 ch2:NaN ch3:inf ch4:-inf ch5:2.5"),
            vec![("ch1".into(), 1.0), ("ch5".into(), 2.5)]
        );
    }

    #[test]
    fn parses_flat_json_numeric_fields_only() {
        let parsed = parse_numeric_line(
            r#"{"temp": 25.4, "v": 3.31, "status": "ok", "bad\nkey": 9.9, "nested": {"x": 1}}"#,
        );
        assert_eq!(parsed, vec![("temp".into(), 25.4), ("v".into(), 3.31)]);
    }

    #[test]
    fn parses_plain_numeric_csv_and_visa_scientific() {
        assert_eq!(
            parse_numeric_line("+3.3012E+00"),
            vec![("CH1".into(), 3.3012)]
        );
        assert_eq!(
            parse_numeric_line("1.25, -4.5e-2, 100"),
            vec![
                ("CH1".into(), 1.25),
                ("CH2".into(), -0.045),
                ("CH3".into(), 100.0),
            ]
        );
        assert_eq!(
            parse_numeric_line("10.0\t20.5 30.25"),
            vec![
                ("CH1".into(), 10.0),
                ("CH2".into(), 20.5),
                ("CH3".into(), 30.25),
            ]
        );
        // NaN in the middle must not shift CH3 to CH2.
        assert_eq!(
            parse_numeric_line("1.0, NaN, 3.0"),
            vec![("CH1".into(), 1.0), ("CH3".into(), 3.0)]
        );
    }

    #[test]
    fn ignores_non_numeric_text_and_nan_inf() {
        assert!(parse_numeric_line("").is_empty());
        assert!(parse_numeric_line("NaN").is_empty());
        assert!(parse_numeric_line("inf").is_empty());
        assert!(parse_numeric_line("-Infinity").is_empty());
        assert!(parse_numeric_line("+0,\"No error\"").is_empty());
        assert!(
            parse_numeric_line("Keysight Technologies,34461A,MY57210001,A.02.17-02.40").is_empty()
        );
        assert!(parse_numeric_line("MOCK_REPLY:*IDN?").is_empty());
        assert!(parse_numeric_line("12:34:56").is_empty());
        assert!(parse_numeric_line("Error: device disconnected").is_empty());
        assert!(parse_numeric_line("Connected Serial COM3").is_empty());
    }
}
