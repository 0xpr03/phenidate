use crate::util::{AdaptiveThreshold, PeakTracker, coef, power_db, range_weights};
use crate::{Config, Instrument, InstrumentState};

const LEVEL_RANGE_DB: f32 = 30.0;
/// Hits are ignored when the band is this far below its own recent peak, so
/// spectral splatter from loud neighbours doesn't register.
const GATE_BELOW_REF_DB: f32 = 35.0;
const ABS_GATE_DB: f32 = -75.0;
/// Hits are also ignored this far below the loudest band in the frame: Hann sidelobes
/// of a loud kick would otherwise "hit" an empty snare band.
const GATE_BELOW_LOUDEST_DB: f32 = 40.0;
/// A kick click often shows in a neighbouring band a frame before its own, so hits are
/// decided one hop late and dropped as spill when a band within two octaves has this
/// much higher energy density (density, so wide bands aren't favoured).
const MASK_DB: f32 = 10.0;
const MASK_RATIO: f32 = 4.0;
const MASK_WINDOW_S: f32 = 0.04;
/// Onsets are rises above a fast-attack envelope that falls this fast; noise-like
/// content fluctuating inside a decaying envelope then can't retrigger, unlike
/// frame-to-frame flux.
const ENVELOPE_FALL_DB_PER_S: f32 = 60.0;
/// Rises are measured from no lower than this below the band's recent peak, so energy
/// emerging from near-silence (splatter, noise floor) doesn't read as a huge jump.
const RISE_FLOOR_BELOW_REF_DB: f32 = 40.0;

struct Tracker {
    weights: Vec<(usize, f32)>,
    weight_sum: f32,
    envelope_db: f32,
    envelope_fall_db: f32,
    reference: PeakTracker,
    threshold: AdaptiveThreshold,
    strength_ref: PeakTracker,
    level_release: f32,
    onset_decay: f32,
    refractory: u32,
    since_hit: u32,
    since_candidate: u32,
    candidate: bool,
    pending: Option<f32>,
    hold_frames: u32,
    hold_left: u32,
    peak_fall: f32,
    state: InstrumentState,
}

pub struct Instruments {
    trackers: Vec<Tracker>,
    mask_frames: u32,
}

impl Instruments {
    pub fn new(config: &Config, bins: usize) -> Self {
        let fr = config.frame_rate();
        let bin_hz = config.sample_rate / config.fft_size as f32;
        let trackers = Instrument::ALL
            .iter()
            .map(|&inst| {
                let (lo, hi) = inst.range_hz();
                let weights = range_weights(lo, hi, bin_hz, bins);
                let refractory_s = match inst {
                    Instrument::HiHat | Instrument::Air | Instrument::Presence => 0.04,
                    Instrument::Vocals => 0.06,
                    _ => 0.08,
                };
                Tracker {
                    weight_sum: weights.iter().map(|w| w.1).sum::<f32>().max(1e-6),
                    envelope_db: -120.0,
                    envelope_fall_db: ENVELOPE_FALL_DB_PER_S / fr,
                    weights,
                    reference: PeakTracker::new(-60.0, 2.0 / fr, -90.0),
                    threshold: AdaptiveThreshold::new(fr.round() as usize, 2.5, 4.0),
                    strength_ref: PeakTracker::new(10.0, 3.0 / fr, 6.0),
                    level_release: coef(0.12, fr),
                    onset_decay: coef(0.15, fr),
                    refractory: (refractory_s * fr).round() as u32,
                    since_hit: u32::MAX,
                    since_candidate: u32::MAX,
                    candidate: false,
                    pending: None,
                    hold_frames: (0.5 * fr).round() as u32,
                    hold_left: 0,
                    peak_fall: 1.5 / fr,
                    state: InstrumentState::default(),
                }
            })
            .collect();
        Self {
            trackers,
            mask_frames: (MASK_WINDOW_S * fr).round() as u32,
        }
    }

