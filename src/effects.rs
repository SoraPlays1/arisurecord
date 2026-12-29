//! Effects over the picture, such as sharpening and glow, applied on the graphics card.
//!
//! They work on the finished picture alone. Effects that need to know how far away things are, such
//! as added shadows, cannot work here, because a capture card does not send that.

use eframe::wgpu;
use serde::{Deserialize, Serialize};

use crate::gpu::{VERTEX, draw, pipeline, texture};

/// How strong each effect is. Zero leaves the picture as it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Amounts {
    // From 0 to 1.
    pub sharpness: f32,
    pub glow: f32,
    pub vignette: f32,
    pub scanlines: f32,
    // From -1 to 1.
    pub brightness: f32,
    pub contrast: f32,
    pub color: f32,
    pub warmth: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effects {
    pub on: bool,
    pub amounts: Amounts,
}

/// Starts switched off, but ready with a look that is easy to notice.
impl Default for Effects {
    fn default() -> Self {
        Self { on: false, amounts: VIVID }
    }
}

const NONE: Amounts = Amounts {
    sharpness: 0.0,
    glow: 0.0,
    vignette: 0.0,
    scanlines: 0.0,
    brightness: 0.0,
    contrast: 0.0,
    color: 0.0,
    warmth: 0.0,
};
const VIVID: Amounts = Amounts { sharpness: 0.4, contrast: 0.25, color: 0.45, ..NONE };

/// Ready-made looks, by name.
pub const LOOKS: [(&str, Amounts); 5] = [
    ("Crisp", Amounts { sharpness: 0.7, contrast: 0.1, ..NONE }),
    ("Vivid", VIVID),
    (
        "Cinematic",
        Amounts {
            sharpness: 0.2,
            glow: 0.25,
            vignette: 0.25,
            contrast: 0.35,
            color: -0.12,
            warmth: 0.25,
            ..NONE
        },
    ),
    (
        "Dreamy",
        Amounts { glow: 0.6, brightness: 0.12, contrast: -0.2, color: 0.2, warmth: 0.15, ..NONE },
    ),
    (
        "Retro TV",
        Amounts {
            glow: 0.35,
            vignette: 0.2,
            scanlines: 0.7,
            contrast: 0.15,
            color: 0.25,
            warmth: 0.1,
            ..NONE
        },
    ),
];

impl Effects {
    /// Whether these change the picture at all.
    pub fn show(&self) -> bool {
        self.on && self.amounts != NONE
    }
}

impl Amounts {
    fn to_bytes(self) -> Vec<u8> {
        [
            self.sharpness,
            self.glow,
            self.vignette,
            self.scanlines,
            self.brightness,
            self.contrast,
            self.color,
            self.warmth,
        ]
        .iter()
        .flat_map(|amount| amount.to_ne_bytes())
        .collect()
    }
}

/// How many picture pixels, across and down, one pixel of the glow covers.
const GLOW_SCALE: u32 = 8;

const SHADER: &str = r"
struct Amounts {
    sharpness: f32,
    glow: f32,
    vignette: f32,
    scanlines: f32,
    brightness: f32,
    contrast: f32,
    color: f32,
    warmth: f32,
};
@group(0) @binding(0) var<uniform> amounts: Amounts;
@group(0) @binding(1) var picture: texture_2d<f32>;
@group(0) @binding(2) var halo: texture_2d<f32>;
@group(0) @binding(3) var smooth_sampler: sampler;

fn brightness_of(color: vec3<f32>) -> f32 {
    return dot(color, vec3(0.2126, 0.7152, 0.0722));
}

// Keeps only the bright parts, at an eighth of the size. Reads every pixel, so nothing flickers.
@fragment
fn lights(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let size = vec2<f32>(textureDimensions(picture));
    let corner = floor(position.xy) * 8.0;
    var sum = vec3(0.0);
    for (var y = 0; y < 4; y++) {
        for (var x = 0; x < 4; x++) {
            let spot = corner + vec2(f32(x), f32(y)) * 2.0 + 1.0;
            let color = textureSampleLevel(picture, smooth_sampler, spot / size, 0.0).rgb;
            sum += color * smoothstep(0.55, 1.0, max(color.r, max(color.g, color.b)));
        }
    }
    return vec4(sum / 16.0, 1.0);
}

