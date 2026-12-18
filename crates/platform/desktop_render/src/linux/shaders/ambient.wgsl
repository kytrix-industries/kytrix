struct AmbientUniform {
    base_color: vec4<f32>,
    spot_color: vec4<f32>,
    top_tint: vec4<f32>,
    bottom_bounce: vec4<f32>,
    spot_geom: vec4<f32>,
    spot_curve: vec4<f32>,
    frost_params: vec4<f32>,
    rim_params: vec4<f32>,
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
    let dome_t = 1.0 - smoothstep(0.0, 1.0, r);
    var dome = 0.0;
    if dome_t > 0.0001 {
        dome = pow(max(dome_t, 0.0001), amb.spot_curve.z) * amb.spot_curve.y;
    }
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
    var light = eval_spotlight(uv, 1.0);
    if w_top > 0.0001 && amb.frost_params.z > 0.0001 {
        let diffused = eval_spotlight(uv, 1.0 + amb.frost_params.z * w_top);
        light = mix(light, diffused, w_top * 0.72);
    }
    var col = amb.base_color.rgb + amb.spot_color.rgb * light;
    let noise = ign_noise(floor(pos.xy));
    let x_dist = (uv.x - 0.5) * 2.0;
    let arch_base = max(0.0, 1.0 - x_dist * x_dist);
    var arch = 0.0;
    if arch_base > 0.0001 {
        arch = pow(max(arch_base, 0.0001), 0.85);
    }
    let rim_w = max(amb.rim_params.z, 0.5);
    if w_top > 0.0001 {
        let frost_a = amb.top_tint.a * w_top;
        col = col * (1.0 - frost_a) + amb.top_tint.rgb * w_top;
        let rim_t = exp(-py / rim_w) * (0.28 + 0.72 * arch);
        col += (vec3<f32>(0.45) + amb.spot_color.rgb * 0.55) * amb.rim_params.x * rim_t;
        col += vec3<f32>(noise * amb.frost_params.w * w_top);
    }
    if w_bot > 0.0001 {
        let arch_mod = (1.0 - amb.bottom_bounce.a) + amb.bottom_bounce.a * arch;
        col += amb.bottom_bounce.rgb * (w_bot * arch_mod);
        let rim_b = exp(-dist_bot / rim_w) * (0.35 + 0.65 * arch);
        col += (vec3<f32>(0.55) + amb.spot_color.rgb * 0.45) * amb.rim_params.y * rim_b;
        col += vec3<f32>(noise * amb.frost_params.w * w_bot * 0.85);
    }
    let dither_scale = max(2.2 * pow(max(col, vec3<f32>(0.001)), vec3<f32>(0.58)), vec3<f32>(0.0004));
    col += dither_scale * (noise * (0.75 / 255.0));
    return vec4<f32>(clamp(col, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
