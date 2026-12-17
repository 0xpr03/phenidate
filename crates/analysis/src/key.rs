use crate::util::coef;
use crate::{Config, Key};

const MIN_HZ: f32 = 80.0;
const MAX_HZ: f32 = 5_000.0;

// Krumhansl-Kessler key profiles, index 0 = tonic.
const MAJOR: [f32; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];
const MINOR: [f32; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

const LOCK_CORRELATION: f32 = 0.5;
// Songs rarely modulate, while chord changes inside one key (relative major/minor,
// IV, V) make a short chroma average jump between neighbouring keys.
const SWITCH_MARGIN: f32 = 0.08;

pub struct KeyTracker {
    /// (bin, pitch class, weight)
    map: Vec<(usize, u8, f32)>,
    fast: [f32; 12],
    slow: [f32; 12],
    fast_coef: f32,
    slow_coef: f32,
    frames: u32,
    estimate_every: u32,
    min_frames: u32,
    lock_needed: u32,
    switch_needed: u32,
    candidate: Option<(u8, bool)>,
    candidate_count: u32,
    key: Option<Key>,
}

fn correlation(chroma: &[f32; 12], profile: &[f32; 12], tonic: usize) -> f32 {
    let mc = chroma.iter().sum::<f32>() / 12.0;
    let mp = profile.iter().sum::<f32>() / 12.0;
    let (mut num, mut dc, mut dp) = (0.0, 0.0, 0.0);
    for (pc, &c) in chroma.iter().enumerate() {
        let p = profile[(pc + 12 - tonic) % 12];
        num += (c - mc) * (p - mp);
        dc += (c - mc) * (c - mc);
        dp += (p - mp) * (p - mp);
    }
    if dc <= 1e-12 {
        return 0.0;
    }
    num / (dc * dp).sqrt()
}

impl KeyTracker {
    pub fn new(config: &Config, bins: usize) -> Self {
        let bin_hz = config.sample_rate / config.fft_size as f32;
        let mut map = Vec::new();
        for k in 1..bins {
            let f = k as f32 * bin_hz;
            if !(MIN_HZ..=MAX_HZ).contains(&f) {
                continue;
            }
            let midi = 69.0 + 12.0 * (f / 440.0).log2();
            let width = 12.0 * ((f + bin_hz * 0.5) / (f - bin_hz * 0.5)).log2();
            let sigma = (0.5 * width).max(0.35);
            // Bins spanning several semitones carry little pitch information.
            let trust = 1.0 / width.max(1.0);
            let nearest = midi.round() as i32;
            let gauss: Vec<(i32, f32)> = (nearest - 2..=nearest + 2)
                .map(|m| (m, (-0.5 * ((midi - m as f32) / sigma).powi(2)).exp()))
                .collect();
            let total: f32 = gauss.iter().map(|g| g.1).sum();
            for (m, g) in gauss {
                let w = g / total * trust;
                if w > 1e-3 {
                    map.push((k, m.rem_euclid(12) as u8, w));
                }
            }
        }
        let fr = config.frame_rate();
        let estimate_every = (0.5 * fr).round() as u32;
        Self {
            map,
            fast: [0.0; 12],
            slow: [0.0; 12],
            fast_coef: coef(0.5, fr),
            slow_coef: coef(20.0, fr),
            frames: 0,
            estimate_every,
            min_frames: (3.0 * fr) as u32,
            lock_needed: 2,
            switch_needed: (8.0 * fr) as u32 / estimate_every,
            candidate: None,
            candidate_count: 0,
            key: None,
        }
    }

    pub fn process(&mut self, magnitude: &[f32], chroma_out: &mut [f32; 12]) -> Option<Key> {
        let mut raw = [0.0f32; 12];
        for &(k, pc, w) in &self.map {
            raw[pc as usize] += magnitude[k] * w;
        }
        for pc in 0..12 {
            self.fast[pc] = raw[pc] + (self.fast[pc] - raw[pc]) * self.fast_coef;
            self.slow[pc] = raw[pc] + (self.slow[pc] - raw[pc]) * self.slow_coef;
        }
        let max = self.fast.iter().copied().fold(0.0f32, f32::max);
        for pc in 0..12 {
            chroma_out[pc] = if max > 1e-9 { self.fast[pc] / max } else { 0.0 };
        }

        self.frames += 1;
        if self.frames >= self.min_frames && self.frames.is_multiple_of(self.estimate_every) {
            self.estimate();
        }
        self.key
    }

    fn estimate(&mut self) {
        let mut best = (0u8, false, f32::MIN);
        for tonic in 0..12 {
            for (minor, profile) in [(false, &MAJOR), (true, &MINOR)] {
                let c = correlation(&self.slow, profile, tonic);
                if c > best.2 {
                    best = (tonic as u8, minor, c);
                }
            }
        }
        let (tonic, minor, corr) = best;

        match &mut self.key {
            Some(key) if key.tonic == tonic && key.minor == minor => {
                key.confidence = corr.max(0.0);
                self.candidate = None;
            }
            current => {
                let current_corr = current.map_or(LOCK_CORRELATION - SWITCH_MARGIN, |k| {
                    let profile = if k.minor { &MINOR } else { &MAJOR };
                    correlation(&self.slow, profile, k.tonic as usize)
                });
                if let Some(k) = current {
                    k.confidence = current_corr.max(0.0);
                }
                if corr < current_corr + SWITCH_MARGIN {
                    self.candidate = None;
                    return;
                }
                if self.candidate == Some((tonic, minor)) {
                    self.candidate_count += 1;
                } else {
                    self.candidate = Some((tonic, minor));
                    self.candidate_count = 1;
                }
                let needed = if current.is_none() {
                    self.lock_needed
                } else {
                    self.switch_needed
                };
                if self.candidate_count >= needed {
                    *current = Some(Key {
                        tonic,
                        minor,
                        confidence: corr.max(0.0),
                    });
                    self.candidate = None;
                }
            }
        }
    }
}
