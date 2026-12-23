//! Macroquad frame viewer (milestone 2): draws a frame's layers, backdrops and the
//! placed objects at their starting positions. No game logic runs yet.

pub mod audio_out;
mod music;
mod recorder;
mod borderless;
mod hud;
pub mod scene;
pub mod gamepad;
pub mod pad_source;
pub mod settings;
pub mod shaders;
pub mod text;
pub mod touch;

use crate::ctf_loader::properties::{Fill, ShapeKind};
use crate::ctf_loader::GameData;
use crate::runtime::{Input, Runtime};
use macroquad::miniquad::{BlendFactor, BlendState, BlendValue, Equation};
use macroquad::prelude::*;
use scene::{SceneItem, Visual};
use std::collections::HashMap;
use std::path::PathBuf;

/// Layer flag: layer is visible.

#[derive(Debug, Clone, Default)]
pub struct ViewerOptions {
    pub start_frame: usize,
    /// Render one image to this PNG path and exit.
    pub screenshot: Option<PathBuf>,
    /// Start zoomed out to show the whole frame.
    pub fit: bool,
    /// Draw objects even if they start hidden.
    pub show_hidden: bool,
    /// Layer indices to hide in the first frame shown (debug aid for covering overlays).
    pub hidden_layers: Vec<usize>,
    /// Run the event sheets (milestone 3). Off = static start-of-frame view.
    pub run_events: bool,
    /// With `screenshot`: game ticks to simulate before capturing.
    pub screenshot_ticks: u32,
    /// With `screenshot` (a folder): scripted input and the ticks to capture at.
    pub script: Option<crate::runtime::script::InputScript>,
    /// Disable sound output.
    pub mute: bool,
    /// Where game save files go (None = default per-game folder).
    pub save_dir: Option<std::path::PathBuf>,
    /// The file the player opened (an .exe even if its data is a .dat); play time is logged under it.
    pub game_path: Option<PathBuf>,
    /// The game's player settings (fullscreen, scaling, filter, HUD).
    pub settings: settings::Settings,
    /// Force fullscreen (true) or windowed (false); None = saved choice, else the game's setting.
    pub fullscreen: Option<bool>,
}

/// Window configuration derived from the application header. Very large games are
/// scaled down so the window fits on a typical desktop.
pub fn window_conf(g: &GameData, s: &settings::Settings) -> Conf {
    let (w, h) = app_size(g);
    let scale = match s.window_scale {
        0 => auto_window_scale(w, h, borderless::work_area(), s.scaling == settings::Scaling::Integer),
        k => k as f32,
    };
    Conf {
        window_title: if g.name.is_empty() {
            "KlikCore 2".into()
        } else {
            format!("{} - KlikCore 2", g.name)
        },
        window_width: (w * scale) as i32,
        window_height: (h * scale) as i32,
        window_resizable: true,
        high_dpi: false,
        icon: g
            .icon
            .as_ref()
            .map(|i| {
                let mut icon = macroquad::miniquad::conf::Icon::miniquad_logo();
                icon.small.copy_from_slice(&i.resized(16));
                icon.medium.copy_from_slice(&i.resized(32));
                icon.big.copy_from_slice(&i.resized(64));
                icon
            })
            .or_else(crate::launcher::window_icon),
        platform: macroquad::miniquad::conf::Platform {
            linux_backend: if std::env::var_os("DISPLAY").is_none()
                && std::env::var_os("WAYLAND_DISPLAY").is_some()
            {
                macroquad::miniquad::conf::LinuxBackend::WaylandWithX11Fallback
            } else {
                macroquad::miniquad::conf::LinuxBackend::X11WithWaylandFallback
            },
            ..Default::default()
        },
        ..Default::default()
    }
}

/// "Auto" window size: as large as fits the desktop (with room for the title bar and some
/// margin), a whole multiple of the game size with integer scaling. Small games get
/// bigger, large ones smaller; 1600x900 is assumed when the desktop size is unknown.
fn auto_window_scale(w: f32, h: f32, desktop: Option<(f32, f32)>, integer: bool) -> f32 {
    let (dw, dh) = desktop.unwrap_or((1600.0, 900.0));
    let fit = (dw * 0.92 / w).min((dh * 0.92 - 40.0) / h);
    if fit >= 1.0 && integer {
        fit.floor()
    } else {
        fit.max(0.25)
    }
}

fn app_size(g: &GameData) -> (f32, f32) {
    let w = if g.header.window_width > 0 {
        g.header.window_width
    } else {
        640
    };
    let h = if g.header.window_height > 0 {
        g.header.window_height
    } else {
        480
    };
    (w as f32, h as f32)
}

fn rgba(c: [u8; 4]) -> Color {
    Color::from_rgba(c[0], c[1], c[2], c[3])
}

fn opaque(c: [u8; 4]) -> Color {
    Color::from_rgba(c[0], c[1], c[2], 255)
}

const SPRITE_VS: &str = r#"#version 100
attribute vec3 position;
attribute vec2 texcoord;
attribute vec4 color0;
varying lowp vec2 uv;
varying lowp vec4 color;
uniform mat4 Model;
uniform mat4 Projection;
void main() {
    gl_Position = Projection * Model * vec4(position, 1);
    color = color0 / 255.0;
    uv = texcoord;
}"#;

const SPRITE_FS: &str = r#"#version 100
varying lowp vec4 color;
varying lowp vec2 uv;
uniform sampler2D Texture;
void main() {
    gl_FragColor = color * texture2D(Texture, uv);
}"#;

/// Whether render-target textures come out upside down when drawn back with this camera setup.
const OFFSCREEN_FLIP_Y: bool = true;

const EFFECT_VS: &str = r#"#version 100
attribute vec3 position;
attribute vec2 texcoord;
attribute vec4 color0;
varying mediump vec2 uv;
varying lowp vec4 color;
uniform mat4 Model;
uniform mat4 Projection;
void main() {
    gl_Position = Projection * Model * vec4(position, 1);
    color = color0 / 255.0;
    uv = texcoord;
}"#;

/// Perspective-object distortions. `src` is the source rectangle in texture coordinates,
/// `params` = (effect, vertical, zoom, waves).
const EFFECT_FS: &str = r#"#version 100
precision mediump float;
varying mediump vec2 uv;
varying lowp vec4 color;
uniform sampler2D Texture;
uniform vec4 src;
uniform vec4 params;
void main() {
    vec2 size = src.zw - src.xy;
    vec2 p = (uv - src.xy) / size;
    bool vertical = params.y > 0.5;
    if (vertical) { p = p.yx; }
    float k = params.z / 1000.0;
    vec2 q = p;
    if (params.x < 0.5) {
        // Panorama: magnify towards the edges like a cylinder.
        float f = (p.x - 0.5) * 2.0;
        q.y = 0.5 + (p.y - 0.5) / (1.0 + k * f * f);
    } else if (params.x < 1.5) {
        // Perspective: magnification grows across the width (towards the left / top when
        // reversed, sent as a fraction on the effect number).
        float t = fract(params.x) > 0.1 ? 1.0 - p.x : p.x;
        q.y = 0.5 + (p.y - 0.5) / (1.0 + k * t);
    } else if (params.x < 2.5) {
        // Sine wave.
        q.y = p.y + sin(p.x * params.w * 6.2831853) * k * 0.05;
    } else {
        // Sine offset.
        q.x = p.x + sin(p.y * params.w * 6.2831853) * k * 0.05;
    }
    if (vertical) { q = q.yx; }
    q = clamp(q, 0.0, 1.0);
    gl_FragColor = vec4(texture2D(Texture, src.xy + q * size).rgb, 1.0);
}"#;

/// Copies a texture as fully opaque, without blending (render-target alpha is meaningless).
const BLIT_FS: &str = r#"#version 100
precision mediump float;
varying mediump vec2 uv;
varying lowp vec4 color;
uniform sampler2D Texture;
void main() {
    gl_FragColor = vec4(texture2D(Texture, uv).rgb, 1.0);
}"#;

/// Catmull-Rom bicubic upscaling in 9 bilinear taps (needs a linearly filtered texture).
const BICUBIC_FS: &str = r#"#version 100
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
varying lowp vec4 color;
varying lowp vec2 uv;
uniform sampler2D Texture;
uniform vec2 tex_size;
void main() {
    vec2 p = uv * tex_size;
    vec2 t1 = floor(p - 0.5) + 0.5;
    vec2 f = p - t1;
    vec2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    vec2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    vec2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    vec2 w3 = f * f * (-0.5 + 0.5 * f);
    vec2 w12 = w1 + w2;
    vec2 t0 = (t1 - 1.0) / tex_size;
    vec2 t3 = (t1 + 2.0) / tex_size;
    vec2 t12 = (t1 + w2 / w12) / tex_size;
    vec3 c = vec3(0.0);
    c += texture2D(Texture, vec2(t0.x, t0.y)).rgb * w0.x * w0.y;
    c += texture2D(Texture, vec2(t12.x, t0.y)).rgb * w12.x * w0.y;
    c += texture2D(Texture, vec2(t3.x, t0.y)).rgb * w3.x * w0.y;
    c += texture2D(Texture, vec2(t0.x, t12.y)).rgb * w0.x * w12.y;
    c += texture2D(Texture, vec2(t12.x, t12.y)).rgb * w12.x * w12.y;
    c += texture2D(Texture, vec2(t3.x, t12.y)).rgb * w3.x * w12.y;
    c += texture2D(Texture, vec2(t0.x, t3.y)).rgb * w0.x * w3.y;
    c += texture2D(Texture, vec2(t12.x, t3.y)).rgb * w12.x * w3.y;
    c += texture2D(Texture, vec2(t3.x, t3.y)).rgb * w3.x * w3.y;
    gl_FragColor = vec4(clamp(c, 0.0, 1.0), 1.0);
}"#;

/// "HD" filter: bicubic, then sharpened towards the edges and clamped to the 2x2
/// neighbourhood's colour range so sharpening never rings.
const HD_FS: &str = r#"#version 100
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
varying lowp vec4 color;
varying lowp vec2 uv;
uniform sampler2D Texture;
uniform vec2 tex_size;
void main() {
    vec2 p = uv * tex_size;
    vec2 t1 = floor(p - 0.5) + 0.5;
    vec2 f = p - t1;
    vec2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));
    vec2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);
    vec2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));
    vec2 w3 = f * f * (-0.5 + 0.5 * f);
    vec2 w12 = w1 + w2;
    vec2 t0 = (t1 - 1.0) / tex_size;
    vec2 t3 = (t1 + 2.0) / tex_size;
    vec2 t12 = (t1 + w2 / w12) / tex_size;
    vec3 c = vec3(0.0);
    c += texture2D(Texture, vec2(t0.x, t0.y)).rgb * w0.x * w0.y;
    c += texture2D(Texture, vec2(t12.x, t0.y)).rgb * w12.x * w0.y;
    c += texture2D(Texture, vec2(t3.x, t0.y)).rgb * w3.x * w0.y;
    c += texture2D(Texture, vec2(t0.x, t12.y)).rgb * w0.x * w12.y;
    c += texture2D(Texture, vec2(t12.x, t12.y)).rgb * w12.x * w12.y;
    c += texture2D(Texture, vec2(t3.x, t12.y)).rgb * w3.x * w12.y;
    c += texture2D(Texture, vec2(t0.x, t3.y)).rgb * w0.x * w3.y;
    c += texture2D(Texture, vec2(t12.x, t3.y)).rgb * w12.x * w3.y;
    c += texture2D(Texture, vec2(t3.x, t3.y)).rgb * w3.x * w3.y;
    vec3 a = texture2D(Texture, t1 / tex_size).rgb;
    vec3 b = texture2D(Texture, (t1 + vec2(1.0, 0.0)) / tex_size).rgb;
    vec3 d = texture2D(Texture, (t1 + vec2(0.0, 1.0)) / tex_size).rgb;
    vec3 e = texture2D(Texture, (t1 + vec2(1.0, 1.0)) / tex_size).rgb;
    vec3 lo = min(min(a, b), min(d, e));
    vec3 hi = max(max(a, b), max(d, e));
    vec3 lin = texture2D(Texture, uv).rgb;
    c = clamp(c + (c - lin) * 0.8, lo, hi);
    gl_FragColor = vec4(c, 1.0);
}"#;

/// "Pixel art" filter: Scale2x rules per quarter of each source pixel, so stair-stepped
/// diagonals are rounded off while flat areas and straight edges stay crisp.
const PIXEL_FS: &str = r#"#version 100
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif
varying lowp vec4 color;
varying lowp vec2 uv;
uniform sampler2D Texture;
uniform vec2 tex_size;
vec3 at(vec2 t) { return texture2D(Texture, t / tex_size).rgb; }
bool same(vec3 x, vec3 y) { vec3 d = abs(x - y); return max(max(d.r, d.g), d.b) < 0.02; }
void main() {
    vec2 p = uv * tex_size;
    vec2 cell = floor(p) + 0.5;
    vec2 f = fract(p);
    vec3 E = at(cell);
    vec3 B = at(cell + vec2(0.0, -1.0));
    vec3 D = at(cell + vec2(-1.0, 0.0));
    vec3 F = at(cell + vec2(1.0, 0.0));
    vec3 H = at(cell + vec2(0.0, 1.0));
    vec3 c = E;
    if (!same(B, H) && !same(D, F)) {
        if (f.x < 0.5 && f.y < 0.5 && same(D, B)) c = D;
        else if (f.x >= 0.5 && f.y < 0.5 && same(B, F)) c = F;
        else if (f.x < 0.5 && f.y >= 0.5 && same(D, H)) c = D;
        else if (f.x >= 0.5 && f.y >= 0.5 && same(H, F)) c = F;
    }
    gl_FragColor = vec4(c, 1.0);
}"#;

