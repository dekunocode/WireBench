use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use chrono::{Local, SecondsFormat};
use serde::{Deserialize, Serialize};

use crate::plot::MAX_PLOT_CHANNELS;
use crate::protocol::contains_ascii_case_insensitive;

pub const DEFAULT_TRIGGER_WINDOW_SEC: f64 = 5.0;
const MAX_BUFFER_ITEMS: usize = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum TriggerKind {
    #[default]
    #[serde(rename = "numeric")]
    Numeric,
    #[serde(rename = "string")]
    StringMatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum NumericOp {
    #[default]
    #[serde(rename = "gt")]
    GreaterThan,
    #[serde(rename = "lt")]
    LessThan,
    #[serde(rename = "ge")]
    GreaterEq,
    #[serde(rename = "le")]
    LessEq,
}

impl NumericOp {
    pub const ALL: [Self; 4] = [
        Self::GreaterThan,
        Self::LessThan,
        Self::GreaterEq,
        Self::LessEq,
    ];

    pub fn symbol(self) -> &'static str {
        match self {
            Self::GreaterThan => ">",
            Self::LessThan => "<",
            Self::GreaterEq => ">=",
            Self::LessEq => "<=",
        }
    }

    pub fn matches(self, val: f64, threshold: f64) -> bool {
        if !val.is_finite() || !threshold.is_finite() {
            return false;
        }
        match self {
            Self::GreaterThan => val > threshold,
            Self::LessThan => val < threshold,
            Self::GreaterEq => val >= threshold,
            Self::LessEq => val <= threshold,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TriggerConfig {
    pub enabled: bool,
    pub kind: TriggerKind,
    /// Target channel name for numeric trigger (empty = match any channel).
    pub channel: String,
    pub op: NumericOp,
    pub threshold: f64,
    /// Case-insensitive pattern(s) separated by `|` for string trigger (e.g. `ERROR|FAULT`).
    pub pattern: String,
    /// Pre- and post-trigger capture window in seconds (default 5.0s -> ±5s).
    pub window_sec: f64,
    pub auto_pause: bool,
}

impl Default for TriggerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            kind: TriggerKind::Numeric,
            channel: "temp".into(),
            op: NumericOp::GreaterThan,
            threshold: 80.0,
            pattern: "ERROR|FAULT".into(),
            window_sec: DEFAULT_TRIGGER_WINDOW_SEC,
            auto_pause: true,
        }
    }
}

impl TriggerConfig {
    pub fn sanitized(&self) -> Self {
        let mut c = self.clone();
        if !c.threshold.is_finite() {
            c.threshold = 80.0;
        }
        if !c.window_sec.is_finite() || c.window_sec <= 0.0 {
            c.window_sec = DEFAULT_TRIGGER_WINDOW_SEC;
        } else {
            c.window_sec = c.window_sec.clamp(1.0, 60.0);
        }
        c
    }

    pub fn summary(&self) -> String {
        match self.kind {
            TriggerKind::Numeric => {
                let ch = if self.channel.trim().is_empty() {
                    "*"
                } else {
                    self.channel.trim()
                };
                format!("{ch} {} {}", self.op.symbol(), self.threshold)
            }
            TriggerKind::StringMatch => {
                let pat = self.pattern.trim();
                if pat.is_empty() {
                    "\"\"".into()
                } else {
                    format!("\"{pat}\"")
                }
            }
        }
    }

