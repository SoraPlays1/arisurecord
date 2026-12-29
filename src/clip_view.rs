//! Draws what the viewer shows once more for clips: always in full size, and without the menus.

use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui_wgpu::{RenderState, ScreenDescriptor};
use eframe::{egui, wgpu};

use crate::clock::Pace;
use crate::encoder::nv12_length;
use crate::gpu::{self, VERTEX};
use crate::recorder::Feed;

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

/// How many pictures can be on their way from the graphics card.
const BUFFERS: usize = 4;

pub struct ClipView {
    /// Which session this draws for.
    pub session: u64,
    size: (u32, u32),
    pace: Pace,
    /// Only for collecting what to draw. It has no window.
    ctx: egui::Context,
    canvas: wgpu::TextureView,
    brightness: Plane,
    color: Plane,
    spare: Arc<Mutex<Vec<wgpu::Buffer>>>,
    ready: Sender<(wgpu::Buffer, i64)>,
}

struct Plane {
    program: wgpu::RenderPipeline,
    bindings: wgpu::BindGroup,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

impl ClipView {
    /// Clips of a game in HD have its size. Larger ones are kept at a size that can be shared.
    pub fn size_for(game: egui::Vec2) -> (u32, u32) {
        if game.y > 1080.0 { (2560, 1440) } else { (1920, 1080) }
    }

    pub fn new(gpu: &RenderState, size: (u32, u32), feed: Feed) -> Self {
        use wgpu::{TextureFormat as Format, TextureUsages as Usage};
        let device = &gpu.device;
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("clip"),
            source: wgpu::ShaderSource::Wgsl([VERTEX, SHADER].concat().into()),
        });
        let drawn = Usage::RENDER_ATTACHMENT | Usage::TEXTURE_BINDING;
        // The window's own renderer draws on this, so it needs the window's format.
        let canvas = gpu::texture(device, size.0, size.1, gpu.target_format, drawn);
        let canvas = canvas.create_view(&Default::default());
        let plane = |fragment, width, height, format| {
            let program = gpu::pipeline(device, &shader, fragment, format);
            let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("clip"),
                layout: &program.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&canvas),
                }],
            });
            let usage = Usage::RENDER_ATTACHMENT | Usage::COPY_SRC;
            let texture = gpu::texture(device, width, height, format, usage);
            let view = texture.create_view(&Default::default());
            Plane { program, bindings, texture, view }
        };
        let brightness = plane("brightness", size.0, size.1, Format::R8Unorm);
        let color = plane("color", size.0 / 2, size.1 / 2, Format::Rg8Unorm);

        let buffer = |_| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("clip"),
                size: u64::from(row_length(size.0) * size.1 * 3 / 2),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            })
        };
        let spare = Arc::new(Mutex::new((0..BUFFERS).map(buffer).collect::<Vec<_>>()));
        let (ready, pictures) = channel::<(wgpu::Buffer, i64)>();
        let (session, returned) = (feed.id, spare.clone());
        // Copying takes a moment, which the window should not have to wait for.
        thread::spawn(move || {
            for (buffer, time) in pictures {
                if let Some(mut frame) = feed.pool.frame(size, time)
                    && let Ok(data) = buffer.slice(..).get_mapped_range()
                {
                    frame.data.reserve_exact(nv12_length(size.0, size.1));
                    for row in data.chunks(row_length(size.0) as usize) {
                        frame.data.extend_from_slice(&row[..size.0 as usize]);
                    }
                    drop(data);
                    feed.picture(frame);
                }
                buffer.unmap();
                returned.lock().unwrap().push(buffer);
            }
        });
        Self {
            session,
            size,
            pace: Pace::default(),
            ctx: egui::Context::default(),
            canvas,
            brightness,
            color,
            spare,
            ready,
        }
    }

    /// Takes a picture of what `draw` draws. `time` is when the game showed it.
    pub fn take(&mut self, gpu: &RenderState, time: i64, draw: impl Fn(&egui::Painter)) {
        // Hands over the pictures that the graphics card has finished.
        let _ = gpu.device.poll(wgpu::PollType::Poll);
        if !self.pace.is_due(time) {
            return;
        }
        let Some(buffer) = self.spare.lock().unwrap().pop() else { return };
        self.pace.take(time);

        let (width, height) = self.size;
        let area =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width as f32, height as f32));
        let input = egui::RawInput { screen_rect: Some(area), ..Default::default() };
        let mut output = self.ctx.run_ui(input, |ui| draw(&ui.painter().with_clip_rect(area)));
        // There is no text in a clip, so the window's own font picture serves for plain areas.
        output.textures_delta.clear();
        let shapes = self.ctx.tessellate(output.shapes, 1.0);
        let screen = ScreenDescriptor { size_in_pixels: [width, height], pixels_per_point: 1.0 };

        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        let mut renderer = gpu.renderer.write();
        renderer.update_buffers(&gpu.device, &gpu.queue, &mut encoder, &shapes, &screen);
        {
            let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("clip"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.canvas,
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
                    buffer: &buffer,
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
        gpu.queue.submit([encoder.finish()]);
        let (ready, spare, done) = (self.ready.clone(), self.spare.clone(), buffer.clone());
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| match result {
            Ok(()) => drop(ready.send((done, time))),
            Err(_) => spare.lock().unwrap().push(done),
        });
    }
}

