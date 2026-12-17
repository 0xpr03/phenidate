use phenidate_analysis::{BANDS, Config, Frame, History, Instrument};
use phenidate_protocol::Panels;

use crate::canvas::{Canvas, Color, Layer, rgba, with_alpha};
use crate::series::{ROW_FLUX, ROW_WAVE_MAX, ROW_WAVE_MIN, SeriesInst};
use crate::text::{Align, Font, Text};

pub const SPECTRO_FLOOR_DB: f32 = -90.0;
pub const SPECTRO_CEIL_DB: f32 = -20.0;
const TREND_WINDOW_S: f64 = 300.0;

/// Slow-moving values sampled a few times per second for the long history graphs.
#[derive(Debug, Clone, Copy)]
pub struct Trend {
    pub time: f64,
    pub bpm: f32,
    pub confidence: f32,
    pub lufs_momentary: f32,
    pub lufs_short: f32,
    pub centroid_hz: f32,
}

pub struct Input<'a> {
    pub history: &'a History,
    pub trends: &'a [Trend],
    /// Audio time shown at the right edge of the timelines.
    pub now: f64,
    pub frame_rate: f32,
    pub config: &'a Config,
    pub source: &'a str,
    /// 0.05..=1.0, applied as a darkening overlay over everything.
    pub brightness: f32,
    pub panels: &'a Panels,
}

struct Palette;

impl Palette {
    const PANEL: u32 = 0x0d0f16;
    const BORDER: u32 = 0x1b1f2c;
    const GRID: u32 = 0x1a1e2a;
    const TEXT: u32 = 0xe6e8ef;
    const DIM: u32 = 0x8a90a6;
    const FAINT: u32 = 0x4f566d;
    const ACCENT: u32 = 0x22d3ee;
    const BEAT: u32 = 0xf472b6;

    fn instrument(i: Instrument) -> u32 {
        match i {
            Instrument::Sub => 0x8b5cf6,
            Instrument::Kick => 0xef4444,
            Instrument::Bass => 0xf97316,
            Instrument::Snare => 0xfacc15,
            Instrument::Vocals => 0x4ade80,
            Instrument::Presence => 0x2dd4bf,
            Instrument::HiHat => 0x38bdf8,
            Instrument::Air => 0xc084fc,
        }
    }
}

fn c(hex: u32) -> Color {
    rgba(hex, 1.0)
}

#[derive(Clone, Copy, Debug)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn lo(&self) -> [f32; 2] {
        [self.x, self.y]
    }
    fn hi(&self) -> [f32; 2] {
        [self.x + self.w, self.y + self.h]
    }
    fn right(&self) -> f32 {
        self.x + self.w
    }
    fn bottom(&self) -> f32 {
        self.y + self.h
    }
    fn inset(&self, l: f32, t: f32, r: f32, b: f32) -> Rect {
        Rect {
            x: self.x + l,
            y: self.y + t,
            w: (self.w - l - r).max(0.0),
            h: (self.h - t - b).max(0.0),
        }
    }
    /// Splits off the top `h` pixels, separated by `gap`.
    fn take_top(&mut self, h: f32, gap: f32) -> Rect {
        let top = Rect { h, ..*self };
        self.y += h + gap;
        self.h = (self.h - h - gap).max(0.0);
        top
    }
    fn split_x(&self, frac: f32, gap: f32) -> (Rect, Rect) {
        let lw = (self.w - gap) * frac;
        (
            Rect { w: lw, ..*self },
            Rect {
                x: self.x + lw + gap,
                w: self.w - lw - gap,
                ..*self
            },
        )
    }
}

#[derive(Default)]
pub struct State {
    band_peaks: Vec<(f32, f32)>,
    last_time: f64,
}

struct Ctx<'a, 'b> {
    canvas: &'a mut Canvas,
    text: &'a mut Text,
    s: f32,
    input: &'a Input<'b>,
}