/// Off-screen targets used when a frame contains distortion effects.
struct Offscreen {
    size: (u32, u32),
    main: RenderTarget,
    snapshot: RenderTarget,
    layer_rt: RenderTarget,
    material: Option<Material>,
    blit: Option<Material>,
    /// Bicubic upscaling for the "enhanced" filter.
    bicubic: Option<Material>,
    hd: Option<Material>,
    pixel: Option<Material>,
}

impl Offscreen {
    fn new(w: u32, h: u32) -> Self {
        let make = || {
            let rt = render_target(w, h);
            rt.texture.set_filter(FilterMode::Nearest);
            rt
        };
        let material = load_material(
            ShaderSource::Glsl {
                vertex: EFFECT_VS,
                fragment: EFFECT_FS,
            },
            MaterialParams {
                uniforms: vec![
                    UniformDesc::new("src", UniformType::Float4),
                    UniformDesc::new("params", UniformType::Float4),
                ],
                ..Default::default()
            },
        )
        .map_err(|e| eprintln!("effect shader unavailable: {e:?}"))
        .ok();
        let blit = load_material(
            ShaderSource::Glsl {
                vertex: EFFECT_VS,
                fragment: BLIT_FS,
            },
            MaterialParams::default(),
        )
        .map_err(|e| eprintln!("blit shader unavailable: {e:?}"))
        .ok();
        let main = make();
        // The finished frame is scaled to the window; filtering keeps that smooth.
        main.texture.set_filter(FilterMode::Linear);
        let bicubic = load_material(
            ShaderSource::Glsl {
                vertex: EFFECT_VS,
                fragment: BICUBIC_FS,
            },
            MaterialParams {
                uniforms: vec![UniformDesc::new("tex_size", UniformType::Float2)],
                ..Default::default()
            },
        )
        .map_err(|e| eprintln!("bicubic shader unavailable: {e:?}"))
        .ok();
        let upscaler = |fragment: &str, what: &str| {
            load_material(
                ShaderSource::Glsl { vertex: EFFECT_VS, fragment },
                MaterialParams {
                    uniforms: vec![UniformDesc::new("tex_size", UniformType::Float2)],
                    ..Default::default()
                },
            )
            .map_err(|e| eprintln!("{what} shader unavailable: {e:?}"))
            .ok()
        };
        Self {
            hd: upscaler(HD_FS, "HD"),
            pixel: upscaler(PIXEL_FS, "pixel-art"),
            bicubic,
            size: (w, h),
            main,
            snapshot: make(),
            layer_rt: make(),
            material,
            blit,
        }
    }

    /// Draw a render target's texture opaquely.
    fn blit(&self, from: &RenderTarget, x: f32, y: f32, size: Vec2) {
        if let Some(m) = &self.blit {
            gl_use_material(m);
        }
        let params = DrawTextureParams {
            dest_size: Some(size),
            flip_y: OFFSCREEN_FLIP_Y,
            ..Default::default()
        };
        draw_texture_ex(&from.texture, x, y, WHITE, params);
        gl_use_default_material();
    }

    /// Draw the finished frame to the window with the chosen filter.
    fn present(&self, from: &RenderTarget, at: Vec2, size: Vec2, filter: settings::Filter) {
        let tex = &from.texture;
        tex.set_filter(if filter == settings::Filter::Sharp { FilterMode::Nearest } else { FilterMode::Linear });
        let upscaler = match filter {
            settings::Filter::Enhanced => self.bicubic.as_ref(),
            settings::Filter::Hd => self.hd.as_ref(),
            settings::Filter::PixelArt => self.pixel.as_ref(),
            _ => None,
        };
        let material = match upscaler {
            Some(m) => {
                m.set_uniform("tex_size", vec2(self.size.0 as f32, self.size.1 as f32));
                Some(m)
            }
            None => self.blit.as_ref(),
        };
        if let Some(m) = material {
            gl_use_material(m);
        }
        let params = DrawTextureParams {
            dest_size: Some(size),
            flip_y: OFFSCREEN_FLIP_Y,
            ..Default::default()
        };
        draw_texture_ex(tex, at.x, at.y, WHITE, params);
        gl_use_default_material();
        tex.set_filter(FilterMode::Linear);
    }

    fn camera(&self, target: &RenderTarget) -> Camera2D {
        let (w, h) = (self.size.0 as f32, self.size.1 as f32);
        let mut cam = Camera2D::from_display_rect(Rect::new(0.0, 0.0, w, h));
        cam.render_target = Some(target.clone());
        cam
    }
}

/// Ink effect ids that need a non-default blend mode.
const INK_ADD: u16 = 9;
const INK_SUBTRACT: u16 = 11;

/// Fragment shaders for ink effects. `color` carries the object's tint and opacity.
const INK_PREMUL_FS: &str = r#"#version 100
precision mediump float;
varying lowp vec4 color;
varying lowp vec2 uv;
uniform sampler2D Texture;
void main() {
    vec4 t = color * texture2D(Texture, uv);
    gl_FragColor = vec4(t.rgb * t.a, t.a);
}"#;

const INK_AND_FS: &str = r#"#version 100
precision mediump float;
varying lowp vec4 color;
varying lowp vec2 uv;
uniform sampler2D Texture;
void main() {
    vec4 t = color * texture2D(Texture, uv);
    gl_FragColor = vec4(mix(vec3(1.0), t.rgb, t.a), 1.0);
}"#;

const INK_INVERT_FS: &str = r#"#version 100
precision mediump float;
varying lowp vec4 color;
varying lowp vec2 uv;
uniform sampler2D Texture;
void main() {
    vec4 t = texture2D(Texture, uv);
    gl_FragColor = vec4(1.0 - t.rgb, t.a) * color;
}"#;

/// Monochrome: the image in grey (average of the channels), tinted and faded as usual.
const INK_MONO_FS: &str = r#"#version 100
precision mediump float;
varying lowp vec4 color;
varying lowp vec2 uv;
uniform sampler2D Texture;
void main() {
    vec4 t = texture2D(Texture, uv);
    float g = (t.r + t.g + t.b) / 3.0;
    gl_FragColor = vec4(g, g, g, t.a) * color;
}"#;

/// Ink effect ids.
const INK_INVERT: u16 = 2;
const INK_MONO: u16 = 10;
const INK_XOR: u16 = 3;
const INK_AND: u16 = 4;
const INK_OR: u16 = 5;

/// Blend-mode materials for Fusion ink effects. The bitwise effects (AND / OR / XOR)
/// are approximated with multiply / screen / difference-style blending.
struct InkMaterials {
    add: Option<Material>,
    subtract: Option<Material>,
    invert: Option<Material>,
    mono: Option<Material>,
    and: Option<Material>,
    or: Option<Material>,
    xor: Option<Material>,
}

impl InkMaterials {
    fn new() -> Self {
        use BlendFactor::{One, OneMinusValue, Value, Zero};
        let make = |fs: &str, blend: BlendState| {
            load_material(
                ShaderSource::Glsl { vertex: SPRITE_VS, fragment: fs },
                MaterialParams {
                    pipeline_params: PipelineParams { color_blend: Some(blend), ..Default::default() },
                    ..Default::default()
                },
            )
            .map_err(|e| eprintln!("ink material unavailable: {e:?}"))
            .ok()
        };
        let alpha = BlendState::new(Equation::Add, Value(BlendValue::SourceAlpha), OneMinusValue(BlendValue::SourceAlpha));
        Self {
            add: make(SPRITE_FS, BlendState::new(Equation::Add, Value(BlendValue::SourceAlpha), One)),
            subtract: make(SPRITE_FS, BlendState::new(Equation::ReverseSubtract, Value(BlendValue::SourceAlpha), One)),
            invert: make(INK_INVERT_FS, alpha),
            mono: make(INK_MONO_FS, alpha),
            and: make(INK_AND_FS, BlendState::new(Equation::Add, Value(BlendValue::DestinationColor), Zero)),
            or: make(INK_PREMUL_FS, BlendState::new(Equation::Add, One, OneMinusValue(BlendValue::SourceColor))),
            xor: make(
                INK_PREMUL_FS,
                BlendState::new(Equation::Add, OneMinusValue(BlendValue::DestinationColor), OneMinusValue(BlendValue::SourceColor)),
            ),
        }
    }

    fn for_effect(&self, effect: u16) -> Option<&Material> {
        match effect {
            INK_ADD => self.add.as_ref(),
            INK_SUBTRACT => self.subtract.as_ref(),
            INK_INVERT => self.invert.as_ref(),
            INK_MONO => self.mono.as_ref(),
            INK_AND => self.and.as_ref(),
            INK_OR => self.or.as_ref(),
            INK_XOR => self.xor.as_ref(),
            _ => None,
        }
    }
}

/// Lazily decoded GPU textures keyed by image handle, kept within a memory budget:
/// the least recently drawn ones are dropped first (never those of the current frame).
#[derive(Default)]
struct Textures {
    /// handle -> (sprite, bytes of its own texture (0 for atlas sprites), draw frame it was
    /// last used in, atlas page if packed)
    map: HashMap<u32, (Option<Sprite>, usize, u64, Option<usize>)>,
    /// Atlas pages that small images are packed into, so consecutive draws share a texture
    /// and the GPU batches them (hundreds of separate textures mean hundreds of draw calls).
    pages: Vec<Option<AtlasPage>>,
    bytes: usize,
    /// Counts rendered frames (for least-recently-used eviction).
    clock: u64,
    /// Replacement images from mods.
    mods: std::sync::Arc<crate::mods::Mods>,
    /// Extra texture budget for high-resolution replacement packs (multiplier).
    budget_scale: usize,
    /// Replacement images are decoded on worker threads (a large PNG takes tens of ms);
    /// meanwhile the original image stands in. None until the first one is needed, and in
    /// screenshots / tests, which decode right away so the picture is exact.
    decoder: Option<PackDecoder>,
    pub sync_decode: bool,
    /// Handles showing their original image while the replacement decodes.
    standing_in: std::collections::HashSet<u32>,
    /// Decoded replacements waiting to be uploaded (a few per frame).
    ready: std::collections::VecDeque<(u32, crate::ctf_loader::RgbaImage)>,
    /// Window pixels per game pixel: replacements more detailed than that are shrunk to it
    /// when decoded (the extra detail wouldn't show, and costs memory and upload time).
    pub display_scale: f32,
}

/// Worker threads decoding replacement images.
struct PackDecoder {
    /// (handle, original width, height, largest useful scale)
    jobs: std::sync::mpsc::Sender<(u32, u32, u32, f32)>,
    done: std::sync::mpsc::Receiver<(u32, Option<crate::ctf_loader::RgbaImage>)>,
}

impl PackDecoder {
    fn new(mods: std::sync::Arc<crate::mods::Mods>) -> Self {
        let (jobs, rx) = std::sync::mpsc::channel::<(u32, u32, u32, f32)>();
        let (tx, done) = std::sync::mpsc::channel();
        let rx = std::sync::Arc::new(std::sync::Mutex::new(rx));
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get().saturating_sub(1)).clamp(1, 4);
        for _ in 0..workers {
            let (rx, tx, mods) = (rx.clone(), tx.clone(), mods.clone());
            std::thread::spawn(move || loop {
                let job = rx.lock().ok().and_then(|r| r.recv().ok());
                let Some((h, ow, oh, max_scale)) = job else { break };
                let img = mods.image(h).map(|img| {
                    let (nw, nh) = ((ow as f32 * max_scale).round() as u32, (oh as f32 * max_scale).round() as u32);
                    if ow == 0 || img.width <= nw + nw / 10 || nw < ow || nh == 0 {
                        return img;
                    }
                    let pixels = crate::launcher::upscale::resize(&img.pixels, img.width as usize, img.height as usize, 4, nw as usize, nh as usize);
                    crate::ctf_loader::RgbaImage { width: nw, height: nh, pixels }
                });
                if tx.send((h, img)).is_err() {
                    break;
                }
            });
        }
        Self { jobs, done }
    }
}

/// A drawable image: a texture and the part of it holding the image.
#[derive(Clone)]
struct Sprite {
    tex: Texture2D,
    src: Rect,
}

impl Sprite {
    fn size(&self) -> Vec2 {
        vec2(self.src.w, self.src.h)
    }

    /// Source rectangle for a sub-area of the image.
    fn sub(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::new(self.src.x + x, self.src.y + y, w, h)
    }
}

/// A small deterministic hash (0..1) for effects that change every few ticks.
fn fx_noise(a: u64, b: u64) -> f32 {
    let mut x = a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ b.wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    x ^= x >> 31;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 29;
    (x >> 40) as f32 / (1u64 << 24) as f32
}

/// The glitch shader, drawn natively: a red / cyan split and horizontal slices that jump
/// sideways, changing every 3 ticks.
fn draw_glitch(sp: &Sprite, p: Vec2, size: Vec2, tint: [u8; 4], tick: u64, scale: f32) {
    let seed = tick / 3;
    let a = tint[3] as f32 / 255.0;
    let split = (2.0 + 4.0 * fx_noise(seed, 99)) * scale;
    let whole = DrawTextureParams { dest_size: Some(size), source: Some(sp.src), ..Default::default() };
    draw_texture_ex(&sp.tex, p.x - split, p.y, Color::new(1.0, 0.0, 0.0, 0.45 * a), whole.clone());
    draw_texture_ex(&sp.tex, p.x + split, p.y, Color::new(0.0, 1.0, 1.0, 0.45 * a), whole);
    const SLICES: usize = 16;
    let (sh, dh) = (sp.src.h / SLICES as f32, size.y / SLICES as f32);
    for k in 0..SLICES {
        let n = fx_noise(seed, k as u64);
        let off = if n < 0.3 { (fx_noise(seed, k as u64 + 50) - 0.5) * 0.12 * size.x } else { 0.0 };
        let params = DrawTextureParams {
            dest_size: Some(vec2(size.x, dh)),
            source: Some(sp.sub(0.0, k as f32 * sh, sp.src.w, sh)),
            ..Default::default()
        };
        draw_texture_ex(&sp.tex, p.x + off, p.y + k as f32 * dh, rgba(tint), params);
    }
}

