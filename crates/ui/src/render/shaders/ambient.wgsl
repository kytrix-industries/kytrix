struct AmbientUniform {
    base_color: vec4<f32>,
    spot_color: vec4<f32>,
    frost_tint: vec4<f32>,
    spot_geom: vec4<f32>,
    spot_curve: vec4<f32>,
    frost_params: vec4<f32>,
};
@group(1) @binding(0) var<uniform> amb: AmbientUniform;

@vertex
fn vs_ambient(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let p = array<vec2<f32>, 3>(vec2(-1.0, 1.0), vec2(3.0, 1.0), vec2(-1.0, -3.0))[vi];
    return vec4<f32>(p, 0.0, 1.0);
}

fn eval_spotlight(uv: vec2<f32>, spread_scale: f32) -> f32 {
    let d = uv - amb.spot_geom.xy;
    let hemi = select(1.0, smoothstep(-0.03, 0.0, d.y), d.y < 0.0);
    let dy = max(d.y, 0.0);
    let inv_s = amb.spot_geom.zw / max(spread_scale, 0.1);
    let e = vec2<f32>(d.x * 2.0 * inv_s.x, dy * inv_s.y);
    let r = length(e);
    let dome_t = smoothstep(1.0, 0.0, r);
    let dome = select(0.0, pow(dome_t, amb.spot_curve.z), dome_t > 0.0001) * amb.spot_curve.y;
    let ce = vec2<f32>(d.x * 2.4 * inv_s.x, dy * 1.9 * inv_s.y);
    let core = exp(-dot(ce, ce) * 4.5) * amb.spot_curve.x;
    return hemi * (core + dome);
}

fn ign_noise(p: vec2<f32>) -> f32 {
    return fract(52.9829189 * fract(dot(p, vec2<f32>(0.06711056, 0.00583715)))) - 0.5;
}

@fragment
fn fs_ambient(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let uv = pos.xy * frame.inv_viewport;
    let py = pos.y;
    let top_h = amb.frost_params.x;
    let bot_h = amb.frost_params.y;
    var w_top = 0.0;
    if top_h > 0.5 && py < top_h {
        let t = clamp(1.0 - py / top_h, 0.0, 1.0);
        w_top = t * t * (3.0 - 2.0 * t);
    }
    let dist_bot = frame.viewport.y - py;
    var w_bot = 0.0;
    if bot_h > 0.5 && dist_bot < bot_h {
        let t = clamp(1.0 - dist_bot / bot_h, 0.0, 1.0);
        w_bot = t * t * (3.0 - 2.0 * t);
    }
    let frost_w = max(w_top, w_bot);
    var light = eval_spotlight(uv, 1.0);
    if frost_w > 0.0001 && amb.frost_params.z > 0.0001 {
        let diffused = eval_spotlight(uv, 1.0 + amb.frost_params.z * frost_w);
        light = mix(light, diffused, frost_w * 0.75);
    }
    var col = amb.base_color.rgb + amb.spot_color.rgb * light;
    let noise = ign_noise(floor(pos.xy));
    if frost_w > 0.0001 {
        let frost_a = amb.frost_tint.a * frost_w;
        col = col * (1.0 - frost_a) + amb.frost_tint.rgb * frost_w;
        let f2 = frost_w * frost_w;
        let edge_sheen = f2 * frost_w * 0.012;
        col += (amb.frost_tint.rgb + vec3<f32>(0.03)) * edge_sheen;
        col += vec3<f32>(noise * amb.frost_params.w * frost_w);
    }
    let dither_scale = max(2.2 * pow(max(col, vec3<f32>(0.001)), vec3<f32>(0.58)), vec3<f32>(0.0004));
    col += dither_scale * (noise * (0.75 / 255.0));
    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
