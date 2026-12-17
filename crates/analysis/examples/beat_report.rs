//! Beat-tracking quality report for a WAV file, aimed at four-on-the-floor music where
//! the kick is a usable reference for where beats should land.
//! Usage: beat_report <file.wav> [minutes-per-row]

use phenidate_analysis::{Analyzer, Config, Instrument};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Default)]
struct Window {
    frames: u32,
    locked: u32,
    bpms: Vec<f32>,
    confidence: f32,
    beats: Vec<f64>,
    kicks: Vec<f64>,
    bar_jumps: u32,
    tempo_jumps: u32,
}

fn median(v: &mut [f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(f32::total_cmp);
    v[v.len() / 2]
}

/// Share of beats with a kick within ±40 ms, the median absolute offset, and the
/// median signed offset (kick minus beat, positive = beat early) of those near a kick.
fn kick_alignment(beats: &[f64], kicks: &[f64]) -> (f32, f32, f32) {
    if beats.is_empty() || kicks.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    let signed: Vec<f32> = beats
        .iter()
        .map(|&b| {
            let i = kicks.partition_point(|&k| k < b);
            let near = [i.checked_sub(1), Some(i)]
                .into_iter()
                .flatten()
                .filter_map(|j| kicks.get(j))
                .map(|&k| k - b)
                .min_by(|x, y| x.abs().total_cmp(&y.abs()))
                .unwrap_or(f64::MAX);
            (near * 1000.0) as f32
        })
        .collect();
    let mut abs: Vec<f32> = signed.iter().map(|o| o.abs()).collect();
    let within = abs.iter().filter(|&&o| o <= 40.0).count() as f32 / abs.len() as f32;
    let mut close: Vec<f32> = signed.iter().copied().filter(|o| o.abs() <= 60.0).collect();
    (within, median(&mut abs), median(&mut close))
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: beat_report <file.wav> [minutes]")?;
    let row_s: f64 = args.next().map_or(Ok(5.0), |m| m.parse::<f64>())? * 60.0;

    let mut reader = hound::WavReader::open(&path)?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
    let mut analyzer = Analyzer::new(Config::new(spec.sample_rate as f32));

    let mut rows: Vec<Window> = Vec::new();
    let mut total = Window::default();
    let mut last_slot: Option<u32> = None;
    let mut last_bpm = 0.0f32;
    let mut chunk = Vec::with_capacity(48_000);
    let mut frame_buf = Vec::with_capacity(channels);
    let mut samples = reader.samples::<i32>();

    loop {
        chunk.clear();
        while chunk.len() < chunk.capacity() {
            frame_buf.clear();
            for _ in 0..channels {
                match samples.next() {
                    Some(s) => frame_buf.push(s? as f32 * scale),
                    None => break,
                }
            }
            if frame_buf.len() < channels {
                break;
            }
            chunk.push(frame_buf.iter().sum::<f32>() / channels as f32);
        }
        if chunk.is_empty() {
            break;
        }
        analyzer.push(&chunk, |f| {
            let row = (f.time / row_s) as usize;
            if rows.len() <= row {
                rows.resize_with(row + 1, Window::default);
            }
            for w in [&mut rows[row], &mut total] {
                w.frames += 1;
                if f.tempo.bpm > 0.0 {
                    w.locked += 1;
                    w.confidence += f.tempo.confidence;
                }
                if f.instruments[Instrument::Kick as usize].hit {
                    w.kicks.push(f.time);
                }
            }
            if f.tempo.bpm > 0.0 {
                if last_bpm > 0.0 && (f.tempo.bpm - last_bpm).abs() / last_bpm > 0.02 {
                    rows[row].tempo_jumps += 1;
                    total.tempo_jumps += 1;
                }
                last_bpm = f.tempo.bpm;
            }
            if f.beat.is_beat {
                let slot = ((f.beat.bar_phase * 4.0).round() as u32) % 4;
                if let Some(prev) = last_slot
                    && slot != (prev + 1) % 4
                {
                    rows[row].bar_jumps += 1;
                    total.bar_jumps += 1;
                }
                last_slot = Some(slot);
                for w in [&mut rows[row], &mut total] {
                    w.beats.push(f.time);
                    w.bpms.push(f.tempo.bpm);
                }
            }
        });
    }

    println!(
        "{:>9}  {:>6} {:>5} {:>7} {:>9} {:>11} {:>10} {:>10}",
        "window", "locked", "conf", "bpm", "bpm p5-95", "kick ±40ms", "kick med", "bar jumps"
    );
    let print = |label: String, w: &mut Window| {
        let locked = w.locked as f32 / w.frames.max(1) as f32;
        let conf = w.confidence / w.locked.max(1) as f32;
        let mut bpms = w.bpms.clone();
        bpms.sort_by(f32::total_cmp);
        let pct = |p: f32| {
            bpms.get(((bpms.len() as f32 - 1.0) * p) as usize)
                .copied()
                .unwrap_or(0.0)
        };
        let (within, med, bias) = kick_alignment(&w.beats, &w.kicks);
        println!(
            "{label:>9}  {:>5.0}% {:>5.2} {:>7.1} {:>4.0}-{:<4.0} {:>10.0}% {:>8.0}ms {:>5} ({:.1}/min)  tempo jumps {:<3} bias {:+.0}ms",
            locked * 100.0,
            conf,
            median(&mut bpms.clone()),
            pct(0.05),
            pct(0.95),
            within * 100.0,
            med,
            w.bar_jumps,
            w.bar_jumps as f64
                / (w.frames as f64 / analyzer_rate(spec.sample_rate) / 60.0).max(1e-9),
            w.tempo_jumps,
            bias,
        );
    };
    for (i, w) in rows.iter_mut().enumerate() {
        let start = i as f64 * row_s / 60.0;
        print(format!("{start:.0}-{:.0}m", start + row_s / 60.0), w);
    }
    print("total".into(), &mut total);
    Ok(())
}

fn analyzer_rate(sample_rate: u32) -> f64 {
    Config::new(sample_rate as f32).frame_rate() as f64
}
