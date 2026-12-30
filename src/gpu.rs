//! Turns the card's pictures into a texture the window can draw.

use eframe::egui_wgpu::RenderState;
use eframe::{egui, wgpu};

use crate::effects::{Effects, Programs, Stage};
use crate::video::{Layout, Picture};

/// Goes in front of every shader that fills a whole texture.
pub const VERTEX: &str = r"
@vertex
fn vertex(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
    // One triangle that covers the whole picture.
    return vec4(f32(i & 1u) * 4.0 - 1.0, f32(i >> 1u) * 4.0 - 1.0, 0.0, 1.0);
}
";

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

const SHRINK: &str = r"
@group(0) @binding(0) var picture: texture_2d<f32>;
@group(0) @binding(1) var smooth_sampler: sampler;

@fragment
fn shrink(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    // The spot where four pixels meet has the average of them.
    let size = vec2<f32>(textureDimensions(picture));
    return textureSampleLevel(picture, smooth_sampler, position.xy * 2.0 / size, 0.0);
}
";

/// Converts pictures on the graphics card and holds the latest one.
pub struct Screen {
    pipeline: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    info: wgpu::Buffer,
    effects: Programs,
    planes: Option<Planes>,
    /// Whether the latest picture has effects on it.
    with_effects: bool,
    /// The effects that were asked for last.
    asked: Effects,
}

struct Planes {
    width: u32,
    height: u32,
    layout: Layout,
    main: wgpu::Texture,
    color: wgpu::Texture,
    bindings: wgpu::BindGroup,
    plain: wgpu::Texture,
    plain_view: wgpu::TextureView,
    plain_id: egui::TextureId,
    stage: Stage,
    stage_id: egui::TextureId,
}

impl Screen {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("picture"),
            source: wgpu::ShaderSource::Wgsl([VERTEX, SHADER].concat().into()),
        });
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let pipeline = pipeline(device, &shader, "fragment", format);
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
        let effects = Programs::new(device);
        let asked = Effects::default();
        Self { pipeline, sampler, info, effects, planes: None, with_effects: false, asked }
    }

    /// The picture to draw and its size, once there has been one.
    pub fn image(&self) -> Option<(egui::TextureId, egui::Vec2)> {
        let planes = self.planes.as_ref()?;
        let id = if self.with_effects { planes.stage_id } else { planes.plain_id };
        Some((id, egui::vec2(planes.width as f32, planes.height as f32)))
    }

    /// The picture that is shown, for checking its colours.
    pub fn output(&self) -> Option<&wgpu::Texture> {
        let planes = self.planes.as_ref()?;
        Some(if self.with_effects { &planes.stage.output } else { &planes.plain })
    }

    /// Frees what the window's renderer holds for this.
    pub fn free(self, gpu: &RenderState) {
        if let Some(planes) = self.planes {
            let mut renderer = gpu.renderer.write();
            renderer.free_texture(&planes.plain_id);
            renderer.free_texture(&planes.stage_id);
        }
    }

    /// Uploads and converts a new picture, and puts the effects on it.
    pub fn show(&mut self, gpu: &RenderState, picture: &Picture, effects: &Effects) {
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
        draw(&mut encoder, &self.pipeline, &planes.bindings, &planes.plain_view);
        self.put_effects(gpu, encoder, effects);
    }

    /// Changes the effects on the picture that is there. A screen may not send another for minutes.
    pub fn refresh(&mut self, gpu: &RenderState, effects: &Effects) {
        if self.asked != *effects {
            let encoder = gpu.device.create_command_encoder(&Default::default());
            self.put_effects(gpu, encoder, effects);
        }
    }

    fn put_effects(
        &mut self,
        gpu: &RenderState,
        mut encoder: wgpu::CommandEncoder,
        effects: &Effects,
    ) {
        self.asked = *effects;
        self.with_effects = effects.show();
        if let Some(planes) = self.planes.as_ref().filter(|_| self.with_effects) {
            self.effects.run(&gpu.queue, &mut encoder, &planes.stage, effects.amounts);
        }
        gpu.queue.submit([encoder.finish()]);
    }

    fn replace_planes(&mut self, gpu: &RenderState, width: u32, height: u32, layout: Layout) {
        use wgpu::{TextureFormat as Format, TextureUsages as Usage};
        let texture =
            |width, height, format, usage| texture(&gpu.device, width, height, format, usage);
        let input = Usage::TEXTURE_BINDING | Usage::COPY_DST;
        let main = match layout {
            Layout::Yuy2 => texture(width / 2, height, Format::Rgba8Unorm, input),
            Layout::Nv12 => texture(width, height, Format::R8Unorm, input),
        };
        let color = texture(width / 2, height / 2, Format::Rg8Unorm, input);
        let plain = texture(
            width,
            height,
            Format::Rgba8Unorm,
            Usage::TEXTURE_BINDING | Usage::RENDER_ATTACHMENT | Usage::COPY_SRC,
        );
        let plain_view = plain.create_view(&Default::default());
        let stage = self.effects.stage(&gpu.device, &self.sampler, &plain);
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
            renderer.free_texture(&old.plain_id);
            renderer.free_texture(&old.stage_id);
        }
        let mut register =
            |view| renderer.register_native_texture(&gpu.device, view, wgpu::FilterMode::Linear);
        let (plain_id, stage_id) = (register(&plain_view), register(&stage.output_view));
        self.planes = Some(Planes {
            width,
            height,
            layout,
            main,
            color,
            bindings,
            plain,
            plain_view,
            plain_id,
            stage,
            stage_id,
        });
    }
}

