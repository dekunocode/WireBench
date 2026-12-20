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