impl Ctx<'_, '_> {
    fn panel(&mut self, r: Rect, title: &str) -> Rect {
        let s = self.s;
        self.canvas
            .rect(Layer::Back, r.lo(), r.hi(), 10.0 * s, c(Palette::PANEL));
        self.canvas.outline(
            Layer::Back,
            r.lo(),
            r.hi(),
            10.0 * s,
            1.0 * s,
            c(Palette::BORDER),
        );
        self.label(title, r.x + 14.0 * s, r.y + 10.0 * s, Palette::DIM);
        r.inset(14.0 * s, 32.0 * s, 14.0 * s, 12.0 * s)
    }

    fn label(&mut self, t: &str, x: f32, y: f32, color: u32) -> f32 {
        self.text.draw(
            t,
            x,
            y,
            12.5 * self.s,
            Font::MonoBold,
            Align::Left,
            c(color),
        )
    }

    fn small(&mut self, t: &str, x: f32, y: f32, align: Align, color: Color) {
        self.text
            .draw(t, x, y, 11.5 * self.s, Font::Mono, align, color);
    }
}

fn freq_x(config: &Config, hz: f32, r: Rect) -> f32 {
    let t = (hz / config.min_hz).ln() / (config.max_hz / config.min_hz).ln();
    r.x + t.clamp(0.0, 1.0) * r.w
}

fn fmt_hz(hz: f32) -> String {
    if hz >= 1000.0 {
        format!("{}k", (hz / 1000.0).round())
    } else {
        format!("{}", hz.round())
    }
}

impl State {
    /// Draws the whole dashboard; returns where the spectrogram texture should go.
    pub fn draw(
        &mut self,
        canvas: &mut Canvas,
        text: &mut Text,
        screen: [f32; 2],
        s: f32,
        input: &Input<'_>,
        timeline_s: f32,
    ) -> Option<([f32; 2], [f32; 2])> {
        let latest = input.history.latest().cloned().unwrap_or_default();
        let dt = (latest.time - self.last_time).clamp(0.0, 0.25) as f32;
        self.last_time = latest.time;
        self.update_peaks(&latest, dt);

        let mut ctx = Ctx {
            canvas,
            text,
            s,
            input,
        };
        let margin = 28.0 * s;
        let gap = 14.0 * s;
        let mut area = Rect {
            x: margin,
            y: margin + 24.0 * s,
            w: screen[0] - 2.0 * margin,
            h: screen[1] - 2.0 * margin - 24.0 * s,
        };
        let header = area.take_top(92.0 * s, gap);
        draw_header(&mut ctx, header, &latest);

        let panels = input.panels;
        let has_row1 = panels.spectrum || panels.instruments;
        let weights = [
            (has_row1, 0.30),
            (panels.timeline, 0.45),
            (panels.trends, 0.25),
        ];
        let enabled: Vec<f32> = weights.iter().filter(|w| w.0).map(|w| w.1).collect();
        let total: f32 = enabled.iter().sum();
        let free = area.h - gap * enabled.len().saturating_sub(1) as f32;
        let height = |w: f32| if total > 0.0 { free * w / total } else { 0.0 };

        if has_row1 {
            let row1 = area.take_top(height(0.30), gap);
            match (panels.spectrum, panels.instruments) {
                (true, true) => {
                    let (spectrum, instruments) = row1.split_x(0.6, gap);
                    self.draw_spectrum(&mut ctx, spectrum, &latest);
                    draw_instruments(&mut ctx, instruments, &latest);
                }
                (true, false) => self.draw_spectrum(&mut ctx, row1, &latest),
                _ => draw_instruments(&mut ctx, row1, &latest),
            }
        }
        let mut spectro = None;
        if panels.timeline {
            let timeline = area.take_top(height(0.45), gap);
            spectro = Some(draw_timeline(&mut ctx, timeline, timeline_s as f64));
        }
        if panels.trends {
            let trends = area.take_top(height(0.25), gap);
            let (bpm, loud) = trends.split_x(0.5, gap);
            draw_bpm_trend(&mut ctx, bpm);
            draw_loudness_trend(&mut ctx, loud);
        }
        if input.brightness < 1.0 {
            ctx.canvas.overlay(
                [0.0, 0.0],
                screen,
                [0.0, 0.0, 0.0, 1.0 - input.brightness.clamp(0.05, 1.0)],
            );
        }
        spectro
    }

