use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use chrono::{Local, SecondsFormat};

use crate::plot::MAX_PLOT_CHANNELS;

const FLUSH_EVERY_ROWS: usize = 10;

/// Streaming CSV logger with ISO-8601 timestamps, elapsed seconds, and ordered/dynamic columns.
pub struct CsvLogger {
    path: PathBuf,
    writer: Option<BufWriter<File>>,
    columns: Vec<String>,
    header_written: bool,
    header_dirty: bool,
    started_at: Instant,
    rows_written: usize,
    rows_since_flush: usize,
}

impl CsvLogger {
    pub fn start(path: PathBuf, initial_columns: Vec<String>) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create CSV directory: {e}"))?;
        }
        let file = File::create(&path)
            .map_err(|e| format!("Failed to create CSV file {}: {e}", path.display()))?;
        let mut columns = Vec::new();
        for col in initial_columns {
            if !col.is_empty()
                && columns.len() < MAX_PLOT_CHANNELS
                && !columns.iter().any(|c| c == &col)
            {
                columns.push(col);
            }
        }
        let mut logger = Self {
            path,
            writer: Some(BufWriter::new(file)),
            columns,
            header_written: false,
            header_dirty: false,
            started_at: Instant::now(),
            rows_written: 0,
            rows_since_flush: 0,
        };
        // If columns are already known when recording starts, write the header immediately.
        if !logger.columns.is_empty() {
            logger.write_header_line()?;
        }
        Ok(logger)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn rows_written(&self) -> usize {
        self.rows_written
    }

    pub fn write_sample(&mut self, pairs: &[(String, f64)]) -> Result<(), String> {
        if pairs.is_empty() {
            return Ok(());
        }
        let timestamp = Local::now().to_rfc3339_opts(SecondsFormat::Millis, false);
        let elapsed = self.started_at.elapsed().as_secs_f64();
        self.write_sample_with_meta(&timestamp, elapsed, pairs)
    }

    pub fn write_sample_with_meta(
        &mut self,
        timestamp_iso: &str,
        elapsed_sec: f64,
        pairs: &[(String, f64)],
    ) -> Result<(), String> {
        if self.writer.is_none()
            || !elapsed_sec.is_finite()
            || !pairs
                .iter()
                .any(|(name, v)| !name.is_empty() && v.is_finite())
        {
            return Ok(());
        }

        let mut added_col = false;
        for (name, val) in pairs {
            if !val.is_finite() || name.is_empty() {
                continue;
            }
            if !self.columns.iter().any(|c| c == name) && self.columns.len() < MAX_PLOT_CHANNELS {
                self.columns.push(name.clone());
                added_col = true;
            }
        }

        // Skip writing an all-empty row if every pair exceeded MAX_PLOT_CHANNELS.
        if !pairs
            .iter()
            .any(|(k, v)| v.is_finite() && self.columns.iter().any(|c| c == k))
        {
            return Ok(());
        }

        if !self.header_written {
            self.write_header_line()?;
        } else if added_col {
            self.header_dirty = true;
        }

        let mut line = String::with_capacity(64 + self.columns.len() * 12);
        push_csv_field(&mut line, timestamp_iso);
        line.push(',');
        line.push_str(&format!("{elapsed_sec:.3}"));

        for col in &self.columns {
            line.push(',');
            if let Some((_, val)) = pairs.iter().rev().find(|(k, v)| k == col && v.is_finite()) {
                line.push_str(&format!("{val}"));
            }
        }
        line.push_str("\r\n");

        let w = self
            .writer
            .as_mut()
            .ok_or_else(|| "CSV writer is closed".to_string())?;
        w.write_all(line.as_bytes())
            .map_err(|e| format!("Failed to write CSV row: {e}"))?;

        self.rows_written += 1;
        self.rows_since_flush += 1;
        if self.rows_since_flush >= FLUSH_EVERY_ROWS {
            w.flush()
                .map_err(|e| format!("Failed to flush CSV file: {e}"))?;
            self.rows_since_flush = 0;
        }
        Ok(())
    }

    pub fn finish(&mut self) -> Result<usize, String> {
        if let Some(mut w) = self.writer.take() {
            if !self.header_written {
                let header = self.build_header_line();
                w.write_all(header.as_bytes())
                    .map_err(|e| format!("Failed to write CSV header: {e}"))?;
                self.header_written = true;
            }
            w.flush()
                .map_err(|e| format!("Failed to flush CSV on close: {e}"))?;
            drop(w);

            if self.header_dirty {
                self.rewrite_header_with_all_columns()?;
                self.header_dirty = false;
            }
        }
        Ok(self.rows_written)
    }

    fn write_header_line(&mut self) -> Result<(), String> {
        let header = self.build_header_line();
        let w = self
            .writer
            .as_mut()
            .ok_or_else(|| "CSV writer is closed".to_string())?;
        w.write_all(header.as_bytes())
            .map_err(|e| format!("Failed to write CSV header: {e}"))?;
        w.flush()
            .map_err(|e| format!("Failed to flush CSV header: {e}"))?;
        self.header_written = true;
        Ok(())
    }

    fn build_header_line(&self) -> String {
        let mut header = String::from("timestamp_iso8601,elapsed_s");
        for col in &self.columns {
            header.push(',');
            push_csv_field(&mut header, col);
        }
        header.push_str("\r\n");
        header
    }

    /// Rewrites only the first header line via a sibling temp file if new columns appeared mid-stream.
    fn rewrite_header_with_all_columns(&self) -> Result<(), String> {
        let mut tmp_os = self.path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp_path = PathBuf::from(tmp_os);

        let write_tmp = (|| -> Result<(), String> {
            let src = File::open(&self.path)
                .map_err(|e| format!("Failed to open CSV for header update: {e}"))?;
            let mut reader = BufReader::new(src);
            let dst = File::create(&tmp_path)
                .map_err(|e| format!("Failed to create temp CSV for header update: {e}"))?;
            let mut writer = BufWriter::new(dst);

            let mut old_header = String::new();
            reader
                .read_line(&mut old_header)
                .map_err(|e| format!("Failed to read existing CSV header: {e}"))?;
            writer
                .write_all(self.build_header_line().as_bytes())
                .map_err(|e| format!("Failed to write updated CSV header: {e}"))?;
            std::io::copy(&mut reader, &mut writer)
                .map_err(|e| format!("Failed to copy CSV rows during header update: {e}"))?;
            writer
                .flush()
                .map_err(|e| format!("Failed to flush updated CSV: {e}"))?;
            Ok(())
        })();

        if let Err(err) = write_tmp {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        // On Windows, fs::rename calls MoveFileExW(MOVEFILE_REPLACE_EXISTING).
        // Never remove self.path on failure: if another process holds a handle,
        // deleting it can leave the original CSV lost in delete-pending state.
        if let Err(e) = fs::rename(&tmp_path, &self.path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("Failed to commit updated CSV header: {e}"));
        }
        Ok(())
    }
}

