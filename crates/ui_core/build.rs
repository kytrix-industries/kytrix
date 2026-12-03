use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const SOURCES: [&str; 35] = [
    "common.hlsl",
    "layer.metal",
    "layer.vert.glsl",
    "layer.frag.glsl",
    "quad.hlsl",
    "layer.hlsl",
    "geometry.hlsl",
    "motion.hlsl",
    "motion.metal",
    "motion.comp.glsl",
    "common.metal",
    "quad.metal",
    "geometry.metal",
    "common.glsl",
    "common.frag.glsl",
    "quad.vert.glsl",
    "quad.frag.glsl",
    "quad_clip.frag.glsl",
    "quad_solid.vert.glsl",
    "quad_solid.frag.glsl",
    "quad_rounded.vert.glsl",
    "quad_rounded.frag.glsl",
    "quad_shadow.vert.glsl",
    "quad_shadow.frag.glsl",
    "quad_clip_interp.vert.glsl",
    "quad_clip_interp.frag.glsl",
    "quad_run.vert.glsl",
    "quad_run.frag.glsl",
    "quad_run_interp.vert.glsl",
    "quad_run_interp.frag.glsl",
    "geometry.ui.vert.glsl",
    "geometry.textured.vert.glsl",
    "geometry.ui.frag.glsl",
    "geometry.textured_image.frag.glsl",
    "geometry.textured_glyph.frag.glsl",
];

const COMMON_FILES: [&str; 3] = ["common.hlsl", "common.metal", "common.glsl"];

const GPU_FIELDS: [&str; 8] = [
    "bounds",
    "corner_radius",
    "color0",
    "color1",
    "params0",
    "params1",
    "uv",
    "clip_rect",
];
const GLYPH_RUN_FIELDS: [&str; 5] = ["color_lo", "color_hi", "clip_lo", "clip_hi", "meta"];
const GLYPH_RUN_TYPES: [&[&str]; 5] = [
    &["float2", "vec2"],
    &["float2", "vec2"],
    &["float2", "vec2"],
    &["float2", "vec2"],
    &["uint2", "uvec2"],
];
const GLYPH_QUAD_FIELDS: [&str; 5] = ["x", "y", "uv01", "uv23", "wh_page_flags"];
const GLYPH_QUAD_TYPES: [&[&str]; 5] = [&["float"], &["float"], &["uint"], &["uint"], &["uint"]];
const RUST_GLYPH_RUN_FIELDS: [&str; 3] = ["color", "clip_rect", "meta"];
const RUST_GLYPH_RUN_TYPES: [&str; 3] = ["[f32; 4]", "[f32; 4]", "[u32; 2]"];
const RUST_GLYPH_QUAD_FIELDS: [&str; 4] = ["x", "y", "uv", "wh_page_flags"];
const RUST_GLYPH_QUAD_TYPES: [&str; 4] = ["f32", "f32", "[u16; 4]", "u32"];
const CLIP_FIELDS: [&str; 3] = ["rect", "corner_radius", "meta"];
const FRAME_FIELDS: [&str; 2] = ["viewport", "params"];
const DRAW_FIELDS: [&str; 5] = ["basis", "translation", "color0", "clip_rect", "clip"];

const CONSTANTS: [&str; 14] = [
    "KIND_QUAD",
    "KIND_GLYPH",
    "KIND_IMAGE",
    "KIND_SHADOW",
    "KIND_COLOR_GLYPH",
    "GRADIENT_NONE",
    "GRADIENT_HORIZONTAL",
    "GRADIENT_VERTICAL",
    "GRADIENT_RADIAL",
    "CLIP_KIND_RECT",
    "CLIP_KIND_ROUNDED",
    "MAX_CLIP_ITEMS",
    "SHADOW_SIGMA_SCALE",
    "SHADOW_SIGMA_MIN",
];

const SHADER_ONLY_CONSTANTS: [&str; 3] = [
    "KYTRIX_CLIP_VERTEX_SLACK",
    "KYTRIX_AA_INSIDE",
    "KYTRIX_GLYPH_UV_UNITS",
];

const FORBIDDEN: [&str; 6] = [
    "asuint(",
    "asfloat(",
    "as_type<",
    "floatBitsToInt",
    "floatBitsToUint",
    "bitcast",
];

const CONTRACT_ANCHORS: [&str; 52] = [
    "layer.metal",
    "layer.vs.spv",
    "constant LayerUniform& layer [[buffer(5)]]",
    "KYTRIX_LAYER_PUSH",
    "TriangleStrip",
    "cull = NONE",
    "ONE_MINUS_SRC_ALPHA",
    "_UNORM_SRGB",
    "aa_padding",
    "size_of == 128",
    "instance_base",
    "KIND_COLOR_GLYPH",
    "color_glyph_atlas",
    "draw.clip.w",
    "layer_target : register(t8)",
    "layer.params.x",
    "solid 快路径 PSO",
    "bytes_px(solid) = 8",
    "bytes_px(rounded) = 8 + 24 = 32",
    "bytes_px(shadow) = 8 + 40 = 48",
    "bytes_px(clip) = 8 + 56 = 64",
    "任一 PSO 变体 ≤ 68 B/px",
    "clip 变体 PSO",
    "clip_item_mask",
    "clip 插值器 PSO",
    "rounded 插值器 PSO",
    "shadow 插值器 PSO",
    "bytes_px(clip 插值器) = 8 + 48 = 56",
    "text run 插值器 PSO",
    "bytes_px(text run 插值器) = 16 + 48 = 64",
    "motion.metallib",
    "motion.cs.spv",
    "device const float4* effect_alpha [[buffer(9)]]",
    "binding = 8",
    "EffectAlpha",
    "inline float palette_alpha",
    "float palette_alpha()",
    "uvec2 高低 32 位",
    "256 + 32 × track_count",
    "layer α 表（16 B 步进，索引 0 = 恒等，`k+1` = 层 effect k）",
    "layer_alpha[alpha_slot.x].x",
    "`alpha_slot`（第 21 word）",
    "`LayerPush` 的 128 B 是硬上限",
    "layer_slot_count",
    "layer 变换表（16 B 步进",
    "layer_transform_table",
    "KYTRIX_MOTION_KIND_LAYER_TRANSFORM",
    "GpuMotionTrack`（96 B 步进）",
    "motion_spring_value",
    "KYTRIX_MOTION_CURVE_SPRING_UNDER_DAMPED",
    "settle clamp",
    "motion_scale_value",
];

const ALPHA_CHANNEL_ANCHORS: [(&str, &str); 35] = [
    (
        "layer.metal",
        "return apply_gamma(texel * (layer.params.x * animated));",
    ),
    (
        "layer.frag.glsl",
        "out_color = apply_gamma(texel * (layer_root.params.x * animated));",
    ),
    (
        "layer.hlsl",
        "StructuredBuffer<float4> layer_alpha_table : register(t10);",
    ),
    (
        "layer.metal",
        "device const float4* layer_alpha [[buffer(6)]]",
    ),
    (
        "layer.frag.glsl",
        "layout(set = 1, binding = 9) readonly buffer LayerAlphaTable { vec4 layer_alpha[]; };",
    ),
    (
        "motion.hlsl",
        "RWStructuredBuffer<float4> motion_layer_alpha : register(u4);",
    ),
    (
        "motion.metal",
        "device float4* motion_layer_alpha [[buffer(10)]]",
    ),
    (
        "motion.comp.glsl",
        "writeonly buffer MotionLayerAlpha { vec4 motion_layer_alpha[]; };",
    ),
    ("quad.hlsl", "o.alpha = draw.clip.w * palette_alpha();"),
    ("quad.hlsl", "return apply_gamma(color * input.alpha);"),
    ("layer.hlsl", "cbuffer Layer : register(b1)"),
    (
        "layer.hlsl",
        "return apply_gamma(texel * (layer.params.x * animated));",
    ),
    ("geometry.hlsl", "o.alpha = draw.clip.w * palette_alpha();"),
    (
        "quad.metal",
        "o.alpha = root.draw.clip.w * palette_alpha(effect_alpha, root);",
    ),
    ("quad.metal", "float  alpha [[flat]];"),
    ("quad.metal", "return apply_gamma(color * in.alpha);"),
    (
        "geometry.metal",
        "o.alpha = root.draw.clip.w * palette_alpha(effect_alpha, root);",
    ),
    (
        "common.hlsl",
        "StructuredBuffer<float4> effect_alpha : register(t9);",
    ),
    (
        "common.metal",
        "inline float palette_alpha(device const float4* effect_alpha",
    ),
    (
        "quad.metal",
        "device const float4* effect_alpha [[buffer(9)]]",
    ),
    (
        "geometry.metal",
        "device const float4* effect_alpha [[buffer(9)]]",
    ),
    (
        "common.glsl",
        "layout(std430, set = 0, binding = 8) readonly buffer EffectAlpha { vec4 effect_alpha[]; };",
    ),
    (
        "common.glsl",
        "return lerp(entry.x, entry.y, root.draw.translation.w);",
    ),
    (
        "quad.vert.glsl",
        "v_alpha = root.draw.clip.w * palette_alpha();",
    ),
    (
        "quad_solid.vert.glsl",
        "v_alpha = root.draw.clip.w * palette_alpha();",
    ),
    (
        "quad_rounded.vert.glsl",
        "v_alpha = root.draw.clip.w * palette_alpha();",
    ),
    (
        "quad_shadow.vert.glsl",
        "v_alpha = root.draw.clip.w * palette_alpha();",
    ),
    (
        "quad_clip_interp.vert.glsl",
        "v_alpha = root.draw.clip.w * palette_alpha();",
    ),
    (
        "quad_run.vert.glsl",
        "v_alpha = root.draw.clip.w * palette_alpha();",
    ),
    (
        "quad_run_interp.vert.glsl",
        "v_alpha = root.draw.clip.w * palette_alpha();",
    ),
    (
        "geometry.ui.vert.glsl",
        "v_alpha = root.draw.clip.w * palette_alpha();",
    ),
    (
        "geometry.textured.vert.glsl",
        "v_alpha = root.draw.clip.w * palette_alpha();",
    ),
    (
        "quad.frag.glsl",
        "layout(location = 3) flat in float v_alpha;",
    ),
    (
        "quad.frag.glsl",
        "out_color = apply_gamma(color * v_alpha);",
    ),
    (
        "geometry.ui.frag.glsl",
        "KYTRIX_MAX_CLIP_ITEMS) * v_alpha);",
    ),
];