/// Copies of a picture for showing it in a small box, each half as large as the one before. The small
/// text on a screen would flicker if the large picture was shrunk while drawing.
pub struct Small {
    program: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    copies: Option<Copies>,
}

struct Copies {
    of: wgpu::Texture,
    /// What each copy is made of, and where it goes.
    steps: Vec<(wgpu::BindGroup, wgpu::TextureView)>,
    id: egui::TextureId,
}

impl Small {
    const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("shrink"),
            source: wgpu::ShaderSource::Wgsl([VERTEX, SHRINK].concat().into()),
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let program = pipeline(device, &shader, "shrink", Self::FORMAT);
        Self { program, sampler, copies: None }
    }

    /// All copies in one, from which the graphics card takes the right size.
    pub fn image(&self) -> Option<egui::TextureId> {
        Some(self.copies.as_ref()?.id)
    }

    /// Makes the copies of a new picture.
    pub fn show(&mut self, gpu: &RenderState, picture: &wgpu::Texture) {
        if self.copies.as_ref().is_none_or(|copies| copies.of != *picture) {
            self.replace_copies(gpu, picture);
        }
        let Some(copies) = &self.copies else { return };
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        for (from, to) in &copies.steps {
            draw(&mut encoder, &self.program, from, to);
        }
        gpu.queue.submit([encoder.finish()]);
    }

    fn replace_copies(&mut self, gpu: &RenderState, picture: &wgpu::Texture) {
        let (width, height) = (picture.width(), picture.height());
        let count = width.min(height).max(1).ilog2().saturating_sub(5).max(1);
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("small pictures"),
            size: wgpu::Extent3d {
                width: (width / 2).max(1),
                height: (height / 2).max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: count,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: Self::FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let mut from = picture.create_view(&Default::default());
        let mut steps = Vec::new();
        for level in 0..count {
            let to = texture.create_view(&wgpu::TextureViewDescriptor {
                base_mip_level: level,
                mip_level_count: Some(1),
                ..Default::default()
            });
            let bindings = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("shrink"),
                layout: &self.program.get_bind_group_layout(0),
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&from),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(&self.sampler),
                    },
                ],
            });
            steps.push((bindings, to.clone()));
            from = to;
        }

        let mut renderer = gpu.renderer.write();
        if let Some(old) = self.copies.take() {
            renderer.free_texture(&old.id);
        }
        let id = renderer.register_native_texture_with_sampler_options(
            &gpu.device,
            &texture.create_view(&Default::default()),
            wgpu::SamplerDescriptor {
                label: Some("small pictures"),
                mag_filter: wgpu::FilterMode::Linear,
                min_filter: wgpu::FilterMode::Linear,
                mipmap_filter: wgpu::MipmapFilterMode::Linear,
                ..Default::default()
            },
        );
        self.copies = Some(Copies { of: picture.clone(), steps, id });
    }

    pub fn free(self, gpu: &RenderState) {
        if let Some(copies) = self.copies {
            gpu.renderer.write().free_texture(&copies.id);
        }
    }
}

