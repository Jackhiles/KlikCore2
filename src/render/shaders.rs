//! GLSL ES 1.00 ports of common Clickteam Fusion 2.5+ HLSL shaders.
//!
//! Hardware-blendable shaders (`LinearDodge`, `LinearDodgeAlpha`, `screen_alpha`) run directly
//! with OpenGL blend equations (avoiding FBO snapshot copies). True background-reading shaders
//! (`ColorBurn`, `ColorDodge`, `color_dodge_alpha`, `saturation_mask`, `blur_mask`, `Lens`)
//! sample `bkd` at `bkd_uv = clip_pos.xy * 0.5 + 0.5`.
//!
//! Shaders are compiled lazily on first use so games without custom shaders pay zero setup cost.

use super::scene::SceneShader;
use macroquad::miniquad::{BlendFactor, BlendState, BlendValue, Equation};
use macroquad::prelude::*;
use std::cell::OnceCell;
use std::sync::OnceLock;

const SPRITE_VS: &str = r#"#version 100
precision highp float;
attribute vec3 position;
attribute vec2 texcoord;
attribute vec4 color0;
varying vec2 uv;
varying vec4 color;
uniform mat4 Model;
uniform mat4 Projection;
void main() {
    gl_Position = Projection * Model * vec4(position, 1.0);
    color = color0 / 255.0;
    uv = texcoord;
}"#;

const BG_VS: &str = r#"#version 100
precision highp float;
attribute vec3 position;
attribute vec2 texcoord;
attribute vec4 color0;
varying vec2 uv;
varying vec2 bkd_uv;
varying vec4 color;
uniform mat4 Model;
uniform mat4 Projection;
void main() {
    vec4 pos = Projection * Model * vec4(position, 1.0);
    gl_Position = pos;
    color = color0 / 255.0;
    uv = texcoord;
    bkd_uv = pos.xy * 0.5 + 0.5;
}"#;

// #0 LinearDodgeAlpha.fx -> pure hardware additive blend (One, One), NO snapshot needed!
const LINEAR_DODGE_ALPHA_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec4 color;
uniform sampler2D Texture;
uniform float fBlend;
void main() {
    vec4 img = texture2D(Texture, uv);
    vec3 L = img.rgb * color.rgb * img.a * fBlend * color.a;
    gl_FragColor = vec4(clamp(L, 0.0, 1.0), 1.0);
}"#;

// #1 ColorBurn.fx (bg_tex)
const COLOR_BURN_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec2 bkd_uv;
varying vec4 color;
uniform sampler2D Texture;
uniform sampler2D bkd;
void main() {
    vec4 img = texture2D(Texture, uv);
    vec4 B = texture2D(bkd, bkd_uv);
    vec3 L = img.rgb * color.rgb;
    vec3 safe_L = max(L, vec3(0.0001));
    vec3 burned = clamp(1.0 - ((1.0 - B.rgb) / safe_L), 0.0, 1.0);
    vec3 O = mix(vec3(0.0), burned, step(vec3(0.0001), L));
    gl_FragColor = vec4(mix(B.rgb, O, img.a * color.a), 1.0);
}"#;

// #2 ColorDodge.fx (bg_tex)
const COLOR_DODGE_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec2 bkd_uv;
varying vec4 color;
uniform sampler2D Texture;
uniform sampler2D bkd;
void main() {
    vec4 img = texture2D(Texture, uv);
    vec4 B = texture2D(bkd, bkd_uv);
    vec3 L = img.rgb * color.rgb;
    vec3 dodged = clamp(B.rgb / max(1.0 - L, vec3(0.0001)), 0.0, 1.0);
    vec3 O = mix(dodged, vec3(1.0), step(vec3(0.9999), L));
    gl_FragColor = vec4(mix(B.rgb, O, img.a * color.a), 1.0);
}"#;

// #3 LinearDodge.fx -> pure hardware additive blend (One, One), NO snapshot needed!
const LINEAR_DODGE_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec4 color;
uniform sampler2D Texture;
void main() {
    vec4 img = texture2D(Texture, uv);
    vec3 L = img.rgb * color.rgb * img.a * color.a;
    gl_FragColor = vec4(clamp(L, 0.0, 1.0), 1.0);
}"#;