    /// Evaluates whether the incoming raw line and/or parsed numeric pairs fire this trigger.
    pub fn evaluate(&self, raw_line: &str, pairs: &[(String, f64)]) -> Option<String> {
        if !self.enabled {
            return None;
        }
        match self.kind {
            TriggerKind::Numeric => {
                if !self.threshold.is_finite() {
                    return None;
                }
                let wanted = self.channel.trim();
                for (name, val) in pairs {
                    let ch_match = wanted.is_empty() || name.eq_ignore_ascii_case(wanted);
                    if ch_match && self.op.matches(*val, self.threshold) {
                        return Some(format!(
                            "{name}={val:.3} {} {}",
                            self.op.symbol(),
                            self.threshold
                        ));
                    }
                }
                None
            }
            TriggerKind::StringMatch => {
                let pat_raw = self.pattern.trim();
                if pat_raw.is_empty() || raw_line.is_empty() {
                    return None;
                }
                for token in pat_raw.split('|').map(str::trim).filter(|s| !s.is_empty()) {
                    let matched = if token.is_ascii() {
                        let lower = token.to_ascii_lowercase();
                        contains_ascii_case_insensitive(raw_line, &lower)
                    } else {
                        raw_line.to_lowercase().contains(&token.to_lowercase())
                    };
                    if matched {
                        return Some(format!("matched \"{token}\""));
                    }
                }
                None
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct BufferedSample {
    pub elapsed_s: f64,
    pub timestamp_iso: String,
    pub pairs: Vec<(String, f64)>,
}

#[derive(Debug, Clone)]
pub struct BufferedLogLine {
    pub elapsed_s: f64,
    pub line: String,
}

#[derive(Debug, Clone)]
pub struct TriggerSnapshot {
    pub fired_at_s: f64,
    pub reason: String,
    pub csv_path: PathBuf,
    pub log_path: PathBuf,
    pub sample_rows: usize,
    pub log_lines: usize,
}

#[derive(Debug)]
struct PendingPostCapture {
    fired_at_s: f64,
    window_sec: f64,
    rule_summary: String,
    reason: String,
    csv_path: PathBuf,
    log_path: PathBuf,
}

/// Maintains a rolling pre/post ring buffer and executes protocol trigger snapshots.
#[derive(Debug, Default)]
pub struct TriggerEngine {
    samples: VecDeque<BufferedSample>,
    logs: VecDeque<BufferedLogLine>,
    fired: bool,
    last_snapshot: Option<TriggerSnapshot>,
    pending_post: Option<PendingPostCapture>,
}

impl TriggerEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_fired(&self) -> bool {
        self.fired
    }

    pub fn last_snapshot(&self) -> Option<&TriggerSnapshot> {
        self.last_snapshot.as_ref()
    }

    pub fn rearm(&mut self) {
        self.finalize_pending_post();
        self.fired = false;
    }

    pub fn clear(&mut self) {
        self.finalize_pending_post();
        self.samples.clear();
        self.logs.clear();
        self.fired = false;
        self.last_snapshot = None;
    }

    /// Records a line & optional parsed pairs into the rolling buffer, checks trigger conditions,
    /// and if fired, writes an immediate ±window_sec snapshot (and keeps collecting post-trigger
    /// data for `window_sec` seconds before updating the snapshot files).
    pub fn record_and_check(
        &mut self,
        elapsed_s: f64,
        raw_log_line: &str,
        pairs: &[(String, f64)],
        config: &TriggerConfig,
        snapshot_dir: &Path,
    ) -> Result<Option<TriggerSnapshot>, String> {
        let cfg = config.sanitized();
        let now_iso = Local::now().to_rfc3339_opts(SecondsFormat::Millis, false);
        self.push_entry(elapsed_s, &now_iso, raw_log_line, pairs, cfg.window_sec);

        // If a previous trigger is collecting post-trigger samples, flush once window elapses.
        if let Some(pending) = &self.pending_post
            && elapsed_s >= pending.fired_at_s + pending.window_sec
        {
            self.finalize_pending_post();
        }

        if self.fired || !cfg.enabled {
            return Ok(None);
        }

        let Some(reason) = cfg.evaluate(raw_log_line, pairs) else {
            return Ok(None);
        };

        self.fired = true;
        let stamp = Local::now().format("%Y%m%d_%H%M%S_%3f");
        let csv_path = snapshot_dir.join(format!("trigger_{stamp}.csv"));
        let log_path = snapshot_dir.join(format!("trigger_{stamp}.log"));
        let rule_summary = cfg.summary();

        let (sample_rows, log_lines) = self.write_snapshot_files(
            &csv_path,
            &log_path,
            elapsed_s,
            cfg.window_sec,
            &rule_summary,
            &reason,
        )?;

        let snap = TriggerSnapshot {
            fired_at_s: elapsed_s,
            reason: reason.clone(),
            csv_path: csv_path.clone(),
            log_path: log_path.clone(),
            sample_rows,
            log_lines,
        };
        self.last_snapshot = Some(snap.clone());
        self.pending_post = Some(PendingPostCapture {
            fired_at_s: elapsed_s,
            window_sec: cfg.window_sec,
            rule_summary,
            reason,
            csv_path,
            log_path,
        });
        Ok(Some(snap))
    }

    /// Finalizes any active post-trigger capture window by rewriting the snapshot with both
    /// pre-trigger and post-trigger buffered rows.
    pub fn finalize_pending_post(&mut self) {
        if let Some(pending) = self.pending_post.take()
            && let Ok((sample_rows, log_lines)) = self.write_snapshot_files(
                &pending.csv_path,
                &pending.log_path,
                pending.fired_at_s,
                pending.window_sec,
                &pending.rule_summary,
                &pending.reason,
            )
            && let Some(last) = self.last_snapshot.as_mut()
            && last.csv_path == pending.csv_path
        {
            last.sample_rows = sample_rows;
            last.log_lines = log_lines;
        }
    }

    fn push_entry(
        &mut self,
        elapsed_s: f64,
        timestamp_iso: &str,
        raw_log_line: &str,
        pairs: &[(String, f64)],
        window_sec: f64,
    ) {
        if !elapsed_s.is_finite() {
            return;
        }
        let retain_sec = (window_sec * 2.5).max(15.0);
        let cutoff = elapsed_s - retain_sec;

        if !raw_log_line.is_empty() {
            self.logs.push_back(BufferedLogLine {
                elapsed_s,
                line: raw_log_line.to_string(),
            });
            while self.logs.len() > MAX_BUFFER_ITEMS
                || self.logs.front().is_some_and(|e| e.elapsed_s < cutoff)
            {
                self.logs.pop_front();
            }
        }

        if !pairs.is_empty() {
            self.samples.push_back(BufferedSample {
                elapsed_s,
                timestamp_iso: timestamp_iso.to_string(),
                pairs: pairs.to_vec(),
            });
            while self.samples.len() > MAX_BUFFER_ITEMS
                || self.samples.front().is_some_and(|e| e.elapsed_s < cutoff)
            {
                self.samples.pop_front();
            }
        }
    }

    fn write_snapshot_files(
        &self,
        csv_path: &Path,
        log_path: &Path,
        fired_at_s: f64,
        window_sec: f64,
        rule_summary: &str,
        reason: &str,
    ) -> Result<(usize, usize), String> {
        if let Some(parent) = csv_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create snapshot directory: {e}"))?;
        }

        let lo = fired_at_s - window_sec;
        let hi = fired_at_s + window_sec;

        // Collect windowed samples & channel columns
        let windowed_samples: Vec<&BufferedSample> = self
            .samples
            .iter()
            .filter(|s| s.elapsed_s >= lo && s.elapsed_s <= hi)
            .collect();

        let mut cols: Vec<String> = Vec::new();
        for s in &windowed_samples {
            for (name, val) in &s.pairs {
                if !name.is_empty()
                    && val.is_finite()
                    && cols.len() < MAX_PLOT_CHANNELS
                    && !cols.iter().any(|c| c == name)
                {
                    cols.push(name.clone());
                }
            }
        }

        // Write CSV atomically via temp file
        let csv_tmp = append_tmp(csv_path);
        let write_csv = (|| -> Result<usize, String> {
            let file = File::create(&csv_tmp)
                .map_err(|e| format!("Failed to create snapshot CSV: {e}"))?;
            let mut w = BufWriter::new(file);
            let mut header = String::from("timestamp_iso8601,elapsed_s");
            for col in &cols {
                header.push(',');
                push_csv_field(&mut header, col);
            }
            header.push_str(",trigger_marker\r\n");
            w.write_all(header.as_bytes())
                .map_err(|e| format!("Failed to write snapshot CSV header: {e}"))?;

            let mut row_count = 0usize;
            for s in &windowed_samples {
                let mut line = String::with_capacity(64 + cols.len() * 12);
                push_csv_field(&mut line, &s.timestamp_iso);
                line.push(',');
                line.push_str(&format!("{:.3}", s.elapsed_s));
                for col in &cols {
                    line.push(',');
                    if let Some((_, val)) = s.pairs.iter().rev().find(|(k, v)| k == col && v.is_finite()) {
                        line.push_str(&format!("{val}"));
                    }
                }
                line.push(',');
                if (s.elapsed_s - fired_at_s).abs() < 1e-6 {
                    push_csv_field(&mut line, reason);
                }
                line.push_str("\r\n");
                w.write_all(line.as_bytes())
                    .map_err(|e| format!("Failed to write snapshot CSV row: {e}"))?;
                row_count += 1;
            }
            w.flush()
                .map_err(|e| format!("Failed to flush snapshot CSV: {e}"))?;
            Ok(row_count)
        })();

        let sample_rows = match write_csv {
            Ok(n) => {
                if let Err(e) = fs::rename(&csv_tmp, csv_path) {
                    let _ = fs::remove_file(&csv_tmp);
                    return Err(format!("Failed to save snapshot CSV: {e}"));
                }
                n
            }
            Err(e) => {
                let _ = fs::remove_file(&csv_tmp);
                return Err(e);
            }
        };

        // Write raw log text atomically via temp file
        let windowed_logs: Vec<&BufferedLogLine> = self
            .logs
            .iter()
            .filter(|l| l.elapsed_s >= lo && l.elapsed_s <= hi)
            .collect();
        let log_tmp = append_tmp(log_path);
        let write_log = (|| -> Result<usize, String> {
            let file = File::create(&log_tmp)
                .map_err(|e| format!("Failed to create snapshot log: {e}"))?;
            let mut w = BufWriter::new(file);
            writeln!(w, "# WireBench Anomaly Trigger Snapshot")
                .and_then(|_| writeln!(w, "# Rule: {rule_summary}"))
                .and_then(|_| writeln!(w, "# Reason: {reason}"))
                .and_then(|_| writeln!(w, "# Fired at: {fired_at_s:.3}s (window +/-{window_sec:.1}s)"))
                .and_then(|_| writeln!(w, "# ----------------------------------------"))
                .map_err(|e| format!("Failed to write snapshot log header: {e}"))?;
            for entry in &windowed_logs {
                let marker = if (entry.elapsed_s - fired_at_s).abs() < 1e-6 {
                    "  <-- TRIGGER"
                } else {
                    ""
                };
                writeln!(w, "[{:>8.3}s] {}{marker}", entry.elapsed_s, entry.line)
                    .map_err(|e| format!("Failed to write snapshot log line: {e}"))?;
            }
            w.flush()
                .map_err(|e| format!("Failed to flush snapshot log: {e}"))?;
            Ok(windowed_logs.len())
        })();

        let log_lines = match write_log {
            Ok(n) => {
                if let Err(e) = fs::rename(&log_tmp, log_path) {
                    let _ = fs::remove_file(&log_tmp);
                    return Err(format!("Failed to save snapshot log: {e}"));
                }
                n
            }
            Err(e) => {
                let _ = fs::remove_file(&log_tmp);
                return Err(e);
            }
        };

        Ok((sample_rows, log_lines))
    }
}

pub fn default_snapshots_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("WireBench").join("snapshots")
}

fn append_tmp(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".tmp");
    PathBuf::from(os)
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