    fn update_peaks(&mut self, f: &Frame, dt: f32) {
        self.band_peaks.resize(BANDS, (0.0, 0.0));
        for (peak, &v) in self.band_peaks.iter_mut().zip(f.spectrum.iter()) {
            if v >= peak.0 {
                *peak = (v, 0.6);
            } else if peak.1 > 0.0 {
                peak.1 -= dt;
            } else {
                peak.0 = (peak.0 - dt * 0.5).max(v);
            }
        }
    }

    fn draw_spectrum(&self, ctx: &mut Ctx<'_, '_>, r: Rect, f: &Frame) {
        let s = ctx.s;
        let inner = ctx.panel(r, "SPECTRUM");
        let config = ctx.input.config;
        let plot = inner.inset(0.0, 0.0, 0.0, 34.0 * s);

        for db in [0.25, 0.5, 0.75] {
            let y = plot.bottom() - db * plot.h;
            ctx.canvas
                .line([plot.x, y], [plot.right(), y], 1.0 * s, c(Palette::GRID));
        }
        for hz in [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0] {
            let x = freq_x(config, hz, plot);
            ctx.canvas
                .line([x, plot.y], [x, plot.bottom()], 1.0 * s, c(Palette::GRID));
            ctx.small(
                &fmt_hz(hz),
                x,
                plot.bottom() + 4.0 * s,
                Align::Center,
                c(Palette::DIM),
            );
        }

        let slot = plot.w / BANDS as f32;
        let mut tops = Vec::with_capacity(BANDS);
        for i in 0..BANDS {
            let (_, centre, _) = config.band_edges(i);
            let color = c(band_color(centre));
            let v = f.spectrum[i].clamp(0.0, 1.0);
            let x0 = plot.x + i as f32 * slot + slot * 0.12;
            let x1 = plot.x + (i + 1) as f32 * slot - slot * 0.12;
            let y = plot.bottom() - v * plot.h;
            ctx.canvas.rect(
                Layer::Front,
                [x0, y],
                [x1, plot.bottom()],
                1.5 * s,
                with_alpha(color, 0.30 + 0.55 * v),
            );
            let (peak, _) = self.band_peaks[i];
            let py = plot.bottom() - peak.clamp(0.0, 1.0) * plot.h;
            ctx.canvas.rect(
                Layer::Front,
                [x0, py - 1.5 * s],
                [x1, py + 0.5 * s],
                0.5 * s,
                with_alpha(color, 0.95),
            );
            tops.push([(x0 + x1) * 0.5, y]);
        }
        ctx.canvas
            .polyline(&tops, 1.5 * s, 0.0, rgba(Palette::TEXT, 0.55));

        let bracket_y = plot.bottom() + 22.0 * s;
        for inst in Instrument::ALL {
            let (lo, hi) = inst.range_hz();
            let x0 = freq_x(config, lo, plot);
            let x1 = freq_x(config, hi, plot);
            let state = f.instruments[inst as usize];
            let color = c(Palette::instrument(inst));
            let lane = bracket_y + (inst as usize % 2) as f32 * 5.0 * s;
            ctx.canvas.line(
                [x0, lane],
                [x1, lane],
                3.0 * s,
                with_alpha(color, 0.35 + 0.65 * state.onset),
            );
        }
    }
}

fn band_color(hz: f32) -> u32 {
    Instrument::ALL
        .iter()
        .rev()
        .find(|i| hz >= i.range_hz().0)
        .map(|&i| Palette::instrument(i))
        .unwrap_or(Palette::instrument(Instrument::Sub))
}