/// A picture that needs no conversion and can be partly see-through. Its colours must already be
/// multiplied by alpha.
pub struct Sheet {
    texture: wgpu::Texture,
    id: egui::TextureId,
}

impl Sheet {
    /// Puts a picture in `sheet`, which is replaced if the size or byte order changed.
    pub fn show(
        sheet: &mut Option<Self>,
        gpu: &RenderState,
        (width, height): (u32, u32),
        blue_first: bool,
        data: &[u8],
    ) {
        let format = if blue_first {
            wgpu::TextureFormat::Bgra8Unorm
        } else {
            wgpu::TextureFormat::Rgba8Unorm
        };
        let fits = sheet.as_ref().is_some_and(|sheet| {
            let texture = &sheet.texture;
            (texture.width(), texture.height(), texture.format()) == (width, height, format)
        });
        if !fits {
            if let Some(old) = sheet.take() {
                old.free(gpu);
            }
            let usage = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST;
            let texture = texture(&gpu.device, width, height, format, usage);
            let view = texture.create_view(&Default::default());
            let linear = wgpu::FilterMode::Linear;
            let id = gpu.renderer.write().register_native_texture(&gpu.device, &view, linear);
            *sheet = Some(Self { texture, id });
        }
        if let Some(sheet) = sheet {
            upload(&gpu.queue, &sheet.texture, data, width * 4);
        }
    }

    pub fn image(&self) -> (egui::TextureId, egui::Vec2) {
        (self.id, egui::vec2(self.texture.width() as f32, self.texture.height() as f32))
    }

    pub fn free(self, gpu: &RenderState) {
        gpu.renderer.write().free_texture(&self.id);
    }
}

/// A program that fills a whole texture by running `fragment` for each of its pixels.
pub fn pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    fragment: &str,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(fragment),
        layout: None,
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vertex"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: Default::default(),
        depth_stencil: None,
        multisample: Default::default(),
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment),
            compilation_options: Default::default(),
            targets: &[Some(format.into())],
        }),
        multiview_mask: None,
        cache: None,
    })
}

pub fn texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    usage: wgpu::TextureUsages,
) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("picture"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage,
        view_formats: &[],
    })
}

