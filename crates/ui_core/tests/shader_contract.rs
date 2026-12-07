use std::{
    env,
    path::{Path, PathBuf},
};

use serde_json::Value;

fn out_dir() -> PathBuf {
    PathBuf::from(env!("UI_CORE_SHADER_OUT_DIR"))
}

fn skipped() -> bool {
    env!("UI_CORE_SHADER_SKIPPED") == "1"
}

fn host() -> &'static str {
    env!("UI_CORE_SHADER_TARGET")
}

const D3D_ENTRIES: [(&str, &str, &str); 13] = [
    ("quad", "vs_main", "quad.vs.dxil"),
    ("quad", "ps_main", "quad.ps.dxil"),
    ("quad", "vs_run", "quad_run.vs.dxil"),
    ("quad", "ps_run", "quad_run.ps.dxil"),
    ("quad", "vs_clear", "quad_clear.vs.dxil"),
    ("quad", "ps_clear", "quad_clear.ps.dxil"),
    ("layer", "vs_layer", "layer.vs.dxil"),
    ("layer", "ps_layer", "layer.ps.dxil"),
    ("geometry", "vs_ui", "geometry.vs_ui.dxil"),
    ("geometry", "vs_textured", "geometry.vs_textured.dxil"),
    ("geometry", "ps_ui", "geometry.ps_ui.dxil"),
    (
        "geometry",
        "ps_textured_image",
        "geometry.ps_textured_image.dxil",
    ),
    (
        "geometry",
        "ps_textured_glyph",
        "geometry.ps_textured_glyph.dxil",
    ),
];

const VULKAN_ENTRIES: [(&str, &str, bool, &str); 13] = [
    ("quad", "vs_main", true, "quad.vs.spv"),
    ("quad", "ps_main", false, "quad.ps.spv"),
    ("quad", "vs_run", true, "quad_run.vs.spv"),
    ("quad", "ps_run", false, "quad_run.ps.spv"),
    ("quad", "vs_clear", true, "quad_clear.vs.spv"),
    ("quad", "ps_clear", false, "quad_clear.ps.spv"),
    ("layer", "vs_layer", true, "layer.vs.spv"),
    ("layer", "ps_layer", false, "layer.ps.spv"),
    ("geometry", "vs_ui", true, "geometry.vs_ui.spv"),
    ("geometry", "vs_textured", true, "geometry.vs_textured.spv"),
    ("geometry", "ps_ui", false, "geometry.ps_ui.spv"),
    (
        "geometry",
        "ps_textured_image",
        false,
        "geometry.ps_textured_image.spv",
    ),
    (
        "geometry",
        "ps_textured_glyph",
        false,
        "geometry.ps_textured_glyph.spv",
    ),
];

const METAL_ENTRIES: [(&str, &str); 13] = [
    ("quad", "vs_main"),
    ("quad", "ps_main"),
    ("quad", "vs_run"),
    ("quad", "ps_run"),
    ("quad", "vs_clear"),
    ("quad", "ps_clear"),
    ("geometry", "vs_ui"),
    ("geometry", "vs_textured"),
    ("geometry", "ps_ui"),
    ("geometry", "ps_textured_image"),
    ("geometry", "ps_textured_glyph"),
    ("layer", "vs_layer"),
    ("layer", "ps_layer"),
];

fn entry_pairs(entries: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = entries
        .iter()
        .map(|(module, entry)| ((*module).to_owned(), (*entry).to_owned()))
        .collect();
    pairs.sort();
    pairs
}

fn expected_entry_pairs() -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = D3D_ENTRIES
        .iter()
        .map(|(module, entry, _)| ((*module).to_owned(), (*entry).to_owned()))
        .collect();
    pairs.sort();
    pairs
}
fn read(path: &Path) -> Vec<u8> {
    std::fs::read(path).unwrap_or_else(|err| panic!("无法读取 {}：{err}", path.display()))
}

fn reflection(module: &str) -> Value {
    let path = out_dir().join("reflect").join(format!("{module}.json"));
    serde_json::from_slice(&read(&path))
        .unwrap_or_else(|err| panic!("reflection JSON 解析失败（{}）：{err}", path.display()))
}

