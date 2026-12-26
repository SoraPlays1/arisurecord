//! Turns the card's pictures into a texture the window can draw.

use eframe::egui_wgpu::RenderState;
use eframe::{egui, wgpu};

use crate::video::{Layout, Picture};

const SHADER: &str = r"
struct Info {
    nv12: u32,
    bt709: u32,
    full_range: u32,
    width: u32,
};
@group(0) @binding(0) var<uniform> info: Info;
// YUY2: two pixels per texel, as Y0 U Y1 V. NV12: brightness only.
@group(0) @binding(1) var main_plane: texture_2d<f32>;
// NV12: colour at half size. Unused for YUY2.
@group(0) @binding(2) var color_plane: texture_2d<f32>;
@group(0) @binding(3) var smooth_sampler: sampler;

@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    // One triangle that covers the whole picture.
    return vec4(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}

fn read_yuy2(at: vec2<u32>) -> vec3<f32> {
    let pair = textureLoad(main_plane, vec2(at.x / 2u, at.y), 0);
    if (at.x % 2u == 0u) {
        return pair.rga;
    }
    // Odd pixels have no colour of their own: it lies halfway to the next pair.
    let next = textureLoad(main_plane, vec2(min(at.x / 2u + 1u, info.width / 2u - 1u), at.y), 0);
    return vec3(pair.b, (pair.ga + next.ga) * 0.5);
}

fn read_nv12(at: vec2<u32>) -> vec3<f32> {
    let size = vec2<f32>(textureDimensions(color_plane));
    let spot = vec2(f32(at.x) * 0.5 + 0.5, (f32(at.y) + 0.5) * 0.5);
    let color = textureSampleLevel(color_plane, smooth_sampler, spot / size, 0.0).rg;
    return vec3(textureLoad(main_plane, at, 0).r, color);
}

@fragment
fn fragment(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let at = vec2<u32>(position.xy);
    var yuv: vec3<f32>;
    if (info.nv12 != 0u) { yuv = read_nv12(at); } else { yuv = read_yuy2(at); }

    var y = yuv.x;
    var c = yuv.yz - 128.0 / 255.0;
    if (info.full_range == 0u) {
        y = (y - 16.0 / 255.0) * 255.0 / 219.0;
        c = c * 255.0 / 224.0;
    }
    var rgb = vec3(y + 1.402 * c.y, y - 0.344136 * c.x - 0.714136 * c.y, y + 1.772 * c.x);
    if (info.bt709 != 0u) {
        rgb = vec3(y + 1.5748 * c.y, y - 0.187324 * c.x - 0.468124 * c.y, y + 1.8556 * c.x);
    }
    return vec4(clamp(rgb, vec3(0.0), vec3(1.0)), 1.0);
}
";

/// Converts pictures on the graphics card and holds the latest one.
pub struct Screen {
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    info: wgpu::Buffer,
    planes: Option<Planes>,
}

struct Planes {
    width: u32,
    height: u32,
    layout: Layout,
    main: wgpu::Texture,
    color: wgpu::Texture,
    bindings: wgpu::BindGroup,
    output: wgpu::Texture,
    output_view: wgpu::TextureView,
    id: egui::TextureId,
}

impl Screen {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("picture"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("picture"),
            layout: None,
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fragment"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let info = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("picture info"),
            size: 16,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self { pipeline, sampler, info, planes: None }
    }

    /// The picture to draw and its size, once there has been one.
    pub fn image(&self) -> Option<(egui::TextureId, egui::Vec2)> {
        let planes = self.planes.as_ref()?;
        Some((planes.id, egui::vec2(planes.width as f32, planes.height as f32)))
    }

    /// The converted picture, for checking its colours.
    pub fn output(&self) -> Option<&wgpu::Texture> {
        self.planes.as_ref().map(|planes| &planes.output)
    }

