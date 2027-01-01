// 13-tap-ish downsample and tent upsample, as in dual-filter bloom.
fn down(uv: vec2f) -> vec3f {
    let t = 1.0 / vec2f(textureDimensions(tex));
    return tap(uv) * 0.25
        + (tap(uv + t * vec2f(1.0, 1.0)) + tap(uv + t * vec2f(-1.0, 1.0))
         + tap(uv + t * vec2f(1.0, -1.0)) + tap(uv + t * vec2f(-1.0, -1.0))) * 0.1875;
}
@fragment fn fs_prefilter(in: Full) -> @location(0) vec4f {
    let c = min(down(in.uv), vec3f(24.0));
    let l = max(c.r, max(c.g, c.b));
    // Ordinary text sits below the knee and stays crisp.
    return vec4f(c * (max(l - 0.85, 0.0) / max(l, 1e-4) + 0.03), 1.0);
}
@fragment fn fs_down(in: Full) -> @location(0) vec4f { return vec4f(down(in.uv), 1.0); }
@fragment fn fs_up(in: Full) -> @location(0) vec4f {
    let t = 1.0 / vec2f(textureDimensions(tex));
    var s = tap(in.uv) * 4.0;
    s += (tap(in.uv + vec2f(t.x, 0.0)) + tap(in.uv - vec2f(t.x, 0.0))
        + tap(in.uv + vec2f(0.0, t.y)) + tap(in.uv - vec2f(0.0, t.y))) * 2.0;
    s += tap(in.uv + t) + tap(in.uv - t) + tap(in.uv + vec2f(t.x, -t.y)) + tap(in.uv + vec2f(-t.x, t.y));
    return vec4f(s / 16.0 * 0.8, 1.0);
}

fn encode(c: vec3f) -> vec3f {
    return select(1.055 * pow(c, vec3f(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3f(0.0031308));
}

@fragment fn fs_composite(in: Full) -> @location(0) vec4f {
    let res = g.res.xy;
    let t = g.res.z;
    var uv = in.uv;
    var edge = 1.0;
    if (g.opts.y > 0.5) { // curved CRT glass
        var c = uv * 2.0 - 1.0;
        c *= 1.0 + 0.028 * c.yx * c.yx;
        uv = c * 0.5 + 0.5;
        let e = smoothstep(vec2f(0.0), vec2f(0.004), uv) * smoothstep(vec2f(1.0), vec2f(0.996), uv);
        edge = e.x * e.y;
    }
    uv += g.post.xy / res;

    // Glitch: horizontal bands jump sideways.
    let gl = g.post.w;
    let band = floor(uv.y * 38.0 + hash(vec2f(floor(t * 24.0), 3.0)) * 9.0);
    let r = hash(vec2f(band, floor(t * 24.0)));
    uv.x += step(1.0 - gl * 0.45, r) * (hash(vec2f(band, 9.0)) - 0.5) * 0.09 * gl;

    // Shockwaves refract the picture as they pass.
    var ring = 0.0;
    var push = vec2f(0.0);
    for (var i = 0; i < 8; i++) {
        let w = g.waves[i];
        if (w.w <= 0.0) { continue; }
        let d = uv * res - w.xy;
        let l = length(d) + 1e-3;
        let x = (l - w.z * 1500.0 * g.res.w) / (70.0 * g.res.w);
        let k = exp(-x * x) * w.w * exp(-w.z * 3.2);
        push += d / l * k * x * 26.0 * g.res.w;
        ring += k;
    }
    uv -= push / res;

    let ab = (g.post.z + ring * 2.5) * g.res.w;
    let dir = (uv - 0.5) * 2.0 * ab / res + push * 0.12 / res;
    var c = vec3f(tap(uv + dir).r, tap(uv).g, tap(uv - dir).b);
    c += textureSampleLevel(tex2, samp, uv, 0.0).rgb * 0.55 * g.fx.w * (1.0 - g.opts.z);
    c += (1.0 - 0.7 * g.opts.z) * g.accent.rgb * (ring * 0.10 + g.fx.z * 0.16);

    if (g.opts.y > 0.5) {
        c *= 0.94 + 0.06 * sin(in.uv.y * res.y * 3.14159 / max(1.5 * g.res.w, 1.5));
    }
    let v = in.uv * (1.0 - in.uv);
    if (g.opts.z < 0.5) { c *= mix(0.72, 1.0, clamp(pow(v.x * v.y * 16.0, 0.22), 0.0, 1.0)); }
    c += (hash(in.pos.xy + fract(t) * 61.0) - 0.5) * 0.006;

    // Boot: the picture opens from a bright horizontal line.
    let o = g.opts.w;
    if (o < 1.0) {
        let h = o * o * 0.55;
        let y = abs(in.uv.y - 0.5);
        c = c * step(y, h) + g.accent.rgb * 3.0 * exp(-abs(y - h) * 90.0) * (1.0 - o);
    }
    // Identity below 0.8 so the colour scheme survives; a shoulder above.
    let hi = 0.8 + 0.2 * (1.0 - exp(-(c - 0.8) / 0.2));
    c = clamp(select(hi, c, c < vec3f(0.8)), vec3f(0.0), vec3f(1.0)) * edge;
    if (g.bg.w > 0.5) { c = encode(c); }
    return vec4f(c, 1.0);
}
