use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui::{self, Color32, Mesh, PaintCallback, Pos2, Rect, Rounding, Shape, Stroke, epaint::Vertex};
use eframe::egui_glow;
use eframe::glow::{self, HasContext};

const VERT_SRC: &str = r#"#version 330 core
out vec2 v_uv;
void main() {
    // Fullscreen triangle covering [-1, 1] with v_uv in [0, 1]
    vec2 pos = vec2(
        (gl_VertexID == 1) ? 3.0 : -1.0,
        (gl_VertexID == 2) ? 3.0 : -1.0
    );
    v_uv = pos * 0.5 + 0.5;
    gl_Position = vec4(pos, 0.0, 1.0);
}
"#;

const VIGNETTE_FRAG_SRC: &str = r#"#version 330 core
in vec2 v_uv;
out vec4 frag_color;

uniform float u_time;
uniform float u_alpha;
uniform vec2 u_size;
uniform float u_pad;

float hash12(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

void main() {
    // Exact straight-edge pixel distance (crisp 90-degree monitor corners, no rounding)
    vec2 px = v_uv * u_size;
    float d_left   = px.x;
    float d_right  = u_size.x - px.x;
    float d_bottom = px.y;
    float d_top    = u_size.y - px.y;
    float edge_dist = min(min(d_left, d_right), min(d_bottom, d_top));

    // Early-out before trig/exp: skips ~85% of empty center pixels with zero visual change
    float min_dim = min(u_size.x, u_size.y);
    float base_band = clamp(min_dim * 0.044, 26.0, 60.0) * max(u_pad, 0.25);
    float max_reach = base_band * 1.42 * 5.2; // exp(-5.2) < 0.0055 (below 1/255 visibility)
    if (edge_dist > max_reach) discard;

    // Perimeter angle + spatial coordinates for flowing abstract waves
    vec2 centered = v_uv - 0.5;
    float ang = atan(centered.y, centered.x);
    float t = u_time;

    float w1 = sin(ang * 3.0 - t * 1.45 + v_uv.x * 3.2);
    float w2 = cos(ang * 5.0 + t * 1.05 - v_uv.y * 4.1);
    float w3 = sin(ang * 2.0 + t * 0.72 + (v_uv.x + v_uv.y) * 2.6);
    float wave = 0.45 * w1 + 0.35 * w2 + 0.20 * w3;

    float band = base_band * (1.0 + 0.40 * wave);

    // Soft outer bloom + luminous inner rim
    float bloom = exp(-edge_dist / max(band, 1.0));
    float mid_glow = exp(-edge_dist / max(band * 0.36, 1.0));
    float rim = exp(-edge_dist / 2.8);

    // Light mint / emerald / soft lime-aqua palette
    vec3 col_mint    = vec3(0.42, 0.96, 0.66);
    vec3 col_emerald = vec3(0.18, 0.85, 0.54);
    vec3 col_lime    = vec3(0.70, 1.00, 0.68);
    vec3 col_rim     = vec3(0.84, 1.00, 0.90);

    float mix1 = 0.5 + 0.5 * sin(ang * 2.0 - t * 0.95 + w2 * 0.8);
    float mix2 = 0.5 + 0.5 * cos(ang * 4.0 + t * 1.25 - w1 * 0.7);
    vec3 col = mix(col_emerald, col_mint, mix1);
    col = mix(col, col_lime, mix2 * 0.40);
    col = mix(col, col_rim, rim * 0.64);

    float intensity = bloom * 0.42 + mid_glow * 0.32 + rim * 0.55;
    float alpha = clamp(intensity * (0.88 + 0.14 * wave), 0.0, 0.90) * u_alpha;

    // Subtle +-1/255 dither to prevent 8-bit gradient banding
    float dither = (hash12(gl_FragCoord.xy + fract(t) * 17.0) - 0.5) / 255.0;
    alpha = clamp(alpha + dither, 0.0, 1.0);

    frag_color = vec4(col * alpha, alpha);
}
"#;

const BLIT_FRAG_SRC: &str = r#"#version 330 core
in vec2 v_uv;
out vec4 frag_color;
uniform sampler2D u_tex;
void main() {
    // D3D11 textures are top-down; OpenGL v_uv.y=1 is top, 0 is bottom.
    vec3 rgb = texture(u_tex, vec2(v_uv.x, 1.0 - v_uv.y)).rgb;
    frag_color = vec4(rgb, 1.0);
}
"#;

const PILL_GLOW_PAD: f32 = 14.0;
const CURSOR_QUAD_PAD: f32 = 28.0;
const DOTTED_GLOW_PAD: f32 = 6.0;

const DOTTED_FRAG_SRC: &str = r#"#version 330 core
in vec2 v_uv;
out vec4 frag_color;

uniform float u_time;   // elapsed_s
uniform float u_alpha;  // 1.0
uniform vec2 u_size;    // expanded quad size in physical px
uniform float u_pad;    // DOTTED_GLOW_PAD * pixels_per_point

void main() {
    // Top-down pixel coords inside the expanded quad
    vec2 px = vec2(v_uv.x * u_size.x, (1.0 - v_uv.y) * u_size.y);
    vec2 half_box = max(u_size * 0.5 - vec2(u_pad), vec2(1.0));
    vec2 p = px - u_size * 0.5;

    // Exact distance to the rectangle perimeter
    vec2 q = abs(p) - half_box;
    float sd_rect = length(max(q, 0.0)) + min(max(q.x, q.y), 0.0);
    float edge_d = abs(sd_rect);

    float dpi = max(u_pad / 6.0, 0.5);
    if (edge_d > 5.5 * dpi) discard;

    // Perimeter coordinate (clockwise around the 4 edges) for crisp marching dashes
    float w = half_box.x * 2.0;
    float h = half_box.y * 2.0;
    vec2 from_tl = p + half_box;
    float perim = 0.0;
    float d_top = abs(from_tl.y);
    float d_bot = abs(from_tl.y - h);
    float d_left = abs(from_tl.x);
    float d_right = abs(from_tl.x - w);
    float dm = min(min(d_top, d_bot), min(d_left, d_right));
    if (dm == d_top) {
        perim = from_tl.x;
    } else if (dm == d_right) {
        perim = w + from_tl.y;
    } else if (dm == d_bot) {
        perim = w + h + (w - from_tl.x);
    } else {
        perim = 2.0 * w + h + (h - from_tl.y);
    }

    float dash = 5.0 * dpi;
    float gap = 4.0 * dpi;
    float step_len = dash + gap;
    float phase = mod(perim - u_time * 16.0 * dpi, step_len);
    // Smooth 1px anti-aliased dash mask
    float dash_mask = smoothstep(0.0, 0.8 * dpi, phase) * (1.0 - smoothstep(dash - 0.8 * dpi, dash, phase));
    if (dash_mask <= 0.001) discard;

    float core = (1.0 - smoothstep(0.55 * dpi, 1.05 * dpi, edge_d)) * dash_mask;
    float glow = exp(-edge_d / (2.1 * dpi)) * 0.55 * dash_mask;

    vec3 col_core = vec3(0.52, 1.0, 0.72);
    vec3 col_glow = vec3(0.38, 0.95, 0.63);
    vec3 premul = (col_core * core + col_glow * glow * (1.0 - core * 0.5)) * u_alpha;
    float a = clamp((core + glow * (1.0 - core * 0.5)) * u_alpha, 0.0, 1.0);
    frag_color = vec4(premul, a);
}
"#;

const CURSOR_FRAG_SRC: &str = r#"#version 330 core
in vec2 v_uv;
out vec4 frag_color;

uniform float u_time;   // tilt angle in radians
uniform float u_alpha;
uniform vec2 u_size;    // quad size in physical pixels
uniform float u_pad;    // scale * pixels_per_point

// Exact signed distance to a 7-vertex arrow polygon (tip at origin, y pointing down)
float sd_arrow(vec2 p) {
    vec2 v[7];
    v[0] = vec2( 0.0,  0.0);   // tip
    v[1] = vec2( 0.0, 17.5);   // left corner
    v[2] = vec2( 4.3, 13.6);   // inner left notch
    v[3] = vec2( 7.4, 19.6);   // tail bottom-left
    v[4] = vec2( 9.9, 18.3);   // tail bottom-right
    v[5] = vec2( 6.8, 12.3);   // inner right notch
    v[6] = vec2(12.6, 11.9);   // right wing

    float d = dot(p - v[0], p - v[0]);
    float s = 1.0;
    for (int i = 0, j = 6; i < 7; j = i, i++) {
        vec2 e = v[j] - v[i];
        vec2 w = p - v[i];
        vec2 b = w - e * clamp(dot(w, e) / dot(e, e), 0.0, 1.0);
        d = min(d, dot(b, b));
        bvec3 c = bvec3(p.y >= v[i].y, p.y < v[j].y, e.x * w.y > e.y * w.x);
        if (all(c) || all(not(c))) s *= -1.0;
    }
    return s * sqrt(d);
}

void main() {
    // OpenGL v_uv.y = 0 is bottom, 1 is top. Convert to top-down pixels relative to quad center.
    vec2 px = vec2(v_uv.x * u_size.x, (1.0 - v_uv.y) * u_size.y);
    // Hotspot sits at quad center so rotating by u_time (tilt) never clips
    vec2 rel = px - u_size * 0.5;

    // Un-rotate by -tilt so arrow tilts clockwise for positive tilt
    float c = cos(-u_time);
    float s = sin(-u_time);
    vec2 rot = vec2(rel.x * c - rel.y * s, rel.x * s + rel.y * c);

    float scale = max(u_pad, 0.5);
    vec2 local = rot / scale;

    // Signed distance in physical pixels, with smooth rounded outer corners (r = 0.75 local units)
    float sd_local = sd_arrow(local) - 0.75;
    float sd_px = sd_local * scale;

    // Crisp pure-white interior (sd_px <= 0)
    float fill_mask = 1.0 - smoothstep(-0.55, 0.55, sd_px);

    // Thin, crisp, uniform rounded mint-green stroke (~1.45 physical px * dpi)
    float stroke_w = 1.45 * (scale / 1.32);
    float stroke_outer = 1.0 - smoothstep(stroke_w - 0.55, stroke_w + 0.55, sd_px);
    float stroke_mask = clamp(stroke_outer - fill_mask, 0.0, 1.0);

    // Subtle smooth single-pass exponential drop-shadow glow outside the stroke (zero lumps!)
    float out_d = max(sd_px - stroke_w, 0.0);
    float glow_a = exp(-out_d / (4.4 * (scale / 1.32))) * 0.44 * (1.0 - stroke_outer);
    // Fade smoothly to 0 before quad edge so there is never a hard clip box
    float max_r = min(u_size.x, u_size.y) * 0.5;
    float radial_fade = 1.0 - smoothstep(max_r - 6.0, max_r, length(rel));
    glow_a *= radial_fade;

    if (fill_mask <= 0.001 && stroke_mask <= 0.001 && glow_a <= 0.001) discard;

    vec3 col_white  = vec3(1.0, 1.0, 1.0);
    vec3 col_stroke = vec3(0.36, 0.94, 0.62);
    vec3 col_glow   = vec3(0.38, 0.95, 0.64);

    vec3 premul = (col_white * fill_mask + col_stroke * stroke_mask + col_glow * glow_a) * u_alpha;
    float total_a = clamp((fill_mask + stroke_mask + glow_a) * u_alpha, 0.0, 1.0);
    frag_color = vec4(premul, total_a);
}
"#;

const PILL_FRAG_SRC: &str = r#"#version 330 core
in vec2 v_uv;
out vec4 frag_color;

uniform float u_time;
uniform float u_alpha;
uniform vec2 u_size;
uniform float u_pad;

float hash12(vec2 p) {
    vec3 p3 = fract(vec3(p.xyx) * 0.1031);
    p3 += dot(p3, p3.yzx + 33.33);
    return fract((p3.x + p3.y) * p3.z);
}

// Signed distance to a true capsule/pill centered at origin
float sd_pill(vec2 p, vec2 half_size) {
    float r = min(half_size.x, half_size.y);
    vec2 q = abs(p) - (half_size - vec2(r));
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

void main() {
    vec2 p = (v_uv - 0.5) * u_size;
    vec2 half_size = max(u_size * 0.5 - vec2(u_pad), vec2(2.0));
    float d = sd_pill(p, half_size);

    // Smooth anti-aliased pill interior mask (1px feather)
    float body_mask = 1.0 - smoothstep(-0.6, 0.6, d);

    // Smooth subtle exponential outer glow (same math as screen-edge vignette, no hard echo ring)
    float out_d = max(d, 0.0);
    float edge_fade = 1.0 - smoothstep(u_pad * 0.65, u_pad, out_d);
    float glow_a = exp(-out_d / 4.8) * 0.34 * edge_fade * (1.0 - body_mask);

    if (body_mask <= 0.001 && glow_a <= 0.001) discard;

    // Fluid animated green liquid-aurora flow across the pill
    float t = u_time;
    vec2 uv = clamp((p + half_size) / (half_size * 2.0), 0.0, 1.0);
    float f1 = sin(uv.x * 5.2 - t * 1.35 + sin(uv.y * 3.8 + t * 0.85) * 0.9);
    float f2 = cos(uv.x * 3.1 + t * 0.92 - uv.y * 2.6);
    float f3 = sin((uv.x + uv.y) * 4.4 - t * 1.75);
    float flow = clamp(0.5 + 0.28 * f1 + 0.16 * f2 + 0.10 * f3, 0.0, 1.0);

    vec3 c_deep   = vec3(0.07, 0.36, 0.23);
    vec3 c_mid    = vec3(0.13, 0.58, 0.37);
    vec3 c_bright = vec3(0.28, 0.78, 0.52);

    vec3 body_col = mix(c_deep, c_mid, smoothstep(0.15, 0.75, flow));
    body_col = mix(body_col, c_bright, smoothstep(0.55, 1.0, flow) * 0.65);

    // Subtle top specular glass sheen
    float sheen = smoothstep(0.45, 1.0, uv.y) * 0.14;
    body_col += vec3(0.55, 1.0, 0.78) * sheen;

    // Crisp luminous inner rim border
    float border = smoothstep(-1.8, -0.5, d) * body_mask;
    vec3 rim_col = vec3(0.68, 1.0, 0.84);
    body_col = mix(body_col, rim_col, border * 0.45);

    vec3 glow_col = vec3(0.38, 0.94, 0.64);

    float dither = (hash12(gl_FragCoord.xy + fract(t) * 13.0) - 0.5) / 255.0;
    float body_a = body_mask * 0.94;
    float total_a = clamp((body_a + glow_a) * u_alpha + dither, 0.0, 1.0);
    vec3 premul = (body_col * body_a + glow_col * glow_a) * u_alpha;
    frag_color = vec4(premul, total_a);
}
"#;

struct ShaderProg {
    program: glow::Program,
    u_time: Option<glow::UniformLocation>,
    u_alpha: Option<glow::UniformLocation>,
    u_size: Option<glow::UniformLocation>,
    u_pad: Option<glow::UniformLocation>,
}

#[link(name = "opengl32")]
extern "system" {
    fn wglGetProcAddress(name: *const u8) -> *const c_void;
}

const WGL_ACCESS_READ_ONLY_NV: u32 = 0x0000;

struct WglDxFns {
    open_device: unsafe extern "system" fn(*mut c_void) -> isize,
    close_device: unsafe extern "system" fn(isize) -> i32,
    register_object: unsafe extern "system" fn(isize, *mut c_void, u32, u32, u32) -> isize,
    unregister_object: unsafe extern "system" fn(isize, isize) -> i32,
    lock_objects: unsafe extern "system" fn(isize, i32, *mut isize) -> i32,
    unlock_objects: unsafe extern "system" fn(isize, i32, *mut isize) -> i32,
}

impl WglDxFns {
    unsafe fn load() -> Option<Self> {
        let get = |name: &[u8]| -> Option<*const c_void> {
            let p = wglGetProcAddress(name.as_ptr());
            if p.is_null() { None } else { Some(p) }
        };
        Some(Self {
            open_device: std::mem::transmute(get(b"wglDXOpenDeviceNV\0")?),
            close_device: std::mem::transmute(get(b"wglDXCloseDeviceNV\0")?),
            register_object: std::mem::transmute(get(b"wglDXRegisterObjectNV\0")?),
            unregister_object: std::mem::transmute(get(b"wglDXUnregisterObjectNV\0")?),
            lock_objects: std::mem::transmute(get(b"wglDXLockObjectsNV\0")?),
            unlock_objects: std::mem::transmute(get(b"wglDXUnlockObjectsNV\0")?),
        })
    }
}

struct SharedDxTex {
    dx_tex: usize,
    gl_tex: glow::Texture,
    interop_obj: isize,
}

struct DxInteropState {
    fns: WglDxFns,
    d3d_device: usize,
    hdev: isize,
    generation: u64,
    textures: Vec<SharedDxTex>,
    locked: bool,
}

struct GlResources {
    vao: glow::VertexArray,
    vignette: ShaderProg,
    pill: ShaderProg,
    cursor: ShaderProg,
    dotted: ShaderProg,
    blit: glow::Program,
    interop: Option<DxInteropState>,
}

enum GlState {
    Uninit,
    Ready(GlResources),
    Failed,
}

static GL_STATE: OnceLock<Mutex<GlState>> = OnceLock::new();

fn state_lock() -> &'static Mutex<GlState> {
    GL_STATE.get_or_init(|| Mutex::new(GlState::Uninit))
}

unsafe fn compile_one(gl: &glow::Context, frag_src: &str) -> Option<ShaderProg> {
    let vs = gl.create_shader(glow::VERTEX_SHADER).ok()?;
    gl.shader_source(vs, VERT_SRC);
    gl.compile_shader(vs);
    if !gl.get_shader_compile_status(vs) {
        gl.delete_shader(vs);
        return None;
    }

    let fs = gl.create_shader(glow::FRAGMENT_SHADER).ok()?;
    gl.shader_source(fs, frag_src);
    gl.compile_shader(fs);
    if !gl.get_shader_compile_status(fs) {
        gl.delete_shader(vs);
        gl.delete_shader(fs);
        return None;
    }

    let program = gl.create_program().ok()?;
    gl.attach_shader(program, vs);
    gl.attach_shader(program, fs);
    gl.link_program(program);
    gl.detach_shader(program, vs);
    gl.detach_shader(program, fs);
    gl.delete_shader(vs);
    gl.delete_shader(fs);

    if !gl.get_program_link_status(program) {
        gl.delete_program(program);
        return None;
    }

    let u_time = gl.get_uniform_location(program, "u_time");
    let u_alpha = gl.get_uniform_location(program, "u_alpha");
    let u_size = gl.get_uniform_location(program, "u_size");
    let u_pad = gl.get_uniform_location(program, "u_pad");

    Some(ShaderProg {
        program,
        u_time,
        u_alpha,
        u_size,
        u_pad,
    })
}

unsafe fn init_gl(gl: &glow::Context) -> Option<GlResources> {
    let vao = gl.create_vertex_array().ok()?;
    let vignette = compile_one(gl, VIGNETTE_FRAG_SRC)?;
    let pill = compile_one(gl, PILL_FRAG_SRC)?;
    let cursor = compile_one(gl, CURSOR_FRAG_SRC)?;
    let dotted = compile_one(gl, DOTTED_FRAG_SRC)?;
    let blit = compile_one(gl, BLIT_FRAG_SRC)?.program;
    Some(GlResources {
        vao,
        vignette,
        pill,
        cursor,
        dotted,
        blit,
        interop: None,
    })
}

/// Pre-opens `WGL_NV_DX_interop2` and registers all monitor D3D11 snapshot textures at startup
/// so even the very first PrintScreen has 0 ms interop init latency and minimal peak RAM.
pub fn warmup_interop(gl: &glow::Context, d3d_device: usize, generation: u64, dx_textures: &[usize]) {
    let mut guard = state_lock().lock().unwrap();
    if matches!(*guard, GlState::Uninit) {
        *guard = match unsafe { init_gl(gl) } {
            Some(res) => GlState::Ready(res),
            None => GlState::Failed,
        };
    }
    let GlState::Ready(res) = &mut *guard else {
        return;
    };
    unsafe {
        if res.interop.is_none() {
            if let Some(fns) = WglDxFns::load() {
                let hdev = (fns.open_device)(d3d_device as *mut c_void);
                if hdev != 0 {
                    res.interop = Some(DxInteropState {
                        fns,
                        d3d_device,
                        hdev,
                        generation,
                        textures: Vec::new(),
                        locked: false,
                    });
                }
            }
        }
        let Some(io) = res.interop.as_mut() else {
            return;
        };
        for &dx_tex in dx_textures {
            if io.textures.iter().any(|t| t.dx_tex == dx_tex) {
                continue;
            }
            let Ok(gl_tex) = gl.create_texture() else {
                continue;
            };
            gl.bind_texture(glow::TEXTURE_2D, Some(gl_tex));
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
            gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
            gl.bind_texture(glow::TEXTURE_2D, None);

            let hobj = (io.fns.register_object)(
                io.hdev,
                dx_tex as *mut c_void,
                gl_tex.0.get(),
                glow::TEXTURE_2D,
                WGL_ACCESS_READ_ONLY_NV,
            );
            if hobj == 0 {
                gl.delete_texture(gl_tex);
            } else {
                io.textures.push(SharedDxTex {
                    dx_tex,
                    gl_tex,
                    interop_obj: hobj,
                });
            }
        }
    }
}

/// Returns true if the current OpenGL driver supports `WGL_NV_DX_interop2` (checked lazily on first call).
pub fn supports_dx_interop() -> bool {
    static SUPPORTED: OnceLock<bool> = OnceLock::new();
    *SUPPORTED.get_or_init(|| unsafe { WglDxFns::load().is_some() })
}

/// Unregisters all `WGL_NV_DX_interop2` textures and closes the interop device so DXGI/D3D11
/// can be torn down cleanly to release idle VRAM.
pub fn release_interop(gl: &glow::Context) {
    let mut guard = state_lock().lock().unwrap();
    let GlState::Ready(res) = &mut *guard else {
        return;
    };
    if let Some(mut old) = res.interop.take() {
        unsafe {
            if old.locked && !old.textures.is_empty() {
                let mut objs: Vec<isize> = old.textures.iter().map(|t| t.interop_obj).collect();
                (old.fns.unlock_objects)(old.hdev, objs.len() as i32, objs.as_mut_ptr());
                old.locked = false;
            }
            for t in old.textures {
                (old.fns.unregister_object)(old.hdev, t.interop_obj);
                gl.delete_texture(t.gl_tex);
            }
            (old.fns.close_device)(old.hdev);
        }
    }
}

/// Unlocks all `WGL_NV_DX_interop2` textures so D3D11 can safely readback or update them.
/// Called once when leaving the active overlay (instead of locking/unlocking 165 times/sec!).
pub fn unlock_interop() {
    let mut guard = state_lock().lock().unwrap();
    let GlState::Ready(res) = &mut *guard else {
        return;
    };
    let Some(io) = res.interop.as_mut() else {
        return;
    };
    if io.locked && !io.textures.is_empty() {
        let mut objs: Vec<isize> = io.textures.iter().map(|t| t.interop_obj).collect();
        unsafe {
            (io.fns.unlock_objects)(io.hdev, objs.len() as i32, objs.as_mut_ptr());
        }
        io.locked = false;
    }
}

/// Renders a D3D11 `ID3D11Texture2D` directly onto `rect` in OpenGL via `WGL_NV_DX_interop2`
/// (zero CPU RAM, zero CPU swizzle, zero PCIe upload, and session-level lock = zero per-frame sync!).
pub fn paint_shared_desktop(
    p: &egui::Painter,
    rect: Rect,
    d3d_device: usize,
    generation: u64,
    dx_tex: usize,
) {
    if rect.width() < 1.0 || rect.height() < 1.0 || d3d_device == 0 || dx_tex == 0 {
        return;
    }
    let callback = PaintCallback {
        rect,
        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
            let gl = painter.gl();
            let mut guard = state_lock().lock().unwrap();
            if matches!(*guard, GlState::Uninit) {
                *guard = match unsafe { init_gl(gl) } {
                    Some(res) => GlState::Ready(res),
                    None => GlState::Failed,
                };
            }
            let GlState::Ready(res) = &mut *guard else {
                return;
            };
            let vp = info.viewport_in_pixels();
            if vp.width_px <= 0 || vp.height_px <= 0 {
                return;
            }

            unsafe {
                // Lazily open WGL_NV_DX_interop2 device (or reopen if D3D device/generation changed)
                let need_reopen = match &res.interop {
                    None => true,
                    Some(io) => io.d3d_device != d3d_device || io.generation != generation,
                };
                if need_reopen {
                    if let Some(old) = res.interop.take() {
                        for t in old.textures {
                            (old.fns.unregister_object)(old.hdev, t.interop_obj);
                            gl.delete_texture(t.gl_tex);
                        }
                        (old.fns.close_device)(old.hdev);
                    }
                    if let Some(fns) = WglDxFns::load() {
                        let hdev = (fns.open_device)(d3d_device as *mut c_void);
                        if hdev != 0 {
                            res.interop = Some(DxInteropState {
                                fns,
                                d3d_device,
                                hdev,
                                generation,
                                textures: Vec::new(),
                                locked: false,
                            });
                        }
                    }
                }

                let Some(io) = res.interop.as_mut() else {
                    return;
                };

                // Look up or register this monitor's D3D11 snapshot texture once
                let pos = io.textures.iter().position(|t| t.dx_tex == dx_tex);
                let idx = match pos {
                    Some(i) => i,
                    None => {
                        let Ok(gl_tex) = gl.create_texture() else {
                            return;
                        };
                        gl.bind_texture(glow::TEXTURE_2D, Some(gl_tex));
                        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, glow::LINEAR as i32);
                        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, glow::LINEAR as i32);
                        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
                        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
                        gl.bind_texture(glow::TEXTURE_2D, None);

                        let gl_id = gl_tex.0.get();
                        let hobj = (io.fns.register_object)(
                            io.hdev,
                            dx_tex as *mut c_void,
                            gl_id,
                            glow::TEXTURE_2D,
                            WGL_ACCESS_READ_ONLY_NV,
                        );
                        if hobj == 0 {
                            gl.delete_texture(gl_tex);
                            return;
                        }
                        io.textures.push(SharedDxTex {
                            dx_tex,
                            gl_tex,
                            interop_obj: hobj,
                        });
                        io.textures.len() - 1
                    }
                };

                // Lock all registered interop textures ONCE per capture session (no 165Hz sync fence!)
                if !io.locked && !io.textures.is_empty() {
                    let mut objs: Vec<isize> = io.textures.iter().map(|t| t.interop_obj).collect();
                    if (io.fns.lock_objects)(io.hdev, objs.len() as i32, objs.as_mut_ptr()) != 0 {
                        io.locked = true;
                    }
                }

                if io.locked {
                    let gl_tex = io.textures[idx].gl_tex;
                    gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
                    gl.disable(glow::BLEND);
                    gl.use_program(Some(res.blit));
                    gl.active_texture(glow::TEXTURE0);
                    gl.bind_texture(glow::TEXTURE_2D, Some(gl_tex));
                    gl.bind_vertex_array(Some(res.vao));
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                    gl.bind_vertex_array(None);
                    gl.bind_texture(glow::TEXTURE_2D, None);
                    gl.use_program(None);
                    gl.enable(glow::BLEND);
                }
            }
        })),
    };
    p.add(callback);
}