#[test]
fn entry_tables_are_consistent_across_targets() {
    let d3d = entry_pairs(
        &D3D_ENTRIES
            .iter()
            .map(|(module, entry, _)| (*module, *entry))
            .collect::<Vec<_>>(),
    );
    let vulkan = entry_pairs(
        &VULKAN_ENTRIES
            .iter()
            .map(|(module, entry, _, _)| (*module, *entry))
            .collect::<Vec<_>>(),
    );
    let metal = entry_pairs(&METAL_ENTRIES);
    assert_eq!(d3d.len(), 13, "D3D entry 表必须 13 项");
    assert_eq!(vulkan.len(), 13, "Vulkan entry 表必须 13 项");
    assert_eq!(metal.len(), 13, "Metal entry 表必须 13 项");
    assert_eq!(d3d, expected_entry_pairs(), "D3D (module,entry) 必须唯一");
    assert_eq!(d3d, vulkan, "D3D 与 Vulkan entry 集合必须一致");
    assert_eq!(d3d, metal, "D3D 与 Metal entry 集合必须一致");

    for module in ["quad", "geometry", "layer"] {
        let expected = match module {
            "quad" => 6,
            "geometry" => 5,
            _ => 2,
        };
        assert_eq!(
            d3d.iter().filter(|(name, _)| name == module).count(),
            expected,
            "{module} entry 数不符"
        );
    }

    let mut artifacts: Vec<&str> = D3D_ENTRIES
        .iter()
        .map(|(_, _, artifact)| *artifact)
        .chain(VULKAN_ENTRIES.iter().map(|(_, _, _, artifact)| *artifact))
        .collect();
    artifacts.sort_unstable();
    artifacts.dedup();
    assert_eq!(artifacts.len(), 26, "D3D/Vulkan 产物名必须唯一");
    for (module, entry, is_vertex, artifact) in VULKAN_ENTRIES {
        assert_eq!(
            entry.starts_with("vs_"),
            is_vertex,
            "Vulkan stage 标记与 entry 前缀不一致（{entry}）"
        );
        assert!(artifact.ends_with(".spv"), "Vulkan 产物必须是 .spv");
        assert!(!module.is_empty());
    }
    for (_, _, artifact) in D3D_ENTRIES {
        assert!(artifact.ends_with(".dxil"), "D3D 产物必须是 .dxil");
    }
}

#[test]
fn host_artifacts_match_entry_table() {
    if skipped() {
        let names: Vec<String> = match host() {
            "windows" => D3D_ENTRIES
                .iter()
                .map(|(_, _, artifact)| (*artifact).to_owned())
                .collect(),
            "linux" => VULKAN_ENTRIES
                .iter()
                .map(|(_, _, _, artifact)| (*artifact).to_owned())
                .collect(),
            _ => vec![
                "quad.metallib".to_owned(),
                "geometry.metallib".to_owned(),
                "layer.metallib".to_owned(),
            ],
        };
        for name in names {
            let bytes = read(&out_dir().join(&name));
            assert_eq!(
                bytes, b"KYTRIX-SHADER-SKIPPED\n",
                "跳过构建时产物必须是占位符（{name}）"
            );
        }
        return;
    }
    match host() {
        "windows" => {
            for (_, _, artifact) in D3D_ENTRIES {
                let bytes = read(&out_dir().join(artifact));
                assert_eq!(&bytes[..4], b"DXBC", "DXIL magic 不符（{artifact}）");
            }
        }
        "linux" => {
            for (_, _, _, artifact) in VULKAN_ENTRIES {
                let bytes = read(&out_dir().join(artifact));
                assert_eq!(
                    &bytes[..4],
                    &[0x03, 0x02, 0x23, 0x07],
                    "SPIR-V magic 不符（{artifact}）"
                );
            }
        }
        _ => {
            for artifact in ["quad.metallib", "geometry.metallib", "layer.metallib"] {
                let bytes = read(&out_dir().join(artifact));
                assert_eq!(&bytes[..4], b"MTLB", "metallib magic 不符（{artifact}）");
            }
        }
    }
}

