/// Detects whether a SCPI command contains a query `?` outside single/double quotes.
pub fn is_scpi_query(command: &str) -> bool {
    let mut chars = command.chars().peekable();
    let mut quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        if let Some(q) = quote {
            if ch == q {
                if chars.peek() == Some(&q) {
                    chars.next();
                } else {
                    quote = None;
                }
            }
        } else if ch == '\'' || ch == '"' {
            quote = Some(ch);
        } else if ch == '?' {
            return true;
        }
    }
    false
}

/// Detects whether a command is a standard IEEE 488.2 `*IDN?` query.
pub fn is_idn_query(command: &str) -> bool {
    command.trim().eq_ignore_ascii_case("*IDN?")
}

/// Determines whether a VISA send should be immediately followed by a `viRead`.
/// `force_read` is only true for explicit actions such as `*IDN? Check`.
pub fn should_visa_read_after_send(
    raw: &str,
    force_read: bool,
    is_hex_send: bool,
    auto_read_query: bool,
) -> bool {
    force_read || (!is_hex_send && auto_read_query && is_scpi_query(raw))
}

/// Parses a standard IEEE 488.2 `*IDN?` response (`Manufacturer,Model,Serial,Firmware`)
/// and returns `"{Manufacturer} {Model}"`.
pub fn parse_idn_display_name(response: &str) -> Option<String> {
    let trimmed = response.trim();
    if trimmed.chars().any(char::is_control) {
        return None;
    }
    let fields: Vec<&str> = trimmed.split(',').map(str::trim).collect();
    if fields.len() != 4 || fields[0].is_empty() || fields[1].is_empty() {
        return None;
    }
    Some(format!("{} {}", fields[0], fields[1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scpi_query_detector_ignores_quoted_question_marks() {
        assert!(is_scpi_query("*IDN?"));
        assert!(is_scpi_query("SYST:ERR?"));
        assert!(is_scpi_query("DISP:TEXT \"OK?\" ; *OPC?"));
        assert!(!is_scpi_query("DISP:TEXT \"READY?\""));
        assert!(!is_scpi_query("DISP:TEXT 'IS ''IT''?'"));
        assert!(!is_scpi_query("*RST"));
    }

    #[test]
    fn idn_query_and_visa_read_after_send_rules() {
        assert!(is_idn_query("*IDN?"));
        assert!(is_idn_query("  *idn?  "));
        assert!(!is_idn_query("*RST"));

        // Explicit force_read (*IDN? Check) reads even when auto-read is disabled.
        assert!(should_visa_read_after_send("*IDN?", true, false, false));
        // Normal *IDN? respects auto_read_query = false.
        assert!(!should_visa_read_after_send("*IDN?", false, false, false));
        // Normal query with auto_read_query = true triggers read in Text mode, not Hex mode.
        assert!(should_visa_read_after_send("MEAS:VOLT:DC?", false, false, true));
        assert!(!should_visa_read_after_send("3F", false, true, true));
        // Non-query commands do not auto-read.
        assert!(!should_visa_read_after_send("*RST", false, false, true));
    }

    #[test]
    fn idn_parser_extracts_manufacturer_and_model() {
        assert_eq!(
            parse_idn_display_name("Keysight Technologies,34461A,MY57210001,A.02.17-02.40\r\n"),
            Some("Keysight Technologies 34461A".into())
        );
        assert_eq!(parse_idn_display_name("Invalid response"), None);
        assert_eq!(parse_idn_display_name(" ,Model,123,1.0"), None);
        assert_eq!(parse_idn_display_name("Mfg,Model\x07,123,1.0"), None);
    }
}
