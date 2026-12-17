use crate::Config;
use crate::util::{AdaptiveThreshold, DecayingMax, coef};

/// Compression constant for log-magnitude flux; magnitudes are ~0..1 for full scale.
const GAMMA: f32 = 1000.0;
const LOW_CUTOFF_HZ: f32 = 250.0;
const HIGH_CUTOFF_HZ: f32 = 16_000.0;

/// Full-band and low-band log spectral flux, normalised 0..1, with onset picking.
pub struct Novelty {
    prev: Vec<f32>,
    low_bins: usize,
    high_bins: usize,
    full_max: DecayingMax,
    low_max: DecayingMax,
    threshold: AdaptiveThreshold,
    refractory: u32,
    since_onset: u32,
}

pub struct NoveltyOut {
    pub full: f32,
    pub low: f32,
    pub onset: bool,
}

impl Novelty {
    pub fn new(config: &Config, bins: usize) -> Self {
        let fr = config.frame_rate();
        let bin_hz = config.sample_rate / config.fft_size as f32;
        // Normalisers forget a loud passage within ~5 s so quiet parts still register.
        let decay = coef(5.0, fr);
        Self {
            prev: vec![0.0; bins],
            low_bins: ((LOW_CUTOFF_HZ / bin_hz).ceil() as usize).min(bins),
            high_bins: ((HIGH_CUTOFF_HZ / bin_hz).ceil() as usize).min(bins),
            full_max: DecayingMax::new(decay, 1e-3),
            low_max: DecayingMax::new(decay, 1e-3),
            threshold: AdaptiveThreshold::new(fr.round() as usize, 2.0, 0.08),
            refractory: (0.05 * fr).round() as u32,
            since_onset: u32::MAX,
        }
    }

    pub fn process(&mut self, magnitude: &[f32]) -> NoveltyOut {
        let mut full = 0.0;
        let mut low = 0.0;
        for k in 1..self.high_bins {
            let l = (1.0 + GAMMA * magnitude[k]).ln();
            let d = (l - self.prev[k]).max(0.0);
            self.prev[k] = l;
            full += d;
            if k < self.low_bins {
                low += d;
            }
        }
        let full = full / self.full_max.update(full);
        let low = low / self.low_max.update(low);

        let threshold = self.threshold.threshold_then_push(full);
        self.since_onset = self.since_onset.saturating_add(1);
        let onset = full > threshold && self.since_onset >= self.refractory;
        if onset {
            self.since_onset = 0;
        }
        NoveltyOut { full, low, onset }
    }
}
