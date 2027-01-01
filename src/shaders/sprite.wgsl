struct Inst {
    @location(0) a: vec4f,     // pos, size — or the first two corners of a free quad
    @location(1) b: vec4f,     // atlas uv — or the last two corners
    @location(2) color: vec4f, // linear rgb, alpha
    @location(3) misc: vec4f,  // kind, emission, rotation, parameter
    @location(4) clip: vec4f,  // x0, y0, x1, y1
}
struct Out {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
    @location(1) q: vec2f,
    @location(2) @interpolate(flat) color: vec4f,
    @location(3) @interpolate(flat) misc: vec4f,
    @location(4) @interpolate(flat) clip: vec4f,
    @location(5) @interpolate(flat) size: vec2f,
}

@vertex fn vs_sprite(@builtin(vertex_index) i: u32, s: Inst) -> Out {
    let q = array(vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0),
                  vec2f(0.0, 1.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0))[i];
    var p: vec2f;
    if (s.misc.x == 6.0) {
        p = mix(mix(s.a.xy, s.a.zw, q.x), mix(s.b.xy, s.b.zw, q.x), q.y);
    } else {
        let l = (q - 0.5) * s.a.zw;
        let c = cos(s.misc.z);
        let n = sin(s.misc.z);
        p = s.a.xy + s.a.zw * 0.5 + vec2f(l.x * c - l.y * n, l.x * n + l.y * c);
    }
    let ndc = p / g.res.xy * vec2f(2.0, -2.0) + vec2f(-1.0, 1.0);
    return Out(vec4f(ndc, 0.0, 1.0), mix(s.b.xy, s.b.zw, q), q, s.color, s.misc, s.clip, s.a.zw);
}

// Adding light to a light background only washes it out, so paint there instead.
fn light(c: vec3f, glow: f32, a: f32) -> vec4f {
    if (g.opts.z > 0.5) { return vec4f(c * a, a) * 0.8; }
    return vec4f(c * glow * a, 0.0);
}

// Output is premultiplied; alpha 0 makes a sprite purely additive.
@fragment fn fs_sprite(in: Out) -> @location(0) vec4f {
    let p = in.pos.xy;
    if (p.x < in.clip.x || p.y < in.clip.y || p.x > in.clip.z || p.y > in.clip.w) { discard; }
    let kind = i32(in.misc.x);
    let glow = 1.0 + in.misc.y * (1.0 - g.opts.z);
    let c = in.color;
    let t = textureSampleLevel(tex, samp, in.uv, 0.0);
    switch kind {
        case 0: { // glyph mask
            let a = t.a * c.a;
            return vec4f(c.rgb * glow * a, a);
        }
        case 1: { // colour emoji
            let a = t.a * c.a;
            return vec4f(pow(t.rgb, vec3f(2.2)) * glow * a, a);
        }
        case 3: { // undercurl
            let y = in.q.y * in.size.y;
            let x = in.q.x * in.size.x;
            let mid = in.size.y * (0.5 + 0.28 * sin((p.x) * 6.2832 / (in.size.y * 2.2)));
            let a = smoothstep(in.misc.w + 0.5, in.misc.w - 0.5, abs(y - mid)) * c.a;
            return vec4f(c.rgb * glow * a, a);
        }
        case 4: { // soft particle
            let d = length(in.q - 0.5) * 2.0;
            let f = pow(max(1.0 - d, 0.0), 2.0);
            return light(c.rgb, glow, f * c.a);
        }
        case 7: { // additive bar, fading towards both ends
            let f = sin(in.q.x * 3.1416) * sin(in.q.y * 3.1416);
            return light(c.rgb, glow, f * c.a);
        }
        default: { // solid
            return vec4f(c.rgb * glow * c.a, c.a);
        }
    }
}
