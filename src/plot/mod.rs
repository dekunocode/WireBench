pub mod csv_logger;
pub mod parser;
pub mod store;

use serde::{Deserialize, Serialize};

pub use csv_logger::CsvLogger;
pub use parser::parse_numeric_line;
pub use store::{MAX_PLOT_CHANNELS, PlotStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum DisplayPaneMode {
    #[default]
    Log,
    Plot,
    Split,
}

impl DisplayPaneMode {
    pub const ALL: [Self; 3] = [Self::Log, Self::Plot, Self::Split];

    pub fn label(self) -> &'static str {
        match self {
            Self::Log => "Log",
            Self::Plot => "Plot",
            Self::Split => "Split",
        }
    }
}

pub const POLL_INTERVAL_OPTIONS_MS: [u64; 4] = [200, 500, 1000, 2000];
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 500;

pub fn format_poll_interval(ms: u64) -> String {
    if ms >= 1000 && ms.is_multiple_of(1000) {
        format!("{}s", ms / 1000)
    } else {
        format!("{ms}ms")
    }
}

/// Pure-Rust state machine governing Auto-Query polling lifecycle and non-overlap.
#[derive(Debug, Default, Clone)]
pub struct PollController {
    active: bool,
    generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PollTickAction {
    Send,
    SkipInFlight,
    Stop,
}

impl PollController {
    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn start(&mut self, connected: bool) -> Option<u64> {
        if !connected {
            return None;
        }
        self.active = true;
        self.generation = self.generation.wrapping_add(1);
        Some(self.generation)
    }

    pub fn stop(&mut self) -> bool {
        let was_active = self.active;
        self.active = false;
        self.generation = self.generation.wrapping_add(1);
        was_active
    }

    /// Evaluates what a scheduled poll tick should do.
    /// Ensures stale ticks, disconnected sessions, and in-flight VISA I/O never overlap.
    pub fn evaluate_tick(
        &mut self,
        tick_gen: u64,
        connected: bool,
        in_flight: bool,
    ) -> PollTickAction {
        if !self.active || self.generation != tick_gen {
            return PollTickAction::Stop;
        }
        if !connected {
            self.stop();
            return PollTickAction::Stop;
        }
        if in_flight {
            return PollTickAction::SkipInFlight;
        }
        PollTickAction::Send
    }

