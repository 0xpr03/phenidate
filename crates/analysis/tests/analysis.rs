mod signals;

use phenidate_analysis::{Analyzer, Config, Frame, Instrument};
use signals::*;

fn analyze(signal: &[f32]) -> Vec<Frame> {
    let mut analyzer = Analyzer::new(Config::new(SR));
    let mut frames = Vec::new();
    for chunk in signal.chunks(480) {
        analyzer.push(chunk, |f| frames.push(f.clone()));
    }
    frames
}

fn bpm_at(frames: &[Frame], t: f64) -> f32 {
    frames
        .iter()
        .find(|f| f.time >= t)
        .map_or(0.0, |f| f.tempo.bpm)
}

#[test]
fn tempo_locks_on_drum_tracks() {
    for &bpm in &[90.0f32, 120.0, 128.0, 140.0, 174.0] {
        for seed in 1..=3u64 {
            let (signal, _) = drum_track(bpm, 14.0, seed, 0.05 * seed as f32);
            let frames = analyze(&signal);
            let measured = bpm_at(&frames, 8.0);
            let late = bpm_at(&frames, 13.9);
            println!("bpm {bpm} seed {seed}: at 8 s {measured:.2}, at 14 s {late:.2}");
            assert!(
                (measured - bpm).abs() <= 1.0,
                "{bpm} BPM seed {seed}: measured {measured} at 8 s"
            );
            assert!(
                (late - bpm).abs() <= 1.0,
                "{bpm} BPM seed {seed}: {late} at 14 s"
            );
        }
    }
}

#[test]
fn beats_align_with_true_beats() {
    for &bpm in &[90.0f32, 120.0, 128.0, 140.0, 174.0] {
        let (signal, truth) = drum_track(bpm, 20.0, 7, 0.123);
        let frames = analyze(&signal);
        let beats: Vec<f64> = frames
            .iter()
            .filter(|f| f.time > 8.0 && f.beat.is_beat)
            .map(|f| f.time)
            .collect();
        let expected = truth.iter().filter(|&&t| t > 8.0 && t < 19.9).count();
        let errors: Vec<f64> = beats
            .iter()
            .map(|&b| {
                truth
                    .iter()
                    .map(|&t| b - t as f64)
                    .min_by(|a, b| a.abs().total_cmp(&b.abs()))
                    .unwrap()
            })
            .collect();
        let good = errors.iter().filter(|e| e.abs() <= 0.035).count();
        let mean = errors.iter().sum::<f64>() / errors.len().max(1) as f64;
        println!(
            "bpm {bpm}: {} beats emitted, {expected} expected, {good} within 35 ms, mean error {:.1} ms",
            beats.len(),
            mean * 1000.0
        );
        assert!(beats.len() as f32 >= expected as f32 * 0.95);
        assert!(beats.len() as f32 <= expected as f32 * 1.05 + 1.0);
        assert!(good as f32 >= 0.9 * beats.len() as f32);
    }
}

#[test]
fn tempo_follows_change() {
    let (mut signal, _) = drum_track(120.0, 12.0, 3, 0.0);
    let (second, _) = drum_track(128.0, 12.0, 4, 0.0);
    signal.extend_from_slice(&second);
    let frames = analyze(&signal);
    let before = bpm_at(&frames, 11.9);
    let followed = frames
        .iter()
        .filter(|f| f.time > 12.0)
        .find(|f| (f.tempo.bpm - 128.0).abs() <= 1.0)
        .map(|f| f.time - 12.0);
    println!("before change {before:.2}, follows 128 after {followed:?} s");
    assert!((before - 120.0).abs() <= 1.0);
    let followed = followed.expect("never followed the tempo change");
    assert!(followed <= 5.0, "took {followed} s");
    assert!((bpm_at(&frames, 23.9) - 128.0).abs() <= 1.0);
}

fn hits(frames: &[Frame], inst: Instrument) -> usize {
    let i = Instrument::ALL.iter().position(|&x| x == inst).unwrap();
    frames.iter().filter(|f| f.instruments[i].hit).count()
}

#[test]
fn kicks_and_hats_are_separated() {
    let mut rng = Rng::new(11);
    let mut low = silence(6.0);
    let mut high = silence(6.0);
    for k in 0..12 {
        add_kick(&mut low, 0.1 + k as f32 * 0.5, 0.7);
        add_hat(&mut high, 0.1 + k as f32 * 0.5, 0.3, &mut rng);
    }
    add_noise(&mut low, 0.001, &mut rng);
    add_noise(&mut high, 0.001, &mut rng);

    let lf = analyze(&low);
    let hf = analyze(&high);
    let (lk, lh) = (hits(&lf, Instrument::Kick), hits(&lf, Instrument::HiHat));
    let ls = hits(&lf, Instrument::Snare);
    let (hk, hh) = (hits(&hf, Instrument::Kick), hits(&hf, Instrument::HiHat));
    let hs = hits(&hf, Instrument::Snare);
    println!(
        "kick bursts: kick {lk} snare {ls} hihat {lh}; hat bursts: kick {hk} snare {hs} hihat {hh}"
    );
    assert_eq!(hs, 0, "snare hits on hats");
    assert_eq!(ls, 0, "snare hits on kicks");
    assert!((10..=12).contains(&lk), "kick hits on kicks: {lk}");
    assert_eq!(lh, 0, "hihat hits on kicks");
    assert!((10..=12).contains(&hh), "hihat hits on hats: {hh}");
    assert_eq!(hk, 0, "kick hits on hats");
}

