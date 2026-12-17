//! Real-time music analysis: spectrum, per-instrument activity, onsets, tempo,
//! beat phase, key and loudness. Pure Rust, no platform dependencies.
//!
//! Feed mono samples with [`Analyzer::push`]; one [`Frame`] is emitted per hop.

mod bands;
mod history;
mod instruments;
mod key;
mod loudness;
mod onset;
mod stft;
mod tempo;
mod util;

pub use history::History;

/// Number of log-spaced display bands in [`Frame::spectrum`].
pub const BANDS: usize = 96;

#[derive(Debug, Clone)]
pub struct Config {
    pub sample_rate: f32,
    pub fft_size: usize,
    pub hop: usize,
    pub min_hz: f32,
    pub max_hz: f32,
}

impl Config {
    pub fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            fft_size: 2048,
            hop: 512,
            min_hz: 25.0,
            max_hz: 16_000.0,
        }
    }

    pub fn frame_rate(&self) -> f32 {
        self.sample_rate / self.hop as f32
    }

    /// Lower edge, centre and upper edge in Hz of display band `i`.
    pub fn band_edges(&self, i: usize) -> (f32, f32, f32) {
        let ratio = (self.max_hz / self.min_hz).ln();
        let at = |x: f32| self.min_hz * (ratio * x / BANDS as f32).exp();
        (at(i as f32), at(i as f32 + 0.5), at(i as f32 + 1.0))
    }
}

/// Frequency-band groups, each with its own onset detector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Instrument {
    Sub,
    Kick,
    Bass,
    Snare,
    Vocals,
    Presence,
    HiHat,
    Air,
}