/// The waving-flag shader, drawn natively: vertical strips moved up and down by a sine
/// wave that travels across, still at the left edge (the pole).
fn draw_flag(sp: &Sprite, p: Vec2, size: Vec2, tint: [u8; 4], tick: u64, scale: f32) {
    const STRIPS: usize = 32;
    let (sw, dw) = (sp.src.w / STRIPS as f32, size.x / STRIPS as f32);
    let amp = 0.04 * size.y.max(8.0 * scale);
    for k in 0..STRIPS {
        let u = k as f32 / STRIPS as f32;
        let dy = (tick as f32 * 0.12 - u * 6.0).sin() * amp * u;
        let params = DrawTextureParams {
            dest_size: Some(vec2(dw + 0.5, size.y)),
            source: Some(sp.sub(k as f32 * sw, 0.0, sw, sp.src.h)),
            ..Default::default()
        };
        draw_texture_ex(&sp.tex, p.x + k as f32 * dw, p.y + dy, rgba(tint), params);
    }
}

const ATLAS_SIZE: u32 = 2048;
/// Images up to this size (each side) are packed into atlas pages.
const ATLAS_MAX: u32 = 256;
const PAGE_BYTES: usize = (ATLAS_SIZE * ATLAS_SIZE * 4) as usize;

struct AtlasPage {
    tex: Texture2D,
    /// Shelf packing: current shelf's top, its height, and the next free x on it.
    shelf_y: u32,
    shelf_h: u32,
    x: u32,
    last_used: u64,
}

impl AtlasPage {
    fn new() -> Self {
        let tex = Texture2D::from_rgba8(ATLAS_SIZE as u16, ATLAS_SIZE as u16, &vec![0u8; PAGE_BYTES]);
        tex.set_filter(FilterMode::Nearest);
        Self { tex, shelf_y: 0, shelf_h: 0, x: 0, last_used: 0 }
    }

    /// Room for w x h, plus a 1-pixel transparent border so neighbours never bleed in.
    fn place(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let (pw, ph) = (w + 2, h + 2);
        if self.x + pw > ATLAS_SIZE {
            self.shelf_y += self.shelf_h;
            self.shelf_h = 0;
            self.x = 0;
        }
        if self.shelf_y + ph > ATLAS_SIZE {
            return None;
        }
        let at = (self.x + 1, self.shelf_y + 1);
        self.x += pw;
        self.shelf_h = self.shelf_h.max(ph);
        Some(at)
    }
}

/// Textures kept on the GPU at most (roughly; `KLIKCORE_TEXTURE_MB` overrides it).
fn texture_budget() -> usize {
    static B: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *B.get_or_init(|| std::env::var("KLIKCORE_TEXTURE_MB").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(192) << 20)
}

impl Textures {
    fn get(&mut self, g: &GameData, handle: u32) -> Option<Sprite> {
        let clock = self.clock;
        if let Some(e) = self.map.get_mut(&handle) {
            e.2 = clock;
            if let Some(Some(p)) = e.3.and_then(|k| self.pages.get_mut(k)) {
                p.last_used = clock;
            }
            return e.0.clone();
        }
        let original = g.images.get(handle);
        // A replacement not decoded yet: ask a worker for it and show the original for now.
        let decode_later = !self.sync_decode && self.mods.images.contains_key(&handle);
        if decode_later {
            let mods = self.mods.clone();
            let d = self.decoder.get_or_insert_with(|| PackDecoder::new(mods));
            if self.standing_in.insert(handle) {
                let (ow, oh) = original.map_or((0, 0), |e| (e.width as u32, e.height as u32));
                let _ = d.jobs.send((handle, ow, oh, self.display_scale.max(1.0)));
            }
        }
        let replaced = if decode_later { None } else { self.mods.image(handle) };
        let resized = match (&replaced, original) {
            (Some(r), Some(o)) => r.width != o.width as u32 || r.height != o.height as u32,
            _ => false,
        };
        let img = replaced.or_else(|| original.and_then(|e| e.decode_rgba().ok()));
        let Some(img) = img.filter(|i| i.width > 0 && i.height > 0) else {
            self.map.insert(handle, (None, 0, clock, None));
            return None;
        };
        // Small images go into an atlas page (not resized replacements: those need smooth
        // filtering, which atlas pages don't use).
        if !resized && img.width <= ATLAS_MAX && img.height <= ATLAS_MAX {
            if let Some(sprite) = self.pack(handle, &img) {
                return Some(sprite);
            }
        }
        let t = Texture2D::from_rgba8(img.width as u16, img.height as u16, &img.pixels);
        // A replacement at another resolution is scaled to the original's size.
        t.set_filter(if resized { FilterMode::Linear } else { FilterMode::Nearest });
        let sprite = Sprite { src: Rect::new(0.0, 0.0, img.width as f32, img.height as f32), tex: t };
        self.bytes += img.pixels.len();
        self.map.insert(handle, (Some(sprite.clone()), img.pixels.len(), clock, None));
        Some(sprite)
    }

    /// Image `src` with colour swaps applied ("replace colour"), cached under `handle`.
    fn get_recolored(&mut self, g: &GameData, handle: u32, src: u32, swaps: &[([u8; 3], [u8; 3])]) -> Option<Sprite> {
        let clock = self.clock;
        if let Some(e) = self.map.get_mut(&handle) {
            e.2 = clock;
            return e.0.clone();
        }
        let mut img = self.mods.image(src).or_else(|| g.images.get(src).and_then(|e| e.decode_rgba().ok()))?;
        for px in img.pixels.chunks_exact_mut(4) {
            if px[3] == 0 {
                continue;
            }
            if let Some((_, to)) = swaps.iter().find(|(from, _)| px[..3] == from[..]) {
                px[..3].copy_from_slice(to);
            }
        }
        let t = Texture2D::from_rgba8(img.width as u16, img.height as u16, &img.pixels);
        t.set_filter(FilterMode::Nearest);
        let sprite = Sprite { src: Rect::new(0.0, 0.0, img.width as f32, img.height as f32), tex: t };
        self.bytes += img.pixels.len();
        self.map.insert(handle, (Some(sprite.clone()), img.pixels.len(), clock, None));
        Some(sprite)
    }

    fn pack(&mut self, handle: u32, img: &crate::ctf_loader::RgbaImage) -> Option<Sprite> {
        let (w, h) = (img.width, img.height);
        // The most recent pages first (older ones are usually full).
        let mut found = None;
        for (k, page) in self.pages.iter_mut().enumerate().rev() {
            if let Some(p) = page {
                if let Some(at) = p.place(w, h) {
                    found = Some((k, at));
                    break;
                }
            }
        }
        let (k, (x, y)) = match found {
            Some(f) => f,
            None => {
                let mut page = AtlasPage::new();
                let at = page.place(w, h)?;
                self.bytes += PAGE_BYTES;
                let k = match self.pages.iter().position(|p| p.is_none()) {
                    Some(free) => {
                        self.pages[free] = Some(page);
                        free
                    }
                    None => {
                        self.pages.push(Some(page));
                        self.pages.len() - 1
                    }
                };
                (k, at)
            }
        };
        let page = self.pages[k].as_mut()?;
        page.last_used = self.clock;
        let image = Image { bytes: img.pixels.clone(), width: w as u16, height: h as u16 };
        page.tex.update_part(&image, x as i32, y as i32, w as i32, h as i32);
        let sprite = Sprite { tex: page.tex.clone(), src: Rect::new(x as f32, y as f32, w as f32, h as f32) };
        self.map.insert(handle, (Some(sprite.clone()), 0, self.clock, Some(k)));
        Some(sprite)
    }

    /// Drop every texture and start over with other replacement images (Ctrl+U).
    fn reset(&mut self, mods: std::sync::Arc<crate::mods::Mods>) {
        self.map.clear();
        self.pages.clear();
        self.bytes = 0;
        self.standing_in.clear();
        self.ready.clear();
        self.decoder = None;
        self.mods = mods;
    }

    /// Upload replacements the workers finished, a few per frame (each upload of a large
    /// image takes a few ms), in place of the originals standing in.
    fn take_decoded(&mut self) {
        if let Some(d) = &self.decoder {
            while let Ok((h, img)) = d.done.try_recv() {
                match img {
                    Some(img) => self.ready.push_back((h, img)),
                    // Unreadable: keep showing the original.
                    None => {
                        self.standing_in.remove(&h);
                    }
                }
            }
        }
        // One large image per frame, or small ones up to 2 MB: creating another texture
        // right after a large upload waits for the driver to finish moving it (a whole frame).
        const LARGE: usize = 512 << 10;
        let mut uploaded = 0usize;
        while let Some((h, img)) = self.ready.pop_front() {
            if !self.standing_in.contains(&h) {
                continue;
            }
            if uploaded > 0 && img.pixels.len() >= LARGE {
                self.ready.push_front((h, img));
                break;
            }
            self.standing_in.remove(&h);
            let t = Texture2D::from_rgba8(img.width as u16, img.height as u16, &img.pixels);
            t.set_filter(FilterMode::Linear);
            let sprite = Sprite { src: Rect::new(0.0, 0.0, img.width as f32, img.height as f32), tex: t };
            // Drop the stand-in (an atlas region just stays unused until its page goes).
            if let Some(old) = self.map.remove(&h) {
                self.bytes = self.bytes.saturating_sub(old.1);
            }
            self.bytes += img.pixels.len();
            self.map.insert(h, (Some(sprite), img.pixels.len(), self.clock, None));
            uploaded += img.pixels.len();
            if uploaded >= LARGE.max(2 << 20) || img.pixels.len() >= LARGE {
                break;
            }
        }
    }

    /// Call once per rendered frame: advance the clock and release old textures (or whole
    /// atlas pages) if the cache is over budget.
    fn end_frame(&mut self) {

        let budget = texture_budget() * self.budget_scale.max(1);
        if self.bytes > budget {
            // (last used, own texture handle or atlas page, bytes)
            let mut old: Vec<(u64, Result<u32, usize>, usize)> = self
                .map
                .iter()
                .filter(|(_, e)| e.2 < self.clock && e.3.is_none() && e.1 > 0)
                .map(|(h, e)| (e.2, Ok(*h), e.1))
                .collect();
            old.extend(self.pages.iter().enumerate().filter_map(|(k, p)| {
                p.as_ref().filter(|p| p.last_used < self.clock).map(|p| (p.last_used, Err(k), PAGE_BYTES))
            }));
            old.sort_unstable_by_key(|e| e.0);
            for (_, what, size) in old {
                if self.bytes <= budget * 3 / 4 {
                    break;
                }
                match what {
                    Ok(h) => {
                        self.map.remove(&h);
                        self.standing_in.remove(&h);
                    }
                    Err(k) => {
                        self.pages[k] = None;
                        self.map.retain(|_, e| e.3 != Some(k));
                    }
                }
                self.bytes -= size;
            }
        }
        self.clock += 1;
    }
}

/// World-to-screen mapping for one layer.
#[derive(Clone, Copy)]
struct Xform {
    origin: Vec2,
    scroll: Vec2,
    scale: f32,
}

impl Xform {
    fn pt(&self, x: f32, y: f32) -> Vec2 {
        self.origin + (vec2(x, y) - self.scroll) * self.scale
    }
}

struct Viewer {
    /// Pointer position in the game view last time the frame position was updated.
    last_window_mouse: Option<Vec2>,
    rt: Runtime,
    textures: Textures,
    inks: InkMaterials,
    custom_shaders: shaders::CustomShaders,
    fonts: text::Fonts,
    audio: audio_out::AudioOut,
    offscreen: Option<Offscreen>,
    /// Replacement images are this much larger than the originals (high-resolution or AI
    /// upscaled packs): the scene is then drawn at window resolution so they keep their
    /// detail, instead of at the game's resolution and scaled up.
    pack_scale: f32,
    /// Number of frame entries (frame_log length) the textures/layer toggles were set up for.
    shown_frame: usize,
    scroll: Vec2,
    fit: bool,
    show_hidden: bool,
    debug_boxes: bool,
    hud: hud::HudMode,
    /// F4: show details of the object under the mouse.
    inspector: bool,
    /// Index into hud::SPEEDS.
    speed_index: usize,
    stats: hud::HudStats,
    hud_font: Option<Font>,
    /// F12 pressed: save a screenshot after this frame is drawn.
    screenshot_requested: bool,
    /// Screenshot / scripted test run: "run program" is only logged.
    test_run: bool,
    running: bool,
    tick_acc: f64,
    input: Input,
    double_clicks: crate::runtime::input::DoubleClicks,
    /// Per-layer visibility override for the current frame (debug toggles).
    layer_off: Vec<bool>,
    drag_from: Option<(Vec2, Vec2)>,
    settings: settings::Settings,
    fullscreen: bool,
    log: crate::log::Log,
    /// Unsupported features already written to the log.
    logged_unimplemented: usize,
    /// An error message shown on screen until the given time.
    notice: Option<(String, f64)>,
    /// Consecutive ticks that failed; the game pauses if this keeps growing.
    failed_ticks: u32,
    /// Controller mapped to keyboard + mouse.
    pad: gamepad::Gamepad,
    /// On-screen controls for touch screens.
    touch: touch::TouchControls,
    /// Discord status while the game runs (cleared when it's dropped).
    _presence: Option<crate::discord::Presence>,
    /// Ctrl+G / Ctrl+E: the variables and events panels.
    show_vars: bool,
    show_events: bool,
    /// Ctrl+R: recording the player's input into a scenario.
    recorder: Option<recorder::Recorder>,
    /// Replacement packs with and without the AI upscale pack (Ctrl+U switches).
    mods_full: std::sync::Arc<crate::mods::Mods>,
    mods_plain: std::sync::Arc<crate::mods::Mods>,
    ai_pack_on: bool,
}