fn draw_header(ctx: &mut Ctx<'_, '_>, r: Rect, f: &Frame) {
    let s = ctx.s;
    ctx.canvas
        .rect(Layer::Back, r.lo(), r.hi(), 10.0 * s, c(Palette::PANEL));
    ctx.canvas.outline(
        Layer::Back,
        r.lo(),
        r.hi(),
        10.0 * s,
        1.0 * s,
        c(Palette::BORDER),
    );
    let mid = r.y + r.h / 2.0;
    let mut x = r.x + 22.0 * s;

    let bpm = if f.tempo.bpm > 0.0 {
        format!("{:5.1}", f.tempo.bpm)
    } else {
        "  ---".to_string()
    };
    let pulse = (1.0 - f.beat.phase).powi(3);
    let bpm_color = if f.tempo.bpm > 0.0 {
        lerp_color(c(Palette::TEXT), c(Palette::BEAT), pulse * 0.8)
    } else {
        c(Palette::DIM)
    };
    let w = ctx.text.draw(
        &bpm,
        x,
        mid - 34.0 * s,
        56.0 * s,
        Font::MonoBold,
        Align::Left,
        bpm_color,
    );
    x += w + 10.0 * s;
    ctx.label("BPM", x, mid - 18.0 * s, Palette::DIM);
    let conf_w = 70.0 * s;
    let cy = mid + 4.0 * s;
    ctx.canvas.rect(
        Layer::Front,
        [x, cy],
        [x + conf_w, cy + 4.0 * s],
        2.0 * s,
        c(Palette::GRID),
    );
    ctx.canvas.rect(
        Layer::Front,
        [x, cy],
        [
            x + conf_w * f.tempo.confidence.clamp(0.0, 1.0),
            cy + 4.0 * s,
        ],
        2.0 * s,
        c(Palette::ACCENT),
    );
    ctx.small(
        &format!("conf {:>3.0}%", f.tempo.confidence * 100.0),
        x,
        cy + 9.0 * s,
        Align::Left,
        c(Palette::DIM),
    );
    x += conf_w + 40.0 * s;

    let beat_in_bar = ((f.beat.bar_phase * 4.0).floor() as usize).min(3);
    let size = 26.0 * s;
    for i in 0..4 {
        let x0 = x + i as f32 * (size + 10.0 * s);
        let lo = [x0, mid - size / 2.0];
        let hi = [x0 + size, mid + size / 2.0];
        let active = f.tempo.bpm > 0.0 && i == beat_in_bar;
        if active {
            let color = if i == 0 {
                c(Palette::BEAT)
            } else {
                c(Palette::ACCENT)
            };
            ctx.canvas.rect_glow(
                lo,
                hi,
                5.0 * s,
                6.0 * s * pulse,
                with_alpha(color, 0.35 + 0.65 * pulse),
            );
        } else {
            ctx.canvas
                .outline(Layer::Front, lo, hi, 5.0 * s, 1.5 * s, c(Palette::FAINT));
        }
    }
    x += 4.0 * (size + 10.0 * s) + 40.0 * s;

    let stat = |ctx: &mut Ctx<'_, '_>, x: &mut f32, value: String, unit: &str, label: &str| {
        let w = ctx.text.draw(
            &value,
            *x,
            mid - 24.0 * s,
            30.0 * s,
            Font::MonoBold,
            Align::Left,
            c(Palette::TEXT),
        );
        ctx.small(
            unit,
            *x + w + 6.0 * s,
            mid - 8.0 * s,
            Align::Left,
            c(Palette::DIM),
        );
        ctx.label(label, *x, mid + 14.0 * s, Palette::DIM);
        *x += (w + 60.0 * s).max(150.0 * s);
    };
    let key = f.key.map(|k| k.name()).unwrap_or_else(|| "--".to_string());
    let key_conf = f.key.map(|k| k.confidence).unwrap_or(0.0);
    stat(
        ctx,
        &mut x,
        key,
        &format!("{:.0}%", key_conf * 100.0),
        "KEY",
    );
    stat(
        ctx,
        &mut x,
        format!("{:.1}", f.loudness_momentary.max(-70.0)),
        "LUFS",
        "LOUDNESS M",
    );
    stat(
        ctx,
        &mut x,
        format!("{:.1}", f.loudness_short.max(-70.0)),
        "LUFS",
        "LOUDNESS S",
    );
    stat(
        ctx,
        &mut x,
        format!("{:.1}", f.centroid_hz / 1000.0),
        "kHz",
        "BRIGHTNESS",
    );
    stat(
        ctx,
        &mut x,
        format!("{:.1}", f.peak_db.max(-99.0)),
        "dBFS",
        "PEAK",
    );
}