const INSTANCE_BASE_ANCHORS: [(&str, &str); 3] = [
    ("quad.hlsl", "instances[instance_id + base]"),
    ("quad.vert.glsl", "instances[instance]"),
    ("quad.metal", "instances[instance]"),
];

const LAYER_PUSH_ANCHORS: [(&str, &str, &str); 3] = [
    (
        "common.glsl",
        "Vulkan LayerPush 的 α 槽位是 16 B vec4",
        "    vec4 alpha_slot;",
    ),
    (
        "layer.hlsl",
        "D3D12 LayerUniform 的 α 槽位是 16 B float4",
        "    float4 alpha_slot;",
    ),
    (
        "layer.metal",
        "Metal LayerUniform 的 α 槽位是 16 B float4",
        "    float4 alpha_slot;",
    ),
];

const D3D12_ENTRIES: [(&str, &str, &str, &str); 23] = [
    ("quad.hlsl", "vs_6_2", "vs_main", "quad.vs.dxil"),
    ("quad.hlsl", "ps_6_2", "ps_main", "quad.ps.dxil"),
    ("quad.hlsl", "ps_6_2", "ps_quad_clip", "quad_clip.ps.dxil"),
    (
        "quad.hlsl",
        "vs_6_2",
        "vs_quad_clip_interp",
        "quad_clip_interp.vs.dxil",
    ),
    (
        "quad.hlsl",
        "ps_6_2",
        "ps_quad_clip_interp",
        "quad_clip_interp.ps.dxil",
    ),
    ("quad.hlsl", "vs_6_2", "vs_quad_solid", "quad_solid.vs.dxil"),
    ("quad.hlsl", "ps_6_2", "ps_quad_solid", "quad_solid.ps.dxil"),
    (
        "quad.hlsl",
        "vs_6_2",
        "vs_quad_rounded",
        "quad_rounded.vs.dxil",
    ),
    (
        "quad.hlsl",
        "ps_6_2",
        "ps_quad_rounded",
        "quad_rounded.ps.dxil",
    ),
    (
        "quad.hlsl",
        "vs_6_2",
        "vs_quad_shadow",
        "quad_shadow.vs.dxil",
    ),
    (
        "quad.hlsl",
        "ps_6_2",
        "ps_quad_shadow",
        "quad_shadow.ps.dxil",
    ),
    ("quad.hlsl", "vs_6_2", "vs_run", "quad_run.vs.dxil"),
    ("quad.hlsl", "ps_6_2", "ps_run", "quad_run.ps.dxil"),
    (
        "quad.hlsl",
        "vs_6_2",
        "vs_run_interp",
        "quad_run_interp.vs.dxil",
    ),
    (
        "quad.hlsl",
        "ps_6_2",
        "ps_run_interp",
        "quad_run_interp.ps.dxil",
    ),
    ("layer.hlsl", "vs_6_2", "vs_layer", "layer.vs.dxil"),
    ("layer.hlsl", "ps_6_2", "ps_layer", "layer.ps.dxil"),
    ("geometry.hlsl", "vs_6_2", "vs_ui", "geometry.vs_ui.dxil"),
    (
        "geometry.hlsl",
        "vs_6_2",
        "vs_textured",
        "geometry.vs_textured.dxil",
    ),
    ("geometry.hlsl", "ps_6_2", "ps_ui", "geometry.ps_ui.dxil"),
    (
        "geometry.hlsl",
        "ps_6_2",
        "ps_textured_image",
        "geometry.ps_textured_image.dxil",
    ),
    (
        "geometry.hlsl",
        "ps_6_2",
        "ps_textured_glyph",
        "geometry.ps_textured_glyph.dxil",
    ),
    ("motion.hlsl", "cs_6_2", "cs_main", "motion.cs.dxil"),
];

const VULKAN_ENTRIES: [(&str, &str); 23] = [
    ("layer.vert.glsl", "layer.vs.spv"),
    ("layer.frag.glsl", "layer.ps.spv"),
    ("motion.comp.glsl", "motion.cs.spv"),
    ("quad.vert.glsl", "quad.vs.spv"),
    ("quad.frag.glsl", "quad.ps.spv"),
    ("quad_clip.frag.glsl", "quad_clip.ps.spv"),
    ("quad_solid.vert.glsl", "quad_solid.vs.spv"),
    ("quad_solid.frag.glsl", "quad_solid.ps.spv"),
    ("quad_rounded.vert.glsl", "quad_rounded.vs.spv"),
    ("quad_rounded.frag.glsl", "quad_rounded.ps.spv"),
    ("quad_shadow.vert.glsl", "quad_shadow.vs.spv"),
    ("quad_shadow.frag.glsl", "quad_shadow.ps.spv"),
    ("quad_clip_interp.vert.glsl", "quad_clip_interp.vs.spv"),
    ("quad_clip_interp.frag.glsl", "quad_clip_interp.ps.spv"),
    ("quad_run.vert.glsl", "quad_run.vs.spv"),
    ("quad_run.frag.glsl", "quad_run.ps.spv"),
    ("quad_run_interp.vert.glsl", "quad_run_interp.vs.spv"),
    ("quad_run_interp.frag.glsl", "quad_run_interp.ps.spv"),
    ("geometry.ui.vert.glsl", "geometry.vs_ui.spv"),
    ("geometry.textured.vert.glsl", "geometry.vs_textured.spv"),
    ("geometry.ui.frag.glsl", "geometry.ps_ui.spv"),
    (
        "geometry.textured_image.frag.glsl",
        "geometry.ps_textured_image.spv",
    ),
    (
        "geometry.textured_glyph.frag.glsl",
        "geometry.ps_textured_glyph.spv",
    ),
];

const METAL_LIBS: [(&str, &str); 4] = [
    ("quad.metal", "quad.metallib"),
    ("geometry.metal", "geometry.metallib"),
    ("layer.metal", "layer.metallib"),
    ("motion.metal", "motion.metallib"),
];

const MANIFEST_RC: &str = "src/platform/windows/ui_core_manifest.rc";
const MANIFEST_XML: &str = "src/platform/windows/ui_core.manifest.xml";

const MANIFEST_XML_ANCHORS: [&str; 2] = [">true/pm</dpiAware>", ">PerMonitorV2</dpiAwareness>"];

const MANIFEST_RC_ANCHOR: &str = "1 RT_MANIFEST";

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let shader_dir = manifest.join("src/render/shaders");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("shaders");

    emit_rerun(&manifest, &shader_dir);
    validate(&manifest, &shader_dir);
    embed_manifest(&manifest);
    build(&shader_dir, &out_dir);
}

