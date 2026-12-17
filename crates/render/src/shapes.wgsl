struct Screen {
    size: vec2f,
    scale: f32,
    _pad: f32,
}

@group(0) @binding(0) var<uniform> screen: Screen;

fn to_clip(p: vec2f) -> vec4f {
    return vec4f(p.x / screen.size.x * 2.0 - 1.0, 1.0 - p.y / screen.size.y * 2.0, 0.0, 1.0);
}

// kind: 0 filled rounded rect (a = min, b = max, z = corner radius)
//       1 segment (a, b, y = thickness)
//       2 disc (a = centre, y = radius)
//       3 rounded rect outline (a = min, b = max, y = thickness, z = corner radius)
// w = glow radius in px (0 = none)
struct Prim {
    @location(0) a: vec2f,
    @location(1) b: vec2f,
    @location(2) color: vec4f,
    @location(3) params: vec4f,
}

struct PrimOut {
    @builtin(position) clip: vec4f,
    @location(0) p: vec2f,
    @location(1) @interpolate(flat) a: vec2f,
    @location(2) @interpolate(flat) b: vec2f,
    @location(3) @interpolate(flat) color: vec4f,
    @location(4) @interpolate(flat) params: vec4f,
}

@vertex
fn vs_prim(@builtin(vertex_index) vi: u32, prim: Prim) -> PrimOut {
    let kind = u32(prim.params.x);
    var lo = min(prim.a, prim.b);
    var hi = max(prim.a, prim.b);
    if kind == 2u {
        lo = prim.a - vec2f(prim.params.y);
        hi = prim.a + vec2f(prim.params.y);
    }
    let pad = prim.params.y + prim.params.w * 4.0 + 1.5;
    lo -= vec2f(pad);
    hi += vec2f(pad);
    var corners = array<vec2f, 6>(
        vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0),
        vec2f(0.0, 1.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0),
    );
    let p = mix(lo, hi, corners[vi]);
    var out: PrimOut;
    out.clip = to_clip(p);
    out.p = p;
    out.a = prim.a;
    out.b = prim.b;
    out.color = prim.color;
    out.params = prim.params;
    return out;
}

fn sd_round_box(p: vec2f, lo: vec2f, hi: vec2f, r: f32) -> f32 {
    let c = (lo + hi) * 0.5;
    let half = (hi - lo) * 0.5;
    let q = abs(p - c) - half + vec2f(r);
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

@fragment
fn fs_prim(in: PrimOut) -> @location(0) vec4f {
    let kind = u32(in.params.x);
    var d: f32;
    if kind == 0u {
        d = sd_round_box(in.p, in.a, in.b, in.params.z);
    } else if kind == 1u {
        let pa = in.p - in.a;
        let ba = in.b - in.a;
        let h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-6), 0.0, 1.0);
        d = length(pa - ba * h) - in.params.y * 0.5;
    } else if kind == 2u {
        d = length(in.p - in.a) - in.params.y;
    } else {
        d = abs(sd_round_box(in.p, in.a, in.b, in.params.z)) - in.params.y * 0.5;
    }
    var alpha = clamp(0.5 - d, 0.0, 1.0);
    if in.params.w > 0.0 {
        alpha = max(alpha, 0.55 * exp(-max(d, 0.0) / in.params.w));
    }
    return vec4f(in.color.rgb * in.color.a * alpha, in.color.a * alpha);
}

struct Vert {
    @location(0) pos: vec2f,
    @location(1) color: vec4f,
}

struct VertOut {
    @builtin(position) clip: vec4f,
    @location(0) color: vec4f,
}

@vertex
fn vs_tri(v: Vert) -> VertOut {
    var out: VertOut;
    out.clip = to_clip(v.pos);
    out.color = v.color;
    return out;
}

@fragment
fn fs_tri(in: VertOut) -> @location(0) vec4f {
    return vec4f(in.color.rgb * in.color.a, in.color.a);
}