// #4 saturation_mask.fx (bg_tex, fBlend)
const SATURATION_MASK_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec2 bkd_uv;
varying vec4 color;
uniform sampler2D Texture;
uniform sampler2D bkd;
uniform float fBlend;
void main() {
    vec4 img = texture2D(Texture, uv);
    vec4 B = texture2D(bkd, bkd_uv);
    vec3 src = img.rgb * color.rgb * fBlend;
    float grey = dot(B.rgb, vec3(0.3, 0.59, 0.11));
    float amt = (src.r + src.g + src.b) / 3.0;
    vec3 O = clamp(mix(vec3(grey), B.rgb, amt), 0.0, 1.0);
    gl_FragColor = vec4(mix(B.rgb, O, img.a * color.a), 1.0);
}"#;

// #5 color_dodge_alpha.fx (bg_tex, fBlend)
const COLOR_DODGE_ALPHA_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec2 bkd_uv;
varying vec4 color;
uniform sampler2D Texture;
uniform sampler2D bkd;
uniform float fBlend;
void main() {
    vec4 img = texture2D(Texture, uv);
    vec4 B = texture2D(bkd, bkd_uv);
    vec3 L = clamp(img.rgb * color.rgb * img.a * fBlend, 0.0, 1.0);
    vec3 dodged = clamp(B.rgb / max(1.0 - L, vec3(0.0001)), 0.0, 1.0);
    vec3 O = mix(dodged, vec3(1.0), step(vec3(0.9999), L));
    gl_FragColor = vec4(mix(B.rgb, O, color.a), 1.0);
}"#;

// #6 screen_alpha.fx -> pure hardware screen blend (One, OneMinusSrcColor):
//   Src * 1 + Dst * (1 - Src) = 1 - (1 - Dst) * (1 - Src), NO snapshot needed!
const SCREEN_ALPHA_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec4 color;
uniform sampler2D Texture;
uniform float fBlend;
void main() {
    vec4 img = texture2D(Texture, uv);
    vec3 L = clamp(img.rgb * color.rgb * img.a * fBlend * color.a, 0.0, 1.0);
    gl_FragColor = vec4(L, 1.0);
}"#;

// #7 CharacterColorsNovel.fx (sprite-only)
const CHARACTER_COLORS_NOVEL_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec4 color;
uniform sampler2D Texture;
uniform vec4 fR;
uniform vec4 fG;
uniform vec4 fB;
uniform vec4 fY;
uniform vec4 fC;
uniform vec4 fP;
uniform float fCoeff;
void main() {
    vec4 c = texture2D(Texture, uv);
    if ((fR.r > 0.0 || fR.g > 0.0 || fR.b > 0.0) && c.r > 0.0 && c.g < fCoeff && c.b < fCoeff) {
        c.rgb = c.r * fR.rgb;
    } else if ((fG.r > 0.0 || fG.g > 0.0 || fG.b > 0.0) && c.g > 0.0 && c.r < fCoeff && c.b < fCoeff) {
        c.rgb = c.g * fG.rgb;
    } else if ((fB.r > 0.0 || fB.g > 0.0 || fB.b > 0.0) && c.b > 0.0 && c.r < fCoeff && c.g < fCoeff) {
        c.rgb = c.b * fB.rgb;
    } else if ((fY.r > 0.0 || fY.g > 0.0 || fY.b > 0.0) && c.r > c.g - fCoeff && c.r < c.g + fCoeff && c.b < fCoeff) {
        c.rgb = c.r * fY.rgb;
    } else if ((fC.r > 0.0 || fC.g > 0.0 || fC.b > 0.0) && c.g > c.b - fCoeff && c.g < c.b + fCoeff && c.r < fCoeff) {
        c.rgb = c.g * fC.rgb;
    } else if ((fP.r > 0.0 || fP.g > 0.0 || fP.b > 0.0) && c.r > c.b - fCoeff && c.r < c.b + fCoeff && c.g < fCoeff) {
        c.rgb = c.r * fP.rgb;
    }
    gl_FragColor = vec4(c.rgb * color.rgb, c.a * color.a);
}"#;

