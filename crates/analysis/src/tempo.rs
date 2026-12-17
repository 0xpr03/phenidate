use crate::util::{Ring, lerp_at};
use crate::{Beat, Config, Tempo};

const MIN_BPM: f32 = 60.0;
const MAX_BPM: f32 = 200.0;
const PRIOR_CENTRE_BPM: f32 = 120.0;
const PRIOR_OCTAVES: f32 = 1.0;
const WINDOW_S: f32 = 8.0;
const MIN_FILL_S: f32 = 4.0;
const ESTIMATES_PER_S: f32 = 4.0;
const MIN_CONFIDENCE: f32 = 0.1;
const SAME_TEMPO: f32 = 0.04;
const LOCK_ESTIMATES: u32 = 3;
const SWITCH_S: f32 = 1.5;
const OCTAVE_SWITCH_S: f32 = 3.0;
const UNLOCK_S: f32 = 4.0;
const HALF_PERIOD_RATIO: f32 = 0.8;
/// Novelty peaks trail the true onset because the attack must enter the Hann window
/// before the flux rises; measured on synthetic kicks (see tests).
const NOVELTY_LATENCY_S: f64 = 0.012;
/// The downbeat only moves to another beat slot once that slot's low-end energy is
/// clearly stronger, so the bar position doesn't flicker between similar beats.
const DOWNBEAT_SWITCH_RATIO: f32 = 1.3;
/// Phase correction gain at zero and full confidence; noisy estimates make it wander.
const PHASE_GAIN_MIN: f64 = 0.1;
const PHASE_GAIN_MAX: f64 = 0.4;
/// A locked tempo (±4%) is kept unless another lag scores 1/STICKY_RATIO better:
/// dense synths briefly favour 3:2 or 4:3 of the beat, while real mixes change slowly.
const STICKY_RATIO: f32 = 0.7;
const STICKY_RANGE: f32 = 0.04;

pub struct TempoTracker {
    fr: f32,
    hop_s: f64,
    window: Ring,
    x: Vec<f32>,
    comb: Vec<f32>,
    acf: Vec<f32>,
    min_lag: f32,
    max_lag: f32,
    min_fill: usize,
    estimate_every: u32,
    since_estimate: u32,

    bpm: f32,
    confidence: f32,
    candidate: f32,
    candidate_count: u32,
    low_confidence: u32,

    locked: bool,
    period: f64,
    next_beat: f64,
    last_beat: f64,
    beats: u64,
    downbeat: [f32; 4],
    downbeat_slot: usize,
}

struct Estimate {
    period: f32,
    /// Frames back from the newest frame to the most recent beat (novelty time).
    phase: f32,
    confidence: f32,
}

fn prior(bpm: f32) -> f32 {
    let octaves = (bpm / PRIOR_CENTRE_BPM).log2() / PRIOR_OCTAVES;
    (-0.5 * octaves * octaves).exp()
}

fn parabolic(ym: f32, y0: f32, yp: f32) -> f32 {
    let denom = ym - 2.0 * y0 + yp;
    if denom.abs() < 1e-12 {
        0.0
    } else {
        (0.5 * (ym - yp) / denom).clamp(-0.5, 0.5)
    }
}

impl TempoTracker {
    pub fn new(config: &Config) -> Self {
        let fr = config.frame_rate();
        let len = (WINDOW_S * fr).round() as usize;
        let max_lag = 60.0 * fr / MIN_BPM;
        let acf_len = ((2.0 * max_lag).ceil() as usize + 3).min(len);
        Self {
            fr,
            hop_s: config.hop as f64 / config.sample_rate as f64,
            window: Ring::new(len),
            x: vec![0.0; len],
            comb: vec![0.0; len],
            acf: vec![0.0; acf_len],
            min_lag: 60.0 * fr / MAX_BPM,
            max_lag,
            min_fill: (MIN_FILL_S * fr) as usize,
            estimate_every: (fr / ESTIMATES_PER_S).round() as u32,
            since_estimate: 0,
            bpm: 0.0,
            confidence: 0.0,
            candidate: 0.0,
            candidate_count: 0,
            low_confidence: 0,
            locked: false,
            period: 0.5,
            next_beat: 0.0,
            last_beat: 0.0,
            beats: 0,
            downbeat: [0.0; 4],
            downbeat_slot: 0,
        }
    }

