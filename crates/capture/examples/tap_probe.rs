//! Lists audio processes, then prints a live level meter of the captured audio.
//! Usage: tap_probe [bundle-prefix ...]   (no args = whole system output)

use std::time::{Duration, Instant};

use phenidate_capture::{Capture, Source, list_audio_processes};

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    for p in list_audio_processes()? {
        println!(
            "{:>5} pid {:>6} out={} {}",
            p.object_id, p.pid, p.running_output as u8, p.bundle_id
        );
    }

    let prefixes: Vec<String> = std::env::args().skip(1).collect();
    let source = if prefixes.is_empty() {
        Source::System
    } else {
        Source::BundlePrefixes(prefixes)
    };
    let (capture, mut rx) = Capture::start(&source, 1.0)?;
    println!("capturing {source:?} at {} Hz", capture.sample_rate);

    let started = Instant::now();
    let (mut sum_sq, mut peak, mut n) = (0.0f64, 0.0f32, 0usize);
    let mut last = Instant::now();
    while started.elapsed() < Duration::from_secs(15) {
        while let Ok(s) = rx.pop() {
            sum_sq += (s * s) as f64;
            peak = peak.max(s.abs());
            n += 1;
        }
        if last.elapsed() >= Duration::from_millis(100) {
            let rms = if n > 0 {
                (sum_sq / n as f64).sqrt()
            } else {
                0.0
            };
            let db = 20.0 * rms.max(1e-9).log10();
            let bar = "#".repeat(((db + 60.0).max(0.0) * 0.8) as usize);
            println!("{n:>6} smp  rms {db:>6.1} dBFS  peak {peak:.3}  {bar}");
            (sum_sq, peak, n) = (0.0, 0.0, 0);
            last = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    println!("dropped samples: {}", capture.dropped_samples());
    Ok(())
}
