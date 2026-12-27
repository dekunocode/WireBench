/// Synthetic multi-channel sensor waveform generator for the 3-second zero-hardware demo stream.
#[derive(Debug, Default)]
pub struct DemoStreamGenerator {
    tick: u64,
}

impl DemoStreamGenerator {
    pub fn new() -> Self {
        Self { tick: 0 }
    }

    /// Generates the next tick's simulated lines (in `key=val` telemetry format, with periodic
    /// thermal spike > 80°C and accompanying `ERROR:` line so both numeric and string triggers
    /// can be verified immediately).
    pub fn next_lines(&mut self) -> Vec<String> {
        let k = self.tick;
        self.tick = self.tick.wrapping_add(1);

        let t = k as f64 * 0.12;
        let phase = k % 70;
        let is_spike = (26..=29).contains(&phase);

        let base_temp = 28.5 + 8.0 * (t * 0.65).sin() + 2.2 * (t * 1.9).cos();
        let temp = if is_spike {
            84.5 + (phase - 26) as f64 * 1.6
        } else {
            base_temp
        };
        let hum = 54.0 + 4.5 * (t * 0.35 + 0.8).sin();
        let volt = if is_spike {
            2.94 - 0.03 * (phase - 26) as f64
        } else {
            3.30 + 0.06 * (t * 1.4).sin()
        };
        let curr = if is_spike {
            0.42 + 0.02 * (phase - 26) as f64
        } else {
            0.16 + 0.04 * (t * 2.1).cos()
        };

        let mut lines = vec![format!(
            "temp={temp:.2} hum={hum:.1} volt={volt:.3} curr={curr:.3}"
        )];

        if phase == 27 {
            lines.push(format!(
                "ERROR: OVERTEMP_FAULT temp={temp:.2}C volt={volt:.3}V"
            ));
        }

        lines
    }

    /// Produces a deterministic synthetic reply when a user sends a command or macro in Demo mode.
    pub fn reply_for_command(&self, raw_bytes: &[u8], display_text: &str) -> String {
        let trimmed = display_text
            .replace("[CRLF]", "")
            .replace("[CR]", "")
            .replace("[LF]", "")
            .trim()
            .to_ascii_uppercase();
        if trimmed == "*IDN?" {
            "WireBench,DemoSensor-4CH,WB-040,v0.4.0".into()
        } else if trimmed == "STATUS" {
            format!("OK: DEMO_STREAM_ACTIVE tick={} ch=4", self.tick)
        } else if trimmed == "TEMP?" {
            let t = self.tick as f64 * 0.12;
            let temp = 28.5 + 8.0 * (t * 0.65).sin();
            format!("temp={temp:.2}")
        } else if trimmed == "FAULT" {
            "ERROR: TEST_FAULT_INJECTED temp=88.4 volt=2.85".into()
        } else if raw_bytes == [0x02, 0x50, 0x49, 0x4E, 0x47, 0x03] {
            "PONG: HEX_ACK 02 50 4F 4E 47 03".into()
        } else {
            format!("ACK: {trimmed} ({} bytes)", raw_bytes.len())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plot::parse_numeric_line;

    #[test]
    fn demo_stream_produces_4_channels_and_anomaly_spike_with_error_line() {
        let mut generator = DemoStreamGenerator::new();
        let mut saw_spike = false;
        let mut saw_error = false;
        for _ in 0..35 {
            let lines = generator.next_lines();
            assert!(!lines.is_empty());
            let pairs = parse_numeric_line(&lines[0]);
            assert_eq!(pairs.len(), 4);
            assert_eq!(pairs[0].0, "temp");
            if pairs[0].1 > 80.0 {
                saw_spike = true;
            }
            if lines.iter().any(|l| l.contains("ERROR:")) {
                saw_error = true;
            }
        }
        assert!(saw_spike, "demo stream must emit a >80C temp spike");
        assert!(saw_error, "demo stream must emit an ERROR fault line");
    }

    #[test]
    fn demo_reply_handles_ascii_and_hex_macros() {
        let generator = DemoStreamGenerator::new();
        assert!(generator.reply_for_command(b"*IDN?\n", "*IDN?[LF]").contains("WireBench"));
        assert!(generator.reply_for_command(b"FAULT\r\n", "FAULT[CRLF]").contains("ERROR:"));
        assert!(
            generator
                .reply_for_command(&[0x02, 0x50, 0x49, 0x4E, 0x47, 0x03], "02 50 49 4E 47 03")
                .contains("PONG")
        );
    }
}