    /// `time` is the end of the current hop in seconds; `low_level` (0..1) feeds
    /// downbeat detection.
    pub fn process(&mut self, time: f64, novelty: f32, low_level: f32) -> (Tempo, Beat) {
        self.window.push(novelty);
        self.since_estimate += 1;
        if self.window.len() >= self.min_fill && self.since_estimate >= self.estimate_every {
            self.since_estimate = 0;
            let prefer = self.locked.then_some((self.period as f32) * self.fr);
            match self.estimate(prefer) {
                Some(e) => self.update(time, e),
                None => self.on_low_confidence(),
            }
        }

        let mut beat = Beat::default();
        if self.locked {
            while self.next_beat <= time {
                beat.is_beat = true;
                self.last_beat = self.next_beat;
                self.next_beat += self.period;
                let slot = (self.beats % 4) as usize;
                self.downbeat[slot] = self.downbeat[slot] * 0.85 + low_level;
                self.beats += 1;
            }
            let phase = ((time - self.last_beat) / self.period).clamp(0.0, 1.0) as f32;
            let strongest = (0..4)
                .max_by(|&a, &b| self.downbeat[a].total_cmp(&self.downbeat[b]))
                .unwrap_or(0);
            if self.downbeat[strongest] > self.downbeat[self.downbeat_slot] * DOWNBEAT_SWITCH_RATIO
            {
                self.downbeat_slot = strongest;
            }
            let downbeat_slot = self.downbeat_slot as u64;
            let in_bar = if self.beats == 0 {
                0
            } else {
                (self.beats - 1 + 4 - downbeat_slot) % 4
            };
            beat.phase = phase;
            beat.bar_phase = (in_bar as f32 + phase) / 4.0;
            beat.index = self.beats;
        }
        let tempo = Tempo {
            bpm: if self.locked { self.bpm } else { 0.0 },
            confidence: self.confidence,
        };
        (tempo, beat)
    }

    fn on_low_confidence(&mut self) {
        self.confidence *= 0.8;
        self.low_confidence += 1;
        if self.low_confidence as f32 >= UNLOCK_S * ESTIMATES_PER_S {
            self.locked = false;
            self.candidate_count = 0;
        }
    }

    fn update(&mut self, time: f64, e: Estimate) {
        self.low_confidence = 0;
        self.confidence = e.confidence;
        let bpm = 60.0 * self.fr / e.period;
        let recent_beat = time - e.phase as f64 * self.hop_s - NOVELTY_LATENCY_S;

        if !self.locked {
            self.track_candidate(bpm);
            if self.candidate_count >= LOCK_ESTIMATES {
                self.lock(time, bpm, recent_beat);
            }
            return;
        }

        let rel = (bpm - self.bpm).abs() / self.bpm;
        if rel < SAME_TEMPO {
            self.candidate_count = 0;
            self.bpm += 0.25 * (bpm - self.bpm);
            self.period = 60.0 / self.bpm as f64;
            let gain = PHASE_GAIN_MIN
                + (PHASE_GAIN_MAX - PHASE_GAIN_MIN) * e.confidence.clamp(0.0, 1.0) as f64;
            self.correct_phase(recent_beat, gain);
            return;
        }
        self.track_candidate(bpm);
        let ratio = bpm / self.bpm;
        let octave = [0.5f32, 2.0, 2.0 / 3.0, 1.5]
            .iter()
            .any(|r| (ratio / r - 1.0).abs() < SAME_TEMPO);
        let needed_s = if octave { OCTAVE_SWITCH_S } else { SWITCH_S };
        if self.candidate_count as f32 >= needed_s * ESTIMATES_PER_S {
            self.lock(time, self.candidate, recent_beat);
        }
    }

    fn track_candidate(&mut self, bpm: f32) {
        if self.candidate_count > 0 && (bpm - self.candidate).abs() / self.candidate < SAME_TEMPO {
            self.candidate_count += 1;
            self.candidate += 0.3 * (bpm - self.candidate);
        } else {
            self.candidate = bpm;
            self.candidate_count = 1;
        }
    }

    fn lock(&mut self, time: f64, bpm: f32, recent_beat: f64) {
        let relock = self.locked;
        self.locked = true;
        self.candidate_count = 0;
        self.bpm = bpm;
        self.period = 60.0 / bpm as f64;
        self.last_beat = recent_beat;
        self.next_beat = recent_beat;
        while self.next_beat <= time {
            self.next_beat += self.period;
        }
        // A tempo switch while locked keeps the bar count and downbeat estimate, so
        // the beat-in-bar display continues instead of restarting at beat one.
        if !relock {
            self.beats = 0;
            self.downbeat = [0.0; 4];
            self.downbeat_slot = 0;
        }
    }