fn emit_rerun(manifest: &Path, shader_dir: &Path) {
    for source in SOURCES.iter().chain(["contract.md"].iter()) {
        println!(
            "cargo:rerun-if-changed={}",
            shader_dir.join(source).display()
        );
    }
    let mut watched: Vec<&str> = vec!["build.rs", "src/paint/instance.rs", "src/paint/scene.rs"];
    watched.extend(RENDER_STATE_ANCHORS.iter().map(|(file, _, _)| *file));
    watched.extend(RENDER_STATE_FORBIDDEN.iter().map(|(file, _, _)| *file));
    watched.extend(ATLAS_BINDING_ANCHORS.iter().map(|(file, _, _)| *file));
    watched.sort_unstable();
    watched.dedup();
    for source in watched {
        println!("cargo:rerun-if-changed={}", manifest.join(source).display());
    }
    println!("cargo:rerun-if-env-changed=ui_core_SKIP_SHADERS");
    println!("cargo:rerun-if-env-changed=KYTRIX_DXC");
}

fn embed_manifest(project: &Path) {
    if env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() != "windows" {
        return;
    }

    let rc_file = project.join(MANIFEST_RC);
    let xml_file = project.join(MANIFEST_XML);
    println!("cargo:rerun-if-changed={}", rc_file.display());
    println!("cargo:rerun-if-changed={}", xml_file.display());

    let xml = read(&xml_file);
    for anchor in MANIFEST_XML_ANCHORS {
        if !xml.contains(anchor) {
            panic!(
                "\nui_core: 进程清单漂移（R07-1）\n  文件:   {MANIFEST_XML}\n  缺失:   {anchor}\n  \
                 修复:   DPI awareness 必须是 PerMonitorV2，且老/新 Windows 两条声明都要有；\
                 否则窗口跨屏时收不到每屏 DPI\n"
            );
        }
    }
    if !read(&rc_file).contains(MANIFEST_RC_ANCHOR) {
        panic!(
            "\nui_core: 进程清单漂移（R07-1）\n  文件:   {MANIFEST_RC}\n  缺失:   {MANIFEST_RC_ANCHOR}\n  \
             修复:   进程清单必须写成 `1 RT_MANIFEST`（ID ≠ 1 的资源不会被系统当作进程清单）\n"
        );
    }

    if env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default() != "msvc" {
        panic!(
            "ui_core: R07-1 的进程清单只支持 MSVC 目标（需要 rc.exe）。\n  \
             当前 CARGO_CFG_TARGET_ENV 不是 msvc；请改用 *-pc-windows-msvc 目标。"
        );
    }

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let artifact = out_dir.join("ui_core_manifest.lib");
    let rc_tool = find_rc().unwrap_or_else(|| {
        panic!(
            "ui_core: 找不到 rc.exe（把进程清单编进 exe，R07-1）。\n  \
             已尝试：%WindowsSdkDir%\\bin\\10.0.*\\<arch>\\rc.exe、\
             %ProgramFiles(x86)%\\Windows Kits\\10\\bin\\10.0.*\\<arch>\\rc.exe、PATH\n  \
             安装 Windows SDK 10.0.26100+，或设置 KYTRIX_RC=<rc.exe 的绝对路径>。"
        )
    });
    let output = Command::new(&rc_tool)
        .args(["/nologo", "/fo"])
        .arg(&artifact)
        .arg("/I")
        .arg(project.join("src/platform/windows"))
        .arg(&rc_file)
        .current_dir(project)
        .output();
    report(output, "rc.exe（进程清单）");

    let bytes = fs::read(&artifact)
        .unwrap_or_else(|err| panic!("无法读取进程清单产物 {}：{err}", artifact.display()));
    if !bytes.starts_with(b"\0\0\0\0\x20\0\0\0") {
        panic!(
            "ui_core: rc.exe 没有产出 .res 资源（magic 不符）：{}",
            artifact.display()
        );
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=dylib=ui_core_manifest");
}

fn validate(manifest: &Path, shader_dir: &Path) {
    let instance_path = manifest.join("src/paint/instance.rs");
    let instance_src = strip_comments(&read(&instance_path));

    let rust_fields = rust_struct(&instance_src, "GpuPrimitive", "src/paint/instance.rs");
    let rust_names: Vec<&str> = rust_fields.iter().map(|(_, name)| name.as_str()).collect();
    if rust_names != GPU_FIELDS {
        fail(
            "src/paint/instance.rs",
            "GpuPrimitive",
            &format!("{GPU_FIELDS:?}"),
            &format!("{rust_names:?}"),
        );
    }
    if let Some((ty, _)) = rust_fields.iter().find(|(ty, _)| ty != "[f32; 4]") {
        fail("src/paint/instance.rs", "GpuPrimitive", "[f32; 4]", ty);
    }

    for (name, expected_fields, expected_types) in [
        (
            "GpuGlyphRun",
            &RUST_GLYPH_RUN_FIELDS[..],
            &RUST_GLYPH_RUN_TYPES[..],
        ),
        (
            "GpuGlyphQuad",
            &RUST_GLYPH_QUAD_FIELDS[..],
            &RUST_GLYPH_QUAD_TYPES[..],
        ),
    ] {
        let fields = rust_struct(&instance_src, name, "src/paint/instance.rs");
        let names: Vec<&str> = fields.iter().map(|(_, field)| field.as_str()).collect();
        if names.as_slice() != expected_fields {
            fail(
                "src/paint/instance.rs",
                name,
                &format!("{expected_fields:?}"),
                &format!("{names:?}"),
            );
        }
        let types: Vec<&str> = fields.iter().map(|(ty, _)| ty.as_str()).collect();
        if types.as_slice() != expected_types {
            fail(
                "src/paint/instance.rs",
                name,
                &format!("{expected_types:?}"),
                &format!("{types:?}"),
            );
        }
    }

    let mut shader_sources = Vec::new();
    let instance_consts = rust_consts(&instance_src);
    let glyph_run_stride =
        const_value(&instance_consts, "GLYPH_RUN_BYTES", "src/paint/instance.rs");
    let glyph_quad_stride = const_value(
        &instance_consts,
        "GLYPH_QUAD_BYTES",
        "src/paint/instance.rs",
    );
    for file in COMMON_FILES {
        let src = strip_comments(&read(&shader_dir.join(file)));
        check_struct(file, &src, "GpuPrimitive", &GPU_FIELDS, &["float4", "vec4"]);
        check_glyph_struct(
            file,
            &src,
            "GpuGlyphRun",
            &GLYPH_RUN_FIELDS,
            &GLYPH_RUN_TYPES,
            glyph_run_stride,
        );
        check_glyph_struct(
            file,
            &src,
            "GpuGlyphQuad",
            &GLYPH_QUAD_FIELDS,
            &GLYPH_QUAD_TYPES,
            glyph_quad_stride,
        );
        check_struct(
            file,
            &src,
            "ClipEntry",
            &CLIP_FIELDS,
            &["float4", "vec4", "uint4", "uvec4"],
        );
        check_struct(
            file,
            &src,
            "FrameUniform",
            &FRAME_FIELDS,
            &["float4", "vec4"],
        );
        check_struct(
            file,
            &src,
            "GeometryDrawUniform",
            &DRAW_FIELDS,
            &["float4", "vec4", "uint4", "uvec4"],
        );
        shader_sources.push((file, defines(&src)));
    }

    for name in CONSTANTS {
        let key = format!("KYTRIX_{name}");
        let expected = const_value(&instance_consts, name, "src/paint/instance.rs");
        for (file, values) in &shader_sources {
            let actual = const_value(values, &key, file);
            if actual != expected {
                fail(
                    file,
                    &key,
                    &format!("{expected}（Rust {name}）"),
                    &actual.to_string(),
                );
            }
        }
    }

    let primitive_src = strip_comments(&read(&manifest.join("src/paint/primitive.rs")));
    let primitive_consts = rust_consts(&primitive_src);
    let uv_units = const_value(
        &primitive_consts,
        "GLYPH_UV_UNITS",
        "src/paint/primitive.rs",
    );
    for (file, values) in &shader_sources {
        let actual = const_value(values, "KYTRIX_GLYPH_UV_UNITS", file);
        if actual != uv_units {
            fail(
                file,
                "KYTRIX_GLYPH_UV_UNITS",
                &format!("{uv_units}（Rust GLYPH_UV_UNITS）"),
                &actual.to_string(),
            );
        }
    }

    let chain_src = strip_comments(&read(&manifest.join("src/render/chain.rs")));
    let chain_consts = rust_consts(&chain_src);
    let rust_depth = const_value(&chain_consts, "MAX_CLIP_DEPTH", "src/render/chain.rs");
    for (file, values) in &shader_sources {
        let depth = const_value(values, "KYTRIX_MAX_CLIP_DEPTH", file);
        if depth != rust_depth {
            fail(
                file,
                "KYTRIX_MAX_CLIP_DEPTH",
                &format!("{rust_depth}（Rust render/chain.rs）"),
                &depth.to_string(),
            );
        }
        let items = const_value(values, "KYTRIX_MAX_CLIP_ITEMS", file);
        if items != depth + 1.0 {
            fail(
                file,
                "KYTRIX_MAX_CLIP_ITEMS",
                &format!("{}（= KYTRIX_MAX_CLIP_DEPTH + 1）", depth + 1.0),
                &items.to_string(),
            );
        }
    }

    for name in SHADER_ONLY_CONSTANTS {
        let mut reference: Option<(&str, f32)> = None;
        for (file, values) in &shader_sources {
            let value = const_value(values, name, file);
            match reference {
                None => reference = Some((file, value)),
                Some((expected_file, expected)) if value != expected => fail(
                    file,
                    name,
                    &format!("{expected}（同 {expected_file}）"),
                    &value.to_string(),
                ),
                Some(_) => {}
            }
        }
    }

    for file in SOURCES {
        let src = read(&shader_dir.join(file));
        for token in FORBIDDEN {
            if src.contains(token) {
                fail(
                    file,
                    "禁用 token",
                    "不得出现（禁止位重解释，contract §9）",
                    token,
                );
            }
        }
    }

    let contract = read(&shader_dir.join("contract.md"));
    for anchor in CONTRACT_ANCHORS {
        if !contract.contains(anchor) {
            fail("contract.md", "契约锚点", anchor, "缺失");
        }
    }

    for (file, anchor) in INSTANCE_BASE_ANCHORS {
        let src = read(&shader_dir.join(file));
        if !src.contains(anchor) {
            fail(
                file,
                "实例基址",
                &format!("包含 `{anchor}`（经 draw.clip.y 加偏移）"),
                "找不到（回退到硬件 baseInstance 会三平台分叉）",
            );
        }
        if !src.contains("draw.clip.y") && !src.contains("root.draw.clip.y") {
            fail(
                file,
                "实例基址",
                "读取 `draw.clip.y` 作为 instance_base",
                "找不到",
            );
        }
    }

    validate_color_glyph_branch(shader_dir);

    validate_alpha_channel(shader_dir);

    validate_layer_push(shader_dir);

    validate_math_equivalence(shader_dir);

    validate_render_state(manifest);

    validate_atlas_bindings(manifest);
}

fn validate_color_glyph_branch(shader_dir: &Path) {
    let hlsl_common = read(&shader_dir.join("common.hlsl"));
    let hlsl_quad = read(&shader_dir.join("quad.hlsl"));
    let glsl_common = read(&shader_dir.join("common.glsl"));
    let glsl_frag_common = read(&shader_dir.join("common.frag.glsl"));
    let metal_quad = read(&shader_dir.join("quad.metal"));
    for (file, src, anchor, expected) in [
        (
            "common.hlsl",
            &hlsl_common,
            "color_glyph_atlas : register(t7)",
            "彩色字形图集 SRV 注册到 t7",
        ),
        (
            "quad.hlsl",
            &hlsl_quad,
            "color_glyph_atlas.Sample",
            "kind=8 分支采样 color_glyph_atlas",
        ),
        (
            "quad.hlsl",
            &hlsl_quad,
            "float4(texel.rgb * texel.a, texel.a)",
            "彩色输出的单次预乘向量",
        ),
        (
            "common.glsl",
            &glsl_common,
            "binding = 6) uniform sampler2DArray color_glyph_atlas",
            "彩色字形图集绑定到 binding 6",
        ),
        (
            "common.frag.glsl",
            &glsl_frag_common,
            "texture(color_glyph_atlas",
            "kind=8 分支采样 color_glyph_atlas",
        ),
        (
            "common.frag.glsl",
            &glsl_frag_common,
            "vec4(texel.rgb * texel.a, texel.a)",
            "彩色输出的单次预乘向量",
        ),
        (
            "quad.metal",
            &metal_quad,
            "color_glyph_atlas [[texture(2)]]",
            "彩色字形图集绑定到 texture(2)",
        ),
        (
            "quad.metal",
            &metal_quad,
            "color_glyph_atlas.sample",
            "kind=8 分支采样 color_glyph_atlas",
        ),
        (
            "quad.metal",
            &metal_quad,
            "float4(texel.rgb * texel.a, texel.a)",
            "彩色输出的单次预乘向量",
        ),
    ] {
        if !src.contains(anchor) {
            fail(file, "彩色字形分支", expected, &format!("缺少 `{anchor}`"));
        }
    }
}

fn validate_alpha_channel(shader_dir: &Path) {
    for (file, anchor) in ALPHA_CHANNEL_ANCHORS {
        let src = read(&shader_dir.join(file));
        if !src.contains(anchor) {
            fail(
                file,
                "组 α（draw.clip.w）通道",
                &format!("包含 `{anchor}`"),
                "找不到（组 α 只能经 flat 插值器进片元，且只在片元末尾乘一次）",
            );
        }
    }
}

fn validate_layer_push(shader_dir: &Path) {
    for (file, what, anchor) in LAYER_PUSH_ANCHORS {
        let contents = read(&shader_dir.join(file));
        if let Err(detail) = check_anchors(file, &contents, &[(what, anchor)]) {
            panic!(
                "\nui_core: 层合成 push constant 布局漂移（F-P0）\n  {detail}\n  \
                 修复: LayerUniform 的 α 槽位必须是与 CPU 第 21..24 word 对齐的 16 B 四分量；\
                 std430 下任何 vec3 尾巴都会把 LayerPush 撑过 128 B（VUID-VkGraphicsPipelineCreateInfo-layout-10069）\n"
            );
        }
        if let Err(detail) =
            check_forbidden(file, &contents, &[("α 槽位的 padding 字段", "alpha_pad")])
        {
            panic!(
                "\nui_core: 层合成 push constant 布局漂移（F-P0）\n  {detail}\n  \
                 修复: α 槽位是 float4/vec4，不再需要尾部 padding；改回标量 + vec3 会越过 128 B\n"
            );
        }
    }

    let glsl = ShaderSource::new(
        Language::Glsl,
        vec![(
            "common.glsl".to_owned(),
            read(&shader_dir.join("common.glsl")),
        )],
    );
    let (members, bytes) = std430_push_block(&glsl, "LayerPush").unwrap_or_else(|detail| {
        panic!(
            "\nui_core: 无法解析 Vulkan 的 LayerPush push constant 块（F-P0）\n  {detail}\n  \
             修复: common.glsl 必须保留 `layout(push_constant) uniform LayerPush {{ ... }} layer_root;`\n"
        )
    });
    if let Some(member) = members
        .iter()
        .find(|member| !member.offset.is_multiple_of(16) || !member.size.is_multiple_of(16))
    {
        panic!(
            "\nui_core: LayerPush 成员 `{}` 不是 16 B 对齐的四分量（offset {} / size {}）\n  \
             修复: push constant 块只允许 vec4/float4 成员（contract §1 硬约束 1）\n",
            member.name, member.offset, member.size
        );
    }
    if bytes > VULKAN_PUSH_CONSTANT_BYTES {
        panic!(
            "\nui_core: LayerPush 的 std430 块 {bytes} B 超过 Vulkan 的 push constant 预算 {VULKAN_PUSH_CONSTANT_BYTES} B\n  \
             后果: VkGraphicsPipelineCreateInfo 触发 VUID-VkGraphicsPipelineCreateInfo-layout-10069（VS/PS 各一次），\
             而 CPU 只推 LAYER_PUSH_BYTES = 128 B\n  \
             修复: push constant 块只允许 4 分量成员（标量 + vec3 尾巴按 16 B 对齐会跳到 offset 128）\n"
        );
    }
}

fn validate_math_equivalence(shader_dir: &Path) {
    let load = |files: &[&str]| {
        files
            .iter()
            .map(|file| ((*file).to_owned(), read(&shader_dir.join(file))))
            .collect::<Vec<_>>()
    };
    let hlsl = ShaderSource::new(
        Language::Hlsl,
        load(&["common.hlsl", "geometry.hlsl", "quad.hlsl"]),
    );
    let metal = ShaderSource::new(
        Language::Metal,
        load(&["common.metal", "geometry.metal", "quad.metal"]),
    );
    let glsl = ShaderSource::new(
        Language::Glsl,
        load(&[
            "common.glsl",
            "common.frag.glsl",
            "geometry.ui.vert.glsl",
            "geometry.ui.frag.glsl",
            "geometry.textured.vert.glsl",
            "geometry.textured_image.frag.glsl",
            "geometry.textured_glyph.frag.glsl",
            "quad.vert.glsl",
            "quad.frag.glsl",
        ]),
    );
    if let Err(mismatch) = compare_math_functions(&hlsl, &[&metal, &glsl]) {
        panic!(
            "\nui_core: 三套 shader 的数学函数体不一致（R06-5）{mismatch}\n  \
             修复: 三份源码必须逐语句等价（只允许语言拼写差异：类型名 / lerp↔mix / root. 前缀）\n  \
             契约: src/render/shaders/contract.md §4\n"
        );
    }
    let motion_load = |files: &[&str]| {
        files
            .iter()
            .map(|file| ((*file).to_owned(), read(&shader_dir.join(file))))
            .collect::<Vec<_>>()
    };
    let motion_hlsl = ShaderSource::new(Language::Hlsl, motion_load(&["motion.hlsl"]));
    let motion_metal = ShaderSource::new(Language::Metal, motion_load(&["motion.metal"]));
    let motion_glsl = ShaderSource::new(Language::Glsl, motion_load(&["motion.comp.glsl"]));
    if let Err(mismatch) = compare_motion_functions(&motion_hlsl, &[&motion_metal, &motion_glsl]) {
        panic!(
            "\nui_core: 三套 motion shader 的曲线函数体不一致（spring/tween 同构）{mismatch}\n  \
             修复: motion_lerp / motion_round / motion_spring_value / motion_curve_progress / \
             motion_scale_value 必须逐语句等价（语言拼写差异之外不得分叉）\n  \
             契约: src/render/shaders/contract.md §GPU 动画求值\n"
        );
    }
}

const RENDER_STATE_ANCHORS: &[(&str, &str, &str)] = &[
    (
        "src/render/windows/pipeline.rs",
        "blend enable",
        "BlendEnable: true.into()",
    ),
    (
        "src/render/windows/pipeline.rs",
        "blend src",
        "SrcBlend: D3D12_BLEND_ONE",
    ),
    (
        "src/render/windows/pipeline.rs",
        "blend dst",
        "DestBlend: D3D12_BLEND_INV_SRC_ALPHA",
    ),
    (
        "src/render/windows/pipeline.rs",
        "blend op",
        "BlendOp: D3D12_BLEND_OP_ADD",
    ),
    (
        "src/render/windows/pipeline.rs",
        "alpha src",
        "SrcBlendAlpha: D3D12_BLEND_ONE",
    ),
    (
        "src/render/windows/pipeline.rs",
        "alpha dst",
        "DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA",
    ),
    (
        "src/render/windows/pipeline.rs",
        "alpha op",
        "BlendOpAlpha: D3D12_BLEND_OP_ADD",
    ),
    (
        "src/render/windows/pipeline.rs",
        "颜色写掩码",
        "RenderTargetWriteMask: 0x0F",
    ),
    (
        "src/render/windows/pipeline.rs",
        "cull",
        "CullMode: D3D12_CULL_MODE_NONE",
    ),
    (
        "src/render/windows/pipeline.rs",
        "fill",
        "FillMode: D3D12_FILL_MODE_SOLID",
    ),
    (
        "src/render/windows/pipeline.rs",
        "quad 拓扑",
        "D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP",
    ),
    (
        "src/render/windows/pipeline.rs",
        "RT 格式（sRGB）",
        "rtv_formats[0] = DXGI_FORMAT_B8G8R8A8_UNORM_SRGB",
    ),
    (
        "src/render/windows/pipeline.rs",
        "MSAA",
        "SampleDesc: DXGI_SAMPLE_DESC {",
    ),
    (
        "src/render/windows/pipeline.rs",
        "geometry Ui 覆盖率属性",
        "DXGI_FORMAT_R32_FLOAT, 0, 8",
    ),
    (
        "src/render/windows/swapchain.rs",
        "呈现面字节格式",
        "Format: DXGI_FORMAT_B8G8R8A8_UNORM",
    ),
    (
        "src/render/windows/swapchain.rs",
        "呈现色彩空间（R06-10）",
        "SetColorSpace1",
    ),
    (
        "src/render/macos/pipeline.rs",
        "blend enable",
        "attachment.setBlendingEnabled(true)",
    ),
    (
        "src/render/macos/pipeline.rs",
        "blend src",
        "setSourceRGBBlendFactor(MTLBlendFactor::One)",
    ),
    (
        "src/render/macos/pipeline.rs",
        "blend dst",
        "setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha)",
    ),
    (
        "src/render/macos/pipeline.rs",
        "blend op",
        "setRgbBlendOperation(MTLBlendOperation::Add)",
    ),
    (
        "src/render/macos/pipeline.rs",
        "alpha src",
        "setSourceAlphaBlendFactor(MTLBlendFactor::One)",
    ),
    (
        "src/render/macos/pipeline.rs",
        "alpha dst",
        "setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha)",
    ),
    (
        "src/render/macos/pipeline.rs",
        "alpha op",
        "setAlphaBlendOperation(MTLBlendOperation::Add)",
    ),
    (
        "src/render/macos/pipeline.rs",
        "颜色写掩码",
        "setWriteMask(MTLColorWriteMask::All)",
    ),
    (
        "src/render/macos/pipeline.rs",
        "geometry Ui 顶点布局（12 B）",
        "Some(12)",
    ),
    (
        "src/render/macos/swapchain.rs",
        "呈现面格式（sRGB）",
        "MTLPixelFormat::BGRA8Unorm_sRGB",
    ),
    (
        "src/render/macos/swapchain.rs",
        "呈现色彩空间（R06-10）",
        "kCGColorSpaceSRGB",
    ),
    (
        "src/render/linux/pipeline.rs",
        "blend enable",
        ".blend_enable(true)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "blend src",
        ".src_color_blend_factor(vk::BlendFactor::ONE)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "blend dst",
        ".dst_color_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "blend op",
        ".color_blend_op(vk::BlendOp::ADD)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "alpha src",
        ".src_alpha_blend_factor(vk::BlendFactor::ONE)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "alpha dst",
        ".dst_alpha_blend_factor(vk::BlendFactor::ONE_MINUS_SRC_ALPHA)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "alpha op",
        ".alpha_blend_op(vk::BlendOp::ADD)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "颜色写掩码",
        ".color_write_mask(vk::ColorComponentFlags::RGBA)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "cull",
        ".cull_mode(vk::CullModeFlags::NONE)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "fill",
        ".polygon_mode(vk::PolygonMode::FILL)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "quad 拓扑",
        ".topology(vk::PrimitiveTopology::TRIANGLE_STRIP)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "RT 格式（sRGB）",
        "vk::Format::B8G8R8A8_SRGB",
    ),
    (
        "src/render/linux/pipeline.rs",
        "MSAA",
        ".samples(vk::SampleCountFlags::TYPE_1)",
    ),
    (
        "src/render/linux/pipeline.rs",
        "geometry Ui 覆盖率属性",
        "12 => vec![position, coverage]",
    ),
    (
        "src/render/linux/swapchain.rs",
        "呈现色彩空间（R06-10）",
        "SRGB_NONLINEAR",
    ),
    (
        "src/render/colorspace.rs",
        "唯一呈现色彩空间声明",
        "PRESENTED_COLOR_SPACE: PresentedColorSpace = PresentedColorSpace::SrgbRec709",
    ),
];

const RENDER_STATE_FORBIDDEN: &[(&str, &str, &str)] = &[
    (
        "src/render/macos/pipeline.rs",
        "cull（Metal 默认 none，不得显式设置）",
        "setCullMode",
    ),
    (
        "src/render/macos/pipeline.rs",
        "fill 模式（Metal 默认 fill）",
        "setTriangleFillMode",
    ),
    (
        "src/render/windows/pipeline.rs",
        "cull 回退",
        "D3D12_CULL_MODE_BACK",
    ),
    (
        "src/render/linux/pipeline.rs",
        "cull 回退",
        "vk::CullModeFlags::BACK",
    ),
];

const ATLAS_BINDING_ANCHORS: &[(&str, &str, &str)] = &[
    (
        "src/render/windows/pipeline.rs",
        "D3D12 图集 SRV 数量",
        "const ATLAS_SRVS: u32 = 3;",
    ),
    (
        "src/render/windows/pipeline.rs",
        "D3D12 图集代数",
        "pub(crate) const ATLAS_GENERATIONS: u8 = 2;",
    ),
    (
        "src/render/windows/pipeline.rs",
        "D3D12 槽位 SRV 数量（instances t0 + clips t1 + runs t2 + quads t3 + palette t4，atlas 表起点 t5）",
        "const SLOT_SRVS: u32 = 5;",
    ),
    (
        "src/render/windows/pipeline.rs",
        "D3D12 atlas 描述表从 SLOT_SRVS 起",
        "NumDescriptors: ATLAS_SRVS,",
    ),
    (
        "src/render/windows/pipeline.rs",
        "D3D12 atlas 表寄存器起点 = t2",
        "BaseShaderRegister: SLOT_SRVS,",
    ),
    (
        "src/render/windows/pipeline.rs",
        "D3D12 采样器过滤 LINEAR",
        "Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,",
    ),
    (
        "src/render/windows/pipeline.rs",
        "D3D12 采样器 U 轴 CLAMP",
        "AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,",
    ),
    (
        "src/render/windows/pipeline.rs",
        "D3D12 采样器 V 轴 CLAMP",
        "AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,",
    ),
    (
        "src/render/windows/pipeline.rs",
        "D3D12 采样器 W 轴 CLAMP",
        "AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,",
    ),
    (
        "src/render/windows/pipeline.rs",
        "D3D12 采样器 LOD 0",
        "MaxLOD: 0.0,",
    ),
    (
        "src/render/windows/pipeline.rs",
        "D3D12 采样器无比较",
        "ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,",
    ),
    (
        "src/render/linux/pipeline.rs",
        "Vulkan glyph 图集 binding 4",
        "const BINDING_GLYPH_ATLAS: u32 = 4;",
    ),
    (
        "src/render/linux/pipeline.rs",
        "Vulkan image 图集 binding 5",
        "const BINDING_IMAGE_ATLAS: u32 = 5;",
    ),
    (
        "src/render/linux/pipeline.rs",
        "Vulkan color glyph 图集 binding 6",
        "const BINDING_COLOR_GLYPH_ATLAS: u32 = 6;",
    ),
    (
        "src/render/linux/atlas.rs",
        "Vulkan 采样器 mag LINEAR",
        ".mag_filter(vk::Filter::LINEAR)",
    ),
    (
        "src/render/linux/atlas.rs",
        "Vulkan 采样器 min LINEAR",
        ".min_filter(vk::Filter::LINEAR)",
    ),
    (
        "src/render/linux/atlas.rs",
        "Vulkan 采样器 U 轴 CLAMP_TO_EDGE",
        ".address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)",
    ),
    (
        "src/render/linux/atlas.rs",
        "Vulkan 采样器 V 轴 CLAMP_TO_EDGE",
        ".address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)",
    ),
    (
        "src/render/linux/atlas.rs",
        "Vulkan 采样器 W 轴 CLAMP_TO_EDGE",
        ".address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)",
    ),
    (
        "src/render/linux/atlas.rs",
        "Vulkan 采样器无 mip（NEAREST）",
        ".mipmap_mode(vk::SamplerMipmapMode::NEAREST)",
    ),
    (
        "src/render/linux/atlas.rs",
        "Vulkan 采样器 LOD 0",
        ".max_lod(0.0)",
    ),
    (
        "src/render/macos/core.rs",
        "Metal 采样器 min LINEAR",
        "descriptor.setMinFilter(MTLSamplerMinMagFilter::Linear);",
    ),
    (
        "src/render/macos/core.rs",
        "Metal 采样器 mag LINEAR",
        "descriptor.setMagFilter(MTLSamplerMinMagFilter::Linear);",
    ),
    (
        "src/render/macos/core.rs",
        "Metal 采样器 S 轴 CLAMP_TO_EDGE",
        "descriptor.setSAddressMode(MTLSamplerAddressMode::ClampToEdge);",
    ),
    (
        "src/render/macos/core.rs",
        "Metal 采样器 T 轴 CLAMP_TO_EDGE",
        "descriptor.setTAddressMode(MTLSamplerAddressMode::ClampToEdge);",
    ),
    (
        "src/render/macos/core.rs",
        "Metal 采样器 R 轴 CLAMP_TO_EDGE",
        "descriptor.setRAddressMode(MTLSamplerAddressMode::ClampToEdge);",
    ),
    (
        "src/render/macos/core.rs",
        "Metal 采样器无 mip",
        "descriptor.setMipFilter(MTLSamplerMipFilter::NotMipmapped);",
    ),
    (
        "src/render/macos/core.rs",
        "Metal 采样器 LOD 0",
        "descriptor.setLodMaxClamp(0.0);",
    ),
    (
        "src/render/shaders/common.hlsl",
        "D3D12 glyph 图集 SRV t5",
        "glyph_atlas : register(t5)",
    ),
    (
        "src/render/shaders/common.hlsl",
        "D3D12 image 图集 SRV t6",
        "image_atlas : register(t6)",
    ),
    (
        "src/render/shaders/common.hlsl",
        "D3D12 采样器寄存器 s0",
        "atlas_sampler : register(s0)",
    ),
    (
        "src/render/shaders/common.glsl",
        "Vulkan glyph 图集 binding 4",
        "binding = 4) uniform sampler2DArray glyph_atlas",
    ),
    (
        "src/render/shaders/common.glsl",
        "Vulkan image 图集 binding 5",
        "binding = 5) uniform sampler2DArray image_atlas",
    ),
    (
        "src/render/shaders/common.glsl",
        "Vulkan glyph run SSBO binding 2",
        "binding = 2) readonly buffer GlyphRuns { GpuGlyphRun glyph_runs[]; }",
    ),
    (
        "src/render/shaders/common.glsl",
        "Vulkan glyph quad SSBO binding 3",
        "binding = 3) readonly buffer GlyphQuads { GpuGlyphQuad glyph_quads[]; }",
    ),
    (
        "src/render/shaders/common.hlsl",
        "D3D12 glyph run SRV t2",
        "glyph_runs : register(t2)",
    ),
    (
        "src/render/shaders/common.hlsl",
        "D3D12 glyph quad SRV t3",
        "glyph_quads : register(t3)",
    ),
    (
        "src/render/shaders/common.hlsl",
        "D3D12 变换调色板 SRV t4",
        "transform_palette : register(t4)",
    ),
    (
        "src/render/shaders/common.glsl",
        "Vulkan 变换调色板 SSBO binding 7",
        "binding = 7) readonly buffer TransformPalette { vec4 transform_palette[]; }",
    ),
    (
        "src/render/shaders/quad.metal",
        "Metal 变换调色板 buffer(5)",
        "device const float4* transform_palette [[buffer(5)]]",
    ),
    (
        "src/render/shaders/quad.metal",
        "Metal glyph run buffer(3)",
        "GpuGlyphRun* glyph_runs [[buffer(3)]]",
    ),
    (
        "src/render/shaders/quad.metal",
        "Metal glyph quad buffer(4)",
        "GpuGlyphQuad* glyph_quads [[buffer(4)]]",
    ),
    (
        "src/render/shaders/quad.metal",
        "Metal glyph 图集 texture(0)",
        "glyph_atlas [[texture(0)]]",
    ),
    (
        "src/render/shaders/quad.metal",
        "Metal image 图集 texture(1)",
        "image_atlas [[texture(1)]]",
    ),
    (
        "src/render/shaders/quad.metal",
        "Metal 采样器槽位 sampler(0)",
        "atlas_sampler [[sampler(0)]]",
    ),
];

fn validate_atlas_bindings(manifest: &Path) {
    for (file, what, expected) in ATLAS_BINDING_ANCHORS {
        let contents = read(&manifest.join(file));
        if let Err(detail) = check_anchors(file, &contents, &[(what, expected)]) {
            panic!(
                "\nui_core: 图集描述符/采样器漂移\n  {detail}\n  \
                 修复: 三端图集 descriptor/采样器必须与 contract.md §7/§8 一致；改一端必须三端同步\n"
            );
        }
    }
    let d3d12_path = "src/render/windows/pipeline.rs";
    let d3d12 = rust_consts(&read(&manifest.join(d3d12_path)));
    let atlas_srvs = const_value(&d3d12, "ATLAS_SRVS", d3d12_path);
    let generations = const_value(&d3d12, "ATLAS_GENERATIONS", d3d12_path);
    let slot_srvs = const_value(&d3d12, "SLOT_SRVS", d3d12_path);
    if atlas_srvs != 3.0 {
        fail(
            d3d12_path,
            "ATLAS_SRVS",
            "3（AtlasKind 数量：Glyph/Image/ColorGlyph）",
            &atlas_srvs.to_string(),
        );
    }
    if generations != 2.0 {
        fail(
            d3d12_path,
            "ATLAS_GENERATIONS",
            "2（单色 + 彩色双代 SRV）",
            &generations.to_string(),
        );
    }
    if slot_srvs != 5.0 {
        fail(
            d3d12_path,
            "SLOT_SRVS",
            "5（instances t0 + clips t1 + glyph runs t2 + glyph quads t3 + transform_palette t4，图集表起点 t5）",
            &slot_srvs.to_string(),
        );
    }
    let vulkan_path = "src/render/linux/pipeline.rs";
    let vulkan = rust_consts(&read(&manifest.join(vulkan_path)));
    let glyph = const_value(&vulkan, "BINDING_GLYPH_ATLAS", vulkan_path);
    let image = const_value(&vulkan, "BINDING_IMAGE_ATLAS", vulkan_path);
    let color = const_value(&vulkan, "BINDING_COLOR_GLYPH_ATLAS", vulkan_path);
    if glyph != 4.0 || image != glyph + 1.0 || color != glyph + atlas_srvs - 1.0 {
        fail(
            vulkan_path,
            "BINDING_GLYPH_ATLAS / BINDING_IMAGE_ATLAS / BINDING_COLOR_GLYPH_ATLAS",
            &format!("{glyph}→{image}→{color}（连续，末尾 = 图集数量 {atlas_srvs}）"),
            &format!("{glyph}→{image}→{color}"),
        );
    }
}

fn validate_render_state(manifest: &Path) {
    for (file, what, expected) in RENDER_STATE_ANCHORS {
        let contents = read(&manifest.join(file));
        if let Err(detail) = check_anchors(file, &contents, &[(what, expected)]) {
            panic!(
                "\nui_core: 渲染状态漂移（R06-5）\n  {detail}\n  \
                 修复: 三端渲染状态必须语义一致（contract.md §7）；改一处必须三端同步\n"
            );
        }
    }
    for (file, what, token) in RENDER_STATE_FORBIDDEN {
        let contents = read(&manifest.join(file));
        if let Err(detail) = check_forbidden(file, &contents, &[(what, token)]) {
            panic!(
                "\nui_core: 渲染状态漂移（R06-5）\n  {detail}\n  \
                 修复: 三端渲染状态必须语义一致（contract.md §7）\n"
            );
        }
    }
}

fn check_struct(file: &str, src: &str, name: &str, expected: &[&str], allowed_types: &[&str]) {
    let fields = c_struct(src, name, file);
    let names: Vec<&str> = fields.iter().map(|(_, field)| field.as_str()).collect();
    if names != expected {
        fail(file, name, &format!("{expected:?}"), &format!("{names:?}"));
    }
    if let Some((ty, _)) = fields
        .iter()
        .find(|(ty, _)| !allowed_types.contains(&ty.as_str()))
    {
        fail(file, name, &format!("{allowed_types:?}"), ty);
    }
}

fn check_glyph_struct(
    file: &str,
    src: &str,
    name: &str,
    expected_fields: &[&str],
    expected_types: &[&[&str]],
    stride: f32,
) {
    let fields = c_struct(src, name, file);
    let names: Vec<&str> = fields.iter().map(|(_, field)| field.as_str()).collect();
    if names != expected_fields {
        fail(
            file,
            name,
            &format!("{expected_fields:?}"),
            &format!("{names:?}"),
        );
    }
    let mut bytes = 0u32;
    let mut align = 4u32;
    for (index, (ty, field)) in fields.iter().enumerate() {
        let allowed = expected_types.get(index).copied().unwrap_or_default();
        if !allowed.contains(&ty.as_str()) {
            fail(file, name, &format!("{field}: {allowed:?}"), ty);
        }
        let Some((width, field_align)) = glyph_field_size(ty) else {
            fail(file, name, "float/uint/float2/vec2/uint2/uvec2", ty);
        };
        bytes = bytes.saturating_add(width);
        align = align.max(field_align);
    }
    if f64::from(bytes) != f64::from(stride) {
        fail(
            file,
            name,
            &format!("{stride} B（Rust GLYPH stride）"),
            &format!("{bytes} B"),
        );
    }
    if !bytes.is_multiple_of(align) {
        fail(
            file,
            name,
            &format!("{bytes} B 是 {align} B 对齐的整数倍（无隐式 padding）"),
            &format!("{bytes} B / {align} B"),
        );
    }
}

fn glyph_field_size(ty: &str) -> Option<(u32, u32)> {
    match ty {
        "float" | "uint" => Some((4, 4)),
        "float2" | "vec2" | "uint2" | "uvec2" => Some((8, 8)),
        _ => None,
    }
}

fn build(shader_dir: &Path, out_dir: &Path) {
    fs::create_dir_all(out_dir)
        .unwrap_or_else(|err| panic!("无法创建 {}：{err}", out_dir.display()));

    let target = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if skip_requested() || target != env::consts::OS {
        placeholders(out_dir, &target);
        return;
    }

    match target.as_str() {
        "windows" => build_windows(shader_dir, out_dir),
        "macos" => build_macos(shader_dir, out_dir),
        "linux" => build_linux(shader_dir, out_dir),
        other => {
            println!("cargo:warning=ui_core: 未知目标平台 {other}，shader 产物为占位符");
            placeholders(out_dir, other);
        }
    }
}

fn skip_requested() -> bool {
    match env::var("ui_core_SKIP_SHADERS") {
        Ok(value) if value == "1" || value.eq_ignore_ascii_case("true") => true,
        Ok(value) => {
            println!(
                "cargo:warning=ui_core: ui_core_SKIP_SHADERS={value} 无法识别（只认 1/true），按未设置处理"
            );
            false
        }
        Err(_) => false,
    }
}

fn build_windows(shader_dir: &Path, out_dir: &Path) {
    let dxc = find_dxc().unwrap_or_else(|| {
        panic!(
            "ui_core: 找不到 dxc.exe。\n  \
             已尝试：%WindowsSdkDir%\\bin\\10.0.*\\<arch>\\dxc.exe、\
             %ProgramFiles(x86)%\\Windows Kits\\10\\bin\\10.0.*\\<arch>\\dxc.exe、PATH\n  \
             安装 Windows SDK 10.0.26100+，或设置 KYTRIX_DXC=<dxc.exe 的绝对路径>；\n  \
             仅为跨 target 类型检查时可设 ui_core_SKIP_SHADERS=1（产物是占位符，不可运行）。"
        )
    });

    for (source, profile, entry, artifact) in D3D12_ENTRIES {
        let output = out_dir.join(artifact);
        let mut command = Command::new(&dxc);
        command
            .args([
                "-T", profile, "-E", entry, "-HV", "2018", "-WX", "-nologo", "-Fo",
            ])
            .arg(&output);
        if source == "motion.hlsl" {
            command.args(["-Od", "-Gis"]);
        }
        let status = command.arg(shader_dir.join(source)).output();
        report(status, &format!("dxc {entry} ({source})"));
        check_magic(&output, b"DXBC");
    }
}

fn build_macos(shader_dir: &Path, out_dir: &Path) {
    require_tool(
        "xcrun",
        "安装 Xcode Command Line Tools（`xcode-select --install`）",
    );

    for (source, artifact) in METAL_LIBS {
        let air = out_dir.join(format!("{source}.air"));
        let output = out_dir.join(artifact);
        let status = Command::new("xcrun")
            .args(["-sdk", "macosx", "metal", "-c"])
            .arg(shader_dir.join(source))
            .arg("-o")
            .arg(&air)
            .output();
        report(status, &format!("metal -c {source}"));
        let status = Command::new("xcrun")
            .args(["-sdk", "macosx", "metallib"])
            .arg(&air)
            .arg("-o")
            .arg(&output)
            .output();
        report(status, &format!("metallib {source}"));
        let _ = fs::remove_file(&air);
        check_non_empty(&output);
    }
}

fn build_linux(shader_dir: &Path, out_dir: &Path) {
    require_tool(
        "glslangValidator",
        "安装 glslang（Debian/Ubuntu: `apt install glslang-tools`）",
    );

    for (source, artifact) in VULKAN_ENTRIES {
        let output = out_dir.join(artifact);
        let status = Command::new("glslangValidator")
            .args(["-V", "--target-env", "vulkan1.2"])
            .arg(format!("-I{}", shader_dir.display()))
            .arg("-o")
            .arg(&output)
            .arg(shader_dir.join(source))
            .output();
        report(status, &format!("glslangValidator {source}"));
        check_magic(&output, &[0x03, 0x02, 0x23, 0x07]);
    }
}

fn placeholders(out_dir: &Path, target: &str) {
    println!(
        "cargo:warning=ui_core: 跳过 shader 编译（ui_core_SKIP_SHADERS 或 host≠target），产物为占位符"
    );
    let names: Vec<&str> = match target {
        "windows" => D3D12_ENTRIES.iter().map(|entry| entry.3).collect(),
        "linux" => VULKAN_ENTRIES.iter().map(|entry| entry.1).collect(),
        "macos" => METAL_LIBS.iter().map(|entry| entry.1).collect(),
        _ => Vec::new(),
    };
    for name in names {
        fs::write(out_dir.join(name), b"KYTRIX-SHADER-SKIPPED\n")
            .unwrap_or_else(|err| panic!("无法写入占位产物：{err}"));
    }
}

fn find_dxc() -> Option<PathBuf> {
    if let Some(raw) = env::var_os("KYTRIX_DXC") {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return Some(path);
        }
        panic!("ui_core: KYTRIX_DXC 指向的文件不存在：{}", path.display());
    }

    find_windows_sdk_tool("dxc.exe").or_else(|| {
        let on_path = PathBuf::from("dxc.exe");
        Command::new(&on_path)
            .arg("--version")
            .output()
            .is_ok()
            .then_some(on_path)
    })
}