#[test]
fn reflection_layout_matches_contract() {
    if skipped() {
        return;
    }
    for module in ["quad", "geometry", "layer"] {
        let json = reflection(module);
        let sizes = struct_sizes(&json);
        let expected: &[(&str, f64)] = match module {
            "quad" => &[
                ("GpuPrimitive", 128.0),
                ("ClipEntry", 48.0),
                ("GpuGlyphRun", 40.0),
                ("GpuGlyphQuad", 20.0),
                ("RootUniform", 112.0),
                ("FrameUniform", 32.0),
                ("GeometryDrawUniform", 80.0),
            ],
            "geometry" => &[
                ("RootUniform", 112.0),
                ("FrameUniform", 32.0),
                ("GeometryDrawUniform", 80.0),
                ("ClipEntry", 48.0),
            ],
            _ => &[
                ("LayerPush", 128.0),
                ("FrameUniform", 32.0),
                ("LayerUniform", 96.0),
            ],
        };
        for (name, size) in expected {
            let actual = sizes
                .iter()
                .find(|(candidate, _)| candidate == name)
                .map(|(_, value)| *value)
                .unwrap_or_else(|| panic!("{module} reflection 缺少结构体 {name}"));
            assert_eq!(actual, *size, "{module}.{name} 布局不符");
        }
    }
}