/// Graphics cards write rows of certain lengths only.
fn row_length(width: u32) -> u32 {
    width.next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Color32, Rect, pos2};

    use super::*;
    use crate::clock::SECOND;
    use crate::gpu::Sheet;

    #[test]
    fn colours_and_places_are_right() {
        let gpu = gpu::tests::gpu();
        let (feed, next) = Feed::for_test();
        // Rows of this length are padded by the graphics card.
        let (width, height) = (648, 360);
        let mut view = ClipView::new(&gpu, (width, height), feed);
        assert_eq!(view.session, 7);
        let sheet = |color: [u8; 4]| {
            let mut sheet = None;
            Sheet::show(&mut sheet, &gpu, (1, 1), false, &color);
            sheet.unwrap().image().0
        };
        // Nintendo's red, as in the test for the card's own pictures.
        let (red, white) = (sheet([230, 0, 18, 255]), sheet([255; 4]));
        let draw = |painter: &egui::Painter| {
            assert_eq!(painter.pixels_per_point(), 1.0);
            let part =
                |left, top, right, bottom| Rect::from_min_max(pos2(left, top), pos2(right, bottom));
            let whole = part(0.0, 0.0, 1.0, 1.0);
            let tint = Color32::WHITE;
            painter.image(red, part(0.0, 0.0, 300.0, 200.0), whole, tint);
            painter.image(white, part(300.0, 0.0, 648.0, 200.0), whole, tint);
        };
        let mut taken = Vec::new();
        for i in 0..5 {
            view.take(&gpu, SECOND + i * SECOND / 60, draw);
            // A second drawing of the same moment is not another picture.
            view.take(&gpu, SECOND + i * SECOND / 60 + 10, draw);
            gpu.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            taken.extend(next());
        }
        let times: Vec<i64> = taken.iter().map(|frame| frame.time).collect();
        assert_eq!(times, [0, 1, 2, 3, 4].map(|i| SECOND + i * SECOND / 60));

        let frame = &taken[4];
        assert_eq!(frame.data.len(), nv12_length(width, height));
        let at = |x: usize, y: usize| {
            let (row, colors) = (width as usize, (width * height) as usize);
            let color = colors + y / 2 * row + x / 2 * 2;
            [frame.data[y * row + x], frame.data[color], frame.data[color + 1]]
        };
        let near = |actual: [u8; 3], expected: [u8; 3]| {
            let close = actual.iter().zip(expected).all(|(a, e)| a.abs_diff(e) <= 1);
            assert!(close, "got {actual:?}, expected {expected:?}");
        };
        near(at(4, 4), [59, 113, 228]);
        near(at(290, 190), [59, 113, 228]);
        near(at(310, 4), [235, 128, 128]);
        near(at(647, 198), [235, 128, 128]);
        near(at(4, 210), [16, 128, 128]);
        near(at(647, 359), [16, 128, 128]);
    }
}