#[derive(Clone, Copy)]
enum Kind {
    Pill,
    Cursor,
    Dotted,
}

fn draw_shader(p: &egui::Painter, rect: Rect, time_s: f32, alpha: f32, param: f32, kind: Kind) {
    let callback = PaintCallback {
        rect,
        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
            let gl = painter.gl();
            let mut guard = state_lock().lock().unwrap();
            if matches!(*guard, GlState::Uninit) {
                *guard = match unsafe { init_gl(gl) } {
                    Some(res) => GlState::Ready(res),
                    None => GlState::Failed,
                };
            }
            let GlState::Ready(res) = &*guard else {
                return;
            };

            let vp = info.viewport_in_pixels();
            if vp.width_px <= 0 || vp.height_px <= 0 {
                return;
            }
            let prog = match kind {
                Kind::Pill => &res.pill,
                Kind::Cursor => &res.cursor,
                Kind::Dotted => &res.dotted,
            };

            unsafe {
                gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
                gl.enable(glow::BLEND);
                gl.blend_equation_separate(glow::FUNC_ADD, glow::FUNC_ADD);
                gl.blend_func_separate(
                    glow::ONE,
                    glow::ONE_MINUS_SRC_ALPHA,
                    glow::ONE_MINUS_DST_ALPHA,
                    glow::ONE,
                );
                gl.use_program(Some(prog.program));
                gl.uniform_1_f32(prog.u_time.as_ref(), time_s);
                gl.uniform_1_f32(prog.u_alpha.as_ref(), alpha);
                gl.uniform_2_f32(prog.u_size.as_ref(), vp.width_px as f32, vp.height_px as f32);
                if let Some(u_pad) = prog.u_pad.as_ref() {
                    gl.uniform_1_f32(Some(u_pad), param * info.pixels_per_point);
                }
                gl.bind_vertex_array(Some(res.vao));
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
                gl.bind_vertex_array(None);
                gl.use_program(None);
            }
        })),
    };
    p.add(callback);
}