    /// Uploads and converts a new picture.
    pub fn show(&mut self, gpu: &RenderState, picture: &Picture) {
        let (width, height, layout) = (picture.width, picture.height, picture.layout);
        let fits = self
            .planes
            .as_ref()
            .is_some_and(|p| (p.width, p.height, p.layout) == (width, height, layout));
        if !fits {
            self.replace_planes(gpu, width, height, layout);
        }
        let Some(planes) = &self.planes else { return };

        let brightness = (width * height) as usize;
        match layout {
            Layout::Yuy2 => upload(&gpu.queue, &planes.main, &picture.data, width * 2),
            Layout::Nv12 => {
                upload(&gpu.queue, &planes.main, &picture.data[..brightness], width);
                upload(&gpu.queue, &planes.color, &picture.data[brightness..], width);
            }
        }
        let info = [
            u32::from(layout == Layout::Nv12),
            u32::from(picture.color.bt709),
            u32::from(picture.color.full_range),
            width,
        ];
        let info: Vec<u8> = info.iter().flat_map(|v| v.to_ne_bytes()).collect();
        gpu.queue.write_buffer(&self.info, 0, &info);

        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("picture"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &planes.output_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &planes.bindings, &[]);
            pass.draw(0..3, 0..1);
        }
        gpu.queue.submit([encoder.finish()]);
    }

    fn replace_planes(&mut self, gpu: &RenderState, width: u32, height: u32, layout: Layout) {
        use wgpu::{TextureFormat as Format, TextureUsages as Usage};
        let texture = |width: u32, height: u32, format, usage| {
            gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("picture"),
                size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let input = Usage::TEXTURE_BINDING | Usage::COPY_DST;
        let main = match layout {
            Layout::Yuy2 => texture(width / 2, height, Format::Rgba8Unorm, input),
            Layout::Nv12 => texture(width, height, Format::R8Unorm, input),
        };
        let color = texture(width / 2, height / 2, Format::Rg8Unorm, input);
        let output = texture(
            width,
            height,
            Format::Rgba8Unorm,
            Usage::TEXTURE_BINDING | Usage::RENDER_ATTACHMENT | Usage::COPY_SRC,
        );
        let output_view = output.create_view(&Default::default());
        let bindings = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("picture"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: self.info.as_entire_binding() },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::TextureView(
                        &main.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(
                        &color.create_view(&Default::default()),
                    ),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
            ],
        });

        let mut renderer = gpu.renderer.write();
        if let Some(old) = self.planes.take() {
            renderer.free_texture(&old.id);
        }
        let id =
            renderer.register_native_texture(&gpu.device, &output_view, wgpu::FilterMode::Linear);
        self.planes =
            Some(Planes { width, height, layout, main, color, bindings, output, output_view, id });
    }
}

fn upload(queue: &wgpu::Queue, texture: &wgpu::Texture, data: &[u8], bytes_per_row: u32) {
    queue.write_texture(
        texture.as_image_copy(),
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(bytes_per_row),
            rows_per_image: None,
        },
        texture.size(),
    );
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use eframe::egui_wgpu::{Renderer, RendererOptions};

    use super::*;
    use crate::video::Color;

    fn gpu() -> RenderState {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let target_format = wgpu::TextureFormat::Bgra8Unorm;
        let renderer = Renderer::new(&device, target_format, RendererOptions::default());
        RenderState {
            adapter,
            available_adapters: Vec::new(),
            instance,
            device,
            queue,
            target_format,
            renderer: Arc::new(egui::mutex::RwLock::new(renderer)),
        }
    }

    /// Shows a picture and reads back the pixel at `x`, `y`.
    fn pixel(gpu: &RenderState, picture: &Picture, x: u32, y: u32) -> [u8; 3] {
        let mut screen = Screen::new(&gpu.device);
        screen.show(gpu, picture);
        let output = screen.output().unwrap();
        let row = (picture.width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * picture.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            output.size(),
        );
        gpu.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |result| result.unwrap());
        gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = buffer.slice(..).get_mapped_range().unwrap();
        let at = (y * row + x * 4) as usize;
        [data[at], data[at + 1], data[at + 2]]
    }

    fn picture(layout: Layout, color: Color, data: Vec<u8>) -> Picture {
        Picture { width: 4, height: 2, layout, color, data, arrived: Instant::now() }
    }

    fn close(actual: [u8; 3], expected: [u8; 3]) {
        let near = actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 2);
        assert!(near, "got {actual:?}, expected {expected:?}");
    }

    /// Nintendo's red is (230, 0, 18). These are the values a real card sent for it.
    #[test]
    fn real_colours_come_out_right() {
        let gpu = gpu();
        let hd = Color { bt709: true, full_range: false };
        let red = picture(Layout::Yuy2, hd, [59, 112, 59, 227].repeat(4));
        close(pixel(&gpu, &red, 1, 1), [228, 1, 16]);

        let jpeg = Color { bt709: false, full_range: true };
        let data = [[57; 8].as_slice(), &[103, 255, 103, 255]].concat();
        close(pixel(&gpu, &picture(Layout::Nv12, jpeg, data), 2, 1), [235, 0, 13]);
    }

    #[test]
    fn black_and_white_use_the_whole_range() {
        let gpu = gpu();
        let hd = Color { bt709: true, full_range: false };
        // Left half black, right half white.
        let data = [[16, 128, 16, 128], [235, 128, 235, 128]].concat().repeat(2);
        let picture = picture(Layout::Yuy2, hd, data);
        close(pixel(&gpu, &picture, 0, 0), [0, 0, 0]);
        close(pixel(&gpu, &picture, 1, 1), [0, 0, 0]);
        close(pixel(&gpu, &picture, 3, 1), [255, 255, 255]);
    }
}