    fn correct_phase(&mut self, observed_beat: f64, gain: f64) {
        let k = ((self.next_beat - observed_beat) / self.period).round();
        let predicted = self.next_beat - k * self.period;
        let error = observed_beat - predicted;
        if error.abs() < 0.5 * self.period {
            self.next_beat += gain * error;
            self.next_beat = self.next_beat.max(self.last_beat + 0.5 * self.period);
        }
    }

    fn estimate(&mut self, prefer_lag: Option<f32>) -> Option<Estimate> {
        let n = self.window.len();
        let x = &mut self.x[..n];
        self.window.copy_to(x);
        let mean = x.iter().sum::<f32>() / n as f32;
        for (i, v) in x.iter_mut().enumerate() {
            // Older frames count less so tempo changes are followed within a few seconds.
            let w = 0.35 + 0.65 * (i + 1) as f32 / n as f32;
            *v = (*v - mean) * w;
        }
        let energy: f32 = x.iter().map(|v| v * v).sum::<f32>() / n as f32;
        if energy < 1e-8 {
            return None;
        }

        let acf_len = self.acf.len().min(n);
        for lag in 0..acf_len {
            let s: f32 = x[..n - lag].iter().zip(&x[lag..]).map(|(a, b)| a * b).sum();
            self.acf[lag] = s / (n - lag) as f32 / energy;
        }
        let acf = &self.acf[..acf_len];
        let acf_at = |l: f32| lerp_at(acf, l);

        let score = |l: f32| {
            let bpm = 60.0 * self.fr / l;
            prior(bpm) * (acf_at(l) + 0.5 * acf_at(2.0 * l))
        };
        let lo = self.min_lag.ceil() as usize;
        let hi = (self.max_lag.floor() as usize).min(acf_len.saturating_sub(2) / 2);
        let mut best = (lo..=hi).max_by(|&a, &b| score(a as f32).total_cmp(&score(b as f32)))?;
        let mut sticky = false;
        if let Some(cur) = prefer_lag {
            let c_lo = ((cur * (1.0 - STICKY_RANGE)).ceil() as usize).max(lo);
            let c_hi = ((cur * (1.0 + STICKY_RANGE)).floor() as usize).min(hi);
            if let Some(local) =
                (c_lo..=c_hi).max_by(|&a, &b| score(a as f32).total_cmp(&score(b as f32)))
                && score(local as f32) >= STICKY_RATIO * score(best as f32)
            {
                sticky = local != best;
                best = local;
            }
        }
        let mut lag = best as f32
            + parabolic(
                score(best as f32 - 1.0),
                score(best as f32),
                score(best as f32 + 1.0),
            );

        // A strong half-period means the chosen lag is two beats (e.g. 87 vs 174 BPM).
        let half = lag / 2.0;
        if !sticky && half >= self.min_lag && acf_at(half) >= HALF_PERIOD_RATIO * acf_at(lag) {
            let h = half.round();
            lag = h + parabolic(acf_at(h - 1.0), acf_at(h), acf_at(h + 1.0));
        }

        let comb = &mut self.comb[..n];
        for i in 0..n {
            let a = if i > 0 { x[i - 1] } else { x[i] };
            let c = if i + 1 < n { x[i + 1] } else { x[i] };
            comb[i] = (0.25 * a + 0.5 * x[i] + 0.25 * c).max(0.0);
        }
        let comb: &[f32] = comb;
        let comb_score = |period: f32, phase: f32| {
            let mut pos = (n - 1) as f32 - phase;
            let mut s = 0.0;
            while pos >= 0.0 {
                s += lerp_at(comb, pos);
                pos -= period;
            }
            s
        };

        let mut best = (lag, 0.0f32, f32::MIN);
        let mut period = lag * 0.97;
        while period <= lag * 1.03 {
            let mut phase = 0.0;
            while phase < period {
                let s = comb_score(period, phase);
                if s > best.2 {
                    best = (period, phase, s);
                }
                phase += 1.0;
            }
            period += 0.1;
        }
        let (coarse_period, coarse_phase, _) = best;
        for pi in -10..=10 {
            let period = coarse_period + pi as f32 * 0.01;
            for fi in -10..=10 {
                let phase = (coarse_phase + fi as f32 * 0.1).rem_euclid(period);
                let s = comb_score(period, phase);
                if s > best.2 {
                    best = (period, phase, s);
                }
            }
        }

        let confidence = (acf_at(best.0) * 1.5).clamp(0.0, 1.0);
        if confidence < MIN_CONFIDENCE {
            return None;
        }
        Some(Estimate {
            period: best.0,
            phase: best.1,
            confidence,
        })
    }
}