fn lerp_color(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
        a[3] + (b[3] - a[3]) * t,
    ]
}

fn draw_instruments(ctx: &mut Ctx<'_, '_>, r: Rect, f: &Frame) {
    let s = ctx.s;
    let inner = ctx.panel(r, "INSTRUMENTS");
    let n = Instrument::COUNT as f32;
    let slot = inner.w / n;
    let meter_bottom = inner.bottom() - 34.0 * s;
    let meter_top = inner.y + 18.0 * s;
    let meter_h = meter_bottom - meter_top;
    for inst in Instrument::ALL {
        let st = f.instruments[inst as usize];
        let color = c(Palette::instrument(inst));
        let cx = inner.x + (inst as usize as f32 + 0.5) * slot;
        let half = (slot * 0.28).min(22.0 * s);
        ctx.canvas.rect(
            Layer::Front,
            [cx - half, meter_top],
            [cx + half, meter_bottom],
            4.0 * s,
            rgba(Palette::GRID, 1.0),
        );
        let level_y = meter_bottom - st.level.clamp(0.0, 1.0) * meter_h;
        ctx.canvas.rect_glow(
            [cx - half, level_y],
            [cx + half, meter_bottom],
            4.0 * s,
            10.0 * s * st.onset,
            with_alpha(color, 0.55 + 0.45 * st.onset),
        );
        let peak_y = meter_bottom - st.peak.clamp(0.0, 1.0) * meter_h;
        ctx.canvas.rect(
            Layer::Front,
            [cx - half - 3.0 * s, peak_y - 2.0 * s],
            [cx + half + 3.0 * s, peak_y],
            1.0 * s,
            c(Palette::TEXT),
        );
        ctx.canvas.disc(
            [cx, inner.y + 4.0 * s],
            4.0 * s,
            8.0 * s * st.onset,
            with_alpha(color, 0.15 + 0.85 * st.onset),
        );
        ctx.small(
            inst.label(),
            cx,
            meter_bottom + 10.0 * s,
            Align::Center,
            lerp_color(c(Palette::DIM), color, st.onset),
        );
    }
}