fn find_rc() -> Option<PathBuf> {
    if let Some(raw) = env::var_os("KYTRIX_RC") {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return Some(path);
        }
        panic!("ui_core: KYTRIX_RC 指向的文件不存在：{}", path.display());
    }

    find_windows_sdk_tool("rc.exe").or_else(|| {
        let on_path = PathBuf::from("rc.exe");
        Command::new(&on_path)
            .arg("/?")
            .output()
            .is_ok()
            .then_some(on_path)
    })
}

fn find_windows_sdk_tool(tool: &str) -> Option<PathBuf> {
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86") {
        "x86"
    } else {
        "x64"
    };
    let mut roots = Vec::new();
    if let Some(dir) = env::var_os("WindowsSdkDir") {
        roots.push(PathBuf::from(dir));
    }
    if let Some(dir) = env::var_os("ProgramFiles(x86)") {
        roots.push(PathBuf::from(dir).join("Windows Kits").join("10"));
    }
    if let Some(dir) = env::var_os("ProgramFiles") {
        roots.push(PathBuf::from(dir).join("Windows Kits").join("10"));
    }
    roots
        .into_iter()
        .find_map(|root| newest_sdk_tool(&root, arch, tool))
}

fn newest_sdk_tool(root: &Path, arch: &str, tool: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(root.join("bin")).ok()?;
    let mut versions: Vec<(Vec<u32>, PathBuf)> = entries
        .filter_map(|entry| {
            let path = entry.ok()?.path();
            let name = path.file_name()?.to_str()?.to_owned();
            let key: Vec<u32> = name
                .split('.')
                .map(|part| part.parse().ok())
                .collect::<Option<Vec<u32>>>()?;
            Some((key, path))
        })
        .collect();
    versions.sort_by(|left, right| right.0.cmp(&left.0));
    versions
        .into_iter()
        .map(|(_, dir)| dir.join(arch).join(tool))
        .find(|candidate| candidate.is_file())
}