// #8 blur_mask.fx (bg_tex, fX, fY, fA, pixel_size)
const BLUR_MASK_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec2 bkd_uv;
varying vec4 color;
uniform sampler2D Texture;
uniform sampler2D bkd;
uniform vec4 blur_params; // (fX, fY, fA, 0)
uniform vec2 pixel_size;  // (1/w, 1/h)
void main() {
    vec4 orig = texture2D(bkd, bkd_uv);
    vec4 fore = texture2D(Texture, uv);
    vec2 step_uv = blur_params.xy * pixel_size;
    vec4 back = orig;
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2(-0.326212, -0.405805), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2(-0.840144, -0.073580), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2(-0.695914,  0.457137), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2(-0.203345,  0.620716), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2( 0.962340, -0.194983), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2( 0.473434, -0.480026), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2( 0.519456,  0.767022), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2( 0.185461, -0.893124), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2( 0.507431,  0.064425), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2( 0.896420,  0.412458), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2(-0.321940, -0.932615), 0.0, 1.0));
    back += texture2D(bkd, clamp(bkd_uv + step_uv * vec2(-0.791559, -0.597705), 0.0, 1.0));
    back /= 13.0;
    back += (orig - back) * (1.0 - fore.a);
    back.rgb += (fore.rgb * color.rgb - back.rgb) * fore.a * blur_params.z;
    gl_FragColor = vec4(mix(orig.rgb, back.rgb, color.a), 1.0);
}"#;

// #9 BrightnessContrast.fx (sprite-only)
const BRIGHTNESS_CONTRAST_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec4 color;
uniform sampler2D Texture;
uniform vec2 bc_params; // (fBrightness, fContrast)
void main() {
    vec4 c = texture2D(Texture, uv);
    c.rgb = clamp(c.rgb * bc_params.y + (bc_params.x / 256.0) * c.a, 0.0, 1.0);
    gl_FragColor = vec4(c.rgb * color.rgb, c.a * color.a);
}"#;

// #10 Lens.fx (bg_tex, fCoeff, fBase, rect_uv)
const LENS_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec2 bkd_uv;
varying vec4 color;
uniform sampler2D Texture;
uniform sampler2D bkd;
uniform vec4 rect_uv;   // (x0, y0, x1, y1) of this object in bkd UV space
uniform vec2 lens_params; // (fCoeff, fBase)
void main() {
    vec4 img = texture2D(Texture, uv);
    vec2 size = max(rect_uv.zw - rect_uv.xy, vec2(0.0001));
    vec2 local = (bkd_uv - rect_uv.xy) / size;
    float h = max(lens_params.y + img.r * lens_params.x, 0.01);
    vec2 dist_local = (local + (h - 1.0) * 0.5) / h;
    vec2 sample_uv = clamp(rect_uv.xy + dist_local * size, 0.0, 1.0);
    vec4 B = texture2D(bkd, bkd_uv);
    vec4 O = texture2D(bkd, sample_uv);
    gl_FragColor = vec4(mix(B.rgb, O.rgb, img.a * color.a), 1.0);
}"#;

// #11 CS_Glow.fx (sprite-only)
const CS_GLOW_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec4 color;
uniform sampler2D Texture;
uniform vec4 glow_color;
uniform vec2 glow_params; // (fGlowPower, fContrast)
void main() {
    vec4 c = texture2D(Texture, uv);
    vec4 old_c = c;
    float con = -glow_params.y;
    c.rgb = c.rgb * (1.0 - con) + (1.0 - c.rgb) * con;
    float gp = glow_params.x;
    if (c.a < 1.0 && gp > 0.0) {
        vec4 sum = c;
        sum += texture2D(Texture, uv + vec2( 0.0, -gp));
        sum += texture2D(Texture, uv + vec2( -gp, -gp));
        sum += texture2D(Texture, uv + vec2( -gp,  0.0));
        sum += texture2D(Texture, uv + vec2( -gp,  gp));
        sum += texture2D(Texture, uv + vec2( 0.0,  gp));
        sum += texture2D(Texture, uv + vec2(  gp,  gp));
        sum += texture2D(Texture, uv + vec2(  gp,  0.0));
        sum += texture2D(Texture, uv + vec2(  gp, -gp));
        c = sum / 9.0;
        c.a = clamp(c.a + old_c.a, 0.0, 1.0);
        c.rgb = glow_color.rgb * (1.0 - old_c.a) + old_c.rgb * old_c.a;
    }
    gl_FragColor = vec4(c.rgb * color.rgb, c.a * color.a);
}"#;