#[test]
fn reflection_bindings_match_backend_contract() {
    if skipped() {
        return;
    }
    let expectations: &[(&str, &[(&str, &str, u32)])] = match host() {
        "windows" => &[
            (
                "quad",
                &[
                    ("root", "constantBuffer", 0),
                    ("instances", "shaderResource", 0),
                    ("clips", "shaderResource", 1),
                    ("glyph_runs", "shaderResource", 2),
                    ("glyph_quads", "shaderResource", 3),
                    ("transform_palette", "shaderResource", 4),
                    ("effect_alpha", "shaderResource", 9),
                    ("glyph_atlas", "shaderResource", 5),
                    ("image_atlas", "shaderResource", 6),
                    ("color_glyph_atlas", "shaderResource", 7),
                    ("atlas_sampler", "samplerState", 0),
                ],
            ),
            (
                "geometry",
                &[
                    ("root", "constantBuffer", 0),
                    ("clips", "shaderResource", 1),
                    ("effect_alpha", "shaderResource", 9),
                    ("glyph_atlas", "shaderResource", 5),
                    ("image_atlas", "shaderResource", 6),
                    ("atlas_sampler", "samplerState", 0),
                ],
            ),
            (
                "layer",
                &[
                    ("root", "constantBuffer", 0),
                    ("layer_target", "shaderResource", 8),
                    ("layer_alpha_table", "shaderResource", 10),
                    ("layer_transform_table", "shaderResource", 11),
                    ("atlas_sampler", "samplerState", 0),
                ],
            ),
        ],
        "linux" => &[
            (
                "quad",
                &[
                    ("root", "pushConstantBuffer", 0),
                    ("instances", "descriptorTableSlot", 0),
                    ("clips", "descriptorTableSlot", 1),
                    ("glyph_runs", "descriptorTableSlot", 2),
                    ("glyph_quads", "descriptorTableSlot", 3),
                    ("transform_palette", "descriptorTableSlot", 7),
                    ("effect_alpha", "descriptorTableSlot", 8),
                    ("glyph_atlas", "descriptorTableSlot", 4),
                    ("image_atlas", "descriptorTableSlot", 5),
                    ("color_glyph_atlas", "descriptorTableSlot", 6),
                ],
            ),
            (
                "geometry",
                &[
                    ("root", "pushConstantBuffer", 0),
                    ("clips", "descriptorTableSlot", 1),
                    ("effect_alpha", "descriptorTableSlot", 8),
                    ("glyph_atlas", "descriptorTableSlot", 4),
                    ("image_atlas", "descriptorTableSlot", 5),
                ],
            ),
            (
                "layer",
                &[
                    ("root", "pushConstantBuffer", 0),
                    ("layer_target", "descriptorTableSlot", 7),
                    ("layer_alpha_table", "descriptorTableSlot", 9),
                    ("layer_transform_table", "descriptorTableSlot", 10),
                ],
            ),
        ],
        _ => &[
            (
                "quad",
                &[
                    ("root", "constantBuffer", 2),
                    ("instances", "constantBuffer", 0),
                    ("clips", "constantBuffer", 1),
                    ("glyph_runs", "constantBuffer", 3),
                    ("glyph_quads", "constantBuffer", 4),
                    ("transform_palette", "constantBuffer", 5),
                    ("effect_alpha", "constantBuffer", 9),
                    ("glyph_atlas", "shaderResource", 0),
                    ("image_atlas", "shaderResource", 1),
                    ("color_glyph_atlas", "shaderResource", 2),
                    ("atlas_sampler", "samplerState", 0),
                ],
            ),
            (
                "geometry",
                &[
                    ("root", "constantBuffer", 2),
                    ("clips", "constantBuffer", 1),
                    ("effect_alpha", "constantBuffer", 9),
                    ("glyph_atlas", "shaderResource", 0),
                    ("image_atlas", "shaderResource", 1),
                    ("atlas_sampler", "samplerState", 0),
                ],
            ),
            (
                "layer",
                &[
                    ("root", "constantBuffer", 2),
                    ("layer_target", "shaderResource", 3),
                    ("layer_alpha_table", "constantBuffer", 6),
                    ("layer_transform_table", "constantBuffer", 11),
                    ("atlas_sampler", "samplerState", 0),
                ],
            ),
        ],
    };
    for (module, bindings) in expectations {
        let json = reflection(module);
        for (name, kind, index) in *bindings {
            let binding = if host() == "macos" {
                metal_binding(&json, name)
            } else {
                parameter(&json, name).and_then(|parameter| parameter.get("binding"))
            }
            .unwrap_or_else(|| panic!("{module} reflection 缺少绑定 {name}"));
            assert_eq!(
                binding.get("kind").and_then(Value::as_str),
                Some(*kind),
                "{module}.{name} 绑定种类不符"
            );
            assert_eq!(
                binding.get("index").and_then(Value::as_i64),
                Some(i64::from(*index)),
                "{module}.{name} 绑定索引不符"
            );
            if host() == "linux"
                && matches!(
                    *name,
                    "glyph_atlas" | "image_atlas" | "color_glyph_atlas" | "layer_target"
                )
            {
                let combined = parameter(&json, name)
                    .and_then(|parameter| parameter.get("type"))
                    .and_then(|variant| variant.get("combined"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                assert!(combined, "{module}.{name} 必须是组合采样器");
            }
        }
        if host() == "linux" {
            assert!(
                parameter(&json, "atlas_sampler").is_none(),
                "{module} SPIR-V 不允许独立 atlas_sampler"
            );
        }
    }
}

fn struct_sizes(node: &Value) -> Vec<(String, f64)> {
    let mut sizes = Vec::new();
    walk_struct_sizes(node, &mut sizes);
    sizes
}

fn walk_struct_sizes(node: &Value, out: &mut Vec<(String, f64)>) {
    match node {
        Value::Object(map) => {
            if map.get("kind").and_then(Value::as_str) == Some("struct")
                && let Some(name) = map.get("name").and_then(Value::as_str)
            {
                let size = map
                    .get("sizes")
                    .and_then(Value::as_array)
                    .and_then(|sizes| {
                        sizes.iter().find(|size| {
                            size.get("kind").and_then(Value::as_str) == Some("uniform")
                        })
                    })
                    .and_then(|size| size.get("value"))
                    .and_then(Value::as_f64);
                if let Some(size) = size {
                    out.push((name.to_owned(), size));
                }
            }
            for value in map.values() {
                walk_struct_sizes(value, out);
            }
        }
        Value::Array(values) => {
            for value in values {
                walk_struct_sizes(value, out);
            }
        }
        _ => {}
    }
}

fn parameter<'a>(json: &'a Value, name: &str) -> Option<&'a Value> {
    json.get("parameters")?
        .as_array()?
        .iter()
        .find(|parameter| parameter.get("name").and_then(Value::as_str) == Some(name))
}

