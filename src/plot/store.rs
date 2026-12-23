use std::collections::VecDeque;
use std::time::Instant;

pub const MAX_PLOT_POINTS: usize = 2_000;
pub const MAX_PLOT_CHANNELS: usize = 16;

#[derive(Debug, Clone)]
pub struct ChannelSeries {
    pub name: String,
    pub color_idx: usize,
    pub visible: bool,
    pub samples: VecDeque<(f64, f64)>,
    pub log_seqs: VecDeque<Option<u64>>,
    pub latest: f64,
    pub min: f64,
    pub max: f64,
}

impl ChannelSeries {
    fn new(name: String, color_idx: usize, cap: usize) -> Self {
        Self {
            name,
            color_idx,
            visible: true,
            samples: VecDeque::with_capacity(cap.min(256)),
            log_seqs: VecDeque::with_capacity(cap.min(256)),
            latest: 0.0,
            min: f64::INFINITY,
            max: f64::NEG_INFINITY,
        }
    }

    fn push(&mut self, t: f64, value: f64, log_seq: Option<u64>, cap: usize) {
        let mut need_recompute = false;
        if self.samples.len() >= cap {
            self.log_seqs.pop_front();
            if let Some((_, evicted)) = self.samples.pop_front()
                && (evicted <= self.min || evicted >= self.max)
            {
                need_recompute = true;
            }
        }
        self.samples.push_back((t, value));
        self.log_seqs.push_back(log_seq);
        self.latest = value;

        if need_recompute {
            self.recompute_extrema();
        } else {
            if value < self.min {
                self.min = value;
            }
            if value > self.max {
                self.max = value;
            }
        }
    }

    fn recompute_extrema(&mut self) {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for &(_, v) in &self.samples {
            if v < lo {
                lo = v;
            }
            if v > hi {
                hi = v;
            }
        }
        self.min = lo;
        self.max = hi;
    }
}

/// Bounded O(1) multi-channel ring buffer for real-time waveform plotting.
#[derive(Debug)]
pub struct PlotStore {
    channels: Vec<ChannelSeries>,
    max_points: usize,
    max_channels: usize,
    paused: bool,
    started_at: Option<Instant>,
    total_samples: u64,
}

impl Default for PlotStore {
    fn default() -> Self {
        Self::new(MAX_PLOT_POINTS, MAX_PLOT_CHANNELS)
    }
}

