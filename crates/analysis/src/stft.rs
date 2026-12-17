use std::sync::Arc;

use rustfft::num_complex::Complex32;
use rustfft::{Fft, FftPlanner};

/// Hann-windowed STFT over a sliding window, advanced one hop at a time.
pub struct Stft {
    size: usize,
    window: Vec<f32>,
    ring: Vec<f32>,
    write: usize,
    fft: Arc<dyn Fft<f32>>,
    buf: Vec<Complex32>,
    scratch: Vec<Complex32>,
    norm: f32,
    /// One-sided power per bin, scaled so a sine of amplitude A sums to ~A² over its main lobe.
    pub power: Vec<f32>,
    /// `sqrt(power)`.
    pub magnitude: Vec<f32>,
}

impl Stft {
    pub fn new(size: usize) -> Self {
        let fft = FftPlanner::new().plan_fft_forward(size);
        let scratch = vec![Complex32::default(); fft.get_inplace_scratch_len()];
        let window = (0..size)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / size as f32).cos())
            .collect();
        let bins = size / 2 + 1;
        Self {
            size,
            window,
            ring: vec![0.0; size],
            write: 0,
            fft,
            buf: vec![Complex32::default(); size],
            scratch,
            // Parseval with a Hann window: a sine of amplitude A carries N²·A²·3/32 one-sided.
            norm: 32.0 / (3.0 * (size as f32).powi(2)),
            power: vec![0.0; bins],
            magnitude: vec![0.0; bins],
        }
    }

    pub fn bins(&self) -> usize {
        self.power.len()
    }

    pub fn process(&mut self, hop: &[f32]) {
        for &s in hop {
            self.ring[self.write] = s;
            self.write = (self.write + 1) % self.size;
        }
        for i in 0..self.size {
            let s = self.ring[(self.write + i) % self.size];
            self.buf[i] = Complex32::new(s * self.window[i], 0.0);
        }
        self.fft
            .process_with_scratch(&mut self.buf, &mut self.scratch);
        let last = self.power.len() - 1;
        for (k, (p, m)) in self
            .power
            .iter_mut()
            .zip(self.magnitude.iter_mut())
            .enumerate()
        {
            // DC and Nyquist have no mirrored negative-frequency twin.
            let scale = if k == 0 || k == last { 0.5 } else { 1.0 };
            *p = self.buf[k].norm_sqr() * self.norm * scale;
            *m = p.sqrt();
        }
    }
}
