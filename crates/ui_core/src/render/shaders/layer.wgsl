struct FrameUniforms {
    viewport: vec2<f32>,
    inv_viewport: vec2<f32>,
};

struct LayerCompositeUniform {
    rect: vec4<f32>,
    uv: vec4<f32>,
    opacity: f32,
    pad0: f32,
    pad1: f32,
    pad2: f32,
};

@group(0) @binding(0) var<uniform> frame: FrameUniforms;
@group(1) @binding(0) var<uniform> layer_u: LayerCompositeUniform;
@group(1) @binding(1) var layer_tex: texture_2d<f32>;
@group(1) @binding(2) var layer_sampler: sampler;

fn quad_uv(vi: u32) -> vec2<f32> {
    switch vi {
        case 0u: { return vec2<f32>(0.0, 0.0); }
        case 1u: { return vec2<f32>(1.0, 0.0); }
        case 2u: { return vec2<f32>(1.0, 1.0); }
        case 3u: { return vec2<f32>(0.0, 0.0); }
        case 4u: { return vec2<f32>(1.0, 1.0); }
        default: { return vec2<f32>(0.0, 1.0); }
    }
}

struct LayerVsOut {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_layer(@builtin(vertex_index) vi: u32) -> LayerVsOut {
    let corner = quad_uv(vi);
    let pos = layer_u.rect.xy + corner * layer_u.rect.zw;
    let ndc = vec2<f32>(
        pos.x * frame.inv_viewport.x * 2.0 - 1.0,
        1.0 - pos.y * frame.inv_viewport.y * 2.0,
    );
    var out: LayerVsOut;
    out.clip_pos = vec4<f32>(ndc, 0.0, 1.0);
    out.uv = mix(layer_u.uv.xy, layer_u.uv.zw, corner);
    return out;
}

@fragment
fn fs_layer(in: LayerVsOut) -> @location(0) vec4<f32> {
    let sample = textureSample(layer_tex, layer_sampler, in.uv);
    return sample * clamp(layer_u.opacity, 0.0, 1.0);
}