// CRT.fx (lightweight GLES-friendly port of cgwg's CRT shader: radial curvature,
// scanline modulation, subtle aperture-grille dot mask, gamma flicker, and true black 0.0).
const CRT_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec4 color;
uniform sampler2D Texture;
uniform vec4 crt_params; // (inputGamma, outputGamma, distortion, phase)
uniform vec2 tex_size;   // source framebuffer size in pixels

void main() {
    float inputGamma = max(crt_params.x, 0.1);
    float outputGamma = max(crt_params.y, 0.1);
    float distortion = crt_params.z;

    vec2 cc = uv - 0.5;
    float dist = dot(cc, cc) * distortion;
    vec2 xy = uv + cc * (1.0 + dist) * dist;
    if (xy.x < 0.0 || xy.x > 1.0 || xy.y < 0.0 || xy.y > 1.0) {
        gl_FragColor = vec4(0.0, 0.0, 0.0, 1.0);
        return;
    }

    // Crisp horizontal interpolation + scanline modulation.
    vec2 pos = xy * tex_size;
    vec2 f = fract(pos);
    vec2 snapped = (floor(pos) + 0.5) / tex_size;
    vec2 one = 1.0 / tex_size;

    // Slight smooth horizontal filter to emulate CRT phosphor beam softness.
    float hx = smoothstep(0.0, 1.0, f.x);
    vec3 c0 = texture2D(Texture, clamp(vec2(snapped.x, snapped.y), 0.0, 1.0)).rgb;
    vec3 c1 = texture2D(Texture, clamp(vec2(snapped.x + one.x, snapped.y), 0.0, 1.0)).rgb;
    vec3 col = mix(c0, c1, hx * 0.25);

    // Scanline profile (brighter pixels widen the beam).
    float sy = abs(f.y - 0.5) * 2.0; // 0 at scanline center, 1 at edge
    float luma = dot(col, vec3(0.3, 0.59, 0.11));
    float beam = mix(0.84, 0.98, luma);
    float scan = mix(1.02, beam, sy * sy);
    vec3 res = col * scan;

    // Subtle green/magenta aperture-grille dot mask.
    float m = floor(mod(uv.x * tex_size.x, 2.0));
    vec3 dot_mask = mix(vec3(1.01, 0.96, 1.01), vec3(0.96, 1.01, 0.96), m);
    res *= dot_mask;

    // Subtle CRT gamma ratio flicker without lifting pure black.
    float gamma_ratio = inputGamma / max(2.0 * inputGamma - outputGamma, 0.1);
    if (abs(gamma_ratio - 1.0) > 0.002) {
        res = vec3(
            res.r > 0.0 ? pow(res.r, gamma_ratio) : 0.0,
            res.g > 0.0 ? pow(res.g, gamma_ratio) : 0.0,
            res.b > 0.0 ? pow(res.b, gamma_ratio) : 0.0
        );
    }

    gl_FragColor = vec4(clamp(res, 0.0, 1.0), 1.0);
}"#;

