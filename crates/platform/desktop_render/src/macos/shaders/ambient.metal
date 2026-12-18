struct AmbientUniform {
    float4 base_color;
    float4 spot_color;
    float4 top_tint;
    float4 bottom_bounce;
    float4 spot_geom;
    float4 spot_curve;
    float4 frost_params;
    float4 rim_params;
};

vertex float4 vs_ambient(uint vi [[vertex_id]]) {
    float2 p;
    if (vi == 0u) {
        p = float2(-1.0, 1.0);
    } else if (vi == 1u) {
        p = float2(3.0, 1.0);
    } else {
        p = float2(-1.0, -3.0);
    }
    return float4(p, 0.0, 1.0);
}

inline float eval_spotlight(AmbientUniform amb, float2 uv, float spread_scale) {
    float2 d = uv - amb.spot_geom.xy;
    float hemi = (d.y < 0.0) ? smoothstep(-0.03, 0.0, d.y) : 1.0;
    float dy = max(d.y, 0.0);
    float2 inv_s = amb.spot_geom.zw / max(spread_scale, 0.1);
    float2 e = float2(d.x * 2.0 * inv_s.x, dy * inv_s.y);
    float r = length(e);
    float dome_t = 1.0 - smoothstep(0.0, 1.0, r);
    float dome = ((dome_t > 0.0001) ? pow(max(dome_t, 0.0001), amb.spot_curve.z) : 0.0) * amb.spot_curve.y;
    float2 ce = float2(d.x * 2.4 * inv_s.x, dy * 1.9 * inv_s.y);
    float core = exp(-dot(ce, ce) * 4.5) * amb.spot_curve.x;
    return hemi * (core + dome);
}

inline float ign_noise(float2 p) {
    return fract(52.9829189 * fract(dot(p, float2(0.06711056, 0.00583715)))) - 0.5;
}

fragment float4 fs_ambient(
    float4 pos [[position]],
    constant MetalUniforms& u [[buffer(0)]],
    device const AmbientUniform* ambs [[buffer(3)]]
) {
    AmbientUniform amb = ambs[0];
    float2 uv = pos.xy * u.inv_viewport;
    float py = pos.y;
    float top_h = amb.frost_params.x;
    float bot_h = amb.frost_params.y;
    float w_top = 0.0;
    if (top_h > 0.5 && py < top_h) {
        float t = saturate(1.0 - py / top_h);
        w_top = t * t * (3.0 - 2.0 * t);
    }
    float dist_bot = u.viewport.y - py;
    float w_bot = 0.0;
    if (bot_h > 0.5 && dist_bot < bot_h) {
        float t = saturate(1.0 - dist_bot / bot_h);
        w_bot = t * t * (3.0 - 2.0 * t);
    }
    float light = eval_spotlight(amb, uv, 1.0);
    if (w_top > 0.0001 && amb.frost_params.z > 0.0001) {
        float diffused = eval_spotlight(amb, uv, 1.0 + amb.frost_params.z * w_top);
        light = mix(light, diffused, w_top * 0.72);
    }
    float3 col = amb.base_color.rgb + amb.spot_color.rgb * light;
    float noise = ign_noise(floor(pos.xy));
    float x_dist = (uv.x - 0.5) * 2.0;
    float arch_base = max(0.0, 1.0 - x_dist * x_dist);
    float arch = (arch_base > 0.0001) ? pow(max(arch_base, 0.0001), 0.85) : 0.0;
    float rim_w = max(amb.rim_params.z, 0.5);
    if (w_top > 0.0001) {
        float frost_a = amb.top_tint.a * w_top;
        col = col * (1.0 - frost_a) + amb.top_tint.rgb * w_top;
        float rim_t = exp(-py / rim_w) * (0.28 + 0.72 * arch);
        col += (float3(0.45, 0.45, 0.45) + amb.spot_color.rgb * 0.55) * amb.rim_params.x * rim_t;
        float nt = noise * amb.frost_params.w * w_top;
        col += float3(nt, nt, nt);
    }
    if (w_bot > 0.0001) {
        float arch_mod = (1.0 - amb.bottom_bounce.a) + amb.bottom_bounce.a * arch;
        col += amb.bottom_bounce.rgb * (w_bot * arch_mod);
        float rim_b = exp(-dist_bot / rim_w) * (0.35 + 0.65 * arch);
        col += (float3(0.55, 0.55, 0.55) + amb.spot_color.rgb * 0.45) * amb.rim_params.y * rim_b;
        float nb = noise * amb.frost_params.w * w_bot * 0.85;
        col += float3(nb, nb, nb);
    }
    float3 dither_scale = max(
        2.2 * pow(max(col, float3(0.001, 0.001, 0.001)), float3(0.58, 0.58, 0.58)),
        float3(0.0004, 0.0004, 0.0004)
    );
    col += dither_scale * (noise * (0.75 / 255.0));
    return float4(saturate(col), 1.0);
}