/// Spectrogram, waveform, onset novelty and per-instrument hit lanes on one shared
/// time axis with the beat grid drawn through all of them.
fn draw_timeline(ctx: &mut Ctx<'_, '_>, r: Rect, window: f64) -> ([f32; 2], [f32; 2]) {
    let s = ctx.s;
    let title = format!("TIMELINE  ·  {}", ctx.input.source);
    let inner = ctx.panel(r, &title);
    let label_w = 70.0 * s;
    let plot = inner.inset(label_w, 0.0, 0.0, 16.0 * s);
    let mut rest = plot;
    let spectro = rest.take_top(plot.h * 0.30, 6.0 * s);
    let wave = rest.take_top(plot.h * 0.09, 6.0 * s);
    let flux = rest.take_top(plot.h * 0.09, 6.0 * s);
    let lanes = rest;

    let now = ctx.input.now;
    let x_of = |t: f64| plot.right() - ((now - t) / window) as f32 * plot.w;
    let history = ctx.input.history;
    let frames = || {
        history
            .iter()
            .filter(move |f| f.time >= now - window && f.time <= now)
    };

    for (lbl, row) in [("SPECTRO", spectro), ("WAVE", wave), ("ONSET", flux)] {
        ctx.small(lbl, inner.x, row.y + 2.0 * s, Align::Left, c(Palette::DIM));
    }
    for k in 0..=window.floor() as i64 {
        let t = now.floor() - k as f64;
        let x = x_of(t);
        if x < plot.x {
            break;
        }
        ctx.canvas.line(
            [x, wave.y],
            [x, plot.bottom()],
            1.0 * s,
            rgba(Palette::GRID, 0.6),
        );
        if k % 2 == 0 {
            ctx.small(
                &format!("-{}s", (now - t).round()),
                x,
                plot.bottom() + 3.0 * s,
                Align::Center,
                c(Palette::DIM),
            );
        }
    }

    ctx.canvas.series(SeriesInst::band(
        wave.lo(),
        wave.hi(),
        ROW_WAVE_MIN,
        ROW_WAVE_MAX,
        rgba(Palette::ACCENT, 0.55),
    ));
    ctx.canvas.series(SeriesInst::area(
        flux.lo(),
        flux.hi(),
        ROW_FLUX,
        rgba(Palette::TEXT, 0.35),
        rgba(Palette::TEXT, 0.02),
        rgba(Palette::TEXT, 0.8),
        1.2 * s,
    ));
    for f in frames().filter(|f| f.onset) {
        let x = x_of(f.time);
        ctx.canvas.line(
            [x, flux.bottom() - 4.0 * s],
            [x, flux.bottom()],
            2.0 * s,
            c(Palette::ACCENT),
        );
    }

    let lane_h = lanes.h / Instrument::COUNT as f32;
    for inst in Instrument::ALL {
        let color = c(Palette::instrument(inst));
        let y0 = lanes.y + inst as usize as f32 * lane_h;
        let cy = y0 + lane_h / 2.0;
        let label_size = (11.5 * s).min(lane_h * 0.85);
        ctx.text.draw(
            inst.label(),
            inner.x,
            cy - label_size * 0.6,
            label_size,
            Font::Mono,
            Align::Left,
            with_alpha(color, 0.9),
        );
        ctx.canvas.line(
            [plot.x, y0 + lane_h],
            [plot.right(), y0 + lane_h],
            1.0 * s,
            rgba(Palette::GRID, 0.5),
        );
        ctx.canvas.series(SeriesInst::area(
            [plot.x, y0 + lane_h * 0.1],
            [plot.right(), y0 + lane_h],
            inst as u32,
            with_alpha(color, 0.28),
            with_alpha(color, 0.03),
            [0.0; 4],
            0.0,
        ));
        for f in frames().filter(|f| f.instruments[inst as usize].hit) {
            let x = x_of(f.time);
            let strength = f.instruments[inst as usize].onset.clamp(0.3, 1.0);
            ctx.canvas.disc(
                [x, cy],
                (lane_h * 0.22).min(7.0 * s) * strength,
                3.0 * s,
                with_alpha(color, 0.9),
            );
        }
    }

    for f in frames().filter(|f| f.beat.is_beat) {
        let x = x_of(f.time);
        let downbeat = f.beat.index % 4 == 0;
        let color = if downbeat {
            rgba(Palette::BEAT, 0.75)
        } else {
            rgba(Palette::BEAT, 0.3)
        };
        ctx.canvas.line(
            [x, spectro.y],
            [x, plot.bottom()],
            if downbeat { 1.8 * s } else { 1.0 * s },
            color,
        );
    }
    ctx.canvas.line(
        [plot.right(), spectro.y],
        [plot.right(), plot.bottom()],
        1.5 * s,
        rgba(Palette::TEXT, 0.5),
    );

    (spectro.lo(), spectro.hi())
}

fn trend_axis(
    ctx: &mut Ctx<'_, '_>,
    plot: Rect,
    lo: f32,
    hi: f32,
    step: f32,
    unit: &str,
) -> impl Fn(f32) -> f32 + use<> {
    let s = ctx.s;
    let mut v = (lo / step).ceil() * step;
    while v <= hi + 1e-3 {
        let y = plot.bottom() - (v - lo) / (hi - lo) * plot.h;
        ctx.canvas
            .line([plot.x, y], [plot.right(), y], 1.0 * s, c(Palette::GRID));
        ctx.small(
            &format!("{v:.0}{unit}"),
            plot.x - 6.0 * s,
            y - 6.0 * s,
            Align::Right,
            c(Palette::DIM),
        );
        v += step;
    }
    let (bottom, h) = (plot.bottom(), plot.h);
    move |v: f32| bottom - ((v - lo) / (hi - lo)).clamp(0.0, 1.0) * h
}

fn trend_x(ctx: &Ctx<'_, '_>, plot: Rect) -> impl Fn(f64) -> f32 + use<> {
    let now = ctx.input.now;
    let (right, w) = (plot.right(), plot.w);
    move |t: f64| right - ((now - t) / TREND_WINDOW_S) as f32 * w
}

