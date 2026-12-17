#![allow(dead_code)]

use std::f32::consts::TAU;

pub const SR: f32 = 48_000.0;

pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    /// Uniform in -1..1.
    pub fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 23) as f32 - 1.0
    }
}

pub fn silence(seconds: f32) -> Vec<f32> {
    vec![0.0; (seconds * SR) as usize]
}

pub fn add_kick(buf: &mut [f32], at: f32, amp: f32) {
    let start = (at * SR) as usize;
    for (i, s) in buf.iter_mut().skip(start).take(SR as usize).enumerate() {
        let t = i as f32 / SR;
        *s += amp * (TAU * 60.0 * t).sin() * (-t / 0.12).exp();
    }
}

/// Triple-differenced white noise: 18 dB/octave high-pass, energy mostly above ~5 kHz.
pub fn add_hat(buf: &mut [f32], at: f32, amp: f32, rng: &mut Rng) {
    let start = (at * SR) as usize;
    let mut d = [0.0f32; 3];
    for (i, s) in buf
        .iter_mut()
        .skip(start)
        .take((0.12 * SR) as usize)
        .enumerate()
    {
        let t = i as f32 / SR;
        let mut x = rng.next();
        for z in d.iter_mut() {
            let y = x - *z;
            *z = x;
            x = y;
        }
        *s += amp * 0.125 * x * (-t / 0.03).exp();
    }
}

/// 200 Hz body plus high-passed noise "wires", roughly a snare's spectrum.
pub fn add_snare(buf: &mut [f32], at: f32, amp: f32, rng: &mut Rng) {
    let start = (at * SR) as usize;
    let mut d = [0.0f32; 2];
    for (i, s) in buf
        .iter_mut()
        .skip(start)
        .take((0.5 * SR) as usize)
        .enumerate()
    {
        let t = i as f32 / SR;
        let mut x = rng.next();
        for z in d.iter_mut() {
            let y = x - *z;
            *z = x;
            x = y;
        }
        let body = (TAU * 200.0 * t).sin() * (-t / 0.06).exp();
        let wires = 0.25 * x * (-t / 0.1).exp();
        *s += amp * (body + wires);
    }
}

pub fn add_noise(buf: &mut [f32], amp: f32, rng: &mut Rng) {
    for s in buf.iter_mut() {
        *s += amp * rng.next();
    }
}

/// Kicks on every beat, hats on the off-beats, light noise floor.
/// Returns the signal and the true beat times.
pub fn drum_track(bpm: f32, seconds: f32, seed: u64, offset: f32) -> (Vec<f32>, Vec<f32>) {
    let mut buf = silence(seconds);
    let mut rng = Rng::new(seed);
    let period = 60.0 / bpm;
    let mut beats = Vec::new();
    let mut t = offset;
    while t < seconds {
        let accent = 0.6 + 0.15 * (rng.next() * 0.5 + 0.5);
        add_kick(&mut buf, t, accent);
        add_hat(&mut buf, t + period / 2.0, 0.15, &mut rng);
        beats.push(t);
        t += period;
    }
    add_noise(&mut buf, 0.003, &mut rng);
    (buf, beats)
}

pub fn add_tone(buf: &mut [f32], from: f32, to: f32, hz: f32, amp: f32) {
    let a = (from * SR) as usize;
    let b = ((to * SR) as usize).min(buf.len());
    for (i, s) in buf[a..b].iter_mut().enumerate() {
        let t = (a + i) as f32 / SR;
        let fade =
            ((i as f32 / (0.01 * SR)).min(1.0)) * (((b - a - i) as f32 / (0.01 * SR)).min(1.0));
        *s += amp * fade * (TAU * hz * t).sin();
    }
}

pub fn midi_hz(note: i32) -> f32 {
    440.0 * 2f32.powf((note - 69) as f32 / 12.0)
}