    pub fn on_transport_error(&mut self) -> bool {
        self.stop()
    }
}

/// Computes clean rounded Y-axis bounds and tick marks for the given data range.
#[derive(Debug, Clone)]
pub struct AxisScale {
    pub min: f64,
    pub max: f64,
    pub ticks: Vec<f64>,
}

pub fn compute_nice_y_axis(raw_min: f64, raw_max: f64, target_ticks: usize) -> AxisScale {
    let target = target_ticks.clamp(2, 10);
    if !raw_min.is_finite() || !raw_max.is_finite() {
        return AxisScale {
            min: 0.0,
            max: 1.0,
            ticks: vec![0.0, 0.5, 1.0],
        };
    }

    let (lo, hi) = if raw_min <= raw_max {
        (raw_min, raw_max)
    } else {
        (raw_max, raw_min)
    };

    let span = hi - lo;
    let (padded_lo, padded_hi) = if span <= f64::EPSILON * lo.abs().max(1.0) * 16.0 {
        let pad = (lo.abs() * 0.05).max(0.5);
        (lo - pad, hi + pad)
    } else {
        let pad = span * 0.08;
        (lo - pad, hi + pad)
    };

    let range = nice_number(padded_hi - padded_lo, false);
    let step = nice_number(range / (target - 1) as f64, true);
    if !step.is_finite() || step <= 0.0 {
        return AxisScale {
            min: padded_lo,
            max: padded_hi,
            ticks: vec![padded_lo, (padded_lo + padded_hi) * 0.5, padded_hi],
        };
    }

    let graph_min = (padded_lo / step).floor() * step;
    let graph_max = (padded_hi / step).ceil() * step;

    let mut ticks = Vec::new();
    let mut v = graph_min;
    let limit = graph_max + step * 0.25;
    while v <= limit && ticks.len() < 16 {
        let snapped = if v.abs() < step * 1e-9 { 0.0 } else { v };
        ticks.push(snapped);
        v += step;
    }
    if ticks.len() < 2 {
        ticks = vec![graph_min, graph_max];
    }

    AxisScale {
        min: graph_min,
        max: graph_max,
        ticks,
    }
}

fn nice_number(range: f64, round: bool) -> f64 {
    if range <= 0.0 || !range.is_finite() {
        return 1.0;
    }
    let exponent = range.log10().floor();
    let fraction = range / 10_f64.powf(exponent);
    let nice_fraction = if round {
        if fraction < 1.5 {
            1.0
        } else if fraction < 3.0 {
            2.0
        } else if fraction < 7.0 {
            5.0
        } else {
            10.0
        }
    } else if fraction <= 1.0 {
        1.0
    } else if fraction <= 2.0 {
        2.0
    } else if fraction <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice_fraction * 10_f64.powf(exponent)
}

pub fn format_axis_value(val: f64) -> String {
    if !val.is_finite() {
        return "-".into();
    }
    let abs = val.abs();
    if abs == 0.0 {
        "0".into()
    } else if !(1e-3..1e5).contains(&abs) {
        format!("{val:.2e}")
    } else if abs >= 100.0 {
        trim_trailing_zeros(format!("{val:.1}"))
    } else if abs >= 10.0 {
        trim_trailing_zeros(format!("{val:.2}"))
    } else if abs >= 1.0 {
        trim_trailing_zeros(format!("{val:.3}"))
    } else {
        trim_trailing_zeros(format!("{val:.4}"))
    }
}

fn trim_trailing_zeros(mut s: String) -> String {
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        return "0".into();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_controller_enforces_no_overlap_and_stops_on_disconnect_or_error() {
        let mut poll = PollController::default();
        assert_eq!(poll.start(false), None);
        assert!(!poll.is_active());

        let gen1 = poll.start(true).expect("should start when connected");
        assert!(poll.is_active());

        // Normal connected & idle -> Send.
        assert_eq!(poll.evaluate_tick(gen1, true, false), PollTickAction::Send);

        // In-flight VISA query -> skip without stopping.
        assert_eq!(
            poll.evaluate_tick(gen1, true, true),
            PollTickAction::SkipInFlight
        );
        assert!(poll.is_active());

        // Stale generation tick -> ignored/stop.
        assert_eq!(
            poll.evaluate_tick(gen1.wrapping_sub(1), true, false),
            PollTickAction::Stop
        );
        assert!(poll.is_active());

        // Disconnect auto-stops polling.
        assert_eq!(poll.evaluate_tick(gen1, false, false), PollTickAction::Stop);
        assert!(!poll.is_active());

        // Restart and verify error stops polling.
        let gen2 = poll.start(true).unwrap();
        assert_ne!(gen1, gen2);
        assert!(poll.on_transport_error());
        assert!(!poll.is_active());
        assert_eq!(poll.evaluate_tick(gen2, true, false), PollTickAction::Stop);
    }

    #[test]
    fn nice_y_axis_handles_flat_and_narrow_ranges() {
        let flat = compute_nice_y_axis(3.3, 3.3, 5);
        assert!(flat.min < 3.3 && flat.max > 3.3);
        assert!(flat.ticks.len() >= 2);

        let narrow = compute_nice_y_axis(3.25, 3.35, 5);
        assert!(narrow.min <= 3.25);
        assert!(narrow.max >= 3.35);
        assert!(narrow.ticks.len() >= 3);

        let neg = compute_nice_y_axis(-10.0, -2.0, 5);
        assert!(neg.min <= -10.0);
        assert!(neg.max >= -2.0);
    }
}