    fn temp_snap_dir(tag: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "wirebench_trigger_{tag}_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ))
    }

    #[test]
    fn numeric_trigger_captures_pre_and_post_window_and_rearms() {
        let dir = temp_snap_dir("numeric");
        let cfg = TriggerConfig {
            enabled: true,
            kind: TriggerKind::Numeric,
            channel: "temp".into(),
            op: NumericOp::GreaterThan,
            threshold: 80.0,
            pattern: String::new(),
            window_sec: 5.0,
            auto_pause: true,
        };

        let mut engine = TriggerEngine::new();
        // Outside 5s pre-window (t=1.0 vs fired at t=10.0)
        assert!(
            engine
                .record_and_check(1.0, "temp=24.0 v=3.3", &[("temp".into(), 24.0), ("v".into(), 3.3)], &cfg, &dir)
                .unwrap()
                .is_none()
        );
        // Inside 5s pre-window (t=6.0)
        assert!(
            engine
                .record_and_check(6.0, "temp=40.0 v=3.3", &[("temp".into(), 40.0), ("v".into(), 3.3)], &cfg, &dir)
                .unwrap()
                .is_none()
        );
        // Fires at t=10.0
        let snap = engine
            .record_and_check(10.0, "temp=86.5 v=3.1", &[("temp".into(), 86.5), ("v".into(), 3.1)], &cfg, &dir)
            .unwrap()
            .expect("trigger must fire");
        assert!(engine.is_fired());
        assert_eq!(snap.sample_rows, 2); // t=6.0 and t=10.0 (t=1.0 excluded)
        assert!(snap.csv_path.is_file());
        assert!(snap.log_path.is_file());

        // Subsequent spike while fired does not re-fire, but populates post-trigger window
        assert!(
            engine
                .record_and_check(12.0, "temp=82.0 v=3.2", &[("temp".into(), 82.0), ("v".into(), 3.2)], &cfg, &dir)
                .unwrap()
                .is_none()
        );
        // Crossing t=15.0 finalizes post-trigger capture
        assert!(
            engine
                .record_and_check(15.2, "temp=30.0 v=3.3", &[("temp".into(), 30.0), ("v".into(), 3.3)], &cfg, &dir)
                .unwrap()
                .is_none()
        );

        let csv_content = fs::read_to_string(&snap.csv_path).unwrap();
        assert!(csv_content.contains("timestamp_iso8601,elapsed_s,temp,v,trigger_marker"));
        assert!(!csv_content.contains("1.000,24"));
        assert!(csv_content.contains("6.000,40,3.3"));
        assert!(csv_content.contains("10.000,86.5,3.1,temp=86.500 > 80"));
        assert!(csv_content.contains("12.000,82,3.2"));

        let log_content = fs::read_to_string(&snap.log_path).unwrap();
        assert!(log_content.contains("WireBench Anomaly Trigger Snapshot"));
        assert!(log_content.contains("<-- TRIGGER"));
        assert!(log_content.contains("temp=82.0 v=3.2"));

        // Re-arm allows firing again
        engine.rearm();
        assert!(!engine.is_fired());
        let snap2 = engine
            .record_and_check(20.0, "temp=91.0", &[("temp".into(), 91.0)], &cfg, &dir)
            .unwrap();
        assert!(snap2.is_some());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn string_trigger_matches_case_insensitively_with_or_patterns() {
        let dir = temp_snap_dir("string");
        let cfg = TriggerConfig {
            enabled: true,
            kind: TriggerKind::StringMatch,
            channel: String::new(),
            op: NumericOp::GreaterThan,
            threshold: 0.0,
            pattern: "ERROR|FAULT".into(),
            window_sec: 5.0,
            auto_pause: true,
        };

        let mut engine = TriggerEngine::new();
        assert!(
            engine
                .record_and_check(1.0, "INFO: system ok", &[], &cfg, &dir)
                .unwrap()
                .is_none()
        );
        let snap = engine
            .record_and_check(2.0, "overtemp fault detected", &[], &cfg, &dir)
            .unwrap()
            .expect("string trigger must match FAULT case-insensitively");
        assert!(snap.reason.contains("FAULT"));
        assert!(snap.log_path.is_file());

        let _ = fs::remove_dir_all(&dir);
    }
}