// #13 PixelOutline_with_alpha.fx (layer shader on text / tutorials / dialogue / disclaimers)
const PIXEL_OUTLINE_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec4 color;
uniform sampler2D Texture;
uniform vec4 outline_color;
uniform float fBlend;
uniform vec2 pixel_size;
void main() {
    vec4 src = texture2D(Texture, uv);
    // layer_rt uses non-separate (SrcAlpha, OneMinusSrcAlpha) over transparent (0,0,0,0),
    // storing (rgb = C * a, a = a * a). Recover real coverage and un-premultiplied color.
    float a_real = sqrt(clamp(src.a, 0.0, 1.0));
    vec3 rgb = (a_real > 0.001) ? clamp(src.rgb / a_real, 0.0, 1.0) : outline_color.rgb;
    float cov = smoothstep(0.15, 0.55, a_real);
    rgb = mix(outline_color.rgb, rgb, cov);
    float a = 0.0;
    if (a_real > 0.1) {
        a = fBlend;
    } else {
        float nb = 0.0;
        nb = max(nb, texture2D(Texture, uv + vec2( 1.0,  0.0) * pixel_size).a);
        nb = max(nb, texture2D(Texture, uv + vec2( 1.0,  1.0) * pixel_size).a);
        nb = max(nb, texture2D(Texture, uv + vec2( 0.0,  1.0) * pixel_size).a);
        nb = max(nb, texture2D(Texture, uv + vec2(-1.0,  1.0) * pixel_size).a);
        nb = max(nb, texture2D(Texture, uv + vec2(-1.0,  0.0) * pixel_size).a);
        nb = max(nb, texture2D(Texture, uv + vec2(-1.0, -1.0) * pixel_size).a);
        nb = max(nb, texture2D(Texture, uv + vec2( 0.0, -1.0) * pixel_size).a);
        nb = max(nb, texture2D(Texture, uv + vec2( 1.0, -1.0) * pixel_size).a);
        if (nb > 0.01) {
            a = fBlend;
        }
    }
    gl_FragColor = vec4(rgb * color.rgb, a * color.a);
}"#;

// #14 AlphaDither.fx (layer shader on `level`, exact 8x8 Bayer matrix)
const ALPHA_DITHER_FS: &str = r#"#version 100
precision highp float;
varying vec2 uv;
varying vec4 color;
uniform sampler2D Texture;
uniform float multiplier;
uniform vec2 tex_size;

float bayer2(vec2 p) {
    vec2 f = floor(mod(p, 2.0));
    return f.x * 2.0 + f.y * 3.0 - f.x * f.y * 4.0;
}

float bayer8(vec2 p) {
    float b0 = bayer2(floor(p * 0.25));
    float b1 = bayer2(floor(p * 0.5));
    float b2 = bayer2(p);
    return b2 * 16.0 + b1 * 4.0 + b0;
}

void main() {
    vec4 px = texture2D(Texture, uv);
    float a_real = sqrt(clamp(px.a, 0.0, 1.0));
    float a_in = a_real * color.a;
    if (a_in <= 0.001) {
        gl_FragColor = vec4(0.0);
        return;
    }
    vec3 rgb = clamp(px.rgb / a_real, 0.0, 1.0);
    if (a_in * multiplier >= 0.999) {
        gl_FragColor = vec4(rgb * color.rgb, 1.0);
        return;
    }
    vec2 pix = floor(uv * tex_size);
    float thresh = bayer8(pix);
    float alpha = floor(a_in * multiplier * 64.0 + 0.5);
    gl_FragColor = vec4(rgb * color.rgb, (thresh < alpha) ? 1.0 : 0.0);
}"#;

/// Returns true only for shaders that truly require reading `bkd` via an FBO snapshot.
/// Additive (`LinearDodge`, `LinearDodgeAlpha`) and screen (`screen_alpha`) use pure hardware blending!
pub fn needs_bkd_snapshot(sh: &SceneShader) -> bool {
    if !sh.bg_tex {
        return false;
    }
    !matches!(
        sh.name.to_ascii_lowercase().as_str(),
        "lineardodge.fx" | "lineardodgealpha.fx" | "screen_alpha.fx"
    )
}

#[derive(Default)]
pub struct CustomShaders {
    linear_dodge_alpha: OnceCell<Option<Material>>,
    color_burn: OnceCell<Option<Material>>,
    color_dodge: OnceCell<Option<Material>>,
    linear_dodge: OnceCell<Option<Material>>,
    saturation_mask: OnceCell<Option<Material>>,
    color_dodge_alpha: OnceCell<Option<Material>>,
    screen_alpha: OnceCell<Option<Material>>,
    char_colors: OnceCell<Option<Material>>,
    blur_mask: OnceCell<Option<Material>>,
    brightness_contrast: OnceCell<Option<Material>>,
    lens: OnceCell<Option<Material>>,
    cs_glow: OnceCell<Option<Material>>,
    crt: OnceCell<Option<Material>>,
    pixel_outline: OnceCell<Option<Material>>,
    alpha_dither: OnceCell<Option<Material>>,
}