    /// Normalised level of the louder of sub and kick, used for downbeat detection.
    pub fn low_level(&self) -> f32 {
        self.trackers[0]
            .state
            .level
            .max(self.trackers[1].state.level)
    }

    pub fn process(&mut self, power: &[f32], out: &mut [InstrumentState; Instrument::COUNT]) {
        let mut energies = [0.0f32; Instrument::COUNT];
        for (t, e) in self.trackers.iter().zip(energies.iter_mut()) {
            *e = power_db(t.weights.iter().map(|&(k, w)| power[k] * w).sum());
        }
        let loudest = energies.iter().copied().fold(f32::MIN, f32::max);
        let mut density = [0.0f32; Instrument::COUNT];
        for ((d, e), t) in density.iter_mut().zip(&energies).zip(&self.trackers) {
            *d = e - 10.0 * t.weight_sum.log10();
        }
        let mut fluxes_now = [0.0f32; Instrument::COUNT];
        for (i_t, (t, &energy_db)) in self.trackers.iter_mut().zip(&energies).enumerate() {
            let reference = t.reference.update(energy_db);
            let floor_db = reference - RISE_FLOOR_BELOW_REF_DB;
            let level_db = energy_db.max(floor_db);
            let flux = (level_db - t.envelope_db.max(floor_db)).max(0.0);
            t.envelope_db = (t.envelope_db - t.envelope_fall_db).max(level_db);

            let target =
                ((energy_db - (reference - LEVEL_RANGE_DB)) / LEVEL_RANGE_DB).clamp(0.0, 1.0);
            let s = &mut t.state;
            s.level = if target > s.level {
                target
            } else {
                target + (s.level - target) * t.level_release
            };

            if s.level >= s.peak {
                s.peak = s.level;
                t.hold_left = t.hold_frames;
            } else if t.hold_left > 0 {
                t.hold_left -= 1;
            } else {
                s.peak = (s.peak - t.peak_fall).max(s.level);
            }

            let threshold = t.threshold.threshold_then_push(flux);
            t.since_candidate = t.since_candidate.saturating_add(1);
            let gated = energy_db
                < ABS_GATE_DB
                    .max(reference - GATE_BELOW_REF_DB)
                    .max(loudest - GATE_BELOW_LOUDEST_DB);
            t.candidate = !gated && flux > threshold && t.since_candidate >= t.refractory;
            if t.candidate {
                t.since_candidate = 0;
            }
            fluxes_now[i_t] = flux;
        }

        let mut masked = [false; Instrument::COUNT];
        for (b, inst_b) in Instrument::ALL.iter().enumerate() {
            let (b_lo, b_hi) = inst_b.range_hz();
            masked[b] = self.trackers[b].pending.is_some()
                && Instrument::ALL.iter().enumerate().any(|(a, inst_a)| {
                    let (a_lo, a_hi) = inst_a.range_hz();
                    let near = (b_lo / a_hi).max(a_lo / b_hi) < MASK_RATIO;
                    let other = &self.trackers[a];
                    let active = other.candidate
                        || other.pending.is_some()
                        || other.since_hit <= self.mask_frames;
                    a != b && near && active && density[a] - density[b] > MASK_DB
                });
        }

        for (((t, o), masked), flux) in self
            .trackers
            .iter_mut()
            .zip(out.iter_mut())
            .zip(masked)
            .zip(fluxes_now)
        {
            let s = &mut t.state;
            t.since_hit = t.since_hit.saturating_add(1);
            s.onset *= t.onset_decay;
            s.hit = false;
            if let Some(pending_flux) = t.pending
                && !masked
            {
                s.hit = true;
                t.since_hit = 0;
                let strength_ref = t.strength_ref.update(pending_flux);
                s.onset = s.onset.max((pending_flux / strength_ref).clamp(0.3, 1.0));
            }
            t.pending = t.candidate.then_some(flux);
            *o = *s;
        }
    }
}
