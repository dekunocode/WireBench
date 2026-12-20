use serde::{Deserialize, Serialize};

pub const DEFAULT_MAX_BUFFER_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ReceiveDelimiterMode {
    None,
    #[default]
    Auto,
    #[serde(rename = "CR")]
    Cr,
    #[serde(rename = "LF")]
    Lf,
    #[serde(rename = "CRLF")]
    CrLf,
}

impl ReceiveDelimiterMode {
    pub const ALL: [Self; 5] = [Self::None, Self::Auto, Self::Cr, Self::Lf, Self::CrLf];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Auto => "Auto",
            Self::Cr => "CR",
            Self::Lf => "LF",
            Self::CrLf => "CRLF",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceivedFrame {
    pub payload: Vec<u8>,
    pub delimiter_tag: &'static str,
}

#[derive(Debug)]
pub struct ReceiveFrameAssembler {
    buffer: Vec<u8>,
    max_buffer_bytes: usize,
    pub was_trimmed: bool,
}

impl Default for ReceiveFrameAssembler {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_BUFFER_BYTES)
    }
}

impl ReceiveFrameAssembler {
    pub fn new(max_buffer_bytes: usize) -> Self {
        Self {
            buffer: Vec::new(),
            max_buffer_bytes: max_buffer_bytes.max(16),
            was_trimmed: false,
        }
    }

    pub fn has_pending(&self) -> bool {
        !self.buffer.is_empty()
    }

    pub fn clear(&mut self) {
        self.buffer.clear();
        self.was_trimmed = false;
    }

    pub fn append(&mut self, data: &[u8], mode: ReceiveDelimiterMode) -> Vec<ReceivedFrame> {
        if data.is_empty() {
            return Vec::new();
        }
        if mode == ReceiveDelimiterMode::None {
            self.buffer.clear();
            return vec![ReceivedFrame {
                payload: data.to_vec(),
                delimiter_tag: "",
            }];
        }

        self.buffer.extend_from_slice(data);
        self.trim_if_needed();
        self.extract_frames(mode)
    }

    pub fn flush_pending(&mut self, mode: ReceiveDelimiterMode) -> Option<ReceivedFrame> {
        if self.buffer.is_empty() {
            return None;
        }
        if mode == ReceiveDelimiterMode::Auto && self.buffer.last() == Some(&0x0D) {
            let len = self.buffer.len() - 1;
            let payload = self.buffer[..len].to_vec();
            self.buffer.clear();
            return Some(ReceivedFrame {
                payload,
                delimiter_tag: "[CR]",
            });
        }

        let payload = std::mem::take(&mut self.buffer);
        Some(ReceivedFrame {
            payload,
            delimiter_tag: "",
        })
    }

    fn extract_frames(&mut self, mode: ReceiveDelimiterMode) -> Vec<ReceivedFrame> {
        let mut frames = Vec::new();
        let mut consumed = 0usize;

        while let Some((idx, delim_len, tag)) = self.find_delimiter(consumed, mode) {
            frames.push(ReceivedFrame {
                payload: self.buffer[consumed..idx].to_vec(),
                delimiter_tag: tag,
            });
            consumed = idx + delim_len;
        }

        if consumed > 0 {
            self.buffer.drain(..consumed);
        }

        frames
    }

    fn find_delimiter(
        &self,
        start: usize,
        mode: ReceiveDelimiterMode,
    ) -> Option<(usize, usize, &'static str)> {
        let buf = &self.buffer;
        for i in start..buf.len() {
            let b = buf[i];
            match mode {
                ReceiveDelimiterMode::None => return None,
                ReceiveDelimiterMode::Cr if b == 0x0D => return Some((i, 1, "[CR]")),
                ReceiveDelimiterMode::Lf if b == 0x0A => return Some((i, 1, "[LF]")),
                ReceiveDelimiterMode::CrLf
                    if b == 0x0D && i + 1 < buf.len() && buf[i + 1] == 0x0A =>
                {
                    return Some((i, 2, "[CRLF]"));
                }
                ReceiveDelimiterMode::Auto if b == 0x0D => {
                    if i + 1 >= buf.len() {
                        // Wait for potential trailing LF or flush_pending timeout.
                        return None;
                    }
                    return if buf[i + 1] == 0x0A {
                        Some((i, 2, "[CRLF]"))
                    } else {
                        Some((i, 1, "[CR]"))
                    };
                }
                ReceiveDelimiterMode::Auto if b == 0x0A => return Some((i, 1, "[LF]")),
                _ => {}
            }
        }
        None
    }

    fn trim_if_needed(&mut self) {
        if self.buffer.len() > self.max_buffer_bytes {
            let excess = self.buffer.len() - self.max_buffer_bytes;
            self.buffer.drain(..excess);
            self.was_trimmed = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_mode_splits_split_crlf_across_chunks() {
        let mut asm = ReceiveFrameAssembler::default();
        assert!(asm.append(b"HELLO\r", ReceiveDelimiterMode::Auto).is_empty());
        assert!(asm.has_pending());

        let frames = asm.append(b"\nWORLD\n", ReceiveDelimiterMode::Auto);
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[0].payload, b"HELLO");
        assert_eq!(frames[0].delimiter_tag, "[CRLF]");
        assert_eq!(frames[1].payload, b"WORLD");
        assert_eq!(frames[1].delimiter_tag, "[LF]");
        assert!(!asm.has_pending());
    }

    #[test]
    fn auto_mode_flush_pending_treats_trailing_cr_as_cr_tag() {
        let mut asm = ReceiveFrameAssembler::default();
        assert!(asm.append(b"MEAS\r", ReceiveDelimiterMode::Auto).is_empty());
        let flushed = asm.flush_pending(ReceiveDelimiterMode::Auto).unwrap();
        assert_eq!(flushed.payload, b"MEAS");
        assert_eq!(flushed.delimiter_tag, "[CR]");
    }

    #[test]
    fn buffer_trims_when_exceeding_cap() {
        let mut asm = ReceiveFrameAssembler::new(16);
        let frames = asm.append(b"0123456789ABCDEFGHIJ", ReceiveDelimiterMode::Lf);
        assert!(frames.is_empty());
        assert!(asm.was_trimmed);
        let flushed = asm.flush_pending(ReceiveDelimiterMode::Lf).unwrap();
        assert_eq!(flushed.payload, b"456789ABCDEFGHIJ");
    }

    #[test]
    fn none_mode_passes_raw_chunk_immediately() {
        let mut asm = ReceiveFrameAssembler::default();
        let frames = asm.append(b"RAW\r\n", ReceiveDelimiterMode::None);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0].payload, b"RAW\r\n");
        assert_eq!(frames[0].delimiter_tag, "");
    }
}
