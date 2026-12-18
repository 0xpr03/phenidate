struct Params {
    screen: vec2f,
    lo: vec2f,
    hi: vec2f,
    // Texture column of the newest data plus sub-column scroll offset, in columns.
    head: f32,
    // Ring texture width, and how many of its columns the panel spans.
    columns: f32,
    visible: f32,
    pad: f32,
}

@group(0) @binding(0) var<uniform> params: Params;
@group(0) @binding(1) var tex: texture_2d<f32>;
@group(0) @binding(2) var samp: sampler;

struct Out {
    @builtin(position) clip: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> Out {
    var corners = array<vec2f, 6>(
        vec2f(0.0, 0.0), vec2f(1.0, 0.0), vec2f(0.0, 1.0),
        vec2f(0.0, 1.0), vec2f(1.0, 0.0), vec2f(1.0, 1.0),
    );
    let c = corners[vi];
    let p = mix(params.lo, params.hi, c);
    var out: Out;
    out.clip = vec4f(p.x / params.screen.x * 2.0 - 1.0, 1.0 - p.y / params.screen.y * 2.0, 0.0, 1.0);
    out.uv = c;
    return out;
}

// Polynomial fit of matplotlib's "magma".
fn magma(t: f32) -> vec3f {
    let c0 = vec3f(-0.002136485053939582, -0.000749655052795221, -0.005386127855323933);
    let c1 = vec3f(0.2516605407371642, 0.6775232436837668, 2.494026599312351);
    let c2 = vec3f(8.353717279216625, -3.577719514958484, 0.3144679030132573);
    let c3 = vec3f(-27.66873308576866, 14.26473078096533, -13.64921318813922);
    let c4 = vec3f(52.17613981234068, -27.94360607168351, 12.94416944238394);
    let c5 = vec3f(-50.76852536473588, 29.04658282127291, 4.23415299384598);
    let c6 = vec3f(18.65570506591883, -11.48977351997711, -5.601961508734096);
    return c0 + t * (c1 + t * (c2 + t * (c3 + t * (c4 + t * (c5 + t * c6)))));
}

@fragment
fn fs(in: Out) -> @location(0) vec4f {
    let column = params.head - (1.0 - in.uv.x) * (params.visible - 1.0);
    let u = (column + 0.5) / params.columns;
    let v = in.uv.y;
    let x = textureSample(tex, samp, vec2f(u, v)).r;
    let t = pow(clamp(x, 0.0, 1.0), 1.4);
    return vec4f(clamp(magma(t), vec3f(0.0), vec3f(1.0)), 1.0);
}
