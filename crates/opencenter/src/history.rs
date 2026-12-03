//! Rolling sample history for the UI.
//!
//! A fixed-capacity ring buffer of the *verified* quantities. Nothing here writes to
//! the hardware; it only receives snapshots.

use std::collections::VecDeque;

/// One point in time.
#[derive(Debug, Clone, Default)]
pub struct Sample {
    /// Seconds since the UI started (monotonic).
    pub t: f64,
    pub cpu_c: Option<u8>,
    pub gpu_c: Option<u8>,
    /// Fan tachometers in RPM, index 0 = CPU, 1 = GPU, 2/3 = chassis.
    pub fans: Vec<Option<u32>>,
    /// `GetSystemTimes` derived load, percent.
    pub cpu_load: Option<u8>,
}

impl Sample {
    pub fn fan(&self, i: usize) -> Option<u32> {
        self.fans.get(i).copied().flatten()
    }
}

/// Bounded history, oldest first.
#[derive(Debug)]
pub struct History {
    samples: VecDeque<Sample>,
    capacity: usize,
}

impl History {
    pub fn new(capacity: usize) -> History {
        History {
            samples: VecDeque::with_capacity(capacity.max(1)),
            capacity: capacity.max(1),
        }
    }

    pub fn push(&mut self, s: Sample) {
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(s);
    }

    #[allow(dead_code)]
    pub fn iter(&self) -> impl Iterator<Item = &Sample> {
        self.samples.iter()
    }

    pub fn latest(&self) -> Option<&Sample> {
        self.samples.back()
    }

    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    #[allow(dead_code)]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// Highest temperature seen across the window (for auto-scaling).
    pub fn max_temp(&self) -> f32 {
        self.samples
            .iter()
            .flat_map(|s| [s.cpu_c, s.gpu_c])
            .flatten()
            .max()
            .unwrap_or(0) as f32
    }

    /// Highest fan RPM seen across the window (for auto-scaling).
    pub fn max_rpm(&self) -> f32 {
        self.samples
            .iter()
            .flat_map(|s| s.fans.iter().copied().flatten())
            .max()
            .unwrap_or(0) as f32
    }

    /// Series for a plot: `(t, value)` for every sample that has the value.
    pub fn series<F>(&self, mut f: F) -> Vec<(f32, f32)>
    where
        F: FnMut(&Sample) -> Option<f32>,
    {
        self.samples
            .iter()
            .filter_map(|s| f(s).map(|v| (s.t as f32, v)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{History, Sample};

    fn s(t: f64, cpu: u8, fan: u32) -> Sample {
        Sample {
            t,
            cpu_c: Some(cpu),
            gpu_c: None,
            fans: vec![Some(fan)],
            cpu_load: None,
        }
    }

    #[test]
    fn ring_buffer_drops_the_oldest() {
        let mut h = History::new(3);
        for i in 0..5 {
            h.push(s(i as f64, i as u8, i as u32 * 100));
        }
        assert_eq!(h.len(), 3);
        assert_eq!(h.latest().unwrap().t, 4.0);
        let ts: Vec<f64> = h.iter().map(|x| x.t).collect();
        assert_eq!(ts, vec![2.0, 3.0, 4.0]);
    }

    #[test]
    fn auto_scale_uses_the_window_maximum() {
        let mut h = History::new(4);
        h.push(s(0.0, 40, 1000));
        h.push(s(1.0, 91, 2500));
        assert_eq!(h.max_temp(), 91.0);
        assert_eq!(h.max_rpm(), 2500.0);
    }

    #[test]
    fn series_skips_missing_values() {
        let mut h = History::new(4);
        h.push(s(0.0, 40, 1000));
        h.push(Sample {
            t: 1.0,
            ..Default::default()
        });
        let pts = h.series(|x| x.cpu_c.map(|v| v as f32));
        assert_eq!(pts, vec![(0.0, 40.0)]);
    }

    #[test]
    fn fan_index_access_is_safe() {
        let s = Sample {
            fans: vec![Some(1200)],
            ..Default::default()
        };
        assert_eq!(s.fan(0), Some(1200));
        assert_eq!(s.fan(3), None);
    }
}
