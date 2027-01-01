fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i), hash(i + vec2f(1.0, 0.0)), u.x),
               mix(hash(i + vec2f(0.0, 1.0)), hash(i + vec2f(1.0, 1.0)), u.x), u.y);
}
fn fbm(p0: vec2f) -> f32 {
    var p = p0;
    var a = 0.5;
    var s = 0.0;
    for (var i = 0; i < 5; i++) {
        s += a * noise(p);
        p = mat2x2f(1.6, 1.2, -1.2, 1.6) * p;
        a *= 0.5;
    }
    return s;
}
fn stars(p: vec2f, t: f32) -> f32 {
    let c = floor(p);
    let h = hash(c);
    let o = vec2f(hash(c + 7.1), hash(c + 3.7)) * 0.7 + 0.15;
    let d = length(fract(p) - o);
    return step(0.86, h) * smoothstep(0.07, 0.0, d) * (0.5 + 0.5 * sin(t * (1.0 + 3.0 * h) + h * 50.0));
}

// uv is centred, y up, and spans -0.5..0.5 vertically.
fn synthwave(p: vec2f, t: f32, e: f32) -> vec3f {
    let hz = -0.08;
    let cyan = vec3f(0.05, 0.7, 1.0);
    let hot = g.accent.rgb;
    if (p.y < hz) {
        let depth = 0.16 / (hz - p.y + 0.004);
        let q = vec2f(p.x * depth * 3.2, depth * 2.6 + t * 1.3);
        let w = fwidth(q) * 1.2 + 0.012;
        let l = abs(fract(q - 0.5) - 0.5);
        // Lines thinner than a pixel fade out instead of shimmering.
        let line = smoothstep(w, vec2f(0.0), l) * clamp(0.25 / w, vec2f(0.0), vec2f(1.0));
        let fog = exp(-depth * 0.16);
        return mix(hot, cyan, clamp(depth * 0.12, 0.0, 1.0)) * (max(line.x, line.y) * fog * (0.8 + 2.0 * pulse()))
            + hot * 0.5 * exp(-(hz - p.y) * 26.0);
    }
    let sp = p - vec2f(0.0, 0.10);
    let r = 0.215 + 0.012 * pulse();
    let d = length(sp);
    let y = sp.y / r;
    let slit = select(step(0.0, sin(y * 28.0 + t * 1.5) + 0.75 + y * 1.1), 1.0, y > 0.25);
    let disc = smoothstep(r, r - 0.003, d) * slit;
    let sun = mix(vec3f(1.0, 0.05, 0.45), vec3f(1.0, 0.65, 0.1), clamp(y * 0.5 + 0.5, 0.0, 1.0));
    let sky = mix(hot * 0.35, vec3f(0.03, 0.0, 0.10), smoothstep(hz, 0.42, p.y));
    return sky + sun * (disc * 0.9 + 0.30 * exp(-max(d - r, 0.0) * 9.0))
        + vec3f(0.8, 0.9, 1.0) * stars(p * 34.0, t) * (1.0 - disc);
}
fn nebula(p: vec2f, t: f32, e: f32) -> vec3f {
    let q = p * 2.4;
    let a = vec2f(fbm(q + t * 0.05), fbm(q + vec2f(5.2, 1.3) - t * 0.04));
    let b = vec2f(fbm(q + 3.0 * a + vec2f(1.7, 9.2) + t * 0.09), fbm(q + 3.0 * a + vec2f(8.3, 2.8)));
    let f = fbm(q + (2.6 + 1.2 * e) * b);
    var c = mix(vec3f(0.02, 0.05, 0.25), g.accent.rgb, smoothstep(0.3, 0.8, f));
    c = mix(c, vec3f(0.0, 0.8, 0.9), smoothstep(0.45, 0.95, b.x) * 0.7);
    return c * f * f * (2.4 + 2.0 * pulse()) + stars(p * 30.0, t) * 0.9 + stars(p * 55.0, t * 1.3) * 0.5;
}
fn tunnel(p: vec2f, t: f32, e: f32) -> vec3f {
    let c = p + vec2f(sin(t * 0.31), cos(t * 0.23)) * 0.09;
    let r = length(c) + 1e-3;
    let a = atan2(c.y, c.x);
    let z = 0.32 / r + t * 1.1;
    let tw = a + sin(z * 0.35) * 0.9;
    let ring = pow(0.5 + 0.5 * cos(z * 6.2832), 14.0);
    let rib = pow(0.5 + 0.5 * cos(tw * 12.0), 22.0);
    let hue = 0.5 + 0.5 * cos(vec3f(0.0, 2.1, 4.2) + z * 0.6 + a);
    return mix(g.accent.rgb, hue, 0.5) * (ring * (1.0 + 2.0 * pulse()) + rib * 0.8) * smoothstep(0.02, 0.42, r) * 1.1;
}

@fragment fn fs_bg(in: Full) -> @location(0) vec4f {
    let p = (in.uv - 0.5) * vec2f(g.res.x / g.res.y, -1.0);
    let e = g.fx.x;
    let t = g.res.z;
    var c: vec3f;

    if (g.opts.x < 0.5) { c = synthwave(p, t, e); }
    else if (g.opts.x < 1.5) { c = nebula(p, t, e); }
    else { c = tunnel(p, t, e); }
    // Keep it dim behind the text, and let the combo turn it up.
    let k = (0.055 + 0.16 * e + 0.05 * pulse()) * min(g.fx.w, 1.5);
    if (g.opts.z > 0.5) { return vec4f(g.bg.rgb * (1.0 - (1.0 - c / (1.0 + c)) * k), 1.0); }
    return vec4f(g.bg.rgb + c * k, 1.0);
}