/// Pre-compiles all GLSL shaders at startup so the first PrintScreen has 0 ms shader compile cost.
pub fn precompile(gl: &glow::Context) {
    let mut guard = state_lock().lock().unwrap();
    if matches!(*guard, GlState::Uninit) {
        *guard = match unsafe { init_gl(gl) } {
            Some(res) => GlState::Ready(res),
            None => GlState::Failed,
        };
    }
}

/// Paints the animated light-green abstract wave vignette around a monitor rect (sharp 90° corners).
/// Uses hardware scissor on 4 thin outer edge strips so the GPU never even rasterizes the 85% empty center!
pub fn paint(p: &egui::Painter, rect: Rect, time_s: f32, alpha: f32, band_scale: f32) {
    if alpha <= 0.002 || rect.width() < 8.0 || rect.height() < 8.0 {
        return;
    }
    if matches!(*state_lock().lock().unwrap(), GlState::Failed) {
        paint_fallback_mesh(p, rect, time_s, alpha * band_scale);
        return;
    }

    let min_dim = rect.width().min(rect.height());
    let base_band = (min_dim * 0.044).clamp(26.0, 60.0) * band_scale.max(0.25);
    let strip = (base_band * 1.45 * 5.2).min(min_dim * 0.5);

    let callback = PaintCallback {
        rect,
        callback: Arc::new(egui_glow::CallbackFn::new(move |info, painter| {
            let gl = painter.gl();
            let mut guard = state_lock().lock().unwrap();
            if matches!(*guard, GlState::Uninit) {
                *guard = match unsafe { init_gl(gl) } {
                    Some(res) => GlState::Ready(res),
                    None => GlState::Failed,
                };
            }
            let GlState::Ready(res) = &*guard else {
                return;
            };
            let vp = info.viewport_in_pixels();
            if vp.width_px <= 0 || vp.height_px <= 0 {
                return;
            }
            let clip = info.clip_rect_in_pixels();
            let s_px = (strip * info.pixels_per_point).ceil() as i32;
            let s_x = s_px.min(vp.width_px / 2).max(1);
            let s_y = s_px.min(vp.height_px / 2).max(1);
            let mid_h = (vp.height_px - s_y * 2).max(0);

            // 4 non-overlapping edge strips in GL bottom-up pixel coords
            let strips = [
                (vp.left_px, vp.from_bottom_px + vp.height_px - s_y, vp.width_px, s_y), // top
                (vp.left_px, vp.from_bottom_px, vp.width_px, s_y),                     // bottom
                (vp.left_px, vp.from_bottom_px + s_y, s_x, mid_h),                     // left
                (vp.left_px + vp.width_px - s_x, vp.from_bottom_px + s_y, s_x, mid_h), // right
            ];

            unsafe {
                gl.viewport(vp.left_px, vp.from_bottom_px, vp.width_px, vp.height_px);
                gl.enable(glow::BLEND);
                gl.blend_equation_separate(glow::FUNC_ADD, glow::FUNC_ADD);
                gl.blend_func_separate(
                    glow::ONE,
                    glow::ONE_MINUS_SRC_ALPHA,
                    glow::ONE_MINUS_DST_ALPHA,
                    glow::ONE,
                );
                gl.enable(glow::SCISSOR_TEST);
                gl.use_program(Some(res.vignette.program));
                gl.uniform_1_f32(res.vignette.u_time.as_ref(), time_s);
                gl.uniform_1_f32(res.vignette.u_alpha.as_ref(), alpha);
                gl.uniform_2_f32(res.vignette.u_size.as_ref(), vp.width_px as f32, vp.height_px as f32);
                if let Some(u_pad) = res.vignette.u_pad.as_ref() {
                    gl.uniform_1_f32(Some(u_pad), band_scale);
                }
                gl.bind_vertex_array(Some(res.vao));
                for (sx, sy, sw, sh) in strips {
                    if sw > 0 && sh > 0 {
                        // Intersect with egui's clip rect
                        let x0 = sx.max(clip.left_px);
                        let y0 = sy.max(clip.from_bottom_px);
                        let x1 = (sx + sw).min(clip.left_px + clip.width_px);
                        let y1 = (sy + sh).min(clip.from_bottom_px + clip.height_px);
                        if x1 > x0 && y1 > y0 {
                            gl.scissor(x0, y0, x1 - x0, y1 - y0);
                            gl.draw_arrays(glow::TRIANGLES, 0, 3);
                        }
                    }
                }
                gl.scissor(clip.left_px, clip.from_bottom_px, clip.width_px, clip.height_px);
                gl.bind_vertex_array(None);
                gl.use_program(None);
            }
        })),
    };
    p.add(callback);
}

