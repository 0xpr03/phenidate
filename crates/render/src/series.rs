use bytemuck::{Pod, Zeroable};
use phenidate_analysis::{History, Instrument};

use crate::canvas::Color;

pub const ROW_WAVE_MIN: u32 = Instrument::COUNT as u32;
pub const ROW_WAVE_MAX: u32 = ROW_WAVE_MIN + 1;
pub const ROW_FLUX: u32 = ROW_WAVE_MIN + 2;
const ROWS: u32 = ROW_FLUX + 1;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct SeriesInst {
    lo: [f32; 2],
    hi: [f32; 2],
    fill_top: Color,
    fill_bottom: Color,
    line: Color,
    params: [f32; 4],
}

impl SeriesInst {
    /// Area under one row's 0..1 values, with an optional line along the top.
    pub fn area(
        lo: [f32; 2],
        hi: [f32; 2],
        row: u32,
        fill_top: Color,
        fill_bottom: Color,
        line: Color,
        line_width: f32,
    ) -> Self {
        Self {
            lo,
            hi,
            fill_top,
            fill_bottom,
            line,
            params: [row as f32, 0.0, 0.0, line_width],
        }
    }

    /// Filled band between a min row and a max row holding -1..1 values.
    pub fn band(lo: [f32; 2], hi: [f32; 2], row_min: u32, row_max: u32, color: Color) -> Self {
        Self {
            lo,
            hi,
            fill_top: color,
            fill_bottom: color,
            line: [0.0; 4],
            params: [row_min as f32, row_max as f32, 1.0, 0.0],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TimelineUniform {
    screen: [f32; 2],
    head: f32,
    columns: f32,
    visible: f32,
    _pad: f32,
}

/// Ring texture of per-hop values sharing the spectrogram's column layout, so both
/// scroll in lockstep.
pub(crate) struct Series {
    texture: wgpu::Texture,
    uniform: wgpu::Buffer,
    instances: wgpu::Buffer,
    bind_group: wgpu::BindGroup,
    pipeline: wgpu::RenderPipeline,
    columns: u32,
    visible: u32,
    written: u64,
    last_time: f64,
}

impl Series {
    /// A ring of `columns` columns, of which the newest `visible` are shown.
    pub fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        columns: u32,
        visible: u32,
    ) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("series.wgsl"));
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("series"),
            size: wgpu::Extent3d {
                width: columns,
                height: ROWS,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::R32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("series timeline"),
            size: size_of::<TimelineUniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let instances = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("series instances"),
            size: 64 * size_of::<SeriesInst>() as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("series"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: size_of::<SeriesInst>() as u64,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![
                        0 => Float32x2, 1 => Float32x2, 2 => Float32x4,
                        3 => Float32x4, 4 => Float32x4, 5 => Float32x4
                    ],
                })],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &crate::blend_target(format),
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
                    resource: uniform.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
            ],
        });
        Self {
            texture,
            uniform,
            instances,
            bind_group,
            pipeline,
            columns,
            visible,
            written: 0,
            last_time: f64::NEG_INFINITY,
        }
    }

    pub fn ingest(&mut self, queue: &wgpu::Queue, history: &History) {
        let since = self.last_time;
        for frame in history.iter().filter(|f| f.time > since) {
            let mut column = [0.0f32; ROWS as usize];
            for (value, state) in column.iter_mut().zip(&frame.instruments) {
                *value = state.level;
            }
            column[ROW_WAVE_MIN as usize] = frame.wave[0];
            column[ROW_WAVE_MAX as usize] = frame.wave[1];
            column[ROW_FLUX as usize] = frame.flux;
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: (self.written % self.columns as u64) as u32,
                        y: 0,
                        z: 0,
                    },
                    aspect: wgpu::TextureAspect::All,
                },
                bytemuck::cast_slice(&column),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4),
                    rows_per_image: Some(ROWS),
                },
                wgpu::Extent3d {
                    width: 1,
                    height: ROWS,
                    depth_or_array_layers: 1,
                },
            );
            self.written += 1;
            self.last_time = frame.time;
        }
    }

    pub fn prepare(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        screen: [f32; 2],
        now: f64,
        frame_rate: f32,
        instances: &[SeriesInst],
    ) {
        let newest = self.written.saturating_sub(1) % self.columns as u64;
        let behind = ((self.last_time - now) * frame_rate as f64) as f32;
        queue.write_buffer(
            &self.uniform,
            0,
            bytemuck::bytes_of(&TimelineUniform {
                screen,
                head: newest as f32 - behind,
                columns: self.columns as f32,
                visible: self.visible as f32,
                _pad: 0.0,
            }),
        );
        let bytes: &[u8] = bytemuck::cast_slice(instances);
        if self.instances.size() < bytes.len() as u64 {
            self.instances = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("series instances"),
                size: (bytes.len() as u64).next_power_of_two(),
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
        }
        queue.write_buffer(&self.instances, 0, bytes);
    }

    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, count: u32) {
        if count == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.set_vertex_buffer(0, self.instances.slice(..));
        pass.draw(0..6, 0..count);
    }
}