impl Instrument {
    pub const COUNT: usize = 8;
    pub const ALL: [Instrument; Self::COUNT] = [
        Self::Sub,
        Self::Kick,
        Self::Bass,
        Self::Snare,
        Self::Vocals,
        Self::Presence,
        Self::HiHat,
        Self::Air,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Sub => "SUB",
            Self::Kick => "KICK",
            Self::Bass => "BASS",
            Self::Snare => "SNARE",
            Self::Vocals => "VOCALS",
            Self::Presence => "PRESENCE",
            Self::HiHat => "HI-HAT",
            Self::Air => "AIR",
        }
    }

    /// Frequency range in Hz the detector listens to.
    pub fn range_hz(self) -> (f32, f32) {
        match self {
            Self::Sub => (20.0, 60.0),
            Self::Kick => (50.0, 120.0),
            Self::Bass => (80.0, 250.0),
            Self::Snare => (180.0, 400.0),
            Self::Vocals => (300.0, 3_000.0),
            Self::Presence => (2_000.0, 5_000.0),
            Self::HiHat => (6_000.0, 12_000.0),
            Self::Air => (12_000.0, 16_000.0),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct InstrumentState {
    /// Current energy, normalised 0..1 against a slowly adapting reference.
    pub level: f32,
    /// Peak-hold of `level` with a slow fall.
    pub peak: f32,
    /// Onset strength 0..1, jumps on a hit and decays over ~150 ms.
    pub onset: f32,
    /// A hit was confirmed in this frame. Confirmation needs one hop of look-ahead,
    /// so this trails the onset by one hop (~11 ms).
    pub hit: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Tempo {
    /// 0 while no tempo is locked.
    pub bpm: f32,
    /// 0..1, how strongly the onset envelope supports `bpm`.
    pub confidence: f32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Beat {
    /// 0 at a beat, rising to 1 just before the next predicted beat.
    pub phase: f32,
    /// 0..1 over a 4-beat bar.
    pub bar_phase: f32,
    /// Beats counted since tempo lock.
    pub index: u64,
    /// A beat (predicted or detected) falls in this frame.
    pub is_beat: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Key {
    /// Pitch class of the tonic, 0 = C .. 11 = B.
    pub tonic: u8,
    pub minor: bool,
    /// 0..1 correlation with the best-matching key profile.
    pub confidence: f32,
}

impl Key {
    pub fn name(&self) -> String {
        const NAMES: [&str; 12] = [
            "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
        ];
        let tonic = NAMES[self.tonic as usize % 12];
        if self.minor {
            format!("{tonic}m")
        } else {
            tonic.to_string()
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// Seconds of audio consumed when this frame was produced (end of the hop).
    pub time: f64,
    /// Per display band level in dBFS.
    pub spectrum_db: [f32; BANDS],
    /// Per display band level mapped to 0..1 for drawing.
    pub spectrum: [f32; BANDS],
    pub instruments: [InstrumentState; Instrument::COUNT],
    /// Min and max sample value within this hop, for a scrolling waveform.
    pub wave: [f32; 2],
    pub rms_db: f32,
    pub peak_db: f32,
    /// K-weighted loudness over 400 ms (LUFS approximation).
    pub loudness_momentary: f32,
    /// K-weighted loudness over 3 s (LUFS approximation).
    pub loudness_short: f32,
    /// Spectral centroid in Hz ("brightness").
    pub centroid_hz: f32,
    /// Onset novelty (spectral flux), normalised 0..1.
    pub flux: f32,
    /// An onset was detected in this frame.
    pub onset: bool,
    pub tempo: Tempo,
    pub beat: Beat,
    /// Energy per pitch class, normalised so the max is 1.
    pub chroma: [f32; 12],
    pub key: Option<Key>,
}

impl Default for Frame {
    fn default() -> Self {
        Self {
            time: 0.0,
            spectrum_db: [-120.0; BANDS],
            spectrum: [0.0; BANDS],
            instruments: [InstrumentState::default(); Instrument::COUNT],
            wave: [0.0; 2],
            rms_db: -120.0,
            peak_db: -120.0,
            loudness_momentary: -70.0,
            loudness_short: -70.0,
            centroid_hz: 0.0,
            flux: 0.0,
            onset: false,
            tempo: Tempo::default(),
            beat: Beat::default(),
            chroma: [0.0; 12],
            key: None,
        }
    }
}

pub struct Analyzer {
    config: Config,
    pending: Vec<f32>,
    consumed: u64,
    stft: stft::Stft,
    bands: bands::Bands,
    instruments: instruments::Instruments,
    novelty: onset::Novelty,
    tempo: tempo::TempoTracker,
    key: key::KeyTracker,
    loudness: loudness::Loudness,
    bin_hz: f32,
    frame: Frame,
}

/// Low-band flux dominates the tempo signal so off-beat hats don't pull the
/// estimate to double time.
const TEMPO_LOW_WEIGHT: f32 = 0.75;

impl Analyzer {
    pub fn new(config: Config) -> Self {
        let stft = stft::Stft::new(config.fft_size);
        let bins = stft.bins();
        Self {
            pending: Vec::with_capacity(config.hop),
            consumed: 0,
            bands: bands::Bands::new(&config, bins),
            instruments: instruments::Instruments::new(&config, bins),
            novelty: onset::Novelty::new(&config, bins),
            tempo: tempo::TempoTracker::new(&config),
            key: key::KeyTracker::new(&config, bins),
            loudness: loudness::Loudness::new(config.sample_rate, config.frame_rate()),
            bin_hz: config.sample_rate / config.fft_size as f32,
            stft,
            frame: Frame::default(),
            config,
        }
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Consumes mono samples and calls `on_frame` once per completed hop.
    pub fn push(&mut self, samples: &[f32], mut on_frame: impl FnMut(&Frame)) {
        for &s in samples {
            self.pending.push(s);
            self.loudness.sample(s);
            if self.pending.len() == self.config.hop {
                self.process_hop();
                on_frame(&self.frame);
                self.pending.clear();
            }
        }
    }

    fn process_hop(&mut self) {
        self.consumed += self.config.hop as u64;
        let f = &mut self.frame;
        f.time = self.consumed as f64 / self.config.sample_rate as f64;

        let (mut lo, mut hi, mut sq) = (0.0f32, 0.0f32, 0.0f32);
        for &x in &self.pending {
            lo = lo.min(x);
            hi = hi.max(x);
            sq += x * x;
        }
        f.wave = [lo, hi];
        f.rms_db = util::power_db(sq / self.pending.len() as f32);
        f.peak_db = (20.0 * lo.abs().max(hi).max(1e-6).log10()).max(-120.0);
        (f.loudness_momentary, f.loudness_short) = self.loudness.end_hop();

        self.stft.process(&self.pending);
        let power = &self.stft.power;
        let magnitude = &self.stft.magnitude;

        self.bands
            .process(power, &mut f.spectrum_db, &mut f.spectrum);
        self.instruments.process(power, &mut f.instruments);

        // Magnitude rather than power weighting: power lets the bass dominate and pins
        // the centroid near 100 Hz for most music, which hides brightness changes.
        let (mut weighted, mut total) = (0.0f32, 0.0f32);
        for (k, &m) in magnitude.iter().enumerate().skip(1) {
            weighted += m * k as f32;
            total += m;
        }
        f.centroid_hz = if total > 1e-10 {
            weighted / total * self.bin_hz
        } else {
            0.0
        };

        let novelty = self.novelty.process(magnitude);
        f.flux = novelty.full.clamp(0.0, 1.0);
        f.onset = novelty.onset;
        let tempo_novelty =
            TEMPO_LOW_WEIGHT * novelty.low + (1.0 - TEMPO_LOW_WEIGHT) * novelty.full;
        (f.tempo, f.beat) = self
            .tempo
            .process(f.time, tempo_novelty, self.instruments.low_level());

        f.key = self.key.process(magnitude, &mut f.chroma);
    }
}