/// Fills `target` with what `program` makes of `bindings`.
pub fn draw(
    encoder: &mut wgpu::CommandEncoder,
    program: &wgpu::RenderPipeline,
    bindings: &wgpu::BindGroup,
    target: &wgpu::TextureView,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some("picture"),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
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
    pass.set_pipeline(program);
    pass.set_bind_group(0, bindings, &[]);
    pass.draw(0..3, 0..1);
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
pub mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use eframe::egui_wgpu::{Renderer, RendererOptions};

    use super::*;
    use crate::effects::{Amounts, LOOKS};
    use crate::video::Color;

    pub fn gpu() -> RenderState {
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
        pixel_with(gpu, picture, &Effects::default(), x, y)
    }

    fn pixel_with(
        gpu: &RenderState,
        picture: &Picture,
        effects: &Effects,
        x: u32,
        y: u32,
    ) -> [u8; 3] {
        let mut screen = Screen::new(&gpu.device);
        screen.show(gpu, picture, effects);
        read(gpu, screen.output().unwrap(), x, y)
    }

    /// Reads back a pixel.
    fn read(gpu: &RenderState, output: &wgpu::Texture, x: u32, y: u32) -> [u8; 3] {
        let row = (output.width() * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * output.height()),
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

    /// A grey picture, 64 by 64, with `spot` as the brightness of the 16 by 16 pixels in the middle.
    fn grey(background: u8, spot: u8) -> Picture {
        let mut data = Vec::new();
        for y in 0..64 {
            for x in 0..64 {
                let inside = (24..40).contains(&x) && (24..40).contains(&y);
                data.extend([if inside { spot } else { background }, 128]);
            }
        }
        let color = Color { bt709: true, full_range: true };
        let arrived = Instant::now();
        Picture { width: 64, height: 64, layout: Layout::Yuy2, color, data, arrived }
    }

    fn on(amounts: Amounts) -> Effects {
        Effects { on: true, amounts }
    }

    #[test]
    fn each_effect_does_what_it_says() {
        let gpu = gpu();
        let none = Amounts::default();
        let at = |picture: &Picture, amounts, x, y| pixel_with(&gpu, picture, &on(amounts), x, y);
        let (dark, light) = (grey(64, 64), grey(190, 190));

        // One pixel inside the edge of a brighter square, then far away from it.
        let edge = grey(100, 150);
        let sharp = Amounts { sharpness: 1.0, ..none };
        assert!(at(&edge, sharp, 24, 32)[0] > 155);
        assert!(at(&edge, sharp, 23, 32)[0] < 95);
        close(at(&edge, sharp, 4, 4), [100, 100, 100]);

        // Light spills out of a white square, but there is none in a dull picture.
        let glow = Amounts { glow: 1.0, ..none };
        assert!(at(&grey(20, 255), glow, 20, 32)[0] > 35);
        close(at(&dark, glow, 20, 32), [64, 64, 64]);

        assert!(at(&dark, Amounts { brightness: 0.5, ..none }, 9, 9)[0] > 80);
        assert!(at(&dark, Amounts { brightness: -0.5, ..none }, 9, 9)[0] < 50);
        close(at(&grey(0, 255), Amounts { brightness: 1.0, ..none }, 9, 9), [0, 0, 0]);
        close(at(&grey(0, 255), Amounts { brightness: -1.0, ..none }, 32, 32), [255, 255, 255]);

        let contrast = Amounts { contrast: 1.0, ..none };
        assert!(at(&dark, contrast, 9, 9)[0] < 50 && at(&light, contrast, 9, 9)[0] > 205);
        let flat = Amounts { contrast: -1.0, ..none };
        assert!(at(&dark, flat, 9, 9)[0] > 78 && at(&light, flat, 9, 9)[0] < 178);

        let [red, green, blue] = at(&light, Amounts { warmth: 1.0, ..none }, 9, 9);
        assert!(red > green && green > blue);

        let vignette = Amounts { vignette: 1.0, ..none };
        close(at(&light, vignette, 32, 32), [190, 190, 190]);
        assert!(at(&light, vignette, 0, 0)[0] < 60);
    }

    #[test]
    fn a_picture_that_stands_still_gets_other_effects() {
        let gpu = gpu();
        let bright = on(Amounts { brightness: 0.5, ..Amounts::default() });
        let mut screen = Screen::new(&gpu.device);
        screen.refresh(&gpu, &bright);
        assert!(screen.output().is_none(), "there is no picture yet");
        screen.show(&gpu, &grey(64, 64), &Effects::default());
        close(read(&gpu, screen.output().unwrap(), 9, 9), [64, 64, 64]);
        screen.refresh(&gpu, &bright);
        assert!(read(&gpu, screen.output().unwrap(), 9, 9)[0] > 80);
        screen.refresh(&gpu, &Effects::default());
        close(read(&gpu, screen.output().unwrap(), 9, 9), [64, 64, 64]);
    }

    #[test]
    fn small_copies_are_averages() {
        let gpu = gpu();
        // Every other row is white. When shrunk badly, all of it would be white or black.
        let rows = (0..128).flat_map(|y| [if y % 2 == 0 { 255 } else { 0 }, 128].repeat(128));
        let color = Color { bt709: true, full_range: true };
        let lines = Picture {
            width: 128,
            height: 128,
            layout: Layout::Yuy2,
            color,
            data: rows.collect(),
            arrived: Instant::now(),
        };
        let (mut screen, mut small) = (Screen::new(&gpu.device), Small::new(&gpu.device));
        screen.show(&gpu, &lines, &Effects::default());
        small.show(&gpu, screen.output().unwrap());
        let first = small.image();
        let copies = small.copies.as_ref().unwrap().steps[0].1.texture();
        assert_eq!((copies.width(), copies.mip_level_count()), (64, 2));
        close(read(&gpu, copies, 20, 20), [128, 128, 128]);
        // Another picture of the same size uses the same memory, and another size does not.
        screen.show(&gpu, &lines, &Effects::default());
        small.show(&gpu, screen.output().unwrap());
        assert_eq!(small.image(), first);
        screen.show(&gpu, &grey(64, 64), &Effects::default());
        small.show(&gpu, screen.output().unwrap());
        assert_ne!(small.image(), first);
    }

    #[test]
    fn color_slider_goes_from_grey_to_strong() {
        let gpu = gpu();
        let hd = Color { bt709: true, full_range: false };
        let red = picture(Layout::Yuy2, hd, [100, 118, 100, 160].repeat(4));
        let spread = |color| {
            let effects = on(Amounts { color, ..Amounts::default() });
            let [red, _, blue] = pixel_with(&gpu, &red, &effects, 1, 1);
            red.abs_diff(blue)
        };
        assert!(spread(-1.0) <= 1);
        assert!(spread(1.0) > spread(0.0) + 20);
    }

    #[test]
    fn scanlines_darken_every_other_row() {
        let gpu = gpu();
        let color = Color { bt709: true, full_range: true };
        let data = [150, 128].repeat(4 * 960);
        let arrived = Instant::now();
        let tall = Picture { width: 4, height: 960, layout: Layout::Yuy2, color, data, arrived };
        let lines = on(Amounts { scanlines: 1.0, ..Amounts::default() });
        // At this height a line is four pixels: the first is bright and the third is dark.
        let (bright, dark) =
            (pixel_with(&gpu, &tall, &lines, 1, 480), pixel_with(&gpu, &tall, &lines, 1, 482));
        assert!(bright[0] > dark[0] + 40, "{bright:?} {dark:?}");
    }

    #[test]
    fn effects_leave_the_picture_alone_when_off_or_at_zero() {
        let gpu = gpu();
        let picture = grey(60, 200);
        for (name, amounts) in LOOKS {
            let off = Effects { on: false, amounts };
            close(pixel_with(&gpu, &picture, &off, 23, 32), [60, 60, 60]);
            assert_ne!(pixel_with(&gpu, &picture, &on(amounts), 23, 32), [60, 60, 60], "{name}");
        }
        close(pixel_with(&gpu, &picture, &on(Amounts::default()), 23, 32), [60, 60, 60]);
        // Almost nothing, but enough to run the whole effect shader.
        let hardly = Amounts { sharpness: 0.0001, ..Amounts::default() };
        close(pixel_with(&gpu, &picture, &on(hardly), 23, 32), [60, 60, 60]);
        close(pixel_with(&gpu, &picture, &on(hardly), 32, 32), [200, 200, 200]);
    }
}
