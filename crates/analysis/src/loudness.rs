use crate::util::Ring;

#[derive(Clone, Copy)]
struct Biquad {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Biquad {
    fn run(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }
}

/// ITU-R BS.1770 K-weighting, with coefficients derived for any sample rate
/// (same derivation as libebur128) rather than the tabulated 48 kHz values.
fn k_weighting(fs: f64) -> [Biquad; 2] {
    let f0 = 1_681.974_450_955_533;
    let g = 3.999_843_853_973_347;
    let q = 0.707_175_236_955_419_6;
    let k = (std::f64::consts::PI * f0 / fs).tan();
    let vh = 10f64.powf(g / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0 = 1.0 + k / q + k * k;
    let shelf = Biquad {
        b: [
            (vh + vb * k / q + k * k) / a0,
            2.0 * (k * k - vh) / a0,
            (vh - vb * k / q + k * k) / a0,
        ],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        z: [0.0; 2],
    };
    let f0 = 38.135_470_876_024_44;
    let q = 0.500_327_037_323_877_3;
    let k = (std::f64::consts::PI * f0 / fs).tan();
    let a0 = 1.0 + k / q + k * k;
    let highpass = Biquad {
        b: [1.0, -2.0, 1.0],
        a: [2.0 * (k * k - 1.0) / a0, (1.0 - k / q + k * k) / a0],
        z: [0.0; 2],
    };
    [shelf, highpass]
}

pub struct Loudness {
    filters: [Biquad; 2],
    hop_sum: f64,
    hop_len: usize,
    momentary: Ring,
    short: Ring,
}

/// The tap delivers a mono downmix of a (usually correlated) stereo pair; BS.1770 sums
/// channel powers, so a stereo programme reads ~3 dB louder than its mono downmix.
const STEREO_SUM_DB: f64 = 3.0103;

impl Loudness {
    pub fn new(sample_rate: f32, frame_rate: f32) -> Self {
        Self {
            filters: k_weighting(sample_rate as f64),
            hop_sum: 0.0,
            hop_len: 0,
            momentary: Ring::new((0.4 * frame_rate).round() as usize),
            short: Ring::new((3.0 * frame_rate).round() as usize),
        }
    }

    pub fn sample(&mut self, x: f32) {
        let shelved = self.filters[0].run(x as f64);
        let y = self.filters[1].run(shelved);
        self.hop_sum += y * y;
        self.hop_len += 1;
    }

    /// Closes the current hop; returns (momentary, short-term) LUFS.
    pub fn end_hop(&mut self) -> (f32, f32) {
        let ms = self.hop_sum / self.hop_len.max(1) as f64;
        self.hop_sum = 0.0;
        self.hop_len = 0;
        self.momentary.push(ms as f32);
        self.short.push(ms as f32);
        let lufs = |r: &Ring| {
            let mean = r.sum() / r.len().max(1) as f64;
            (-0.691 + 10.0 * (mean + 1e-12).log10() + STEREO_SUM_DB).max(-70.0) as f32
        };
        (lufs(&self.momentary), lufs(&self.short))
    }
}
