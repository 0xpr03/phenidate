use crate::util::{PeakTracker, coef, power_db, range_weights};
use crate::{BANDS, Config};

/// Display spectrum: log-spaced bands, dBFS plus an AGC'd 0..1 mapping.
pub struct Bands {
    weights: Vec<(usize, f32)>,
    offsets: [usize; BANDS + 1],
    tilt_db: [f32; BANDS],
    reference: PeakTracker,
    release: f32,
    smoothed: [f32; BANDS],
}

const RANGE_DB: f32 = 54.0;

impl Bands {
    pub fn new(config: &Config, bins: usize) -> Self {
        let bin_hz = config.sample_rate / config.fft_size as f32;
        let mut weights = Vec::new();
        let mut offsets = [0; BANDS + 1];
        let mut tilt_db = [0.0; BANDS];
        for (i, tilt) in tilt_db.iter_mut().enumerate() {
            let (lo, centre, hi) = config.band_edges(i);
            weights.extend(range_weights(lo, hi, bin_hz, bins));
            offsets[i + 1] = weights.len();
            // Music falls roughly 3 dB/octave; tilting makes the display read flat.
            *tilt = 3.0 * (centre / 1000.0).log2();
        }
        let fr = config.frame_rate();
        Self {
            weights,
            offsets,
            tilt_db,
            reference: PeakTracker::new(-60.0, 3.0 / fr, -90.0),
            release: coef(0.3, fr),
            smoothed: [0.0; BANDS],
        }
    }

    pub fn process(&mut self, power: &[f32], db_out: &mut [f32; BANDS], out: &mut [f32; BANDS]) {
        let mut max_tilted = -120.0f32;
        for (i, db) in db_out.iter_mut().enumerate() {
            let p: f32 = self.weights[self.offsets[i]..self.offsets[i + 1]]
                .iter()
                .map(|&(k, w)| power[k] * w)
                .sum();
            *db = power_db(p);
            max_tilted = max_tilted.max(*db + self.tilt_db[i]);
        }
        let reference = self.reference.update(max_tilted);
        let floor = reference - RANGE_DB;
        for i in 0..BANDS {
            let v = ((db_out[i] + self.tilt_db[i] - floor) / RANGE_DB).clamp(0.0, 1.0);
            let s = &mut self.smoothed[i];
            *s = if v > *s {
                *s + (v - *s) * 0.7
            } else {
                v + (*s - v) * self.release
            };
            out[i] = *s;
        }
    }
}
