use bytemuck::{Pod, Zeroable};

use crate::series::SeriesInst;

pub type Color = [f32; 4];

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Prim {
    a: [f32; 2],
    b: [f32; 2],
    color: Color,
    params: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Vert {
    pos: [f32; 2],
    color: Color,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    /// Drawn before the spectrogram and fills (panel backgrounds).
    Back,
    /// Drawn on top of everything except text.
    Front,
}

/// Immediate-mode 2D batch in physical pixels, rebuilt every frame.
#[derive(Default)]
pub struct Canvas {
    pub(crate) back: Vec<Prim>,
    pub(crate) front: Vec<Prim>,
    pub(crate) tris: Vec<Vert>,
    /// Drawn last, above text.
    pub(crate) overlay: Vec<Prim>,
    /// Time-series panels rendered from the GPU-side history texture.
    pub(crate) series: Vec<SeriesInst>,
}

impl Canvas {
    pub fn clear(&mut self) {
        self.back.clear();
        self.front.clear();
        self.tris.clear();
        self.overlay.clear();
        self.series.clear();
    }

    pub fn series(&mut self, inst: SeriesInst) {
        self.series.push(inst);
    }

    pub fn overlay(&mut self, lo: [f32; 2], hi: [f32; 2], color: Color) {
        self.overlay.push(Prim {
            a: lo,
            b: hi,
            color,
            params: [0.0; 4],
        });
    }

    fn push(&mut self, layer: Layer, prim: Prim) {
        match layer {
            Layer::Back => self.back.push(prim),
            Layer::Front => self.front.push(prim),
        }
    }

    pub fn rect(&mut self, layer: Layer, lo: [f32; 2], hi: [f32; 2], radius: f32, color: Color) {
        self.push(
            layer,
            Prim {
                a: lo,
                b: hi,
                color,
                params: [0.0, 0.0, radius, 0.0],
            },
        );
    }

    pub fn rect_glow(&mut self, lo: [f32; 2], hi: [f32; 2], radius: f32, glow: f32, color: Color) {
        self.push(
            Layer::Front,
            Prim {
                a: lo,
                b: hi,
                color,
                params: [0.0, 0.0, radius, glow],
            },
        );
    }

    pub fn outline(
        &mut self,
        layer: Layer,
        lo: [f32; 2],
        hi: [f32; 2],
        radius: f32,
        width: f32,
        color: Color,
    ) {
        self.push(
            layer,
            Prim {
                a: lo,
                b: hi,
                color,
                params: [3.0, width, radius, 0.0],
            },
        );
    }

    pub fn line(&mut self, a: [f32; 2], b: [f32; 2], width: f32, color: Color) {
        self.line_glow(a, b, width, 0.0, color);
    }

    pub fn line_glow(&mut self, a: [f32; 2], b: [f32; 2], width: f32, glow: f32, color: Color) {
        self.push(
            Layer::Front,
            Prim {
                a,
                b,
                color,
                params: [1.0, width, 0.0, glow],
            },
        );
    }

    pub fn polyline(&mut self, points: &[[f32; 2]], width: f32, glow: f32, color: Color) {
        for pair in points.windows(2) {
            self.line_glow(pair[0], pair[1], width, glow, color);
        }
    }

    pub fn disc(&mut self, centre: [f32; 2], radius: f32, glow: f32, color: Color) {
        self.push(
            Layer::Front,
            Prim {
                a: centre,
                b: centre,
                color,
                params: [2.0, radius, 0.0, glow],
            },
        );
    }

    /// Fills the area between `points` and the horizontal line `base_y`, fading from
    /// `top` at the curve to `bottom` at the base.
    pub fn area(&mut self, points: &[[f32; 2]], base_y: f32, top: Color, bottom: Color) {
        for pair in points.windows(2) {
            let [a, b] = [pair[0], pair[1]];
            let a0 = [a[0], base_y];
            let b0 = [b[0], base_y];
            for (pos, color) in [
                (a, top),
                (b, top),
                (a0, bottom),
                (a0, bottom),
                (b, top),
                (b0, bottom),
            ] {
                self.tris.push(Vert { pos, color });
            }
        }
    }
}

impl Canvas {
    /// Fills the band between two curves sampled at the same x positions.
    pub fn band(&mut self, upper: &[[f32; 2]], lower: &[[f32; 2]], color: Color) {
        for (u, l) in upper.windows(2).zip(lower.windows(2)) {
            for pos in [u[0], u[1], l[0], l[0], u[1], l[1]] {
                self.tris.push(Vert { pos, color });
            }
        }
    }
}

pub fn rgba(hex: u32, alpha: f32) -> Color {
    let c = |shift: u32| ((hex >> shift) & 0xff) as f32 / 255.0;
    // Surfaces are non-sRGB, so colours are written as authored (sRGB-encoded).
    [c(16), c(8), c(0), alpha]
}

pub fn with_alpha(c: Color, alpha: f32) -> Color {
    [c[0], c[1], c[2], alpha]
}
