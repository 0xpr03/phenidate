use std::collections::HashMap;

use glyphon::{
    Attrs, Buffer, Cache, Color, ColorMode, Family, FontSystem, Metrics, Resolution, Shaping,
    SwashCache, TextArea, TextAtlas, TextBounds, TextRenderer, Viewport, Weight,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Font {
    Mono,
    MonoBold,
    Sans,
    SansBold,
}

#[derive(PartialEq, Eq, Hash)]
struct Key {
    text: String,
    size_tenths: u32,
    font: Font,
}

struct Placed {
    key: Key,
    left: f32,
    top: f32,
    color: Color,
}

pub struct Text {
    font_system: FontSystem,
    swash: SwashCache,
    atlas: TextAtlas,
    renderer: TextRenderer,
    viewport: Viewport,
    buffers: HashMap<Key, (Buffer, f32)>,
    placed: Vec<Placed>,
    mono_family: String,
    sans_family: String,
}

fn pick_family(fs: &FontSystem, candidates: &[&str]) -> String {
    for &name in candidates {
        let found = fs
            .db()
            .faces()
            .any(|f| f.families.iter().any(|(fam, _)| fam == name));
        if found {
            return name.to_string();
        }
    }
    candidates.last().copied().unwrap_or("Menlo").to_string()
}

impl Text {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let font_system = FontSystem::new();
        let mono_family = pick_family(&font_system, &["SF Mono", "JetBrains Mono", "Menlo"]);
        let sans_family = pick_family(
            &font_system,
            &["SF Pro", "SF Pro Display", "Helvetica Neue"],
        );
        log::info!("fonts: mono {mono_family:?}, sans {sans_family:?}");
        let cache = Cache::new(device);
        // Surfaces are non-sRGB (colours are written as authored), so text colours must not be
        // linearised: glyphon's default `Accurate` mode would darken every grey.
        let mut atlas = TextAtlas::with_color_mode(device, queue, &cache, format, ColorMode::Web);
        let renderer =
            TextRenderer::new(&mut atlas, device, wgpu::MultisampleState::default(), None);
        Self {
            font_system,
            swash: SwashCache::new(),
            viewport: Viewport::new(device, &cache),
            atlas,
            renderer,
            buffers: HashMap::new(),
            placed: Vec::new(),
            mono_family,
            sans_family,
        }
    }

    fn buffer(&mut self, key: &Key) -> f32 {
        if let Some((_, w)) = self.buffers.get(key) {
            return *w;
        }
        if self.buffers.len() > 4096 {
            self.buffers.clear();
        }
        let size = key.size_tenths as f32 / 10.0;
        let mut buffer = Buffer::new(&mut self.font_system, Metrics::new(size, size * 1.2));
        let (family, weight) = match key.font {
            Font::Mono => (&self.mono_family, Weight::NORMAL),
            Font::MonoBold => (&self.mono_family, Weight::BOLD),
            Font::Sans => (&self.sans_family, Weight::NORMAL),
            Font::SansBold => (&self.sans_family, Weight::SEMIBOLD),
        };
        let attrs = Attrs::new().family(Family::Name(family)).weight(weight);
        buffer.set_size(None, None);
        buffer.set_text(&key.text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut self.font_system, false);
        let width = buffer.layout_runs().map(|r| r.line_w).fold(0.0, f32::max);
        self.buffers.insert(
            Key {
                text: key.text.clone(),
                size_tenths: key.size_tenths,
                font: key.font,
            },
            (buffer, width),
        );
        width
    }

    /// Queues `text` with its baseline-ish top at `y`; returns the rendered width.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        text: &str,
        x: f32,
        y: f32,
        size: f32,
        font: Font,
        align: Align,
        color: [f32; 4],
    ) -> f32 {
        let key = Key {
            text: text.to_string(),
            size_tenths: (size * 10.0).round() as u32,
            font,
        };
        let width = self.buffer(&key);
        let left = match align {
            Align::Left => x,
            Align::Center => x - width / 2.0,
            Align::Right => x - width,
        };
        let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        self.placed.push(Placed {
            key,
            left,
            top: y,
            color: Color::rgba(to8(color[0]), to8(color[1]), to8(color[2]), to8(color[3])),
        });
        width
    }

    pub fn prepare(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, size: [u32; 2]) {
        self.viewport.update(
            queue,
            Resolution {
                width: size[0],
                height: size[1],
            },
        );
        let bounds = TextBounds {
            left: 0,
            top: 0,
            right: size[0] as i32,
            bottom: size[1] as i32,
        };
        let areas = self.placed.iter().filter_map(|p| {
            let (buffer, _) = self.buffers.get(&p.key)?;
            Some(TextArea {
                buffer,
                left: p.left,
                top: p.top,
                scale: 1.0,
                bounds,
                default_color: p.color,
                custom_glyphs: &[],
            })
        });
        if let Err(e) = self.renderer.prepare(
            device,
            queue,
            &mut self.font_system,
            &mut self.atlas,
            &self.viewport,
            areas,
            &mut self.swash,
        ) {
            log::warn!("text prepare failed: {e}");
        }
        self.placed.clear();
    }

    pub fn render(&self, pass: &mut wgpu::RenderPass<'_>) {
        if let Err(e) = self.renderer.render(&self.atlas, &self.viewport, pass) {
            log::warn!("text render failed: {e}");
        }
    }

    pub fn trim(&mut self) {
        self.atlas.trim();
    }
}