fn metal_binding<'a>(json: &'a Value, name: &str) -> Option<&'a Value> {
    json.get("entryPoints")?
        .as_array()?
        .first()?
        .get("bindings")?
        .as_array()?
        .iter()
        .find(|binding| binding.get("name").and_then(Value::as_str) == Some(name))?
        .get("bindings")?
        .as_array()?
        .first()
}

#[cfg(target_os = "linux")]
#[test]
fn spirv_descriptor_sets_match_contract() {
    if skipped() {
        return;
    }
    for module in ["quad", "geometry", "layer"] {
        let artifacts: Vec<PathBuf> = VULKAN_ENTRIES
            .iter()
            .filter(|(candidate, _, _, _)| *candidate == module)
            .map(|(_, _, _, artifact)| out_dir().join(artifact))
            .collect();
        let expected: &[(&str, u32, u32)] = match module {
            "quad" => &[
                ("instances", 0, 0),
                ("clips", 0, 1),
                ("glyph_runs", 0, 2),
                ("glyph_quads", 0, 3),
                ("glyph_atlas", 0, 4),
                ("image_atlas", 0, 5),
                ("color_glyph_atlas", 0, 6),
                ("transform_palette", 0, 7),
                ("effect_alpha", 0, 8),
            ],
            "geometry" => &[
                ("clips", 0, 1),
                ("glyph_atlas", 0, 4),
                ("image_atlas", 0, 5),
                ("effect_alpha", 0, 8),
            ],
            _ => &[
                ("layer_target", 0, 7),
                ("layer_alpha_table", 1, 9),
                ("layer_transform_table", 1, 10),
            ],
        };
        let mut actual: Vec<(String, u32, u32)> = Vec::new();
        for artifact in &artifacts {
            let (names, sets, bindings) = parse_spirv_bindings(artifact);
            for (id, name) in &names {
                let Some(set) = sets
                    .iter()
                    .find(|(target, _)| target == id)
                    .map(|(_, value)| *value)
                else {
                    continue;
                };
                let Some(binding) = bindings
                    .iter()
                    .find(|(target, _)| target == id)
                    .map(|(_, value)| *value)
                else {
                    continue;
                };
                if !actual.iter().any(|(known, _, _)| known == name) {
                    actual.push((name.clone(), set, binding));
                }
            }
        }
        for (name, set, binding) in expected {
            let found = actual
                .iter()
                .find(|(candidate, _, _)| candidate == name)
                .unwrap_or_else(|| panic!("{module} SPIR-V 缺少资源 {name}"));
            assert_eq!(
                (found.1, found.2),
                (*set, *binding),
                "{module}.{name} set/binding 不符"
            );
        }
    }
}

#[cfg(target_os = "linux")]
fn parse_spirv_bindings(path: &Path) -> (Vec<(u32, String)>, Vec<(u32, u32)>, Vec<(u32, u32)>) {
    let bytes = read(path);
    let words: Vec<u32> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| u32::from_le_bytes(*chunk))
        .collect();
    let mut names: Vec<(u32, String)> = Vec::new();
    let mut sets: Vec<(u32, u32)> = Vec::new();
    let mut bindings: Vec<(u32, u32)> = Vec::new();
    let mut index = 5usize;
    while index < words.len() {
        let word = words[index];
        let count = (word >> 16) as usize;
        let opcode = word & 0xffff;
        if count == 0 || index + count > words.len() {
            break;
        }
        if opcode == 5 {
            let id = words[index + 1];
            let mut text = String::new();
            for chunk in words[index + 2..index + count].iter() {
                for byte in chunk.to_le_bytes() {
                    if byte == 0 {
                        break;
                    }
                    text.push(byte as char);
                }
            }
            names.push((id, text));
        } else if opcode == 71 && index + 3 < words.len() {
            let id = words[index + 1];
            match words[index + 2] {
                33 => bindings.push((id, words[index + 3])),
                34 => sets.push((id, words[index + 3])),
                _ => {}
            }
        }
        index += count;
    }
    (names, sets, bindings)
}
