//! Maps wall-clock time onto the analysis timeline.
//!
//! Analysis frames arrive in bursts, one Core Audio IO buffer at a time and often
//! several hops at once. Showing the newest frame as it arrives makes the timeline run
//! and stall in turn, so the playhead advances with the wall clock and is only steered
//! towards the audio, one burst behind it.

use std::time::{Duration, Instant};

/// Beyond this the playhead jumps instead of steering (silence, restarts, sleep).
const SNAP_S: f64 = 0.25;
/// Share of the remaining error corrected per second; slow enough to hide arrival jitter.
const CORRECTION_PER_S: f64 = 2.0;
/// Covers arrival jitter on top of the burst length (the analysis thread polls every 2 ms).
const MARGIN_S: f64 = 0.003;
/// Bursts alternate between sizes (e.g. two and three hops); the delay follows the
/// longest of the last one to two windows so it stays put instead of stepping.
const BURST_WINDOW: Duration = Duration::from_secs(5);
/// How fast the delay shrinks after bursts got shorter; it grows at once.
const LEAD_SETTLE_PER_S: f64 = 0.05;

#[derive(Default)]
pub struct Playhead {
    /// Wall time of the last call and the audio clock estimated for it.
    last: Option<(Instant, f64)>,
    /// Longest burst in the current and the previous window.
    window: Option<(Instant, f64, f64)>,
    lead: f64,
}

impl Playhead {
    /// The timeline position to show at `now`, given the newest analysis frame `latest`
    /// that arrived at `latest_at` as part of a burst of `burst` seconds of audio.
    /// Never ahead of `latest`.
    pub fn at(&mut self, now: Instant, latest: f64, latest_at: Instant, burst: f64) -> f64 {
        let burst = if burst < SNAP_S { burst } else { 0.0 };
        let (started, current, previous) = self.window.get_or_insert((now, 0.0, 0.0));
        if now.saturating_duration_since(*started) >= BURST_WINDOW {
            *started = now;
            *previous = *current;
            *current = 0.0;
        }
        *current = current.max(burst);
        let longest = current.max(*previous);

        let target = latest + now.saturating_duration_since(latest_at).as_secs_f64();
        let (clock, dt) = match self.last {
            Some((then, clock)) => {
                let dt = now.saturating_duration_since(then).as_secs_f64();
                let predicted = clock + dt;
                let error = target - predicted;
                if error.abs() > SNAP_S {
                    (target, dt)
                } else {
                    (predicted + error * (CORRECTION_PER_S * dt).min(1.0), dt)
                }
            }
            None => (target, 0.0),
        };
        self.last = Some((now, clock));

        let wanted = longest + MARGIN_S;
        self.lead = if wanted >= self.lead {
            wanted
        } else {
            self.lead - (self.lead - wanted) * (LEAD_SETTLE_PER_S * dt).min(1.0)
        };
        (clock - self.lead).min(latest)
    }

    /// Delay behind the newest audio that hides the bursts, in seconds.
    pub fn lead(&self) -> f64 {
        self.lead
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOP: f64 = 512.0 / 48_000.0;

    /// Bursts of the given hop counts in rotation, each arriving once its audio is
    /// complete; rendered every `frame` seconds. Returns (shown, newest audio) per frame.
    fn simulate(bursts: &[u32], frame: f64, seconds: f64) -> Vec<(f64, f64)> {
        let start = Instant::now();
        let mut playhead = Playhead::default();
        let (mut arrived, mut size, mut next) = (0.0, 0.0, 0usize);
        let mut out = Vec::new();
        let mut t = 0.0;
        while t < seconds {
            loop {
                let len = bursts[next % bursts.len()] as f64 * HOP;
                if arrived + len > t {
                    break;
                }
                arrived += len;
                size = len;
                next += 1;
            }
            let now = start + Duration::from_secs_f64(t);
            let latest_at = start + Duration::from_secs_f64(arrived);
            out.push((playhead.at(now, arrived, latest_at, size), arrived));
            t += frame;
        }
        out
    }

    #[test]
    fn uneven_bursts_scroll_evenly() {
        let frame = 1.0 / 50.0;
        let shown = simulate(&[2, 3, 2, 2, 3], frame, 4.0);
        for pair in shown[50..].windows(2) {
            let step = pair[1].0 - pair[0].0;
            assert!((step - frame).abs() < 0.0005, "step {step}");
        }
    }

    #[test]
    fn never_ahead_of_the_audio() {
        for (shown, newest) in simulate(&[2, 3], 1.0 / 60.0, 3.0) {
            assert!(shown <= newest + 1e-9);
        }
    }

    #[test]
    fn jumps_after_a_gap() {
        let start = Instant::now();
        let mut playhead = Playhead::default();
        playhead.at(start, 10.0, start, HOP);
        let later = start + Duration::from_secs(5);
        let shown = playhead.at(later, 10.5, later, HOP);
        assert!((shown - 10.5).abs() < 0.05, "shown {shown}");
    }
}