fn require_tool(tool: &str, hint: &str) {
    if Command::new(tool).arg("--version").output().is_err() {
        panic!("ui_core: 找不到 {tool}。{hint}；或设 ui_core_SKIP_SHADERS=1 只做类型检查。");
    }
}

fn report(output: std::io::Result<std::process::Output>, what: &str) {
    let output = output.unwrap_or_else(|err| panic!("ui_core: 无法启动编译器（{what}）：{err}"));
    if !output.status.success() {
        panic!(
            "ui_core: 着色器编译失败（{what}）\n  status: {}\n  stdout:\n{}\n  stderr:\n{}",
            output.status,
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr),
        );
    }
}

fn check_magic(path: &Path, magic: &[u8; 4]) {
    let bytes =
        fs::read(path).unwrap_or_else(|err| panic!("无法读取产物 {}：{err}", path.display()));
    if bytes.len() < magic.len() || bytes[..4] != *magic {
        panic!(
            "ui_core: 产物 magic 不符：{}（期望 {:02X?}）",
            path.display(),
            magic
        );
    }
}

fn check_non_empty(path: &Path) {
    let bytes =
        fs::read(path).unwrap_or_else(|err| panic!("无法读取产物 {}：{err}", path.display()));
    if bytes.len() < 16 {
        panic!("ui_core: 产物为空或过小：{}", path.display());
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|err| panic!("无法读取 {}：{err}", path.display()))
}