/// Consecutive failing ticks before the game is paused.
const MAX_FAILED_TICKS: u32 = 30;

/// Windows virtual-key code for a Macroquad key (what Fusion events compare against).
fn vk_code(k: KeyCode) -> Option<u16> {
    use KeyCode::*;
    let code = k as u16;
    Some(match k {
        A | B | C | D | E | F | G | H | I | J | K | L | M | N | O | P | Q | R | S | T | U | V
        | W | X | Y | Z => 0x41 + (code - A as u16),
        Key0 | Key1 | Key2 | Key3 | Key4 | Key5 | Key6 | Key7 | Key8 | Key9 => {
            0x30 + (code - Key0 as u16)
        }
        Kp0 | Kp1 | Kp2 | Kp3 | Kp4 | Kp5 | Kp6 | Kp7 | Kp8 | Kp9 => 0x60 + (code - Kp0 as u16),
        F1 | F2 | F3 | F4 | F5 | F6 | F7 | F8 | F9 | F10 | F11 | F12 => 0x70 + (code - F1 as u16),
        Space => 0x20,
        Enter | KpEnter => 0x0D,
        Escape => 0x1B,
        // Android's Back button.
        #[cfg(target_os = "android")]
        Back => 0x1B,
        Backspace => 0x08,
        Tab => 0x09,
        LeftShift | RightShift => 0x10,
        LeftControl | RightControl => 0x11,
        LeftAlt | RightAlt => 0x12,
        Left => 0x25,
        Up => 0x26,
        Right => 0x27,
        Down => 0x28,
        Insert => 0x2D,
        Delete => 0x2E,
        Home => 0x24,
        End => 0x23,
        PageUp => 0x21,
        PageDown => 0x22,
        _ => return None,
    })
}

impl Viewer {
    fn load_frame(&mut self, index: usize) {
        let n = self.rt.game.frames.len();
        if n == 0 {
            return;
        }
        self.rt.load_frame(index % n);
        self.on_frame_changed();
    }

    fn on_frame_changed(&mut self) {
        self.shown_frame = self.rt.frame_log.len();
        self.scroll = Vec2::ZERO;
        self.tick_acc = 0.0;
        self.layer_off = vec![false; self.rt.frame().layers.len().max(1)];
        let line = format!("frame {} \"{}\"", self.rt.frame_index, self.rt.frame().name);
        self.log.line(&line);
    }

    fn view_size(&self) -> Vec2 {
        let (w, h) = app_size(&self.rt.game);
        if self.fit {
            let f = self.rt.frame();
            vec2((f.width as f32).max(w), (f.height as f32).max(h))
        } else {
            vec2(w, h)
        }
    }

    fn frame_size(&self) -> Vec2 {
        let f = self.rt.frame();
        vec2(f.width as f32, f.height as f32)
    }

    fn clamp_scroll(&mut self) {
        let max = (self.frame_size() - self.view_size()).max(Vec2::ZERO);
        self.scroll = self.scroll.clamp(Vec2::ZERO, max);
    }

    /// Where the game view appears on screen (top-left and size), per the scaling setting.
    fn present(&self) -> (Vec2, Vec2) {
        let view = self.view_size();
        let screen = vec2(screen_width(), screen_height());
        let fit = (screen.x / view.x).min(screen.y / view.y);
        let scale = match self.settings.scaling {
            _ if self.fit => fit,
            settings::Scaling::Stretch => return (Vec2::ZERO, screen),
            settings::Scaling::Integer if fit >= 1.0 => fit.floor(),
            _ => fit,
        };
        let size = view * scale;
        ((screen - size) * 0.5, size)
    }

    /// Screen position and uniform scale of the game view (stretching is done by the
    /// final blit, so the scene itself is always drawn with one scale).
    /// F12: the window as a PNG in `<data dir>/screenshots/`.
    fn save_screenshot(&mut self) {
        let dir = crate::runtime::files::data_root().join("screenshots");
        let _ = std::fs::create_dir_all(&dir);
        let stem: String = self
            .rt
            .game
            .name
            .chars()
            .map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' })
            .collect();
        let stem = if stem.trim().is_empty() { "game".to_string() } else { stem.trim().to_string() };
        let path = dir.join(format!("{stem} {}.png", chrono::Local::now().format("%Y-%m-%d %H-%M-%S")));
        get_screen_data().export_png(&path.to_string_lossy());
        // Which game it belongs to, for the launcher's screenshots page.
        let game = self.rt.game.path.clone();
        let game = std::path::absolute(&game).unwrap_or(game);
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("index.tsv")) {
            use std::io::Write as _;
            let _ = writeln!(f, "{}\t{}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), game.display());
        }
        self.log.line(&format!("screenshot {}", path.display()));
        self.notice = Some((format!("Screenshot saved to {}", path.display()), get_time() + 3.0));
    }

    fn viewport(&self) -> (Vec2, f32) {
        let (origin, size) = self.present();
        (origin, size.x / self.view_size().x)
    }

    fn current_scroll(&self) -> Vec2 {
        if self.fit {
            Vec2::ZERO
        } else if self.running {
            vec2(self.rt.scroll.0 as f32, self.rt.scroll.1 as f32)
        } else {
            self.scroll
        }
    }