impl PlotStore {
    pub fn new(max_points: usize, max_channels: usize) -> Self {
        Self {
            channels: Vec::new(),
            max_points: max_points.max(2),
            max_channels: max_channels.max(1),
            paused: false,
            started_at: None,
            total_samples: 0,
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    pub fn toggle_paused(&mut self) -> bool {
        self.paused = !self.paused;
        self.paused
    }

    pub fn channels(&self) -> &[ChannelSeries] {
        &self.channels
    }

    pub fn channel_names(&self) -> Vec<String> {
        self.channels.iter().map(|c| c.name.clone()).collect()
    }

    pub fn total_samples(&self) -> u64 {
        self.total_samples
    }

    pub fn toggle_channel(&mut self, idx: usize) {
        if let Some(ch) = self.channels.get_mut(idx) {
            ch.visible = !ch.visible;
        }
    }

    pub fn clear(&mut self) {
        self.channels.clear();
        self.started_at = None;
        self.total_samples = 0;
    }

    pub fn elapsed_since_start(&mut self) -> f64 {
        let start = *self.started_at.get_or_insert_with(Instant::now);
        start.elapsed().as_secs_f64()
    }

    pub fn push_pairs(&mut self, pairs: &[(String, f64)]) -> bool {
        self.push_pairs_with_log_seq(pairs, None)
    }

    pub fn push_pairs_with_log_seq(
        &mut self,
        pairs: &[(String, f64)],
        log_seq: Option<u64>,
    ) -> bool {
        if self.paused || pairs.is_empty() {
            return false;
        }
        let t = self.elapsed_since_start();
        self.push_pairs_at_with_log_seq(t, pairs, log_seq)
    }

    pub fn push_pairs_at(&mut self, elapsed_sec: f64, pairs: &[(String, f64)]) -> bool {
        self.push_pairs_at_with_log_seq(elapsed_sec, pairs, None)
    }

    pub fn push_pairs_at_with_log_seq(
        &mut self,
        elapsed_sec: f64,
        pairs: &[(String, f64)],
        log_seq: Option<u64>,
    ) -> bool {
        if self.paused || pairs.is_empty() || !elapsed_sec.is_finite() {
            return false;
        }
        let mut added = false;
        for (name, val) in pairs {
            if name.is_empty() || !val.is_finite() {
                continue;
            }
            if let Some(ch) = self.channels.iter_mut().find(|c| c.name == *name) {
                ch.push(elapsed_sec, *val, log_seq, self.max_points);
                added = true;
            } else if self.channels.len() < self.max_channels {
                let color_idx = self.channels.len();
                let mut ch = ChannelSeries::new(name.clone(), color_idx, self.max_points);
                ch.push(elapsed_sec, *val, log_seq, self.max_points);
                self.channels.push(ch);
                added = true;
            }
        }
        if added {
            self.total_samples = self.total_samples.saturating_add(1);
        }
        added
    }

    /// Finds the log sequence ID of the visible sample nearest in time to `target_t`.
    pub fn nearest_log_seq(&self, target_t: f64) -> Option<u64> {
        if !target_t.is_finite() {
            return None;
        }
        let mut best: Option<(f64, u64)> = None;
        for ch in &self.channels {
            if !ch.visible || ch.samples.is_empty() {
                continue;
            }
            let len = ch.samples.len();
            // samples are ordered by ascending timestamp.
            let mut lo = 0usize;
            let mut hi = len;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                if ch.samples[mid].0 < target_t {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            for idx in [lo.saturating_sub(1), lo.min(len - 1)] {
                if let Some(Some(seq)) = ch.log_seqs.get(idx) {
                    let dist = (ch.samples[idx].0 - target_t).abs();
                    if best.is_none_or(|(b_dist, _)| dist < b_dist) {
                        best = Some((dist, *seq));
                    }
                }
            }
        }
        best.map(|(_, seq)| seq)
    }

    /// Returns `(x_min, x_max, y_min, y_max)` across all currently visible channels.
    pub fn visible_bounds(&self) -> Option<(f64, f64, f64, f64)> {
        self.visible_bounds_in_window(None)
    }

    /// Returns `(x_min, x_max, y_min, y_max)` restricted to the trailing `window_sec` seconds.
    pub fn visible_bounds_in_window(&self, window_sec: Option<f64>) -> Option<(f64, f64, f64, f64)> {
        let mut x_min = f64::INFINITY;
        let mut x_max = f64::NEG_INFINITY;
        let mut any = false;

        for ch in &self.channels {
            if !ch.visible || ch.samples.is_empty() {
                continue;
            }
            if let Some(&(first_x, _)) = ch.samples.front() {
                x_min = x_min.min(first_x);
            }
            if let Some(&(last_x, _)) = ch.samples.back() {
                x_max = x_max.max(last_x);
            }
            any = true;
        }

        if !any || !x_min.is_finite() || !x_max.is_finite() {
            return None;
        }

        let eff_x_min = match window_sec {
            Some(win) if win.is_finite() && win > 0.0 => (x_max - win).max(x_min),
            _ => x_min,
        };

        let mut y_min = f64::INFINITY;
        let mut y_max = f64::NEG_INFINITY;
        for ch in &self.channels {
            if !ch.visible || ch.samples.is_empty() {
                continue;
            }
            if window_sec.is_none() {
                y_min = y_min.min(ch.min);
                y_max = y_max.max(ch.max);
            } else {
                for &(tx, vy) in &ch.samples {
                    if tx >= eff_x_min {
                        y_min = y_min.min(vy);
                        y_max = y_max.max(vy);
                    }
                }
            }
        }

        if y_min.is_finite() && y_max.is_finite() {
            Some((eff_x_min, x_max, y_min, y_max))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_evicts_and_tracks_extrema_accurately() {
        let mut store = PlotStore::new(3, 16);
        store.push_pairs_at(0.0, &[("V".into(), 100.0)]);
        store.push_pairs_at(1.0, &[("V".into(), 3.0)]);
        store.push_pairs_at(2.0, &[("V".into(), 5.0)]);
        let ch = &store.channels()[0];
        assert_eq!(ch.samples.len(), 3);
        assert_eq!(ch.min, 3.0);
        assert_eq!(ch.max, 100.0);
        assert_eq!(ch.latest, 5.0);

        // Evicts 100.0 -> max must drop to 5.0.
        store.push_pairs_at(3.0, &[("V".into(), 4.0)]);
        let ch = &store.channels()[0];
        assert_eq!(ch.samples.len(), 3);
        assert_eq!(ch.min, 3.0);
        assert_eq!(ch.max, 5.0);
        assert_eq!(ch.latest, 4.0);
    }

    #[test]
    fn enforces_max_channel_cap_pause_clear_and_visibility() {
        let mut store = PlotStore::new(10, 2);
        store.push_pairs_at(
            0.0,
            &[("A".into(), 1.0), ("B".into(), 2.0), ("C".into(), 3.0)],
        );
        assert_eq!(store.channels().len(), 2);
        assert_eq!(store.channel_names(), vec!["A", "B"]);

        // Pause skips new samples.
        assert!(store.toggle_paused());
        assert!(!store.push_pairs_at(1.0, &[("A".into(), 9.0)]));
        assert_eq!(store.channels()[0].latest, 1.0);
        assert!(!store.toggle_paused());

        // Visibility toggle excludes channel from visible_bounds.
        store.toggle_channel(1); // hide B (value 2.0)
        let (_, _, y_min, y_max) = store.visible_bounds().unwrap();
        assert_eq!(y_min, 1.0);
        assert_eq!(y_max, 1.0);

        store.clear();
        assert!(store.channels().is_empty());
        assert_eq!(store.visible_bounds(), None);
    }

    #[test]
    fn nearest_log_seq_and_time_window_bounds_work() {
        let mut store = PlotStore::new(10, 4);
        store.push_pairs_at_with_log_seq(1.0, &[("V".into(), 1.0)], Some(10));
        store.push_pairs_at_with_log_seq(5.0, &[("V".into(), 2.0)], Some(20));
        store.push_pairs_at_with_log_seq(12.0, &[("V".into(), 9.0)], Some(30));

        assert_eq!(store.nearest_log_seq(4.6), Some(20));
        assert_eq!(store.nearest_log_seq(11.8), Some(30));

        let (xmin, xmax, ymin, ymax) = store.visible_bounds_in_window(Some(10.0)).unwrap();
        assert!((xmin - 2.0).abs() < 1e-9);
        assert!((xmax - 12.0).abs() < 1e-9);
        assert_eq!(ymin, 2.0);
        assert_eq!(ymax, 9.0);
    }
}
