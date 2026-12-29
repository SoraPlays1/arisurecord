//! Draws something in the size of a video, and turns it into what an encoder takes.

use eframe::egui_wgpu::{RenderState, ScreenDescriptor};
use eframe::{egui, wgpu};

use crate::encoder::nv12_length;
use crate::gpu::{self, VERTEX};

/// Video in the usual HD colours, as NV12.
const SHADER: &str = r"
@group(0) @binding(0) var picture: texture_2d<f32>;

const LIGHT = vec3(0.2126, 0.7152, 0.0722);

@fragment
fn brightness(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let rgb = textureLoad(picture, vec2<u32>(position.xy), 0).rgb;
    return vec4((16.0 + 219.0 * dot(rgb, LIGHT)) / 255.0);
}

@fragment
fn color(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // One colour for four pixels. It belongs to the left two, so those count most.
    let at = vec2<i32>(position.xy) * 2;
    let last = vec2<i32>(textureDimensions(picture)) - 1;
    var rgb = vec3(0.0);
    for (var x = -1; x <= 1; x++) {
        for (var y = 0; y <= 1; y++) {
            let share = select(0.125, 0.25, x == 0);
            rgb += share * textureLoad(picture, clamp(at + vec2(x, y), vec2(0), last), 0).rgb;
        }
    }
    let light = dot(rgb, LIGHT);
    let blue = (rgb.b - light) / 1.8556;
    let red = (rgb.r - light) / 1.5748;
    return vec4((128.0 + 224.0 * vec2(blue, red)) / 255.0, 0.0, 1.0);
}
";

pub struct Canvas {
    pub size: (u32, u32),
    /// Only for collecting what to draw. It has no window.
    ctx: egui::Context,
    view: wgpu::TextureView,
    brightness: Plane,
    color: Plane,
}

struct Plane {
    program: wgpu::RenderPipeline,
    bindings: wgpu::BindGroup,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl Canvas {
    pub fn new(gpu: &RenderState, size: (u32, u32)) -> Self {
        use wgpu::{TextureFormat as Format, TextureUsages as Usage};
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("clip"),
            source: wgpu::ShaderSource::Wgsl([VERTEX, SHADER].concat().into()),
        });
        let drawn = Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING;
        // The window's own renderer draws on this, so it needs the window's format.
        let canvas = gpu::texture(device, size.0, size.1, gpu.target_format, drawn);
        let view = canvas.create_view(&Default::default());
        let plane = |fragment, width, height, format| {
            let program = gpu::pipeline(device, &shader, fragment, format);
            let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("clip"),
                layout: &program.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            let usage = Usage::RENDER_ATTACHMENT | Usage::COPY_SRC;
            let texture = gpu::texture(device, width, height, format, usage);
            let view = texture.create_view(&Default::default());
            Plane { program, bindings, texture, view }
        };
        let brightness = plane("brightness", size.0, size.1, Format::R8Unorm);
        let color = plane("color", size.0 / 2, size.1 / 2, Format::Rg8Unorm);
        Self { size, ctx: egui::Context::default(), view, brightness, color }
    }

    /// For texts, which need the fonts of the app.
    pub fn ctx(&self) -> &egui::Context {
        &self.ctx
    }

    /// Memory for one finished picture.
    pub fn buffer(&self, device: &wgpu::Device) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("clip"),
            size: u64::from(row_length(self.size.0) * self.size.1 * 3 / 2),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        })
    }

    /// Lets the graphics card draw what `draw` draws, and put it into `buffer`. `has_text` is only
    /// allowed with a renderer that nothing else uses.
    pub fn draw(
        &self,
        gpu: &RenderState,
        buffer: &wgpu::Buffer,
        has_text: bool,
        draw: impl Fn(&egui::Painter),
    ) -> wgpu::SubmissionIndex {
        let (width, height) = self.size;
        let area =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width as f32, height as f32));
        let input = egui::RawInput { screen_rect: Some(area), ..Default::default() };
        let mut output = self.ctx.run_ui(input, |ui| draw(&ui.painter().with_clip_rect(area)));
        let mut renderer = gpu.renderer.write();
        if has_text {
            for (id, deltas) in &output.textures_delta.set {
                for delta in deltas {
                    renderer.update_texture(&gpu.device, &gpu.queue, *id, delta);
                }
            }
            for id in &output.textures_delta.free {
                renderer.free_texture(id);
            }
        }
        // Without text, the window's own font picture serves for plain areas.
        output.textures_delta.clear();
        let shapes = self.ctx.tessellate(output.shapes, 1.0);
        let screen = ScreenDescriptor { size_in_pixels: [width, height], pixels_per_point: 1.0 };

        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        renderer.update_buffers(&gpu.device, &gpu.queue, &mut encoder, &shapes, &screen);
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clip"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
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
            renderer.render(&mut pass.forget_lifetime(), &shapes, &screen);
        }
        drop(renderer);

        let row = row_length(width);
        let mut offset = 0;
        for plane in [&self.brightness, &self.color] {
            gpu::draw(&mut encoder, &plane.program, &plane.bindings, &plane.view);
            encoder.copy_texture_to_buffer(
                plane.texture.as_image_copy(),
                wgpu::TexelCopyBufferInfo {
                    buffer,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(row),
                        rows_per_image: None,
                    },
                },
                plane.texture.size(),
            );
            offset += u64::from(row * height);
        }
        // Sent off before the window is drawn, which uses the same memory for its shapes.
        gpu.queue.submit([encoder.finish()])
    }
}

/// Adds a finished picture to `data`. Returns false if the graphics card has lost it.
pub fn read(buffer: &wgpu::Buffer, size: (u32, u32), data: &mut Vec<u8>) -> bool {
    let Ok(mapped) = buffer.slice(..).get_mapped_range() else { return false };
    data.reserve_exact(nv12_length(size.0, size.1));
    for row in mapped.chunks(row_length(size.0) as usize) {
        data.extend_from_slice(&row[..size.0 as usize]);
    }
    true
}

/// Graphics cards write rows of certain lengths only.
fn row_length(width: u32) -> u32 {
    width.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}
