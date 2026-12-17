//! Prints a once-per-second analysis summary for a WAV file (downmixed to mono).
//! Usage: analyze_wav <file.wav>

use phenidate_analysis::{Analyzer, Config, Instrument};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn main() -> Result<()> {
    let path = std::env::args()
        .nth(1)
        .ok_or("usage: analyze_wav <file.wav>")?;
    let mut reader = hound::WavReader::open(&path)?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<std::result::Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let scale = 1.0 / (1i64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 * scale))
                .collect::<std::result::Result<_, _>>()?
        }
    };
    let mono: Vec<f32> = samples
        .chunks_exact(channels)
        .map(|f| f.iter().sum::<f32>() / channels as f32)
        .collect();

    let mut analyzer = Analyzer::new(Config::new(spec.sample_rate as f32));
    let mut next_report = 1.0;
    let mut hits = [0u32; Instrument::COUNT];
    let mut beats = 0u32;
    println!("   time    bpm  conf  key    LUFS-M LUFS-S  centroid  beats  hits(kick snare hat)");
    analyzer.push(&mono, |f| {
        for (h, s) in hits.iter_mut().zip(&f.instruments) {
            *h += s.hit as u32;
        }
        beats += f.beat.is_beat as u32;
        if f.time >= next_report {
            next_report += 1.0;
            let key = f.key.map_or("-".to_string(), |k| k.name());
            println!(
                "{:7.1} {:6.1} {:5.2}  {:<5} {:7.1} {:6.1} {:8.0}Hz {:6} {:5} {:5} {:5}",
                f.time,
                f.tempo.bpm,
                f.tempo.confidence,
                key,
                f.loudness_momentary,
                f.loudness_short,
                f.centroid_hz,
                beats,
                hits[1],
                hits[3],
                hits[6],
            );
            beats = 0;
            hits = [0; Instrument::COUNT];
        }
    });
    Ok(())
}
