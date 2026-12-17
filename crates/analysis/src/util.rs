/// One-pole smoothing coefficient for time constant `tau_s` at `rate` updates per second.
pub fn coef(tau_s: f32, rate: f32) -> f32 {
    if tau_s <= 0.0 {
        0.0
    } else {
        (-1.0 / (tau_s * rate)).exp()
    }
}

pub fn power_db(p: f32) -> f32 {
    (10.0 * (p + 1e-12).log10()).max(-120.0)
}

/// Fixed-capacity ring buffer, oldest first.
pub struct Ring {
    data: Vec<f32>,
    head: usize,
    len: usize,
}

impl Ring {
    pub fn new(capacity: usize) -> Self {
        Self {
            data: vec![0.0; capacity.max(1)],
            head: 0,
            len: 0,
        }
    }

    pub fn push(&mut self, v: f32) {
        let cap = self.data.len();
        self.data[(self.head + self.len) % cap] = v;
        if self.len < cap {
            self.len += 1;
        } else {
            self.head = (self.head + 1) % cap;
        }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    /// Element `i`, 0 = oldest.
    pub fn get(&self, i: usize) -> f32 {
        self.data[(self.head + i) % self.data.len()]
    }

    pub fn copy_to(&self, out: &mut [f32]) {
        for (i, o) in out.iter_mut().enumerate().take(self.len) {
            *o = self.get(i);
        }
    }

    pub fn sum(&self) -> f64 {
        (0..self.len).map(|i| self.get(i) as f64).sum()
    }
}

/// Median + k·MAD threshold over a sliding window, allocation-free after construction.
pub struct AdaptiveThreshold {
    history: Ring,
    scratch: Vec<f32>,
    k: f32,
    floor: f32,
}

impl AdaptiveThreshold {
    pub fn new(window: usize, k: f32, floor: f32) -> Self {
        Self {
            history: Ring::new(window),
            scratch: vec![0.0; window.max(1)],
            k,
            floor,
        }
    }

    /// Threshold for `value` against the history *before* it, then records it.
    pub fn threshold_then_push(&mut self, value: f32) -> f32 {
        let n = self.history.len();
        let thr = if n < 4 {
            f32::INFINITY
        } else {
            let s = &mut self.scratch[..n];
            self.history.copy_to(s);
            let mid = n / 2;
            let median = *s.select_nth_unstable_by(mid, f32::total_cmp).1;
            for v in s.iter_mut() {
                *v = (*v - median).abs();
            }
            let mad = *s.select_nth_unstable_by(mid, f32::total_cmp).1;
            median + self.k * 1.4826 * mad + self.floor
        };
        self.history.push(value);
        thr
    }
}

/// Instant attack, constant-rate release; used for slowly adapting references.
pub struct PeakTracker {
    pub value: f32,
    release_per_update: f32,
    floor: f32,
}

impl PeakTracker {
    pub fn new(initial: f32, release_per_update: f32, floor: f32) -> Self {
        Self {
            value: initial,
            release_per_update,
            floor,
        }
    }

    pub fn update(&mut self, x: f32) -> f32 {
        self.value = (self.value - self.release_per_update)
            .max(x)
            .max(self.floor);
        self.value
    }
}

/// Multiplicative-release variant of [`PeakTracker`] for linear quantities.
pub struct DecayingMax {
    pub value: f32,
    decay: f32,
    floor: f32,
}

impl DecayingMax {
    pub fn new(decay: f32, floor: f32) -> Self {
        Self {
            value: floor,
            decay,
            floor,
        }
    }

    pub fn update(&mut self, x: f32) -> f32 {
        self.value = (self.value * self.decay).max(x).max(self.floor);
        self.value
    }
}

/// Linear interpolation into a slice at a fractional index; 0 outside.
pub fn lerp_at(data: &[f32], x: f32) -> f32 {
    if x < 0.0 {
        return 0.0;
    }
    let i = x.floor() as usize;
    if i + 1 >= data.len() {
        return if i < data.len() { data[i] } else { 0.0 };
    }
    let f = x - i as f32;
    data[i] * (1.0 - f) + data[i + 1] * f
}

/// Bin weights covering `lo_hz..hi_hz`. Ranges narrower than ~1.5 bins are sampled by
/// interpolating at their centre so low bands stay smooth instead of empty or duplicated.
pub fn range_weights(lo_hz: f32, hi_hz: f32, bin_hz: f32, bins: usize) -> Vec<(usize, f32)> {
    let lo = (lo_hz / bin_hz).max(1.0);
    let hi = (hi_hz / bin_hz).min((bins - 1) as f32);
    if hi <= lo {
        return vec![(lo.min((bins - 1) as f32) as usize, 1.0)];
    }
    if hi - lo < 1.5 {
        let c = 0.5 * (lo + hi);
        let k = c.floor() as usize;
        let f = c - k as f32;
        let mut out = vec![(k, 1.0 - f)];
        if k + 1 < bins {
            out.push((k + 1, f));
        }
        return out;
    }
    let first = (lo - 0.5).floor().max(1.0) as usize;
    let last = ((hi + 0.5).ceil() as usize).min(bins - 1);
    (first..=last)
        .filter_map(|k| {
            let a = (k as f32 - 0.5).max(lo);
            let b = (k as f32 + 0.5).min(hi);
            (b > a).then_some((k, b - a))
        })
        .collect()
}