/// Paints a true rounded pill capsule filled with a subtle fluid animated green gradient
/// and a smooth exponential outer glow (zero hard echo ring).
pub fn paint_fluid_pill(p: &egui::Painter, rect: Rect, time_s: f32, alpha: f32) {
    if alpha <= 0.002 || rect.width() < 8.0 || rect.height() < 8.0 {
        return;
    }
    if matches!(*state_lock().lock().unwrap(), GlState::Failed) {
        let r = Rounding::same(rect.height() * 0.5);
        p.rect_filled(rect, r, Color32::from_rgba_unmultiplied(32, 132, 84, (235.0 * alpha) as u8));
        p.rect_stroke(
            rect,
            r,
            Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(168, 255, 208, (140.0 * alpha) as u8)),
        );
        return;
    }
    draw_shader(p, rect.expand(PILL_GLOW_PAD), time_s, alpha, PILL_GLOW_PAD, Kind::Pill);
}

/// Paints the glowing marching-dashes selection border in a single GPU pass (0 CPU tessellation!).
pub fn paint_dotted_rect(p: &egui::Painter, rect: Rect, time_s: f32, alpha: f32) {
    if alpha <= 0.002 || rect.width() < 2.0 || rect.height() < 2.0 {
        return;
    }
    if matches!(*state_lock().lock().unwrap(), GlState::Failed) {
        p.rect_stroke(rect, Rounding::ZERO, Stroke::new(1.5_f32, Color32::from_rgb(132, 255, 184)));
        return;
    }
    draw_shader(p, rect.expand(DOTTED_GLOW_PAD), time_s, alpha, DOTTED_GLOW_PAD, Kind::Dotted);
}