fn compile_bg(name: &str, fs: &str, uniforms: Vec<UniformDesc>) -> Option<Material> {
    load_material(
        ShaderSource::Glsl { vertex: BG_VS, fragment: fs },
        MaterialParams {
            uniforms,
            textures: vec!["bkd".to_string()],
            pipeline_params: PipelineParams {
                color_blend: None,
                ..Default::default()
            },
        },
    )
    .map_err(|e| eprintln!("custom shader {name} failed: {e:?}"))
    .ok()
}

fn compile_sprite(name: &str, fs: &str, uniforms: Vec<UniformDesc>, blend: Option<BlendState>) -> Option<Material> {
    load_material(
        ShaderSource::Glsl { vertex: SPRITE_VS, fragment: fs },
        MaterialParams {
            uniforms,
            pipeline_params: PipelineParams {
                color_blend: blend,
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .map_err(|e| eprintln!("custom shader {name} failed: {e:?}"))
    .ok()
}

fn alpha_blend() -> Option<BlendState> {
    use BlendFactor::{OneMinusValue, Value};
    Some(BlendState::new(
        Equation::Add,
        Value(BlendValue::SourceAlpha),
        OneMinusValue(BlendValue::SourceAlpha),
    ))
}

fn additive_blend() -> Option<BlendState> {
    Some(BlendState::new(Equation::Add, BlendFactor::One, BlendFactor::One))
}

fn screen_blend() -> Option<BlendState> {
    Some(BlendState::new(
        Equation::Add,
        BlendFactor::One,
        BlendFactor::OneMinusValue(BlendValue::SourceColor),
    ))
}

impl CustomShaders {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind and configure uniforms for an object or layer custom shader.
    pub fn bind(
        &self,
        sh: &SceneShader,
        bkd: Option<&Texture2D>,
        fb_size: (u32, u32),
        rect_px: Option<Rect>,
    ) -> bool {
        let key = sh.name.to_ascii_lowercase();
        let (tw, th) = (fb_size.0.max(1) as f32, fb_size.1.max(1) as f32);
        let px_size = vec2(1.0 / tw, 1.0 / th);
        let mat = match key.as_str() {
            "lineardodgealpha.fx" => self
                .linear_dodge_alpha
                .get_or_init(|| {
                    compile_sprite(
                        "LinearDodgeAlpha",
                        LINEAR_DODGE_ALPHA_FS,
                        vec![UniformDesc::new("fBlend", UniformType::Float1)],
                        additive_blend(),
                    )
                })
                .as_ref()
                .inspect(|m| {
                    m.set_uniform("fBlend", sh.float("fBlend", 1.0));
                }),
            "colorburn.fx" => self
                .color_burn
                .get_or_init(|| compile_bg("ColorBurn", COLOR_BURN_FS, vec![]))
                .as_ref()
                .inspect(|m| {
                    if let Some(b) = bkd {
                        m.set_texture("bkd", b.clone());
                    }
                }),
            "colordodge.fx" => self
                .color_dodge
                .get_or_init(|| compile_bg("ColorDodge", COLOR_DODGE_FS, vec![]))
                .as_ref()
                .inspect(|m| {
                    if let Some(b) = bkd {
                        m.set_texture("bkd", b.clone());
                    }
                }),
            "lineardodge.fx" => self
                .linear_dodge
                .get_or_init(|| compile_sprite("LinearDodge", LINEAR_DODGE_FS, vec![], additive_blend()))
                .as_ref(),
            "saturation_mask.fx" => self
                .saturation_mask
                .get_or_init(|| {
                    compile_bg(
                        "saturation_mask",
                        SATURATION_MASK_FS,
                        vec![UniformDesc::new("fBlend", UniformType::Float1)],
                    )
                })
                .as_ref()
                .inspect(|m| {
                    if let Some(b) = bkd {
                        m.set_texture("bkd", b.clone());
                    }
                    m.set_uniform("fBlend", sh.float("fBlend", 1.0));
                }),
            "color_dodge_alpha.fx" => self
                .color_dodge_alpha
                .get_or_init(|| {
                    compile_bg(
                        "color_dodge_alpha",
                        COLOR_DODGE_ALPHA_FS,
                        vec![UniformDesc::new("fBlend", UniformType::Float1)],
                    )
                })
                .as_ref()
                .inspect(|m| {
                    if let Some(b) = bkd {
                        m.set_texture("bkd", b.clone());
                    }
                    m.set_uniform("fBlend", sh.float("fBlend", 1.0));
                }),
            "screen_alpha.fx" => self
                .screen_alpha
                .get_or_init(|| {
                    compile_sprite(
                        "screen_alpha",
                        SCREEN_ALPHA_FS,
                        vec![UniformDesc::new("fBlend", UniformType::Float1)],
                        screen_blend(),
                    )
                })
                .as_ref()
                .inspect(|m| {
                    m.set_uniform("fBlend", sh.float("fBlend", 1.0));
                }),
            "charactercolorsnovel.fx" => self
                .char_colors
                .get_or_init(|| {
                    compile_sprite(
                        "CharacterColorsNovel",
                        CHARACTER_COLORS_NOVEL_FS,
                        vec![
                            UniformDesc::new("fR", UniformType::Float4),
                            UniformDesc::new("fG", UniformType::Float4),
                            UniformDesc::new("fB", UniformType::Float4),
                            UniformDesc::new("fY", UniformType::Float4),
                            UniformDesc::new("fC", UniformType::Float4),
                            UniformDesc::new("fP", UniformType::Float4),
                            UniformDesc::new("fCoeff", UniformType::Float1),
                        ],
                        alpha_blend(),
                    )
                })
                .as_ref()
                .inspect(|m| {
                    let c = |n: &str| {
                        let v = sh.color(n, [0.0, 0.0, 0.0, 1.0]);
                        vec4(v[0], v[1], v[2], v[3])
                    };
                    m.set_uniform("fR", c("fR"));
                    m.set_uniform("fG", c("fG"));
                    m.set_uniform("fB", c("fB"));
                    m.set_uniform("fY", c("fY"));
                    m.set_uniform("fC", c("fC"));
                    m.set_uniform("fP", c("fP"));
                    m.set_uniform("fCoeff", sh.float("fCoeff", 0.01));
                }),
            "blur_mask.fx" => self
                .blur_mask
                .get_or_init(|| {
                    compile_bg(
                        "blur_mask",
                        BLUR_MASK_FS,
                        vec![
                            UniformDesc::new("blur_params", UniformType::Float4),
                            UniformDesc::new("pixel_size", UniformType::Float2),
                        ],
                    )
                })
                .as_ref()
                .inspect(|m| {
                    if let Some(b) = bkd {
                        m.set_texture("bkd", b.clone());
                    }
                    m.set_uniform(
                        "blur_params",
                        vec4(sh.float("fX", 0.0), sh.float("fY", 0.0), sh.float("fA", 0.0), 0.0),
                    );
                    m.set_uniform("pixel_size", px_size);
                }),
            "brightnesscontrast.fx" => self
                .brightness_contrast
                .get_or_init(|| {
                    compile_sprite(
                        "BrightnessContrast",
                        BRIGHTNESS_CONTRAST_FS,
                        vec![UniformDesc::new("bc_params", UniformType::Float2)],
                        alpha_blend(),
                    )
                })
                .as_ref()
                .inspect(|m| {
                    m.set_uniform(
                        "bc_params",
                        vec2(sh.float("fBrightness", 0.0), sh.float("fContrast", 1.0)),
                    );
                }),
            "lens.fx" => self
                .lens
                .get_or_init(|| {
                    compile_bg(
                        "Lens",
                        LENS_FS,
                        vec![
                            UniformDesc::new("rect_uv", UniformType::Float4),
                            UniformDesc::new("lens_params", UniformType::Float2),
                        ],
                    )
                })
                .as_ref()
                .inspect(|m| {
                    if let Some(b) = bkd {
                        m.set_texture("bkd", b.clone());
                    }
                    let r = rect_px.unwrap_or(Rect::new(0.0, 0.0, tw, th));
                    let x0 = r.x / tw;
                    let x1 = (r.x + r.w) / tw;
                    let y0 = 1.0 - (r.y + r.h) / th;
                    let y1 = 1.0 - r.y / th;
                    m.set_uniform("rect_uv", vec4(x0, y0, x1, y1));
                    m.set_uniform("lens_params", vec2(sh.float("fCoeff", 1.0), sh.float("fBase", 0.8)));
                }),
            "cs_glow.fx" => self
                .cs_glow
                .get_or_init(|| {
                    compile_sprite(
                        "CS_Glow",
                        CS_GLOW_FS,
                        vec![
                            UniformDesc::new("glow_color", UniformType::Float4),
                            UniformDesc::new("glow_params", UniformType::Float2),
                        ],
                        alpha_blend(),
                    )
                })
                .as_ref()
                .inspect(|m| {
                    let col = sh.color("fGlowColor", [1.0, 1.0, 1.0, 1.0]);
                    m.set_uniform("glow_color", vec4(col[0], col[1], col[2], col[3]));
                    m.set_uniform(
                        "glow_params",
                        vec2(sh.float("fGlowPower", 0.0015), sh.float("fContrast", 0.0)),
                    );
                }),
            "pixeloutline_with_alpha.fx" => self
                .pixel_outline
                .get_or_init(|| {
                    compile_sprite(
                        "PixelOutline_with_alpha",
                        PIXEL_OUTLINE_FS,
                        vec![
                            UniformDesc::new("outline_color", UniformType::Float4),
                            UniformDesc::new("fBlend", UniformType::Float1),
                            UniformDesc::new("pixel_size", UniformType::Float2),
                        ],
                        alpha_blend(),
                    )
                })
                .as_ref()
                .inspect(|m| {
                    let col = sh.color("color", [0.0, 0.0, 0.0, 1.0]);
                    m.set_uniform("outline_color", vec4(col[0], col[1], col[2], col[3]));
                    m.set_uniform("fBlend", sh.float("fBlend", 1.0));
                    m.set_uniform("pixel_size", px_size);
                }),
            "alphadither.fx" => self
                .alpha_dither
                .get_or_init(|| {
                    compile_sprite(
                        "AlphaDither",
                        ALPHA_DITHER_FS,
                        vec![
                            UniformDesc::new("multiplier", UniformType::Float1),
                            UniformDesc::new("tex_size", UniformType::Float2),
                        ],
                        alpha_blend(),
                    )
                })
                .as_ref()
                .inspect(|m| {
                    m.set_uniform("multiplier", sh.float("multiplier", 1.0));
                    m.set_uniform("tex_size", vec2(tw, th));
                }),
            _ => None,
        };
        if let Some(m) = mat {
            gl_use_material(m);
            true
        } else {
            false
        }
    }

    /// Bind the CRT frame post-process shader (used during final present to the screen).
    pub fn bind_crt(&self, sh: &SceneShader, fb_size: (u32, u32)) -> bool {
        static NO_CRT: OnceLock<bool> = OnceLock::new();
        if *NO_CRT.get_or_init(|| std::env::var_os("KLIKCORE_NO_CRT").is_some()) {
            return false;
        }
        let Some(m) = self
            .crt
            .get_or_init(|| {
                compile_sprite(
                    "CRT",
                    CRT_FS,
                    vec![
                        UniformDesc::new("crt_params", UniformType::Float4),
                        UniformDesc::new("tex_size", UniformType::Float2),
                    ],
                    None,
                )
            })
            .as_ref()
        else {
            return false;
        };
        let (tw, th) = (fb_size.0.max(1) as f32, fb_size.1.max(1) as f32);
        m.set_uniform(
            "crt_params",
            vec4(
                sh.float("inputGamma", 2.2),
                sh.float("outputGamma", 2.5),
                sh.float("distortion", 0.1),
                sh.float("phase", 0.0),
            ),
        );
        m.set_uniform("tex_size", vec2(tw, th));
        gl_use_material(m);
        true
    }
}