#[test]
fn drum_track_instruments() {
    let (signal, truth) = drum_track(128.0, 12.0, 2, 0.1);
    let frames = analyze(&signal);
    let (k, h, sn) = (
        hits(&frames, Instrument::Kick),
        hits(&frames, Instrument::HiHat),
        hits(&frames, Instrument::Snare),
    );
    println!(
        "drum track: {} beats, kick {k} hihat {h} snare {sn}",
        truth.len()
    );
    let n = truth.len();
    assert!(k.abs_diff(n) <= 1, "kick hits {k} vs {n} beats");
    assert!(h.abs_diff(n) <= 1, "hihat hits {h} vs {n} off-beats");
    assert_eq!(sn, 0);
}

#[test]
fn snares_register_between_kicks() {
    let mut rng = Rng::new(5);
    let mut s = silence(8.0);
    for k in 0..16 {
        let t = 0.1 + k as f32 * 0.5;
        if k % 2 == 0 {
            add_kick(&mut s, t, 0.7);
        } else {
            add_snare(&mut s, t, 0.3, &mut rng);
        }
    }
    add_noise(&mut s, 0.001, &mut rng);
    let frames = analyze(&s);
    let (k, sn) = (
        hits(&frames, Instrument::Kick),
        hits(&frames, Instrument::Snare),
    );
    println!("alternating: kick {k} snare {sn}");
    assert!((7..=8).contains(&k), "kick hits: {k}");
    assert!((7..=8).contains(&sn), "snare hits: {sn}");
}

#[test]
fn chroma_finds_a440() {
    let mut s = silence(3.0);
    add_tone(&mut s, 0.0, 3.0, 440.0, 0.3);
    let frames = analyze(&s);
    let chroma = frames.last().unwrap().chroma;
    let peak = (0..12)
        .max_by(|&a, &b| chroma[a].total_cmp(&chroma[b]))
        .unwrap();
    println!("chroma {chroma:?}");
    assert_eq!(peak, 9);
}

#[test]
fn key_of_c_major_progression() {
    // I-vi-IV-V. A bare I-IV-V-I ties C and G in chroma (the tonic chord contains G),
    // which no profile-based method can resolve.
    let chords = [[60, 64, 67], [57, 60, 64], [65, 69, 72], [67, 71, 74]];
    let mut s = silence(16.0);
    for rep in 0..4 {
        for (c, chord) in chords.iter().enumerate() {
            let from = (rep * 4 + c) as f32;
            for &note in chord {
                let f = midi_hz(note);
                add_tone(&mut s, from, from + 1.0, f, 0.12);
                add_tone(&mut s, from, from + 1.0, 2.0 * f, 0.05);
                add_tone(&mut s, from, from + 1.0, 3.0 * f, 0.025);
            }
        }
    }
    let frames = analyze(&s);
    let key = frames.last().unwrap().key.expect("no key detected");
    println!("key {} confidence {:.2}", key.name(), key.confidence);
    assert_eq!((key.tonic, key.minor), (0, false));
}

#[test]
fn loudness_of_minus_20_dbfs_sine() {
    let mut s = silence(3.0);
    add_tone(&mut s, 0.0, 3.0, 1000.0, 0.1);
    let frames = analyze(&s);
    let f = frames.iter().find(|f| f.time >= 2.0).unwrap();
    println!(
        "momentary {:.2} short {:.2} rms {:.2} peak {:.2}",
        f.loudness_momentary, f.loudness_short, f.rms_db, f.peak_db
    );
    // Mono -20 dBFS sine is -23 LUFS per BS.1770; the stereo-pair assumption adds 3 dB.
    assert!((f.loudness_momentary + 20.0).abs() <= 1.0);
    assert!((f.peak_db + 20.0).abs() <= 0.5);
}

#[test]
fn spectrum_tracks_a_tone() {
    let mut s = silence(2.0);
    add_tone(&mut s, 0.0, 2.0, 1000.0, 0.1);
    let frames = analyze(&s);
    let f = frames.last().unwrap();
    let config = Config::new(SR);
    let band = (0..phenidate_analysis::BANDS)
        .max_by(|&a, &b| f.spectrum_db[a].total_cmp(&f.spectrum_db[b]))
        .unwrap();
    let (lo, _, hi) = config.band_edges(band);
    println!(
        "peak band {band} {lo:.0}-{hi:.0} Hz at {:.1} dB",
        f.spectrum_db[band]
    );
    assert!(lo <= 1000.0 && hi >= 1000.0 || (lo - 1000.0).abs() < 80.0);
    assert!(f.spectrum_db[band] > -30.0 && f.spectrum_db[band] < -18.0);
    assert!(f.spectrum.iter().all(|v| (0.0..=1.0).contains(v)));
}

#[test]
fn silence_is_quiet() {
    let frames = analyze(&silence(5.0));
    let f = frames.last().unwrap();
    assert_eq!(f.tempo.bpm, 0.0);
    assert!(f.key.is_none());
    assert!(f.instruments.iter().all(|i| !i.hit));
}

#[test]
#[ignore = "timing; run with --release -- --ignored --nocapture"]
fn performance() {
    let (signal, _) = drum_track(128.0, 60.0, 5, 0.0);
    let mut analyzer = Analyzer::new(Config::new(SR));
    let mut n = 0usize;
    let mut worst = std::time::Duration::ZERO;
    let start = std::time::Instant::now();
    for chunk in signal.chunks(512) {
        let t = std::time::Instant::now();
        analyzer.push(chunk, |_| n += 1);
        worst = worst.max(t.elapsed());
    }
    let elapsed = start.elapsed();
    println!(
        "{n} hops in {elapsed:?}: {:.1} µs/hop average, worst {worst:?} (real time budget {:.0} µs)",
        elapsed.as_secs_f64() * 1e6 / n as f64,
        512.0 / SR as f64 * 1e6
    );
}