    /// Collect game input for the next tick (keys accumulate until a tick consumes them).
    fn gather_input(&mut self) {
        while let Some(c) = get_char_pressed() {
            self.input.typed.push(c);
        }
        for k in get_keys_pressed() {
            if let Some(v) = vk_code(k) {
                self.input.pressed.insert(v);
            }
        }
        self.input.down = get_keys_down().into_iter().filter_map(vk_code).collect();
        let touch = self.touch.update(self.rt.frame_index);
        if let Some(mode) = touch.mode_changed {
            self.settings.touch_controls = mode;
            self.settings.save();
        }
        // Clicks new this display frame (`clicked` stays set until a game tick takes it,
        // which can be several frames on a fast screen).
        let mut fresh = [false; 3];
        for (i, b) in [MouseButton::Left, MouseButton::Middle, MouseButton::Right]
            .into_iter()
            .enumerate()
        {
            if touch.block_mouse && i == 0 {
                continue;
            }
            if is_mouse_button_pressed(b) {
                self.input.clicked[i] = true;
                fresh[i] = true;
            }
            if is_mouse_button_down(b) {
                self.input.down.insert([1u16, 4, 2][i]);
            }
        }
        // Touch controls: held keys like real ones; touches elsewhere are the mouse.
        self.input.down.extend(&touch.down);
        self.input.pressed.extend(&touch.pressed);
        let pointer = match touch.mouse {
            Some((p, held, clicked)) => {
                if held {
                    self.input.down.insert(1);
                }
                self.input.clicked[0] |= clicked;
                fresh[0] |= clicked;
                p
            }
            None => Vec2::from(mouse_position()),
        };
        // A second quick click in the same place is a double click, and only that (as
        // Windows reports it): games set things up on the first click that a "click"
        // event on the second would undo before the "double-click" event uses them.
        let now = get_time();
        for b in 0..3 {
            if fresh[b] && self.double_clicks.click(b, now, (pointer.x, pointer.y)) {
                self.input.double_clicked[b] = true;
                self.input.clicked[b] = false;
            }
        }
        let (origin, size) = self.present();
        // Like the original runtime, the pointer's frame position is updated when the
        // pointer moves (with the scroll at that moment), not every tick: an object that
        // follows the mouse and that the camera follows then pans as the mouse moves and
        // stops when it stops.
        let win = (pointer - origin) / (size / self.view_size());
        if self.last_window_mouse != Some(win) || self.shown_frame != self.rt.frame_log.len() {
            let m = win + self.current_scroll();
            self.input.mouse = (m.x as f64, m.y as f64);
            self.last_window_mouse = Some(win);
        }
        self.input.wheel += mouse_wheel().1;
        let (origin, size) = self.present();
        let view = self.view_size();
        let scroll = self.current_scroll();
        let frame = self.rt.frame_index;
        let uses_xbox = self
            .rt
            .game
            .extensions
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case("xboxgamepad"));
        if let Some(p) = self.pad.poll_raw() {
            use gilrs::Button;
            static HOTKEY_EXIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let hotkey_exit = *HOTKEY_EXIT.get_or_init(|| {
                std::env::var_os("KLIKCORE_HOTKEY_EXIT").is_some()
            });
            if hotkey_exit && p.pressed(Button::Select) && p.pressed(Button::Start) {
                self.rt.finished = true;
            }
            if uses_xbox {
                let mut st = self.rt.ext_shared.xbox_pad.borrow_mut();
                st.connected = true;
                st.a = p.pressed(Button::South);
                st.b = p.pressed(Button::East);
                st.x = p.pressed(Button::West);
                st.y = p.pressed(Button::North);
                st.lb = p.pressed(Button::LeftTrigger);
                st.rb = p.pressed(Button::RightTrigger);
                st.lstick = p.pressed(Button::LeftThumb);
                st.rstick = p.pressed(Button::RightThumb);
                st.start = p.pressed(Button::Start);
                st.back = p.pressed(Button::Select);
                st.dpad_up = p.pressed(Button::DPadUp);
                st.dpad_down = p.pressed(Button::DPadDown);
                st.dpad_left = p.pressed(Button::DPadLeft);
                st.dpad_right = p.pressed(Button::DPadRight);
                st.lx = (p.left.x * 100.0).clamp(-100.0, 100.0).round() as i32;
                st.ly = (-p.left.y * 100.0).clamp(-100.0, 100.0).round() as i32;
                st.rx = (p.right.x * 100.0).clamp(-100.0, 100.0).round() as i32;
                st.ry = (-p.right.y * 100.0).clamp(-100.0, 100.0).round() as i32;
                st.lt = (p.triggers.0 * 100.0).clamp(0.0, 100.0).round() as i32;
                st.rt = (p.triggers.1 * 100.0).clamp(0.0, 100.0).round() as i32;
            } else {
                self.pad.apply_state(&p, &mut self.input, frame, view, |pt| (pt - origin) / (size / view), scroll);
            }
        } else if uses_xbox {
            *self.rt.ext_shared.xbox_pad.borrow_mut() = Default::default();
        }
    }

    /// Debug keys. Function keys and Ctrl combinations are reserved for the viewer;
    /// everything else goes to the game.
    fn handle_debug_keys(&mut self) {
        let n = self.rt.game.frames.len();
        let ctrl = is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl);
        if is_key_pressed(KeyCode::PageDown) && ctrl {
            self.load_frame(self.rt.frame_index + 1);
        }
        if is_key_pressed(KeyCode::PageUp) && ctrl {
            self.load_frame(self.rt.frame_index + n - 1);
        }
        if is_key_pressed(KeyCode::F1) {
            self.hud = self.hud.next();
        }
        if is_key_pressed(KeyCode::F4) {
            self.inspector = !self.inspector;
        }
        // Ctrl+F12: games use F12 themselves.
        if ctrl && is_key_pressed(KeyCode::F12) {
            self.screenshot_requested = true;
        }
        // Ctrl+U: AI upscale pack on / off (remembered per game).
        if ctrl && is_key_pressed(KeyCode::U) {
            if self.mods_full.packs.iter().any(|p| p == crate::launcher::upscale::PACK_NAME) {
                self.ai_pack_on = !self.ai_pack_on;
                self.settings.ai_pack = self.ai_pack_on;
                self.settings.save();
                let mods = if self.ai_pack_on { self.mods_full.clone() } else { self.mods_plain.clone() };
                self.pack_scale = mods.image_scale(|h| self.rt.game.images.get(h).map(|e| (e.width as u32, e.height as u32)));
                self.textures.budget_scale = if self.pack_scale > 1.01 { (self.pack_scale * self.pack_scale).ceil().min(4.0) as usize } else { 1 };
                self.textures.reset(mods);
                self.notice = Some((if self.ai_pack_on { "AI upscale pack on".into() } else { "AI upscale pack off (original images)".into() }, get_time() + 2.0));
            } else {
                self.notice = Some(("This game has no AI upscale pack".into(), get_time() + 2.0));
            }
        }
        if ctrl && is_key_pressed(KeyCode::G) {
            self.show_vars = !self.show_vars;
        }
        if ctrl && is_key_pressed(KeyCode::E) {
            self.show_events = !self.show_events;
        }
        // Ctrl+L: write the event log now.
        if ctrl && is_key_pressed(KeyCode::L) {
            let text = match self.rt.save_event_log() {
                Some(Ok(p)) => format!("Event log saved: {}", p.display()),
                Some(Err(e)) => format!("Could not save the event log: {e}"),
                None => "The event log is off (game settings: Launch > Event log)".into(),
            };
            self.notice = Some((text, get_time() + 4.0));
        }
        // Ctrl+R: restart the frame and record input into a scenario; again to save it.
        if ctrl && is_key_pressed(KeyCode::R) {
            match self.recorder.take() {
                Some(r) => {
                    let dir = crate::runtime::files::data_root().join("recordings");
                    let text = match r.save(&dir, self.rt.tick) {
                        Ok(p) => {
                            self.log.line(&format!("recording saved to {}", p.display()));
                            format!("Recording saved: {}", p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
                        }
                        Err(e) => format!("Could not save the recording: {e}"),
                    };
                    self.notice = Some((text, get_time() + 4.0));
                }
                None => {
                    self.load_frame(self.rt.frame_index);
                    self.recorder = Some(recorder::Recorder::new(&self.rt.game.path, self.rt.frame_index, self.rt.tick));
                    self.notice = Some(("Recording input (Ctrl+R to stop and save)".into(), get_time() + 3.0));
                }
            }
        }
        if ctrl && is_key_pressed(KeyCode::M) {
            let m = !self.audio.muted();
            self.audio.set_muted(m);
            self.notice = Some((if m { "Sound off".into() } else { "Sound on".into() }, get_time() + 2.0));
        }
        if ctrl && (is_key_pressed(KeyCode::Minus) || is_key_pressed(KeyCode::KpSubtract)) {
            self.speed_index = self.speed_index.saturating_sub(1);
            self.notice = Some((format!("Game speed x{}", hud::SPEEDS[self.speed_index]), get_time() + 2.0));
        }
        if ctrl && (is_key_pressed(KeyCode::Equal) || is_key_pressed(KeyCode::KpAdd)) {
            self.speed_index = (self.speed_index + 1).min(hud::SPEEDS.len() - 1);
            self.notice = Some((format!("Game speed x{}", hud::SPEEDS[self.speed_index]), get_time() + 2.0));
        }
        let alt = is_key_down(KeyCode::LeftAlt) || is_key_down(KeyCode::RightAlt);
        if is_key_pressed(KeyCode::F11) || (alt && is_key_pressed(KeyCode::Enter)) {
            self.set_fullscreen(!self.fullscreen);
            self.settings.fullscreen = Some(self.fullscreen);
            self.settings.save();
        }
        if is_key_pressed(KeyCode::F9) {
            self.settings.filter = self.settings.filter.next();
            self.settings.save();
            self.notice = Some((format!("Filter: {}", self.settings.filter.name()), get_time() + 2.0));
        }
        if is_key_pressed(KeyCode::F10) {
            use settings::Scaling::*;
            self.settings.scaling = match self.settings.scaling {
                Fit => Integer,
                Integer => Stretch,
                Stretch => Fit,
            };
            self.settings.save();
            self.notice = Some((format!("Scaling: {}", self.settings.scaling.name()), get_time() + 2.0));
        }
        if is_key_pressed(KeyCode::F2) {
            self.running = !self.running;
            self.scroll = vec2(self.rt.scroll.0 as f32, self.rt.scroll.1 as f32);
        }
        if is_key_pressed(KeyCode::F3) && !self.running {
            self.step();
        }
        if is_key_pressed(KeyCode::F5) {
            self.load_frame(self.rt.frame_index);
        }
        if is_key_pressed(KeyCode::F6) {
            self.debug_boxes = !self.debug_boxes;
        }
        if is_key_pressed(KeyCode::F7) {
            self.show_hidden = !self.show_hidden;
        }
        if is_key_pressed(KeyCode::F8) {
            self.fit = !self.fit;
        }
        if ctrl {
            const DIGITS: [KeyCode; 10] = [
                KeyCode::Key1,
                KeyCode::Key2,
                KeyCode::Key3,
                KeyCode::Key4,
                KeyCode::Key5,
                KeyCode::Key6,
                KeyCode::Key7,
                KeyCode::Key8,
                KeyCode::Key9,
                KeyCode::Key0,
            ];
            for (i, k) in DIGITS.iter().enumerate() {
                if is_key_pressed(*k) {
                    if let Some(off) = self.layer_off.get_mut(i) {
                        *off = !*off;
                    }
                }
            }
        }

        // Free camera only while paused; while running the game owns the view.
        if !self.running {
            let speed = if is_key_down(KeyCode::LeftShift) {
                2400.0
            } else {
                800.0
            } * get_frame_time();
            let mut d = Vec2::ZERO;
            if is_key_down(KeyCode::Left) {
                d.x -= speed;
            }
            if is_key_down(KeyCode::Right) {
                d.x += speed;
            }
            if is_key_down(KeyCode::Up) {
                d.y -= speed;
            }
            if is_key_down(KeyCode::Down) {
                d.y += speed;
            }
            self.scroll += d;
            let mouse = Vec2::from(mouse_position());
            if is_mouse_button_pressed(MouseButton::Left) {
                self.drag_from = Some((mouse, self.scroll));
            }
            if is_mouse_button_down(MouseButton::Left) {
                if let Some((start, scroll)) = self.drag_from {
                    let (_, scale) = self.viewport();
                    self.scroll = scroll - (mouse - start) / scale;
                }
            } else {
                self.drag_from = None;
            }
            self.clamp_scroll();
        }
    }

    /// Run as many fixed-rate game ticks as real time allows.
    fn advance(&mut self) {
        if !self.running {
            return;
        }
        let dt = 1.0 / self.rt.frame_rate as f64;
        let speed = hud::SPEEDS[self.speed_index] as f64;
        self.tick_acc = (self.tick_acc + get_frame_time() as f64 * speed).min(dt * 4.0 * speed.max(1.0));
        while self.tick_acc >= dt && self.running {
            self.tick_acc -= dt;
            self.step();
        }
        // In Clickteam Fusion 2.5, a newly loaded frame executes its initial
        // Start of Frame (tick 0) pass before it is rendered for the first time.
        // Without this, a Jump to frame at the end of a tick leaves the new frame
        // at tick 0 (editor camera position, unscaled FADE/overlay objects) and
        // draws that uninitialized frame once before Start of Frame runs.
        let mut init_steps = 0;
        while self.running
            && !self.rt.finished
            && self.rt.tick == 0
            && self.rt.transition.is_none()
            && init_steps < 8
        {
            self.step();
            self.tick_acc = 0.0;
            init_steps += 1;
        }
        for (path, args) in std::mem::take(&mut self.rt.launch_requests) {
            self.launch_program(&path, &args);
        }
        self.log_unimplemented();
    }

    /// The game asked to run another program. A Clickteam game opens in a new KlikCore
    /// window (launchers that start the real game); on Windows anything else starts as the
    /// original runtime would start it.
    fn launch_program(&mut self, path: &std::path::Path, args: &str) {
        if self.test_run {
            self.log.line(&format!("test run: not starting {} {args}", path.display()));
            return;
        }
        let dir = path.parent().map(std::path::Path::to_path_buf).unwrap_or_default();
        let is_game = path.is_file() && crate::ctf_loader::GameData::load(path).is_ok();
        // Android has one window and no processes: the game starts when this one ends.
        #[cfg(target_os = "android")]
        if is_game {
            self.log.line(&format!("game {} starts when this one ends", path.display()));
            *NEXT_GAME.lock().unwrap_or_else(|e| e.into_inner()) = Some(path.to_path_buf());
            return;
        }
        let result = if is_game {
            std::env::current_exe().and_then(|exe| std::process::Command::new(exe).arg(path).current_dir(&dir).spawn())
        } else if cfg!(windows) && path.is_file() {
            std::process::Command::new(path).args(args.split_whitespace()).current_dir(&dir).spawn()
        } else {
            Err(std::io::Error::other("not a Clickteam game and can't be run here"))
        };
        match result {
            Ok(_) => self.log.line(&format!("started {} {}", if is_game { "game" } else { "program" }, path.display())),
            Err(e) => {
                self.log.line(&format!("could not start {}: {e}", path.display()));
                self.notice = Some((format!("Could not start {}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()), get_time() + 4.0));
            }
        }
    }

    /// One game tick with the gathered input. A failure inside the game logic is logged
    /// and reported on screen instead of closing the program.
    fn step(&mut self) {
        let input = std::mem::take(&mut self.input);
        if let Some(r) = &mut self.recorder {
            r.observe(self.rt.tick, &input, self.rt.scroll);
        }
        let rt = &mut self.rt;
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| rt.tick(&input))).is_ok();
        self.input = input;
        self.input.consume_edges();
        if ok {
            self.failed_ticks = 0;
        } else {
            self.failed_ticks += 1;
            let msg = crate::log::take_panic().unwrap_or_else(|| "unknown error".into());
            let line = format!(
                "error in frame {} \"{}\" at tick {}: {msg}",
                self.rt.frame_index,
                self.rt.frame().name,
                self.rt.tick
            );
            self.log.line(&line);
            let mut text = format!("Game logic error (logged to {})", self.log.path.display());
            if self.failed_ticks >= MAX_FAILED_TICKS {
                self.running = false;
                text += " - paused after repeated errors (F2 resumes)";
                self.log.line("paused after repeated errors");
                let _ = self.rt.save_event_log();
            }
            self.notice = Some((text, get_time() + 6.0));
        }
        if self.rt.frame_log.len() != self.shown_frame {
            self.on_frame_changed();
        }
    }

    /// Write newly hit unsupported features to the log file.
    fn log_unimplemented(&mut self) {
        let un = self.rt.unimplemented.borrow();
        if un.len() == self.logged_unimplemented {
            return;
        }
        let names: Vec<String> = un.keys().cloned().collect();
        drop(un);
        let line = format!(
            "frame {}: {} unsupported feature(s) so far: {}",
            self.rt.frame_index,
            names.len(),
            names.join("; ")
        );
        self.log.line(&line);
        self.logged_unimplemented = names.len();
    }

    fn set_fullscreen(&mut self, on: bool) {
        if on == self.fullscreen {
            return;
        }
        // Borderless fullscreen on the window's own monitor where we can (Windows);
        // otherwise miniquad's.
        if !borderless::set_fullscreen(on) {
            set_fullscreen(on);
            if !on {
                // Back to the normal window size.
                let conf = window_conf(&self.rt.game, &self.settings);
                request_new_screen_size(conf.window_width as f32, conf.window_height as f32);
            }
        }
        self.fullscreen = on;
    }

    fn draw(&mut self) {
        let g_border = self.rt.game.header.border_color;
        clear_background(opaque(g_border));
        let (screen_origin, screen_scale) = self.viewport();
        self.textures.display_scale = screen_scale;
        // Replacements decoded since the last frame, before anything is drawn (creating a
        // texture after drawing waits for the GPU to finish the frame).
        self.textures.take_decoded();
        let (_, present_size) = self.present();
        let view = self.view_size();
        let scene = self.rt.draw_items();
        // Debug: KLIKCORE_DUMP_SCENE=1 lists what screenshots draw (name, place, image, ink);
        // =all includes hidden objects. Also prints the camera position.
        if let Some(mode) = std::env::var_os("KLIKCORE_DUMP_SCENE").filter(|_| self.test_run) {
            let all = mode == "all";
            eprintln!("scene: camera at {:.0},{:.0}", self.rt.scroll.0, self.rt.scroll.1);
            for i in scene.iter().filter(|i| all || i.visible) {
                let what = match &i.visual {
                    Visual::Image { handle } => format!("image {handle}"),
                    v => format!("{:?}", std::mem::discriminant(v)),
                };
                eprintln!("scene: layer {} at {:.0},{:.0} {} ink {} tint {:?}{} \"{}\"", i.layer, i.x, i.y, what, i.ink_effect, i.tint, if i.visible { "" } else { " hidden" }, i.label);
            }
        }
        // Distortion effects and custom Fusion 2.5+ shaders need an off-screen target at
        // native resolution so background-reading shaders and layer/frame shaders work.
        let has_effect = scene
            .iter()
            .any(|i| matches!(i.visual, Visual::Effect { .. }) && (i.visible || self.show_hidden));
        let has_custom_shaders = scene
            .iter()
            .any(|i| i.shader.is_some() && (i.visible || self.show_hidden))
            || self.rt.frame().effect.is_some()
            || self.rt.frame().layers.iter().any(|l| l.effect.is_some());
        let scaled = (present_size - view).abs().max_element() > 0.5;
        let stretched = self.settings.scaling == settings::Scaling::Stretch;
        let use_offscreen = !self.fit
            && (has_effect || has_custom_shaders || stretched || (scaled && self.settings.filter != settings::Filter::Sharp));
        // With a high-resolution pack the off-screen image is window-sized (one scale for
        // both axes; stretching is left to the final blit), so the pack's detail survives.
        let hi_res = use_offscreen && self.pack_scale > 1.01 && screen_scale > 1.0;
        let off_scale = if hi_res { (present_size / view).min_element().min(4096.0 / view.max_element()) } else { 1.0 };
        if use_offscreen {
            let want = ((view.x * off_scale).round().max(1.0) as u32, (view.y * off_scale).round().max(1.0) as u32);
            if self.offscreen.as_ref().is_none_or(|o| o.size != want) {
                self.offscreen = Some(Offscreen::new(want.0, want.1));
            }
            let off = self.offscreen.as_ref().expect("created");
            set_camera(&off.camera(&off.main));
            clear_background(opaque(g_border));
        }
        let (origin, scale) = if use_offscreen {
            (Vec2::ZERO, off_scale)
        } else {
            (screen_origin, screen_scale)
        };
        let scroll = self.current_scroll();
        let frame = self.rt.frame();
        let (fw, fh) = (frame.width as f32, frame.height as f32);

        // Frame background, clipped to both the frame and the view.
        let base = Xform {
            origin,
            scroll,
            scale,
        };
        let tl = base.pt(0.0, 0.0).max(origin);
        let br = base.pt(fw, fh).min(origin + view * scale);
        if br.x > tl.x && br.y > tl.y {
            draw_rectangle(
                tl.x,
                tl.y,
                br.x - tl.x,
                br.y - tl.y,
                opaque(self.rt.background_color),
            );
        }

        let layer_count = frame.layers.len().max(1);
        let layer_info: Vec<(bool, Vec2)> = (0..layer_count)
            .map(|i| match frame.layers.get(i) {
                Some(l) => {
                    let (cx, cy) = l.scroll_coefficients();
                    let shown = self.rt.layer_fx(i).visible.unwrap_or(l.visible_at_start());
                    (shown, vec2(cx, cy))
                }
                None => (true, Vec2::ONE),
            })
            .collect();

        let mut cursor = 0usize;
        for li in 0..layer_count {
            let start = cursor;
            while cursor < scene.len() && scene[cursor].layer.min(layer_count - 1) == li {
                cursor += 1;
            }
            let slice = &scene[start..cursor];
            let (layer_visible, layer_coef) = layer_info[li];
            if self.layer_off.get(li).copied().unwrap_or(false)
                || (!layer_visible && !self.show_hidden)
            {
                continue;
            }
            let layer_shader = self.rt.layer_shader(li);
            let layer_ink = self.rt.layer_ink_effect(li);
            let use_layer_rt = use_offscreen
                && (layer_shader.is_some() || (layer_ink != 0 && layer_ink != 13))
                && slice.iter().any(|it| it.visible || self.show_hidden);

            let mut fx = self.rt.layer_fx(li);
            for c in 0..3 {
                fx.rgb[c] = (fx.rgb[c] as u16 * self.rt.frame_tint[c] as u16 / 255) as u8;
            }

            if use_layer_rt {
                let off = self.offscreen.as_ref().expect("created");
                set_camera(&off.camera(&off.layer_rt));
                clear_background(Color::new(0.0, 0.0, 0.0, 0.0));
            }

            for item in slice {
                let coef = if self.running {
                    Vec2::ONE
                } else if item.fixed {
                    Vec2::ZERO
                } else {
                    layer_coef
                };
                let xf = Xform {
                    origin,
                    scroll: scroll * coef - vec2(fx.offset[0], fx.offset[1]),
                    scale,
                };
                let shown = item.visible || self.show_hidden;
                if shown {
                    if !use_layer_rt && (fx.alpha != 255 || fx.rgb != [255; 3]) {
                        let mut tinted = item.clone();
                        for c in 0..3 {
                            tinted.tint[c] = (tinted.tint[c] as u16 * fx.rgb[c] as u16 / 255) as u8;
                        }
                        tinted.tint[3] = (tinted.tint[3] as u16 * fx.alpha as u16 / 255) as u8;
                        self.draw_item(&tinted, xf, view, use_layer_rt);
                    } else {
                        self.draw_item(item, xf, view, use_layer_rt);
                    }
                }
                if self.debug_boxes {
                    self.draw_debug_box(item, xf);
                }
            }

            if use_layer_rt {
                let off = self.offscreen.as_ref().expect("created");
                let (tw, th) = (off.size.0 as f32, off.size.1 as f32);
                set_camera(&off.camera(&off.main));
                let layer_tint = rgba([fx.rgb[0], fx.rgb[1], fx.rgb[2], fx.alpha]);
                let bound = if let Some(sh) = &layer_shader {
                    self.custom_shaders.bind(sh, None, off.size, None)
                } else if let Some(m) = self.inks.for_effect(layer_ink) {
                    gl_use_material(m);
                    true
                } else {
                    false
                };
                let params = DrawTextureParams {
                    dest_size: Some(vec2(tw, th)),
                    flip_y: OFFSCREEN_FLIP_Y,
                    ..Default::default()
                };
                draw_texture_ex(&off.layer_rt.texture, 0.0, 0.0, layer_tint, params);
                if bound {
                    gl_use_default_material();
                }
            }
        }

        if use_offscreen {
            set_default_camera();
            let off = self.offscreen.as_ref().expect("created");
            let frame_sh = self.rt.frame_shader();
            if let Some(sh) = frame_sh.as_ref().filter(|s| s.name.eq_ignore_ascii_case("crt.fx")) {
                if self.custom_shaders.bind_crt(sh, off.size) {
                    off.main.texture.set_filter(FilterMode::Nearest);
                    let params = DrawTextureParams {
                        dest_size: Some(present_size),
                        flip_y: OFFSCREEN_FLIP_Y,
                        ..Default::default()
                    };
                    draw_texture_ex(&off.main.texture, screen_origin.x, screen_origin.y, WHITE, params);
                    gl_use_default_material();
                } else {
                    let filter = if hi_res { settings::Filter::Smooth } else { self.settings.filter };
                    off.present(&off.main, screen_origin, present_size, filter);
                }
            } else {
                // Already at window resolution: a plain smooth blit (the upscaling filters are
                // for enlarging the game's own resolution).
                let filter = if hi_res { settings::Filter::Smooth } else { self.settings.filter };
                off.present(&off.main, screen_origin, present_size, filter);
            }
        }
        let (origin, scale) = (screen_origin, screen_scale);

        // Frame transition.
        if let Some(t) = &self.rt.transition {
            draw_transition(t, origin, present_size);
        }

        // Letterbox bars hide anything drawn outside the game view.
        let sw = screen_width();
        let sh = screen_height();
        let border = opaque(g_border);
        let end = origin + present_size;
        draw_rectangle(0.0, 0.0, sw, origin.y, border);
        draw_rectangle(0.0, end.y, sw, sh - end.y, border);
        draw_rectangle(0.0, 0.0, origin.x, sh, border);
        draw_rectangle(end.x, 0.0, sw - end.x, sh, border);

        // Custom mouse pointer (Cursor extension).
        if self.running {
            if let Some(h) = self.rt.cursor_image() {
                if let (Some(sp), Some(e)) = (self.textures.get(&self.rt.game, h), self.rt.game.images.get(h)) {
                    let m = self.touch.pointer().unwrap_or_else(|| Vec2::from(mouse_position()));
                    let hot = vec2(e.hotspot.0 as f32, e.hotspot.1 as f32) * scale;
                    let params = DrawTextureParams {
                        dest_size: Some(vec2(e.width as f32, e.height as f32) * scale),
                        source: Some(sp.src),
                        ..Default::default()
                    };
                    draw_texture_ex(&sp.tex, m.x - hot.x, m.y - hot.y, WHITE, params);
                }
            }
        }

        if self.notice.as_ref().is_some_and(|n| get_time() >= n.1) {
            self.notice = None;
        }
        if let Some((msg, _)) = &self.notice {
            let w = measure_text(msg, None, 20, 1.0).width;
            draw_rectangle(8.0, screen_height() - 36.0, w + 16.0, 28.0, Color::new(0.5, 0.0, 0.0, 0.85));
            draw_text(msg, 16.0, screen_height() - 16.0, 20.0, WHITE);
        }
        if let Some(c) = self.pad.cursor {
            let (o, size) = self.present();
            self.pad.draw_cursor(o + c * (size / self.view_size()));
        }
        self.touch.draw(self.hud_font.as_ref());
        if self.settings.pad_legend {
            self.pad.draw_legend(self.hud_font.as_ref());
        }
        self.draw_hud();
        self.textures.end_frame();
    }

    fn item_bounds(&self, item: &SceneItem) -> Rect {
        match &item.visual {
            Visual::Widget(w) => Rect::new(item.x, item.y, w.w, w.h),
            Visual::Image { handle } => match self.rt.game.images.get(self.rt.recolor_source(*handle).map_or(*handle, |(src, _)| src)) {
                Some(e) => {
                    let (sx, sy) = (item.scale.0.abs(), item.scale.1.abs());
                    Rect::new(
                        item.x - e.hotspot.0 as f32 * sx,
                        item.y - e.hotspot.1 as f32 * sy,
                        e.width as f32 * sx,
                        e.height as f32 * sy,
                    )
                }
                None => Rect::new(item.x, item.y, 16.0, 16.0),
            },
            Visual::Shape { w, h, .. }
            | Visual::Placeholder { w, h }
            | Visual::Text { w, h, .. }
            | Visual::Blit { w, h, .. }
            | Visual::Effect { w, h, .. } => Rect::new(item.x, item.y, *w, *h),
            Visual::Glyphs { handles } => {
                let (mut tw, mut th) = (0.0f32, 0.0f32);
                for e in handles.iter().filter_map(|h| self.rt.game.images.get(*h)) {
                    tw += e.width as f32;
                    th = th.max(e.height as f32);
                }
                Rect::new(item.x - tw, item.y - th, tw, th)
            }
        }
    }

    fn draw_item(&mut self, item: &SceneItem, xf: Xform, view: Vec2, active_layer_rt: bool) {
        let b = self.item_bounds(item);
        // Cull against the visible part of the world for this layer.
        let visible_world = Rect::new(xf.scroll.x, xf.scroll.y, view.x, view.y);
        if !visible_world.overlaps(&b) {
            return;
        }
        DRAWN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = xf.pt(b.x, b.y);
        let size = vec2(b.w, b.h) * xf.scale;
        match &item.visual {
            Visual::Image { handle } => {
                let sprite = match self.rt.recolor_source(*handle) {
                    Some((src, swaps)) => self.textures.get_recolored(&self.rt.game, *handle, src, &swaps),
                    None => self.textures.get(&self.rt.game, *handle),
                };
                if let Some(sp) = sprite {
                    let (sx, sy) = item.scale;
                    let params = DrawTextureParams {
                        dest_size: Some(size),
                        source: Some(sp.src),
                        flip_x: sx < 0.0,
                        flip_y: sy < 0.0,
                        rotation: -item.angle.to_radians(),
                        pivot: Some(xf.pt(item.x, item.y)),
                        ..Default::default()
                    };
                    use crate::runtime::instance::{INK_FX_FLAG, INK_FX_FLIPX, INK_FX_GLITCH};
                    let t = self.rt.tick;
                    match item.ink_effect {
                        INK_FX_FLIPX => {
                            let params = DrawTextureParams { flip_x: !params.flip_x, ..params };
                            draw_texture_ex(&sp.tex, p.x, p.y, rgba(item.tint), params);
                            return;
                        }
                        INK_FX_GLITCH => {
                            draw_glitch(&sp, p, size, item.tint, t, xf.scale);
                            return;
                        }
                        INK_FX_FLAG => {
                            draw_flag(&sp, p, size, item.tint, t, xf.scale);
                            return;
                        }
                        _ => {}
                    }
                    if let Some(sh) = &item.shader {
                        if shaders::needs_bkd_snapshot(sh) {
                            if let Some(off) = &self.offscreen {
                                let (tw, th) = (off.size.0 as f32, off.size.1 as f32);
                                let target = if active_layer_rt { &off.layer_rt } else { &off.main };
                                set_camera(&off.camera(&off.snapshot));
                                off.blit(target, 0.0, 0.0, vec2(tw, th));
                                set_camera(&off.camera(target));
                                let bound = self.custom_shaders.bind(
                                    sh,
                                    Some(&off.snapshot.texture),
                                    off.size,
                                    Some(Rect::new(p.x, p.y, size.x, size.y)),
                                );
                                draw_texture_ex(&sp.tex, p.x, p.y, rgba(item.tint), params);
                                if bound {
                                    gl_use_default_material();
                                }
                                return;
                            }
                        } else {
                            let fb = self
                                .offscreen
                                .as_ref()
                                .map_or((view.x as u32, view.y as u32), |o| o.size);
                            let bound = self.custom_shaders.bind(sh, None, fb, None);
                            draw_texture_ex(&sp.tex, p.x, p.y, rgba(item.tint), params);
                            if bound {
                                gl_use_default_material();
                            }
                            return;
                        }
                    }
                    let material = self.inks.for_effect(item.ink_effect);
                    if let Some(m) = material {
                        gl_use_material(m);
                    }
                    draw_texture_ex(&sp.tex, p.x, p.y, rgba(item.tint), params);
                    if material.is_some() {
                        gl_use_default_material();
                    }
                }
            }
            Visual::Shape { shape, .. } => {
                let border = shape.border_size as f32 * xf.scale;
                let bcol = opaque(shape.border_color);
                match shape.kind {
                    ShapeKind::Line => {
                        let (mut a, mut c) = (p, p + size);
                        if shape.line_flags & 1 != 0 {
                            std::mem::swap(&mut a.x, &mut c.x);
                        }
                        if shape.line_flags & 2 != 0 {
                            std::mem::swap(&mut a.y, &mut c.y);
                        }
                        draw_line(a.x, a.y, c.x, c.y, border.max(1.0), bcol);
                    }
                    ShapeKind::Ellipse => {
                        let c = p + size * 0.5;
                        match shape.fill {
                            Fill::Solid(col) => {
                                draw_ellipse(c.x, c.y, size.x / 2.0, size.y / 2.0, 0.0, opaque(col))
                            }
                            Fill::Gradient { from, .. } => draw_ellipse(
                                c.x,
                                c.y,
                                size.x / 2.0,
                                size.y / 2.0,
                                0.0,
                                opaque(from),
                            ),
                            _ => {}
                        }
                        if shape.border_size > 0 {
                            draw_ellipse_lines(
                                c.x,
                                c.y,
                                size.x / 2.0,
                                size.y / 2.0,
                                0.0,
                                border,
                                bcol,
                            );
                        }
                    }
                    _ => {
                        match shape.fill {
                            Fill::Solid(col) => {
                                draw_rectangle(p.x, p.y, size.x, size.y, opaque(col))
                            }
                            Fill::Gradient { from, to, vertical } => {
                                draw_gradient(p, size, from, to, vertical)
                            }
                            Fill::Motif(img) => {
                                self.draw_tiled(img as u32, p, size, xf.scale, rgba(item.tint))
                            }
                            Fill::None => {}
                        }
                        if shape.border_size > 0 {
                            draw_rectangle_lines(p.x, p.y, size.x, size.y, border * 2.0, bcol);
                        }
                    }
                }
            }
            Visual::Text {
                text,
                font,
                color,
                flags,
                size: size_override,
                face,
                style,
                ..
            } => {
                let (f, px) = self.fonts.get(&self.rt.game, *font);
                let f = if style.iter().any(Option::is_some) {
                    self.fonts.styled(&self.rt.game, *font, face.as_deref(), style[0], style[1]).or(f)
                } else {
                    face.as_deref().and_then(|n| self.fonts.installed(n)).or(f)
                };
                // Japanese / Chinese / Korean text in a font without those characters
                // (keep an embedded font such as Silver.ttf which carries its own CJK glyphs).
                let is_embedded = face.as_deref().is_some_and(text::has_embedded);
                let f = if text::has_cjk(text) && !is_embedded { self.fonts.cjk().or(f) } else { f };
                let px = size_override.unwrap_or(px);
                let mut c = rgba(*color);
                c.a = item.tint[3] as f32 / 255.0;
                text::draw_text_box(
                    text,
                    f.as_ref(),
                    px * xf.scale,
                    c,
                    *flags,
                    p.x,
                    p.y,
                    size.x,
                    size.y,
                );
            }
            Visual::Blit { image, cell_w, cell_h, cells, .. } => {
                let Some(sp) = self.textures.get(&self.rt.game, *image) else {
                    return;
                };
                let tint = Color::new(1.0, 1.0, 1.0, item.tint[3] as f32 / 255.0);
                let size = vec2(*cell_w, *cell_h) * xf.scale;
                for [sx, sy, dx, dy] in cells {
                    let params = DrawTextureParams { dest_size: Some(size), source: Some(sp.sub(*sx, *sy, *cell_w, *cell_h)), ..Default::default() };
                    draw_texture_ex(&sp.tex, p.x + dx * xf.scale, p.y + dy * xf.scale, tint, params);
                }
            }
            Visual::Glyphs { handles } => {
                // Laid out right-to-left from the bottom-right corner.
                let mut right = p.x + size.x;
                let bottom = p.y + size.y;
                for h in handles.iter().rev() {
                    let Some(sp) = self.textures.get(&self.rt.game, *h) else {
                        continue;
                    };
                    let s = self
                        .rt
                        .game
                        .images
                        .get(*h)
                        .map_or(sp.size(), |e| vec2(e.width as f32, e.height as f32))
                        * xf.scale;
                    right -= s.x;
                    let params = DrawTextureParams {
                        dest_size: Some(s),
                        source: Some(sp.src),
                        ..Default::default()
                    };
                    draw_texture_ex(&sp.tex, right, bottom - s.y, rgba(item.tint), params);
                }
            }
            Visual::Effect { params, .. } => {
                static NO_EFFECTS: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
                if *NO_EFFECTS.get_or_init(|| std::env::var_os("KLIKCORE_NO_EFFECTS").is_some()) {
                    return;
                }
                let Some(off) = &self.offscreen else { return };
                let Some(material) = &off.material else {
                    return;
                };
                // Snapshot what has been drawn so far, then redraw this region distorted.
                let (tw, th) = (off.size.0 as f32, off.size.1 as f32);
                let target = if active_layer_rt { &off.layer_rt } else { &off.main };
                set_camera(&off.camera(&off.snapshot));
                off.blit(target, 0.0, 0.0, vec2(tw, th));
                set_camera(&off.camera(target));
                let src = Rect::new(p.x, p.y, size.x, size.y);
                let flip = OFFSCREEN_FLIP_Y;
                let (v0, v1) = if flip {
                    (1.0 - (p.y + size.y) / th, 1.0 - p.y / th)
                } else {
                    (p.y / th, (p.y + size.y) / th)
                };
                material.set_uniform("src", vec4(p.x / tw, v0, (p.x + size.x) / tw, v1));
                material.set_uniform(
                    "params",
                    vec4(
                        params.effect as f32 + if params.reversed { 0.25 } else { 0.0 },
                        params.vertical as u8 as f32,
                        params.zoom,
                        params.waves,
                    ),
                );
                gl_use_material(material);
                let region = DrawTextureParams {
                    dest_size: Some(size),
                    source: Some(src),
                    flip_y: flip,
                    ..Default::default()
                };
                draw_texture_ex(&off.snapshot.texture, p.x, p.y, WHITE, region);
                gl_use_default_material();
            }
            Visual::Widget(w) => {
                let font = self.fonts.by_face(&w.font_face, w.bold);
                draw_widget(w, font.as_ref(), p, xf.scale);
            }
            Visual::Placeholder { .. } => {}
        }
    }

    fn draw_tiled(&mut self, handle: u32, p: Vec2, size: Vec2, scale: f32, tint: Color) {
        let Some(sp) = self.textures.get(&self.rt.game, handle) else {
            return;
        };
        // Game-pixel size of the tile (a replacement image may have more pixels).
        let orig = self
            .rt
            .game
            .images
            .get(handle)
            .map_or(sp.size(), |e| vec2(e.width as f32, e.height as f32));
        let k = sp.size() / orig.max(Vec2::ONE);
        let tile = orig * scale;
        if tile.x < 0.5 || tile.y < 0.5 {
            return;
        }
        let mut y = 0.0;
        while y < size.y {
            let th = tile.y.min(size.y - y);
            let mut x = 0.0;
            while x < size.x {
                let tw = tile.x.min(size.x - x);
                let src = sp.sub(0.0, 0.0, tw / scale * k.x, th / scale * k.y);
                let params = DrawTextureParams {
                    dest_size: Some(vec2(tw, th)),
                    source: Some(src),
                    ..Default::default()
                };
                draw_texture_ex(&sp.tex, p.x + x, p.y + y, tint, params);
                x += tile.x;
            }
            y += tile.y;
        }
    }

    fn draw_debug_box(&self, item: &SceneItem, xf: Xform) {
        let b = self.item_bounds(item);
        let p = xf.pt(b.x, b.y);
        let col = match (&item.visual, item.visible) {
            (Visual::Placeholder { .. }, _) => ORANGE,
            (_, false) => GRAY,
            (_, true) if item.background => SKYBLUE,
            _ => LIME,
        };
        draw_rectangle_lines(p.x, p.y, b.w * xf.scale, b.h * xf.scale, 1.0, col);
        draw_text(&item.label, p.x + 2.0, p.y + 12.0, 14.0, col);
    }
}