/// Paints the SDF pure-white arrow cursor with a crisp rounded thin mint-green stroke
/// and silky single-pass drop-shadow glow (zero vertex lumps, exact hotspot at `pos`).
pub fn paint_cursor(p: &egui::Painter, pos: Pos2, tilt_rad: f32, scale: f32, alpha: f32) {
    if alpha <= 0.002 {
        return;
    }
    // Quad centered exactly on `pos` (hotspot) with plenty of room for arrow + glow + tilt
    let half = CURSOR_QUAD_PAD * scale.max(1.0);
    let rect = Rect::from_center_size(pos, egui::vec2(half * 2.0, half * 2.0));
    if matches!(*state_lock().lock().unwrap(), GlState::Failed) {
        p.circle_filled(pos, 4.0, Color32::WHITE);
        return;
    }
    draw_shader(p, rect, tilt_rad, alpha, scale, Kind::Cursor);
}

/// Pure-egui feathered edge mesh fallback if GLSL ever fails to compile.
fn paint_fallback_mesh(p: &egui::Painter, r: Rect, time_s: f32, alpha: f32) {
    let pulse = 0.85 + 0.15 * (time_s * 2.2).sin();
    let depth = 44.0 * pulse;
    let outer = Color32::from_rgba_unmultiplied(110, 245, 168, (175.0 * alpha) as u8);
    let inner = Color32::TRANSPARENT;

    let mut mesh = Mesh::default();
    let push_quad = |m: &mut Mesh, a: Pos2, b: Pos2, c: Pos2, d: Pos2, ca: Color32, cb: Color32, cc: Color32, cd: Color32| {
        let base = m.vertices.len() as u32;
        for (pos, col) in [(a, ca), (b, cb), (c, cc), (d, cd)] {
            m.vertices.push(Vertex {
                pos,
                uv: egui::epaint::WHITE_UV,
                color: col,
            });
        }
        m.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    };

    let ir = r.shrink(depth.min(r.width() * 0.4).min(r.height() * 0.4));
    push_quad(&mut mesh, r.left_top(), r.right_top(), ir.right_top(), ir.left_top(), outer, outer, inner, inner);
    push_quad(&mut mesh, ir.left_bottom(), ir.right_bottom(), r.right_bottom(), r.left_bottom(), inner, inner, outer, outer);
    push_quad(&mut mesh, r.left_top(), ir.left_top(), ir.left_bottom(), r.left_bottom(), outer, inner, inner, outer);
    push_quad(&mut mesh, ir.right_top(), r.right_top(), r.right_bottom(), ir.right_bottom(), inner, outer, outer, inner);
    p.add(Shape::mesh(mesh));
}