fn strip_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.split_inclusive('\n') {
        match line.find("//") {
            Some(index) => {
                out.push_str(&line[..index]);
                out.extend(
                    line[index..]
                        .chars()
                        .map(|ch| if ch == '\n' { '\n' } else { ' ' }),
                );
            }
            None => out.push_str(line),
        }
    }
    out
}

fn struct_body<'a>(src: &'a str, name: &str, file: &str) -> &'a str {
    let needle = format!("struct {name}");
    let start = src
        .find(&needle)
        .unwrap_or_else(|| fail(file, name, "存在该结构体声明", "找不到"));
    let open = start
        + src[start..]
            .find('{')
            .unwrap_or_else(|| fail(file, name, "结构体带 `{`", "找不到"));
    let mut depth = 0i32;
    for (offset, ch) in src[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &src[open + 1..open + offset];
                }
            }
            _ => {}
        }
    }
    fail(file, name, "结构体闭合", "未闭合")
}

fn c_struct(src: &str, name: &str, file: &str) -> Vec<(String, String)> {
    struct_body(src, name, file)
        .split(';')
        .map(str::trim)
        .filter(|decl| !decl.is_empty())
        .map(|decl| {
            let mut parts = decl.split_whitespace();
            let ty = parts
                .next()
                .unwrap_or_else(|| fail(file, name, "类型", "空声明"))
                .to_owned();
            let field = parts
                .next()
                .unwrap_or_else(|| fail(file, name, "字段名", decl))
                .to_owned();
            if parts.next().is_some() {
                fail(file, name, "两个 token 的字段声明", decl);
            }
            (ty, field)
        })
        .collect()
}