/// Draw a transition as coverage of the view with its colour. Wipe effects cover the
/// screen geometrically; anything we don't model is drawn as a fade.
fn draw_transition(t: &crate::runtime::TransitionState, origin: Vec2, size: Vec2) {
    let k = t.coverage();
    let c = opaque(t.color);
    let (x, y, w, h) = (origin.x, origin.y, size.x, size.y);
    match t.effect.as_str() {
        // Two doors closing from the left and right edges.
        "DOOR" => {
            let half = w / 2.0 * k;
            draw_rectangle(x, y, half, h, c);
            draw_rectangle(x + w - half, y, half, h, c);
        }
        // Horizontal bands growing until they meet.
        "BAND" => {
            const BANDS: usize = 8;
            let bh = h / BANDS as f32;
            for i in 0..BANDS {
                draw_rectangle(x, y + bh * i as f32, w, bh * k, c);
            }
        }
        // A rectangle growing out of the centre.
        "SQUA" | "ZOOM" | "OPEN" => {
            let (cw, ch) = (w * k, h * k);
            draw_rectangle(x + (w - cw) / 2.0, y + (h - ch) / 2.0, cw, ch, c);
        }
        // Covering from the left.
        "SCRL" | "SCRO" | "PUSH" => draw_rectangle(x, y, w * k, h, c),
        _ => {
            let mut c = c;
            c.a = k;
            draw_rectangle(x, y, w, h, c);
        }
    }
}

