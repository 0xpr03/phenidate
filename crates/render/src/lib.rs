mod canvas;
mod dashboard;
mod series;
mod text;

use phenidate_analysis::{BANDS, History};
use wgpu::util::DeviceExt;

pub use canvas::{Canvas, Layer};
pub use dashboard::{Input, Trend};
pub use text::{Align, Font, Text};

const SPECTRO_COLUMNS: u32 = 1024;
/// The playhead and the visual delay show the timeline slightly behind the newest
/// column; the rings keep these extra columns so the left edge never wraps around to
/// the newest data.
const RING_COLUMNS: u32 = SPECTRO_COLUMNS + 128;

/// Seconds of history the timeline panel spans at this analysis frame rate.
pub fn timeline_seconds(frame_rate: f32) -> f32 {
    SPECTRO_COLUMNS as f32 / frame_rate
}
const BACKGROUND: wgpu::Color = wgpu::Color {
    r: 0.027,
    g: 0.031,
    b: 0.047,
    a: 1.0,
};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct ScreenUniform {
    size: [f32; 2],
    scale: f32,
    _pad: f32,
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct SpectroUniform {
    screen: [f32; 2],
    lo: [f32; 2],
    hi: [f32; 2],
    head: f32,
    columns: f32,
    visible: f32,
    _pad: f32,
}

struct Spectrogram {
    texture: wgpu::Texture,
    params: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    written: u64,
    last_time: f64,
    column: [u8; BANDS],
}

pub struct Renderer {
    screen: wgpu::Buffer,
    screen_group: wgpu::BindGroup,
    prim_pipeline: wgpu::RenderPipeline,
    tri_pipeline: wgpu::RenderPipeline,
    prims: wgpu::Buffer,
    tris: wgpu::Buffer,
    spectro: Spectrogram,
    series: series::Series,
    canvas: Canvas,
    text: Text,
    dashboard: dashboard::State,
}

fn grow(device: &wgpu::Device, buf: &mut wgpu::Buffer, needed: u64, usage: wgpu::BufferUsages) {
    if buf.size() < needed {
        *buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: needed.next_power_of_two(),
            usage,
            mapped_at_creation: false,
        });
    }
}

pub(crate) fn blend_target(format: wgpu::TextureFormat) -> [Option<wgpu::ColorTargetState>; 1] {
    [Some(wgpu::ColorTargetState {
        format,
        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
    })]
}

impl Renderer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("shapes.wgsl"));
        let screen = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("screen"),
            size: size_of::<ScreenUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let screen_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let screen_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &screen_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: screen.as_entire_binding(),
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&screen_layout)],
            immediate_size: 0,
        });
        let targets = blend_target(format);
        let prim_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("prims"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_prim"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 48,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x4, 3 => Float32x4],
                })],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_prim"),
                compilation_options: Default::default(),
                targets: &targets,
            }),
            multiview_mask: None,
            cache: None,
        });
        let tri_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("tris"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_tri"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 24,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x4],
                })],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_tri"),
                compilation_options: Default::default(),
                targets: &targets,
            }),
            multiview_mask: None,
            cache: None,
        });
        let vertex_usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
        let prims = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("prims"),
            size: 1 << 16,
            usage: vertex_usage,
            mapped_at_creation: false,
        });
        let tris = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tris"),
            size: 1 << 16,
            usage: vertex_usage,
            mapped_at_creation: false,
        });
        Self {
            spectro: Spectrogram::new(device, queue, format),
            series: series::Series::new(device, format, RING_COLUMNS, SPECTRO_COLUMNS),
            screen,
            screen_group,
            prim_pipeline,
            tri_pipeline,
            prims,
            tris,
            canvas: Canvas::default(),
            text: Text::new(device, queue, format),
            dashboard: dashboard::State::default(),
        }
    }

    /// Uploads spectrogram columns for frames newer than the last call.
    pub fn ingest(&mut self, queue: &wgpu::Queue, history: &History) {
        self.spectro.ingest(queue, history);
        self.series.ingest(queue, history);
    }

    pub fn render(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
        size: [u32; 2],
        scale: f32,
        input: &Input<'_>,
    ) {
        let screen = [size[0] as f32, size[1] as f32];
        self.canvas.clear();
        let spectro_rect = self.dashboard.draw(
            &mut self.canvas,
            &mut self.text,
            screen,
            scale,
            input,
            timeline_seconds(input.frame_rate),
        );

        queue.write_buffer(
            &self.screen,
            0,
            bytemuck::bytes_of(&ScreenUniform {
                size: screen,
                scale,
                _pad: 0.0,
            }),
        );
        let usage = wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST;
        let back = bytemuck::cast_slice(&self.canvas.back);
        let front = bytemuck::cast_slice(&self.canvas.front);
        let overlay = bytemuck::cast_slice(&self.canvas.overlay);
        grow(
            device,
            &mut self.prims,
            (back.len() + front.len() + overlay.len()) as u64,
            usage,
        );
        queue.write_buffer(&self.prims, 0, back);
        queue.write_buffer(&self.prims, back.len() as u64, front);
        queue.write_buffer(&self.prims, (back.len() + front.len()) as u64, overlay);
        let tri_bytes = bytemuck::cast_slice(&self.canvas.tris);
        grow(device, &mut self.tris, tri_bytes.len() as u64, usage);
        queue.write_buffer(&self.tris, 0, tri_bytes);
        if let Some((lo, hi)) = spectro_rect {
            self.spectro.set_rect(queue, screen, lo, hi, input);
        }
        self.series.prepare(
            device,
            queue,
            screen,
            input.now,
            input.frame_rate,
            &self.canvas.series,
        );
        self.text.prepare(device, queue, size);

        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("dashboard"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(BACKGROUND),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let n_back = self.canvas.back.len() as u32;
            let n_front = self.canvas.front.len() as u32;
            pass.set_bind_group(0, &self.screen_group, &[]);
            pass.set_pipeline(&self.prim_pipeline);
            pass.set_vertex_buffer(0, self.prims.slice(..));
            pass.draw(0..6, 0..n_back);
            if spectro_rect.is_some() {
                pass.set_pipeline(&self.spectro.pipeline);
                pass.set_bind_group(0, &self.spectro.bind_group, &[]);
                pass.draw(0..6, 0..1);
                pass.set_bind_group(0, &self.screen_group, &[]);
            }
            if !self.canvas.tris.is_empty() {
                pass.set_pipeline(&self.tri_pipeline);
                pass.set_vertex_buffer(0, self.tris.slice(..));
                pass.draw(0..self.canvas.tris.len() as u32, 0..1);
            }
            self.series.draw(&mut pass, self.canvas.series.len() as u32);
            pass.set_bind_group(0, &self.screen_group, &[]);
            pass.set_pipeline(&self.prim_pipeline);
            pass.set_vertex_buffer(0, self.prims.slice(..));
            pass.draw(0..6, n_back..n_back + n_front);
            self.text.render(&mut pass);
            let n_overlay = self.canvas.overlay.len() as u32;
            if n_overlay > 0 {
                let start = n_back + n_front;
                pass.set_pipeline(&self.prim_pipeline);
                pass.set_bind_group(0, &self.screen_group, &[]);
                pass.set_vertex_buffer(0, self.prims.slice(..));
                pass.draw(0..6, start..start + n_overlay);
            }
        }
        queue.submit([encoder.finish()]);
        self.text.trim();
    }
}