impl Drop for CsvLogger {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn push_csv_field(out: &mut String, field: &str) {
    if field.contains([',', '"', '\r', '\n']) {
        out.push('"');
        for ch in field.chars() {
            if ch == '"' {
                out.push('"');
            }
            out.push(ch);
        }
        out.push('"');
    } else {
        out.push_str(field);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_csv_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("wirebench_{name}_{}.csv", std::process::id()))
    }

    #[test]
    fn streams_csv_and_updates_header_for_dynamic_columns() {
        let path = temp_csv_path("dynamic");
        {
            let mut logger = CsvLogger::start(path.clone(), vec![]).unwrap();
            logger
                .write_sample_with_meta("2026-12-21T12:00:00.000+09:00", 0.0, &[("v".into(), 3.3)])
                .unwrap();
            logger
                .write_sample_with_meta(
                    "2026-12-21T12:00:00.500+09:00",
                    0.5,
                    &[("v".into(), 3.31), ("i".into(), 0.12)],
                )
                .unwrap();
            assert_eq!(logger.finish().unwrap(), 2);
        }

        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0], "timestamp_iso8601,elapsed_s,v,i");
        assert_eq!(lines[1], "2026-12-21T12:00:00.000+09:00,0.000,3.3");
        assert_eq!(lines[2], "2026-12-21T12:00:00.500+09:00,0.500,3.31,0.12");

        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        assert!(!PathBuf::from(tmp_os).exists());
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn header_rewrite_failure_preserves_original_and_cleans_tmp() {
        let path = temp_csv_path("locked_rewrite");
        let mut logger = CsvLogger::start(path.clone(), vec!["v".into()]).unwrap();
        logger
            .write_sample_with_meta(
                "2026-12-21T12:00:00.000+09:00",
                0.0,
                &[("v".into(), 3.3), ("i".into(), 0.5)],
            )
            .unwrap();

        // Simulate target file being unavailable for rename by holding an open handle on Windows
        // or making the file read-only so rename fails, then ensure original CSV survives and no .tmp leaks.
        let _held = File::open(&path).unwrap();
        let res = logger.finish();
        drop(_held);

        let mut tmp_os = path.as_os_str().to_os_string();
        tmp_os.push(".tmp");
        let tmp_path = PathBuf::from(tmp_os);
        assert!(!tmp_path.exists(), "temp file must be cleaned up");
        assert!(path.exists(), "original CSV must never be deleted");
        let content = fs::read_to_string(&path).unwrap();
        assert!(content.contains("3.3"), "recorded sample must remain intact");
        let _ = res;
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn flushes_safely_on_drop_without_explicit_finish() {
        let path = temp_csv_path("drop");
        {
            let mut logger = CsvLogger::start(path.clone(), vec!["CH1".into()]).unwrap();
            logger
                .write_sample_with_meta(
                    "2026-12-21T12:00:01.000+09:00",
                    1.0,
                    &[("CH1".into(), 3.3012)],
                )
                .unwrap();
            // Intentionally drop without calling finish().
        }

        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "timestamp_iso8601,elapsed_s,CH1");
        assert_eq!(lines[1], "2026-12-21T12:00:01.000+09:00,1.000,3.3012");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn skips_all_non_finite_rows_and_escapes_special_column_names() {
        let path = temp_csv_path("escape");
        {
            let mut logger = CsvLogger::start(path.clone(), vec![]).unwrap();
            logger
                .write_sample_with_meta(
                    "2026-12-21T12:00:00.000+09:00",
                    0.0,
                    &[("bad".into(), f64::NAN), ("bad2".into(), f64::INFINITY)],
                )
                .unwrap();
            assert_eq!(logger.rows_written(), 0);

            logger
                .write_sample_with_meta(
                    "2026-12-21T12:00:01.000+09:00",
                    1.0,
                    &[("v,a\"b".into(), 1.25)],
                )
                .unwrap();
            assert_eq!(logger.finish().unwrap(), 1);
        }

        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], "timestamp_iso8601,elapsed_s,\"v,a\"\"b\"");
        assert_eq!(lines[1], "2026-12-21T12:00:01.000+09:00,1.000,1.25");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn supports_non_ascii_paths_and_skips_overflow_only_or_nan_elapsed_rows() {
        let dir = std::env::temp_dir().join(format!("wirebench_波形_{}", std::process::id()));
        let path = dir.join("測定データ_α.csv");
        {
            let initial: Vec<String> = (1..=MAX_PLOT_CHANNELS).map(|i| format!("CH{i}")).collect();
            let mut logger = CsvLogger::start(path.clone(), initial).unwrap();
            // Non-finite elapsed_sec must be ignored.
            logger
                .write_sample_with_meta(
                    "2026-12-21T12:00:00.000+09:00",
                    f64::NAN,
                    &[("CH1".into(), 1.0)],
                )
                .unwrap();
            // Channel past MAX_PLOT_CHANNELS with no matching tracked columns must not emit a blank row.
            logger
                .write_sample_with_meta(
                    "2026-12-21T12:00:00.100+09:00",
                    0.1,
                    &[("EXTRA_CH".into(), 99.0)],
                )
                .unwrap();
            assert_eq!(logger.rows_written(), 0);

            logger
                .write_sample_with_meta(
                    "2026-12-21T12:00:00.500+09:00",
                    0.5,
                    &[("CH1".into(), 3.3)],
                )
                .unwrap();
            assert_eq!(logger.finish().unwrap(), 1);
        }

        let content = fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("timestamp_iso8601,elapsed_s,CH1,"));
        assert!(lines[1].starts_with("2026-12-21T12:00:00.500+09:00,0.500,3.3,"));
        let _ = fs::remove_dir_all(&dir);
    }
}