fn draw_gradient(p: Vec2, size: Vec2, from: [u8; 4], to: [u8; 4], vertical: bool) {
    let (a, b) = (opaque(from), opaque(to));
    let (c_tl, c_tr, c_br, c_bl) = if vertical { (a, a, b, b) } else { (a, b, b, a) };
    let v = |x: f32, y: f32, c: Color| Vertex::new(x, y, 0.0, 0.0, 0.0, c);
    let mesh = Mesh {
        vertices: vec![
            v(p.x, p.y, c_tl),
            v(p.x + size.x, p.y, c_tr),
            v(p.x + size.x, p.y + size.y, c_br),
            v(p.x, p.y + size.y, c_bl),
        ],
        indices: vec![0, 1, 2, 0, 2, 3],
        texture: None,
    };
    draw_mesh(&mesh);
}

/// Run the game (or take a screenshot). Call from inside a Macroquad window.
/// Make sure only one copy of a game runs at a time: takes a lock for `game_path` that
/// is held until the process exits. Returns false when another copy already holds it.
pub fn claim_single_instance(game_path: &std::path::Path) -> bool {
    let canon = std::fs::canonicalize(game_path).unwrap_or_else(|_| game_path.to_path_buf());
    let key = canon.to_string_lossy();
    let key = if cfg!(windows) { key.to_lowercase() } else { key.into_owned() };
    let mut crc = flate2::Crc::new();
    crc.update(key.as_bytes());
    let dir = crate::runtime::files::data_root().join("running");
    let _ = std::fs::create_dir_all(&dir);
    let Ok(file) = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join(format!("{:08x}.lock", crc.sum())))
    else {
        return true; // can't tell; don't stop the game over it
    };
    match file.try_lock() {
        Ok(()) => {
            // Released by the OS when the process ends.
            std::mem::forget(file);
            true
        }
        Err(std::fs::TryLockError::WouldBlock) => false,
        Err(_) => true,
    }
}

/// Android: a game another game asked to start (see `launch_program`).
#[cfg(target_os = "android")]
static NEXT_GAME: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Android: take the game a finished game asked to start, if any.
#[cfg(target_os = "android")]
pub fn take_next_game() -> Option<PathBuf> {
    NEXT_GAME.lock().unwrap_or_else(|e| e.into_inner()).take()
}

/// Items drawn (after culling), for KLIKCORE_PROFILE.
static DRAWN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Per-part frame timing for KLIKCORE_PROFILE.
#[derive(Default)]
struct FrameProfile {
    sum: [std::time::Duration; 4],
    frames: u32,
    since: Option<std::time::Instant>,
    /// The slowest frame and the number over 25 ms (hitches) since the last report.
    worst: std::time::Duration,
    worst_parts: [std::time::Duration; 4],
    slow: u32,
}

impl FrameProfile {
    /// Returns true when it printed a report.
    fn add(&mut self, parts: [std::time::Duration; 4]) -> bool {
        let since = *self.since.get_or_insert_with(std::time::Instant::now);
        for (s, p) in self.sum.iter_mut().zip(parts) {
            *s += p;
        }
        let total: std::time::Duration = parts.iter().sum();
        if total > self.worst {
            self.worst = total;
            self.worst_parts = parts;
        }
        if total.as_millis() >= 25 {
            self.slow += 1;
        }
        self.frames += 1;
        if since.elapsed().as_secs_f32() >= 3.0 {
            let ms = |d: std::time::Duration| d.as_secs_f64() * 1000.0 / self.frames as f64;
            eprintln!(
                "profile: {:.0} fps, {} items drawn | logic {:.2} ms, audio {:.2} ms, draw {:.2} ms, present {:.2} ms",
                self.frames as f32 / since.elapsed().as_secs_f32(),
                DRAWN.swap(0, std::sync::atomic::Ordering::Relaxed) / self.frames.max(1) as usize,
                ms(self.sum[0]),
                ms(self.sum[1]),
                ms(self.sum[2]),
                ms(self.sum[3])
            );
            let p = self.worst_parts.map(|d| d.as_secs_f64() * 1000.0);
            eprintln!(
                "profile: worst frame {:.1} ms (logic {:.1}, audio {:.1}, draw {:.1}, present {:.1}), {} frames over 25 ms",
                self.worst.as_secs_f64() * 1000.0,
                p[0],
                p[1],
                p[2],
                p[3],
                self.slow
            );
            self.worst = std::time::Duration::ZERO;
            self.slow = 0;
            *self = Self { since: Some(std::time::Instant::now()), ..Default::default() };
            return true;
        }
        false
    }
}