impl Spectrogram {
    fn new(device: &wgpu::Device, queue: &wgpu::Queue, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("spectrogram.wgsl"));
        let texture = device.create_texture_with_data(
            queue,
            &wgpu::TextureDescriptor {
                label: Some("spectrogram"),
                size: wgpu::Extent3d {
                    width: RING_COLUMNS,
                    height: BANDS as u32,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &vec![0u8; RING_COLUMNS as usize * BANDS],
        );
        // Repeat on u makes the ring buffer wrap seamlessly, including under filtering.
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("spectrogram params"),
            size: size_of::<SpectroUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("spectrogram"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &blend_target(format),
            }),
            multiview_mask: None,
            cache: None,
        });
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        Self {
            texture,
            params,
            bind_group,
            pipeline,
            written: 0,
            last_time: f64::NEG_INFINITY,
            column: [0; BANDS],
        }
    }

    fn ingest(&mut self, queue: &wgpu::Queue, history: &History) {
        let since = self.last_time;
        for frame in history.iter().filter(|f| f.time > since) {
            for (i, db) in frame.spectrum_db.iter().enumerate() {
                let x = ((db - dashboard::SPECTRO_FLOOR_DB)
                    / (dashboard::SPECTRO_CEIL_DB - dashboard::SPECTRO_FLOOR_DB))
                    .clamp(0.0, 1.0);
                self.column[BANDS - 1 - i] = (x * 255.0) as u8;
            }
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: (self.written % RING_COLUMNS as u64) as u32,
                        y: 0,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                &self.column,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(1),
                    rows_per_image: Some(BANDS as u32),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: BANDS as u32,
                    depth_or_array_layers: 1,
                },
            );
            self.written += 1;
            self.last_time = frame.time;
        }
    }

    fn set_rect(
        &self,
        queue: &wgpu::Queue,
        screen: [f32; 2],
        lo: [f32; 2],
        hi: [f32; 2],
        input: &Input<'_>,
    ) {
        let newest = self.written.saturating_sub(1) % RING_COLUMNS as u64;
        let behind = ((self.last_time - input.now) * input.frame_rate as f64) as f32;
        queue.write_buffer(
            &self.params,
            0,
            bytemuck::bytes_of(&SpectroUniform {
                screen,
                lo,
                hi,
                head: newest as f32 - behind,
                columns: RING_COLUMNS as f32,
                visible: SPECTRO_COLUMNS as f32,
                _pad: 0.0,
            }),
        );
    }
}