fn blur(at: vec2<f32>, direction: vec2<f32>) -> vec4<f32> {
    let size = vec2<f32>(textureDimensions(picture));
    var sum = textureSampleLevel(picture, smooth_sampler, at / size, 0.0) * 0.2270270270;
    // Each read lands between two pixels, so five reads blur nine of them.
    for (var side = -1.0; side < 2.0; side += 2.0) {
        let near = at + direction * side * 1.3846153846;
        let far = at + direction * side * 3.2307692308;
        sum += textureSampleLevel(picture, smooth_sampler, near / size, 0.0) * 0.3162162162;
        sum += textureSampleLevel(picture, smooth_sampler, far / size, 0.0) * 0.0702702703;
    }
    return sum;
}

@fragment
fn blur_across(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return blur(position.xy, vec2(1.0, 0.0));
}

@fragment
fn blur_down(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    return blur(position.xy, vec2(0.0, 1.0));
}

fn read(at: vec2<i32>) -> vec3<f32> {
    let last = vec2<i32>(textureDimensions(picture)) - 1;
    return textureLoad(picture, clamp(at, vec2(0), last), 0).rgb;
}

// Sharpens less where there is already a lot of contrast, so edges get no bright outlines.
// The method is AMD's Contrast Adaptive Sharpening.
fn sharpen(at: vec2<i32>) -> vec3<f32> {
    let middle = read(at);
    let up = read(at + vec2(0, -1));
    let down = read(at + vec2(0, 1));
    let left = read(at + vec2(-1, 0));
    let right = read(at + vec2(1, 0));
    let darkest = min(middle, min(min(up, down), min(left, right)));
    let brightest = max(middle, max(max(up, down), max(left, right)));
    let room = min(darkest, 1.0 - brightest) / max(brightest, vec3(0.001));
    let weight = -0.2 * amounts.sharpness * sqrt(clamp(room, vec3(0.0), vec3(1.0)));
    return (middle + (up + down + left + right) * weight) / (1.0 + 4.0 * weight);
}

@fragment
fn finish(@builtin(position) position: vec4<f32>) -> @location(0) vec4<f32> {
    let place = position.xy / vec2<f32>(textureDimensions(picture));
    var color = clamp(sharpen(vec2<i32>(position.xy)), vec3(0.0), vec3(1.0));

    color *= vec3(1.0 + 0.12 * amounts.warmth, 1.0, 1.0 - 0.16 * amounts.warmth);
    color = min(color, vec3(1.0));
    // Black stays black and white stays white.
    color = pow(color, vec3(exp2(-0.9 * amounts.brightness)));
    color += amounts.contrast * (color * color * (3.0 - 2.0 * color) - color);

    // Pale colours change more than strong ones, which would lose detail.
    let strength = max(color.r, max(color.g, color.b)) - min(color.r, min(color.g, color.b));
    let boost = select(amounts.color, amounts.color * (1.0 - 0.7 * strength), amounts.color > 0.0);
    color = clamp(mix(vec3(brightness_of(color)), color, 1.0 + boost), vec3(0.0), vec3(1.0));

    let light = textureSampleLevel(halo, smooth_sampler, place, 0.0).rgb;
    color = 1.0 - (1.0 - color) * (1.0 - light * amounts.glow);

    // 240 lines, as old consoles had. Bright lines are thicker, as on a real tube.
    let gap = 0.5 - 0.5 * cos(place.y * 240.0 * 6.2831853);
    let shade = amounts.scanlines * gap * (0.75 - 0.35 * brightness_of(color));
    color *= (1.0 - shade) * (1.0 + 0.2 * amounts.scanlines);

    let away = place - 0.5;
    color *= 1.0 - 0.8 * amounts.vignette * smoothstep(0.15, 1.0, 2.0 * dot(away, away));
    return vec4(clamp(color, vec3(0.0), vec3(1.0)), 1.0);
}
";

