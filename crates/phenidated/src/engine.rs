use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use phenidate_analysis::{Analyzer, Config, History};
use phenidate_capture::{Capture, Source};
use phenidate_render::Trend;

const HISTORY_SECONDS: f32 = 30.0;
const TREND_INTERVAL_S: f64 = 0.25;
const TREND_KEEP: usize = 2400;

pub struct Shared {
    pub history: History,
    pub trends: Vec<Trend>,
    pub latest_at: Instant,
    /// Seconds of audio analysed in the newest batch; Core Audio delivers whole IO buffers.
    pub burst: f64,
}

impl Shared {
    pub fn new() -> Arc<Mutex<Self>> {
        Arc::new(Mutex::new(Self {
            history: History::new(1),
            trends: Vec::new(),
            latest_at: Instant::now(),
            burst: 0.0,
        }))
    }
}

/// Capture plus analysis thread. Dropping it stops both.
pub struct Engine {
    pub config: Config,
    capture: Capture,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Engine {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Engine {
    pub fn is_healthy(&self) -> bool {
        self.capture.is_healthy()
    }

    pub fn processes(&self) -> &[u32] {
        self.capture.processes()
    }

    /// Continues the existing timeline: the renderer ignores frames older than the last.
    pub fn start(source: &Source, shared: Arc<Mutex<Shared>>) -> Result<Self> {
        let (capture, mut rx) = Capture::start(source, 1.0)?;
        let config = Config::new(capture.sample_rate as f32);
        let offset = {
            let mut s = shared.lock().expect("analysis state poisoned");
            let capacity = (HISTORY_SECONDS * config.frame_rate()) as usize;
            // History spacing must match the analysis hop rate, so a sample-rate change
            // starts a fresh history (trends are rate-independent and stay).
            if s.history.capacity() != capacity {
                s.history = History::new(capacity);
            }
            s.latest_at = Instant::now();
            s.history
                .latest()
                .map(|f| f.time)
                .into_iter()
                .chain(s.trends.last().map(|t| t.time))
                .fold(0.0f64, f64::max)
        };

        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread_stop = stop.clone();
        let mut analyzer = Analyzer::new(config.clone());
        let frame_rate = config.frame_rate() as f64;
        std::thread::Builder::new()
            .name("analysis".into())
            .spawn(move || {
                let mut chunk = Vec::with_capacity(4096);
                let mut next_trend = offset;
                while !thread_stop.load(std::sync::atomic::Ordering::Relaxed) {
                    chunk.clear();
                    while chunk.len() < chunk.capacity() {
                        match rx.pop() {
                            Ok(s) => chunk.push(s),
                            Err(_) => break,
                        }
                    }
                    if chunk.is_empty() {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    let mut frames = 0u32;
                    analyzer.push(&chunk, |frame| {
                        frames += 1;
                        let mut frame = frame.clone();
                        frame.time += offset;
                        let mut shared = shared.lock().expect("analysis state poisoned");
                        if frame.time >= next_trend {
                            next_trend = frame.time + TREND_INTERVAL_S;
                            shared.trends.push(Trend {
                                time: frame.time,
                                bpm: frame.tempo.bpm,
                                confidence: frame.tempo.confidence,
                                lufs_momentary: frame.loudness_momentary,
                                lufs_short: frame.loudness_short,
                                centroid_hz: frame.centroid_hz,
                            });
                            if shared.trends.len() > TREND_KEEP * 2 {
                                shared.trends.drain(..TREND_KEEP);
                            }
                        }
                        shared.history.push(frame);
                        shared.latest_at = Instant::now();
                    });
                    if frames > 0 {
                        shared.lock().expect("analysis state poisoned").burst =
                            frames as f64 / frame_rate;
                    }
                }
            })?;
        Ok(Self {
            config,
            capture,
            stop,
        })
    }
}