fn trend_time_labels(ctx: &mut Ctx<'_, '_>, plot: Rect) {
    let s = ctx.s;
    for m in 0..=5 {
        let x = plot.right() - m as f32 / 5.0 * plot.w;
        ctx.small(
            &if m == 0 {
                "now".to_string()
            } else {
                format!("-{m}m")
            },
            x,
            plot.bottom() + 3.0 * s,
            Align::Center,
            c(Palette::DIM),
        );
    }
}

fn draw_bpm_trend(ctx: &mut Ctx<'_, '_>, r: Rect) {
    let s = ctx.s;
    let inner = ctx.panel(r, "TEMPO  ·  last 5 min");
    let plot = inner.inset(44.0 * s, 0.0, 0.0, 16.0 * s);
    let trends: Vec<Trend> = ctx
        .input
        .trends
        .iter()
        .filter(|t| t.time >= ctx.input.now - TREND_WINDOW_S)
        .copied()
        .collect();
    let locked: Vec<f32> = trends
        .iter()
        .filter(|t| t.bpm > 0.0)
        .map(|t| t.bpm)
        .collect();
    let (mut lo, mut hi) = locked
        .iter()
        .fold((f32::MAX, f32::MIN), |(lo, hi), &b| (lo.min(b), hi.max(b)));
    if locked.is_empty() {
        (lo, hi) = (100.0, 140.0);
    }
    lo = ((lo - 4.0) / 10.0).floor() * 10.0;
    hi = ((hi + 4.0) / 10.0).ceil() * 10.0;
    let step = if hi - lo > 60.0 { 20.0 } else { 10.0 };
    let y_of = trend_axis(ctx, plot, lo, hi, step, "");
    let x_of = trend_x(ctx, plot);
    trend_time_labels(ctx, plot);

    let conf: Vec<[f32; 2]> = trends
        .iter()
        .map(|t| {
            [
                x_of(t.time),
                plot.bottom() - t.confidence.clamp(0.0, 1.0) * plot.h * 0.25,
            ]
        })
        .collect();
    ctx.canvas.area(
        &conf,
        plot.bottom(),
        rgba(Palette::ACCENT, 0.18),
        rgba(Palette::ACCENT, 0.02),
    );
    let mut segment: Vec<[f32; 2]> = Vec::new();
    for t in &trends {
        if t.bpm > 0.0 {
            segment.push([x_of(t.time), y_of(t.bpm)]);
        } else if !segment.is_empty() {
            ctx.canvas
                .polyline(&segment, 2.0 * s, 0.0, c(Palette::BEAT));
            segment.clear();
        }
    }
    ctx.canvas
        .polyline(&segment, 2.0 * s, 0.0, c(Palette::BEAT));
}

fn draw_loudness_trend(ctx: &mut Ctx<'_, '_>, r: Rect) {
    let s = ctx.s;
    let inner = ctx.panel(r, "LOUDNESS  ·  last 5 min");
    let plot = inner.inset(44.0 * s, 0.0, 0.0, 16.0 * s);
    let y_of = trend_axis(ctx, plot, -40.0, 0.0, 10.0, "");
    let x_of = trend_x(ctx, plot);
    trend_time_labels(ctx, plot);
    let window_start = ctx.input.now - TREND_WINDOW_S;
    let trends = ctx.input.trends.iter().filter(|t| t.time >= window_start);
    let momentary: Vec<[f32; 2]> = trends
        .clone()
        .map(|t| [x_of(t.time), y_of(t.lufs_momentary)])
        .collect();
    let short: Vec<[f32; 2]> = trends.map(|t| [x_of(t.time), y_of(t.lufs_short)]).collect();
    ctx.canvas.area(
        &momentary,
        plot.bottom(),
        rgba(Palette::ACCENT, 0.22),
        rgba(Palette::ACCENT, 0.02),
    );
    ctx.canvas
        .polyline(&momentary, 1.0 * s, 0.0, rgba(Palette::ACCENT, 0.6));
    ctx.canvas.polyline(&short, 2.0 * s, 0.0, c(Palette::TEXT));
}
