// Time-series panels drawn straight from a ring texture of per-hop values, so the
// CPU uploads one column per analysis hop instead of rebuilding geometry every frame.

struct Timeline {
    screen: vec2f,
    // Texture column (fractional) shown at the right edge.
    head: f32,
    // Ring texture width, and how many of its columns the panel spans.
    columns: f32,
    visible: f32,
    pad: f32,
}

@group(0) @binding(0) var<uniform> tl: Timeline;
@group(0) @binding(1) var series: texture_2d<f32>;

struct Inst {
    @location(0) lo: vec2f,
    @location(1) hi: vec2f,
    @location(2) fill_top: vec4f,
    @location(3) fill_bottom: vec4f,
    @location(4) line: vec4f,
    // x: row, y: second row (band max), z: mode (0 area, 1 band), w: line width px
    @location(5) params: vec4f,
}

struct Out {
    @builtin(position) clip: vec4f,
    @location(0) p: vec2f,
    @location(1) @interpolate(flat) lo: vec2f,
    @location(2) @interpolate(flat) hi: vec2f,
    @location(3) @interpolate(flat) fill_top: vec4f,
    @location(4) @interpolate(flat) fill_bottom: vec4f,
    @location(5) @interpolate(flat) line: vec4f,
    @location(6) @interpolate(flat) params: vec4f,
}

@vertex
fn vs(@builtin(vertex_index) vi: u32, inst: Inst) -> Out {
    var corners = array<vec2f, 6>(
        vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0),
        vec2f(0.0, 1.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0),
    );
    let p = mix(inst.lo, inst.hi, corners[vi]);
    var out: Out;
    out.clip = vec4f(p.x / tl.screen.x * 2.0 - 1.0, 1.0 - p.y / tl.screen.y * 2.0, 0.0, 1.0);
    out.p = p;
    out.lo = inst.lo;
    out.hi = inst.hi;
    out.fill_top = inst.fill_top;
    out.fill_bottom = inst.fill_bottom;
    out.line = inst.line;
    out.params = inst.params;
    return out;
}

fn value(row: i32, column: f32) -> f32 {
    let n = i32(tl.columns);
    let c0 = floor(column);
    let t = column - c0;
    let a = ((i32(c0) % n) + n) % n;
    let b = (a + 1) % n;
    let va = textureLoad(series, vec2i(a, row), 0).r;
    let vb = textureLoad(series, vec2i(b, row), 0).r;
    return mix(va, vb, t);
}

fn premul(c: vec4f) -> vec4f {
    return vec4f(c.rgb * c.a, c.a);
}

// Composites `top` over `bottom`, both premultiplied.
fn over(top: vec4f, bottom: vec4f) -> vec4f {
    return top + bottom * (1.0 - top.a);
}

@fragment
fn fs(in: Out) -> @location(0) vec4f {
    let size = in.hi - in.lo;
    let u = (in.p.x - in.lo.x) / size.x;
    let px_per_column = size.x / (tl.visible - 1.0);
    let column = tl.head - (1.0 - u) * (tl.visible - 1.0);
    let row = i32(in.params.x);
    let half_line = in.params.w * 0.5;

    if in.params.z < 0.5 {
        // Area under the curve, value 0..1 mapped to the full height.
        let v = clamp(value(row, column), 0.0, 1.0);
        let y = in.hi.y - v * size.y;
        let dv = (value(row, column + 0.5) - value(row, column - 0.5)) * size.y / px_per_column;
        let dist = abs(in.p.y - y) / sqrt(1.0 + dv * dv);
        var color = vec4f(0.0);
        if in.p.y >= y {
            let t = clamp((in.p.y - y) / max(in.hi.y - y, 1.0), 0.0, 1.0);
            color = premul(mix(in.fill_top, in.fill_bottom, t));
        }
        if half_line > 0.0 {
            let a = clamp(half_line + 0.5 - dist, 0.0, 1.0) * in.line.a;
            color = over(vec4f(in.line.rgb * a, a), color);
        }
        return color;
    }

    // Band between two rows holding min and max in -1..1, centred vertically.
    let mid = in.lo.y + size.y * 0.5;
    let lo_v = clamp(value(row, column), -1.0, 1.0);
    let hi_v = clamp(value(i32(in.params.y), column), -1.0, 1.0);
    let top = mid - hi_v * size.y * 0.5;
    let bottom = mid - lo_v * size.y * 0.5;
    // Keep at least a hairline so silence still reads as a line.
    let inside = clamp(min(in.p.y - top, bottom - in.p.y) + 0.75, 0.0, 1.0);
    return premul(vec4f(in.fill_top.rgb, in.fill_top.a * inside));
}