/// The programs that run on the graphics card. They are the same for every picture size.
pub struct Programs {
    lights: wgpu::RenderPipeline,
    blur_across: wgpu::RenderPipeline,
    blur_down: wgpu::RenderPipeline,
    finish: wgpu::RenderPipeline,
    amounts: wgpu::Buffer,
}

/// Everything needed to put effects on pictures of one size.
pub struct Stage {
    halo: wgpu::TextureView,
    spare: wgpu::TextureView,
    lights: wgpu::BindGroup,
    blur_across: wgpu::BindGroup,
    blur_down: wgpu::BindGroup,
    finish: wgpu::BindGroup,
    pub output: wgpu::Texture,
    pub output_view: wgpu::TextureView,
}

impl Programs {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("effects"),
            source: wgpu::ShaderSource::Wgsl([VERTEX, SHADER].concat().into()),
        });
        let program =
            |fragment| pipeline(device, &shader, fragment, wgpu::TextureFormat::Rgba8Unorm);
        Self {
            lights: program("lights"),
            blur_across: program("blur_across"),
            blur_down: program("blur_down"),
            finish: program("finish"),
            amounts: device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("effects"),
                size: size_of::<Amounts>() as u64,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
        }
    }

    pub fn stage(
        &self,
        device: &wgpu::Device,
        sampler: &wgpu::Sampler,
        picture: &wgpu::Texture,
    ) -> Stage {
        let (width, height) = (picture.width(), picture.height());
        let drawn = wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT;
        let small = || {
            let (width, height) = (width.div_ceil(GLOW_SCALE), height.div_ceil(GLOW_SCALE));
            texture(device, width, height, wgpu::TextureFormat::Rgba8Unorm, drawn)
                .create_view(&Default::default())
        };
        let (halo, spare) = (small(), small());
        let output = texture(
            device,
            width,
            height,
            wgpu::TextureFormat::Rgba8Unorm,
            drawn | wgpu::TextureUsages::COPY_SRC,
        );
        let picture = picture.create_view(&Default::default());

        let bind = |program: &wgpu::RenderPipeline, entries: &[(u32, wgpu::BindingResource)]| {
            let entries: Vec<_> = entries
                .iter()
                .map(|(binding, resource)| wgpu::BindGroupEntry {
                    binding: *binding,
                    resource: resource.clone(),
                })
                .collect();
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("effects"),
                layout: &program.get_bind_group_layout(0),
                entries: &entries,
            })
        };
        let view = wgpu::BindingResource::TextureView;
        let smooth = || (3, wgpu::BindingResource::Sampler(sampler));
        Stage {
            lights: bind(&self.lights, &[(1, view(&picture)), smooth()]),
            blur_across: bind(&self.blur_across, &[(1, view(&halo)), smooth()]),
            blur_down: bind(&self.blur_down, &[(1, view(&spare)), smooth()]),
            finish: bind(
                &self.finish,
                &[
                    (0, self.amounts.as_entire_binding()),
                    (1, view(&picture)),
                    (2, view(&halo)),
                    smooth(),
                ],
            ),
            output_view: output.create_view(&Default::default()),
            halo,
            spare,
            output,
        }
    }

    pub fn run(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        stage: &Stage,
        amounts: Amounts,
    ) {
        queue.write_buffer(&self.amounts, 0, &amounts.to_bytes());
        if amounts.glow > 0.0 {
            draw(encoder, &self.lights, &stage.lights, &stage.halo);
            draw(encoder, &self.blur_across, &stage.blur_across, &stage.spare);
            draw(encoder, &self.blur_down, &stage.blur_down, &stage.halo);
        }
        draw(encoder, &self.finish, &stage.finish, &stage.output_view);
    }
}
