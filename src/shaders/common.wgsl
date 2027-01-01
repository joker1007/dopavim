struct Globals {
    res: vec4f,     // width, height, time, px scale
    fx: vec4f,      // energy, beat phase, flash, intensity
    post: vec4f,    // shake x, shake y, aberration, glitch
    bg: vec4f,      // rgb, w: 1 when the target needs manual sRGB encoding
    accent: vec4f,  // rgb
    opts: vec4f,    // theme, crt, light background, reveal 0..1
    waves: array<vec4f, 8>, // x, y, age, strength
}
@group(0) @binding(0) var<uniform> g: Globals;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var tex: texture_2d<f32>;
@group(0) @binding(3) var tex2: texture_2d<f32>;

struct Full { @builtin(position) pos: vec4f, @location(0) uv: vec2f }

@vertex fn vs_full(@builtin(vertex_index) i: u32) -> Full {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return Full(vec4f(uv * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0), 0.0, 1.0), uv);
}

fn hash(p: vec2f) -> f32 {
    var q = fract(vec3f(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}
fn tap(uv: vec2f) -> vec3f { return textureSampleLevel(tex, samp, uv, 0.0).rgb; }
fn pulse() -> f32 { return exp(-g.fx.y * 5.0) * g.fx.x; }