pub async fn run(game: GameData, opts: ViewerOptions) {
    if game.frames.is_empty() {
        eprintln!("game has no frames to display");
        return;
    }
    let mut rt = Runtime::with_save_root(game, opts.start_frame, opts.save_dir.clone());
    // Screenshot / scripted runs are tests: start from no saves, not the player's real ones.
    rt.files.isolated = opts.screenshot.is_some();
    let save_root = rt.files.save_root.clone();
    let controls = touch::GameControls::analyse(&rt.game);
    let touch = touch::TouchControls::new(&rt.game, &controls, &opts.settings);
    let mut v = Viewer {
        last_window_mouse: None,
        shown_frame: rt.frame_log.len(),
        rt,
        textures: Textures::default(),
        inks: InkMaterials::new(),
        custom_shaders: shaders::CustomShaders::new(),
        fonts: text::Fonts::default(),
        audio: audio_out::AudioOut::new(!opts.mute && opts.screenshot.is_none()),
        offscreen: None,
        pack_scale: 1.0,
        scroll: Vec2::ZERO,
        fit: opts.fit,
        show_hidden: opts.show_hidden,
        debug_boxes: false,
        // KLIKCORE_HUD=compact|full|inspect overrides (also for screenshots).
        hud: match std::env::var("KLIKCORE_HUD").as_deref() {
            Ok("compact") => hud::HudMode::Compact,
            Ok("full") | Ok("inspect") => hud::HudMode::Full,
            _ if opts.screenshot.is_none() && opts.settings.hud => hud::HudMode::Full,
            _ => hud::HudMode::Off,
        },
        inspector: std::env::var("KLIKCORE_HUD").as_deref() == Ok("inspect"),
        speed_index: hud::NORMAL_SPEED,
        stats: hud::HudStats::default(),
        hud_font: load_ttf_font_from_bytes(crate::launcher::FONT_REGULAR).ok(),
        screenshot_requested: false,
        test_run: opts.screenshot.is_some(),
        running: opts.run_events,
        tick_acc: 0.0,
        input: Input::default(),
        double_clicks: Default::default(),
        layer_off: Vec::new(),
        drag_from: None,
        settings: opts.settings.clone(),
        fullscreen: false,
        log: crate::log::Log::open(&save_root),
        logged_unimplemented: 0,
        notice: None,
        failed_ticks: 0,
        pad: gamepad::Gamepad::new(&opts.settings, &controls),
        touch,
        _presence: None,
        // KLIKCORE_PANELS=vars,events opens the debug panels at the start (also in screenshots).
        show_vars: std::env::var("KLIKCORE_PANELS").is_ok_and(|p| p.contains("vars")) || (opts.screenshot.is_none() && opts.settings.panels & 1 != 0),
        show_events: std::env::var("KLIKCORE_PANELS").is_ok_and(|p| p.contains("events")) || (opts.screenshot.is_none() && opts.settings.panels & 2 != 0),
        recorder: None,
        mods_full: Default::default(),
        mods_plain: Default::default(),
        ai_pack_on: false,
    };
    if v.rt.event_log.is_none() && opts.screenshot.is_none() {
        if let Some(keep) = crate::runtime::eventlog::Keep::from_choice(opts.settings.event_log) {
            v.rt.start_event_log(keep);
            if let Some(log) = v.rt.event_log.as_mut() {
                log.detailed |= opts.settings.event_log_detail;
            }
            let frame = v.rt.frame_index;
            v.rt.log_frame_start(frame);
        }
    }
    // Replacement packs for this game.
    let game_file = opts.game_path.clone().unwrap_or_else(|| v.rt.game.path.clone());
    let (full, plain) = if opts.settings.mods {
        (crate::mods::Mods::load(&game_file), crate::mods::Mods::load_without(&game_file, crate::launcher::upscale::PACK_NAME))
    } else {
        (crate::mods::Mods::default(), crate::mods::Mods::default())
    };
    v.mods_full = std::sync::Arc::new(full);
    v.mods_plain = std::sync::Arc::new(plain);
    v.ai_pack_on = opts.settings.ai_pack;
    let mods = if v.ai_pack_on { v.mods_full.clone() } else { v.mods_plain.clone() };
    v.audio.set_volume(opts.settings.volume);
    if !mods.is_empty() {
        v.log.line(&format!(
            "mods: {} images, {} sounds from {}",
            mods.images.len(),
            mods.sounds.len(),
            mods.packs.join(", ")
        ));
        eprintln!("Mods: {} images, {} sounds ({})", mods.images.len(), mods.sounds.len(), mods.packs.join(", "));
    }
    v.pack_scale = mods.image_scale(|h| v.rt.game.images.get(h).map(|e| (e.width as u32, e.height as u32)));
    if v.pack_scale > 1.01 {
        v.log.line(&format!("high-resolution pack (x{:.1}): drawing at window resolution", v.pack_scale));
        // Larger images need more room before textures are dropped and reloaded.
        v.textures.budget_scale = (v.pack_scale * v.pack_scale).ceil().min(4.0) as usize;
    }
    v.textures.mods = mods.clone();
    // KLIKCORE_SYNC_PACK=1 decodes replacement images on the spot (for comparison).
    v.textures.sync_decode = v.test_run || std::env::var_os("KLIKCORE_SYNC_PACK").is_some();
    v.audio.mods = mods;
    v.on_frame_changed();
    if opts.screenshot.is_none() {
        let g = &v.rt.game;
        let line = format!("started \"{}\" (runtime {:#x}, build {})", g.name, g.runtime_version, g.product_build);
        v.log.line(&line);
        // Discord: the game's title, and its icon when it's a Steam game (Discord needs a
        // public picture; other games show KlikCore's icon).
        let path = opts.game_path.clone().unwrap_or_else(|| g.path.clone());
        let title = if g.name.trim().is_empty() { path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default() } else { g.name.clone() };
        let image = crate::launcher::steam_shortcuts::steam_app_for(&path).and_then(|id| crate::launcher::steam_shortcuts::steam_icon_url(&id));
        let start = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let presence = crate::discord::start(crate::discord::Activity { details: title, start, image });
        let want = opts.fullscreen.or(v.settings.fullscreen).unwrap_or(g.header.fullscreen_at_start());
        v.set_fullscreen(want);
        v._presence = presence;
    }
    for &l in &opts.hidden_layers {
        if let Some(off) = v.layer_off.get_mut(l) {
            *off = true;
        }
    }

    if let (Some(dir), Some(script)) = (&opts.screenshot, &opts.script) {
        let _ = std::fs::create_dir_all(dir);
        let mut input = Input::default();
        for t in 0..=script.last_tick() {
            script.apply(t, &mut input, v.rt.scroll);
            v.rt.tick(&input);
            input.consume_edges();
            if v.rt.frame_log.len() != v.shown_frame {
                v.on_frame_changed();
            }
            for (_, name) in script.shots.iter().filter(|s| s.0 == t) {
                for _ in 0..2 {
                    v.draw();
                    next_frame().await;
                }
                v.draw();
                let path = dir.join(name);
                get_screen_data().export_png(&path.to_string_lossy());
                eprintln!("tick {t}: frame {} \"{}\" -> {}", v.rt.frame_index, v.rt.frame().name, path.display());
            }
            if v.rt.finished {
                eprintln!("tick {t}: game ended");
                break;
            }
        }
        return;
    }

    if let Some(path) = opts.screenshot {
        if opts.run_events {
            for _ in 0..opts.screenshot_ticks {
                v.rt.tick(&Input::default());
                if v.rt.frame_log.len() != v.shown_frame {
                    v.on_frame_changed();
                }
            }
        }
        // A couple of frames so the window has its final size before capturing.
        for _ in 0..3 {
            v.draw();
            next_frame().await;
        }
        v.draw();
        get_screen_data().export_png(&path.to_string_lossy());
        eprintln!(
            "Saved screenshot of frame {} (tick {}) to {}",
            v.rt.frame_index,
            v.rt.tick,
            path.display()
        );
        return;
    }

    // Closing the window ends the loop (instead of exiting at once) so the session is logged.
    prevent_quit();
    let started = chrono::Local::now();
    let clock = std::time::Instant::now();
    // Benchmarking: KLIKCORE_WALK_FRAMES=<ms> shows every frame for that long, then exits.
    let walk = std::env::var("KLIKCORE_WALK_FRAMES").ok().and_then(|v| v.parse::<f64>().ok());
    let mut walk_next = get_time();
    let mut walk_frame = 0usize;
    // KLIKCORE_PROFILE: average time per frame in each part of the loop, every few seconds.
    let mut frame_profile = std::env::var_os("KLIKCORE_PROFILE").map(|_| FrameProfile::default());
    // Android: Back is Escape for the game; pressed twice within a second it quits to the launcher.
    #[cfg(target_os = "android")]
    let mut last_back = f64::NEG_INFINITY;
    loop {
        #[cfg(target_os = "android")]
        if is_key_pressed(KeyCode::Back) {
            if get_time() - last_back < 1.0 {
                break;
            }
            last_back = get_time();
        }
        if let Some(ms) = walk {
            if get_time() >= walk_next {
                if walk_frame >= v.rt.game.frames.len() {
                    break;
                }
                eprintln!("walk: frame {walk_frame}, textures {} MB", v.textures.bytes >> 20);
                v.load_frame(walk_frame);
                walk_frame += 1;
                walk_next = get_time() + ms / 1000.0;
            }
        }
        let ctrl = is_key_down(KeyCode::LeftControl) || is_key_down(KeyCode::RightControl);
        if (ctrl && is_key_pressed(KeyCode::Q)) || is_quit_requested() {
            break;
        }
        // The game's own "end application" closes the window, as in the original runtime.
        if v.rt.finished && v.running {
            break;
        }
        let t0 = std::time::Instant::now();
        v.handle_debug_keys();
        v.gather_input();
        v.advance();
        if let Some(on) = v.rt.fullscreen_request.take() {
            v.set_fullscreen(on);
        }
        let t1 = std::time::Instant::now();
        v.audio.process(&mut v.rt).await;
        let game_cursor = v.rt.cursor_object.is_some() || v.rt.has_mouse_cursor_object();
        show_mouse((v.rt.cursor_visible && !game_cursor) || !v.running);
        let t2 = std::time::Instant::now();
        v.draw();
        let t3 = std::time::Instant::now();
        v.stats.record(get_frame_time() * 1000.0, (t1 - t0).as_secs_f32() * 1000.0, (t3 - t2).as_secs_f32() * 1000.0);
        if v.screenshot_requested {
            v.screenshot_requested = false;
            v.save_screenshot();
        }
        next_frame().await;
        if let Some(p) = &mut frame_profile {
            if p.add([t1 - t0, t2 - t1, t3 - t2, t3.elapsed()]) {
                if let Some(ev) = &v.rt.profile {
                    let mut ev = ev.borrow_mut();
                    let mut top: Vec<_> = ev.iter().map(|(k, d)| (*k, *d)).collect();
                    top.sort_by_key(|e| std::cmp::Reverse(e.1 .0));
                    for ((f, g), (d, n)) in top.into_iter().take(5) {
                        eprintln!("  frame {f} event #{g}: {d:.2?} / {n} runs");
                    }
                    ev.clear();
                }
            }
        }
    }
    let secs = clock.elapsed().as_secs();
    let path = opts.game_path.clone().unwrap_or_else(|| v.rt.game.path.clone());
    let title = if v.rt.game.name.trim().is_empty() {
        path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    } else {
        v.rt.game.name.trim().to_string()
    };
    if walk.is_none() {
        crate::launcher::playlog::record(&path, &title, started, secs);
    }
    v.log.line(&format!("session ended after {}", crate::launcher::playlog::duration(secs)));
    if let Some(Ok(p)) = v.rt.save_event_log() {
        v.log.line(&format!("event log saved to {}", p.display()));
    }
}

/// Draw an edit box / list / button / combo box at screen position `p`.
fn draw_widget(w: &crate::runtime::widgets::Widget, font: Option<&Font>, p: Vec2, scale: f32) {
    use crate::runtime::widgets::WidgetKind;
    let (ww, wh) = (w.w * scale, w.h * scale);
    let px = w.font_px * scale;
    let size = px.round().clamp(4.0, 200.0) as u16;
    let fg = rgba(w.fg);
    let fg = if w.enabled { fg } else { Color::new(0.5, 0.5, 0.5, 1.0) };
    let text_at = |s: &str, x: f32, y: f32, c: Color| {
        let params = TextParams { font, font_size: size, font_scale: 1.0, color: c, ..Default::default() };
        draw_text_ex(s, x, y, params);
    };
    let inset = 3.0 * scale;
    let ascent = px * 0.85;
    match w.kind {
        WidgetKind::Button => {
            draw_rectangle(p.x, p.y, ww, wh, rgba(w.bg));
            draw_rectangle_lines(p.x, p.y, ww, wh, 1.0, Color::new(0.4, 0.4, 0.4, 1.0));
            let label = w.text.replace('&', "");
            let tw = measure_text(&label, font, size, 1.0).width;
            text_at(&label, p.x + (ww - tw) / 2.0, p.y + (wh - px) / 2.0 + ascent, fg);
        }
        WidgetKind::Edit => {
            draw_rectangle(p.x, p.y, ww, wh, rgba(w.bg));
            draw_rectangle_lines(p.x, p.y, ww, wh, 1.0, Color::new(0.45, 0.45, 0.45, 1.0));
            let lh = px * 1.15;
            let max_lines = ((wh - inset) / lh).floor().max(1.0) as usize;
            let all: Vec<&str> = w.text.split(['\n']).map(|l| l.trim_end_matches('\r')).collect();
            let first = all.len().saturating_sub(max_lines);
            let mut caret = (p.x + inset, p.y + inset);
            for (i, line) in all[first..].iter().enumerate() {
                let y = p.y + inset + lh * i as f32;
                text_at(line, p.x + inset, y + ascent, fg);
                caret = (p.x + inset + measure_text(line, font, size, 1.0).width, y);
            }
            // Blinking caret in the focused box.
            if w.focused && (get_time() * 2.0) as i64 % 2 == 0 {
                draw_line(caret.0 + 1.0, caret.1, caret.0 + 1.0, caret.1 + px, 1.0, fg);
            }
        }
        WidgetKind::List | WidgetKind::Combo => {
            draw_rectangle(p.x, p.y, ww, wh, rgba(w.bg));
            draw_rectangle_lines(p.x, p.y, ww, wh, 1.0, Color::new(0.45, 0.45, 0.45, 1.0));
            let lh = w.line_height() * scale;
            let mut y = p.y + 1.0;
            if w.kind == WidgetKind::Combo {
                text_at(&w.text, p.x + inset, y + ascent, fg);
                y += lh;
            }
            for (k, line) in w.lines.iter().enumerate().skip(w.top) {
                if y + lh > p.y + wh + 0.5 {
                    break;
                }
                if k + 1 == w.current {
                    draw_rectangle(p.x + 1.0, y, ww - 2.0, lh, Color::new(0.2, 0.4, 0.8, 1.0));
                    text_at(line, p.x + inset, y + ascent, WHITE);
                } else {
                    text_at(line, p.x + inset, y + ascent, fg);
                }
                y += lh;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::auto_window_scale;

    #[test]
    fn auto_window_fits_the_desktop() {
        let hd = Some((1920.0, 1040.0));
        // A 640x480 game on a 1080p desktop grows to just under the height.
        let s = auto_window_scale(640.0, 480.0, hd, false);
        assert!(s > 1.8 && 480.0 * s < 1040.0 - 40.0);
        // Integer scaling: a whole multiple.
        assert_eq!(auto_window_scale(640.0, 480.0, hd, true), 1.0);
        assert_eq!(auto_window_scale(320.0, 240.0, hd, true), 3.0);
        // Too large for the desktop: smaller.
        assert!(auto_window_scale(2560.0, 1440.0, hd, false) < 1.0);
    }
}
