use std::fs;
use std::path::Path;

const MAX_IMPORT_FILE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetectedFormat {
    Json,
    KeyValue,
    ArduinoPlotter,
    Csv,
}

impl DetectedFormat {
    pub fn badge_label(self) -> &'static str {
        match self {
            Self::Json => "JSON",
            Self::KeyValue => "key=val",
            Self::ArduinoPlotter => "Arduino",
            Self::Csv => "CSV",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedTelemetry {
    pub format: DetectedFormat,
    pub pairs: Vec<(String, f64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedCsvRow {
    pub elapsed_s: Option<f64>,
    pub pairs: Vec<(String, f64)>,
}

/// Tracks optional CSV column headers (e.g. `temp,hum,volt` or `timestamp_iso8601,elapsed_s,temp,v`)
/// so subsequent plain numeric CSV rows automatically receive meaningful channel names.
#[derive(Debug, Default, Clone)]
pub struct CsvHeaderTracker {
    headers: Vec<String>,
    elapsed_col: Option<usize>,
    skip_cols: Vec<usize>,
}

impl CsvHeaderTracker {
    pub fn reset(&mut self) {
        self.headers.clear();
        self.elapsed_col = None;
        self.skip_cols.clear();
    }

    /// Attempts to register a CSV header row. Returns `true` if the line looked like a header.
    pub fn try_consume_header(&mut self, line: &str) -> bool {
        let trimmed = line.trim().trim_start_matches('\u{FEFF}');
        if trimmed.is_empty()
            || trimmed.starts_with('{')
            || trimmed.starts_with('#')
            || trimmed.contains(':')
            || trimmed.contains('=')
        {
            return false;
        }
        let delim = if trimmed.contains(',') {
            ','
        } else if trimmed.contains('\t') {
            '\t'
        } else if trimmed.contains(';') {
            ';'
        } else {
            return false;
        };
        let cols: Vec<String> = trimmed
            .split(delim)
            .map(|c| c.trim().trim_matches('"').to_string())
            .collect();
        if cols.len() < 2 {
            return false;
        }
        // Every column must look like a clean identifier header (not a number).
        if !cols.iter().all(|c| !c.is_empty() && is_valid_channel_key(c)) {
            return false;
        }

        let mut elapsed_col = None;
        let mut skip_cols = Vec::new();
        for (idx, col) in cols.iter().enumerate() {
            let lc = col.to_ascii_lowercase();
            if matches!(lc.as_str(), "elapsed_s" | "elapsed" | "time_s" | "time" | "t") {
                elapsed_col = Some(idx);
                skip_cols.push(idx);
            } else if matches!(
                lc.as_str(),
                "timestamp" | "timestamp_iso8601" | "datetime" | "trigger_marker" | "marker"
            ) {
                skip_cols.push(idx);
            }
        }
        // Must leave at least one data channel column
        if skip_cols.len() >= cols.len() {
            return false;
        }

        self.headers = cols;
        self.elapsed_col = elapsed_col;
        self.skip_cols = skip_cols;
        true
    }

    /// Parses a CSV numeric row using tracked headers (if active).
    pub fn parse_csv_row(&self, trimmed: &str) -> Option<ParsedCsvRow> {
        if self.headers.is_empty() {
            return None;
        }
        let uses_delim = trimmed.contains(',') || trimmed.contains(';') || trimmed.contains('\t');
        if !uses_delim {
            return None;
        }
        let tokens: Vec<&str> = if trimmed.contains(',') {
            trimmed.split(',').map(str::trim).collect()
        } else if trimmed.contains(';') {
            trimmed.split(';').map(str::trim).collect()
        } else {
            trimmed.split('\t').map(str::trim).collect()
        };
        if tokens.len() < 2 || tokens.len() > self.headers.len() {
            return None;
        }

        let elapsed = self
            .elapsed_col
            .and_then(|idx| tokens.get(idx))
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|v| v.is_finite());

        let mut pairs = Vec::new();
        let mut matched_any = false;
        for (idx, name) in self.headers.iter().enumerate() {
            if self.skip_cols.contains(&idx) {
                continue;
            }
            let Some(tok) = tokens.get(idx) else {
                continue;
            };
            if tok.is_empty() {
                continue;
            }
            match tok.parse::<f64>() {
                Ok(v) if v.is_finite() => {
                    pairs.push((name.clone(), v));
                    matched_any = true;
                }
                Ok(_) => continue,
                Err(_) => return None,
            }
        }
        if matched_any {
            Some(ParsedCsvRow {
                elapsed_s: elapsed,
                pairs,
            })
        } else {
            None
        }
    }
}

/// Parses a single received text line into `(channel_name, value)` pairs (test helper).
#[cfg(test)]
pub fn parse_numeric_line(line: &str) -> Vec<(String, f64)> {
    parse_telemetry_line(line)
        .map(|t| t.pairs)
        .unwrap_or_default()
}

/// Parses a single received text line with zero-config format auto-inference.
///
/// Supported formats:
/// 1. Flat JSON object line: `{"temp": 25.4, "v": 3.31}` (finite numeric fields only)
/// 2. Arduino Serial Plotter (`key:value`) and `key=value` formats (comma, semicolon, space, or tab separated)
/// 3. Plain numeric CSV / whitespace-separated numbers & VISA scientific notation (`+3.3012E+00`)
///    -> auto-named `CH1`, `CH2`, ...
pub fn parse_telemetry_line(line: &str) -> Option<ParsedTelemetry> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    // 1. Flat JSON object line
    if trimmed.starts_with('{') && trimmed.ends_with('}') {
        let pairs = parse_flat_json(trimmed);
        return (!pairs.is_empty()).then_some(ParsedTelemetry {
            format: DetectedFormat::Json,
            pairs,
        });
    }

    // 2. Arduino plotter (`key:val`) or `key=val`
    if let Some((fmt, pairs)) = try_parse_key_value_with_format(trimmed) {
        return (!pairs.is_empty()).then_some(ParsedTelemetry { format: fmt, pairs });
    }

    // 3. Plain numeric CSV / whitespace / VISA scientific notation
    let pairs = parse_plain_numeric(trimmed);
    (!pairs.is_empty()).then_some(ParsedTelemetry {
        format: DetectedFormat::Csv,
        pairs,
    })
}

/// Strips common WireBench log prefixes like `[12:34:56.789] [RX] ` or `[  12.345s] ` and trailing `[CRLF]`.
pub fn strip_log_line_envelope(line: &str) -> &str {
    let mut s = line.trim();
    // Strip leading `[...] ` prefixes (up to 2, e.g. `[12:00:00.000] [RX] `)
    for _ in 0..2 {
        if let Some(rest) = s.strip_prefix('[')
            && let Some(end) = rest.find(']')
            && end < 24
        {
            let after = rest[end + 1..].trim_start();
            if !after.is_empty() {
                s = after;
                continue;
            }
        }
        break;
    }
    for tag in ["[CRLF]", "[CR]", "[LF]"] {
        if let Some(stripped) = s.strip_suffix(tag) {
            s = stripped.trim_end();
        }
    }
    s
}

#[derive(Debug, Clone)]
pub struct ImportedRow {
    pub raw_line: String,
    pub elapsed_s: f64,
    pub pairs: Vec<(String, f64)>,
}

#[derive(Debug, Clone)]
pub struct ImportedFileData {
    pub rows: Vec<ImportedRow>,
    pub detected_format: Option<DetectedFormat>,
    pub total_points: usize,
}

/// Parses an imported `.csv` / `.log` / `.txt` text payload into log rows + auto-inferred waveform samples.
pub fn parse_import_text(content: &str) -> ImportedFileData {
    let cleaned = content.strip_prefix('\u{FEFF}').unwrap_or(content);
    let mut tracker = CsvHeaderTracker::default();
    let mut rows = Vec::new();
    let mut detected_format = None;
    let mut total_points = 0usize;
    let mut synthetic_t = 0.0_f64;

    for raw_line in cleaned.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if tracker.try_consume_header(trimmed) {
            continue;
        }

        let payload = strip_log_line_envelope(trimmed);
        if let Some(csv_row) = tracker.parse_csv_row(payload) {
            let t = csv_row.elapsed_s.unwrap_or_else(|| {
                let v = synthetic_t;
                synthetic_t += 0.1;
                v
            });
            synthetic_t = t + 0.1;
            detected_format.get_or_insert(DetectedFormat::Csv);
            total_points += 1;
            rows.push(ImportedRow {
                raw_line: trimmed.to_string(),
                elapsed_s: t,
                pairs: csv_row.pairs,
            });
        } else if let Some(parsed) = parse_telemetry_line(payload) {
            let t = synthetic_t;
            synthetic_t += 0.1;
            detected_format.get_or_insert(parsed.format);
            total_points += 1;
            rows.push(ImportedRow {
                raw_line: trimmed.to_string(),
                elapsed_s: t,
                pairs: parsed.pairs,
            });
        } else {
            let t = synthetic_t;
            synthetic_t += 0.1;
            rows.push(ImportedRow {
                raw_line: trimmed.to_string(),
                elapsed_s: t,
                pairs: Vec::new(),
            });
        }
    }

    ImportedFileData {
        rows,
        detected_format,
        total_points,
    }
}

pub fn import_log_or_csv_file(path: &Path) -> Result<ImportedFileData, String> {
    let meta = fs::metadata(path)
        .map_err(|e| format!("Failed to read file metadata '{}': {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("Not a regular file: '{}'", path.display()));
    }
    if meta.len() > MAX_IMPORT_FILE_BYTES {
        return Err(format!(
            "File exceeds 16 MiB import limit ({} bytes).",
            meta.len()
        ));
    }
    let bytes = fs::read(path)
        .map_err(|e| format!("Failed to read file '{}': {e}", path.display()))?;
    let text = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(err) => {
            let (decoded, _, _) = encoding_rs::SHIFT_JIS.decode(err.as_bytes());
            decoded.into_owned()
        }
    };
    Ok(parse_import_text(&text))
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

fn try_parse_key_value_with_format(trimmed: &str) -> Option<(DetectedFormat, Vec<(String, f64)>)> {
    if !trimmed.contains(':') && !trimmed.contains('=') {
        return None;
    }

    let raw_tokens: Vec<&str> = trimmed
        .split(|c: char| c == ',' || c == ';' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();

    if raw_tokens.is_empty() {
        return None;
    }

    let mut pairs: Vec<(String, f64)> = Vec::new();
    let mut saw_colon = false;
    let mut saw_equals = false;
    let mut i = 0;
    while i < raw_tokens.len() {
        let tok = raw_tokens[i];
        let (key_raw, val_raw, sep) = if let Some(pos) = tok.find([':', '=']) {
            let sep_ch = tok.as_bytes()[pos] as char;
            let k = &tok[..pos];
            let v = &tok[pos + 1..];
            if v.is_empty() {
                if i + 1 >= raw_tokens.len() {
                    return None;
                }
                i += 1;
                (k, raw_tokens[i], sep_ch)
            } else {
                (k, v, sep_ch)
            }
        } else if i + 1 < raw_tokens.len()
            && matches!(raw_tokens[i + 1], ":" | "=")
            && i + 2 < raw_tokens.len()
        {
            let k = tok;
            let sep_ch = raw_tokens[i + 1].as_bytes()[0] as char;
            let v = raw_tokens[i + 2];
            i += 2;
            (k, v, sep_ch)
        } else {
            return None;
        };

        if !is_valid_channel_key(key_raw) {
            return None;
        }
        if sep == ':' {
            saw_colon = true;
        } else {
            saw_equals = true;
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

    let fmt = if saw_colon && !saw_equals {
        DetectedFormat::ArduinoPlotter
    } else {
        DetectedFormat::KeyValue
    };
    Some((fmt, pairs))
}

fn parse_plain_numeric(trimmed: &str) -> Vec<(String, f64)> {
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
        match tok.parse::<f64>() {
            Ok(v) if v.is_finite() => out.push((format!("CH{}", idx + 1), v)),
            Ok(_) => continue,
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
        let arduino = parse_telemetry_line("temp:25.4, v:3.31").unwrap();
        assert_eq!(arduino.format, DetectedFormat::ArduinoPlotter);
        assert_eq!(arduino.pairs, vec![("temp".into(), 25.4), ("v".into(), 3.31)]);

        let kv = parse_telemetry_line("temp=25.4 hum=60.1").unwrap();
        assert_eq!(kv.format, DetectedFormat::KeyValue);
        assert_eq!(kv.pairs, vec![("temp".into(), 25.4), ("hum".into(), 60.1)]);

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
        let parsed = parse_telemetry_line(
            r#"{"temp": 25.4, "v": 3.31, "status": "ok", "bad\nkey": 9.9, "nested": {"x": 1}}"#,
        )
        .unwrap();
        assert_eq!(parsed.format, DetectedFormat::Json);
        assert_eq!(parsed.pairs, vec![("temp".into(), 25.4), ("v".into(), 3.31)]);
    }

    #[test]
    fn parses_plain_numeric_csv_and_visa_scientific() {
        let sci = parse_telemetry_line("+3.3012E+00").unwrap();
        assert_eq!(sci.format, DetectedFormat::Csv);
        assert_eq!(sci.pairs, vec![("CH1".into(), 3.3012)]);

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

    #[test]
    fn imports_csv_with_header_and_wirebench_logs() {
        let csv = "\u{FEFF}timestamp_iso8601,elapsed_s,temp,volt\r\n2026-12-27T10:00:00.000+09:00,0.500,25.4,3.31\r\n2026-12-27T10:00:01.000+09:00,1.500,26.1,3.29\r\n";
        let imported = parse_import_text(csv);
        assert_eq!(imported.detected_format, Some(DetectedFormat::Csv));
        assert_eq!(imported.total_points, 2);
        assert_eq!(imported.rows[0].elapsed_s, 0.5);
        assert_eq!(
            imported.rows[0].pairs,
            vec![("temp".into(), 25.4), ("volt".into(), 3.31)]
        );
        assert_eq!(imported.rows[1].elapsed_s, 1.5);

        let log = "[10:00:00.100] [RX] temp=25.4 hum=60.1[CRLF]\n[10:00:00.200] [RX] {\"temp\":26.0,\"v\":3.3}\n";
        let imported_log = parse_import_text(log);
        assert_eq!(imported_log.detected_format, Some(DetectedFormat::KeyValue));
        assert_eq!(imported_log.total_points, 2);
        assert_eq!(
            imported_log.rows[0].pairs,
            vec![("temp".into(), 25.4), ("hum".into(), 60.1)]
        );
        assert_eq!(
            imported_log.rows[1].pairs,
            vec![("temp".into(), 26.0), ("v".into(), 3.3)]
        );
    }
}