fn rust_struct(src: &str, name: &str, file: &str) -> Vec<(String, String)> {
    struct_body(src, name, file)
        .split(',')
        .map(str::trim)
        .filter(|decl| !decl.is_empty())
        .map(|decl| {
            let decl = decl.strip_prefix("pub ").unwrap_or(decl);
            let (field, ty) = decl
                .split_once(':')
                .unwrap_or_else(|| fail(file, name, "`字段: 类型`", decl));
            (ty.trim().to_owned(), field.trim().to_owned())
        })
        .collect()
}

fn defines(src: &str) -> Vec<(String, f32)> {
    src.lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("#define ")?;
            let mut parts = rest.split_whitespace();
            let name = parts.next()?.to_owned();
            let value = number(parts.next()?)?;
            Some((name, value))
        })
        .collect()
}

fn rust_consts(src: &str) -> Vec<(String, f32)> {
    src.lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line
                .strip_prefix("pub(crate) const ")
                .or_else(|| line.strip_prefix("const "))?;
            let (name, tail) = rest.split_once(':')?;
            let value = tail.split('=').nth(1)?.trim().trim_end_matches(';').trim();
            Some((name.trim().to_owned(), number(value)?))
        })
        .collect()
}

fn number(token: &str) -> Option<f32> {
    token
        .trim_end_matches(['u', 'U', 'f', 'F'])
        .parse::<f32>()
        .ok()
}

fn const_value(values: &[(String, f32)], name: &str, file: &str) -> f32 {
    values
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| *value)
        .unwrap_or_else(|| fail(file, name, "存在该常量", "找不到"))
}

fn fail(file: &str, item: &str, expected: &str, actual: &str) -> ! {
    panic!(
        "\nui_core: 着色器契约漂移\n  文件:   {file}\n  对象:   {item}\n  期望:   {expected}\n  实际:   {actual}\n  修复:   同时改 Rust 与三套源码，并跑像素快照回归（src/render/shaders/contract.md）\n"
    )
}

include!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/render/shader_contract.rs"
));
