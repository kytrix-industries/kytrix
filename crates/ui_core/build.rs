use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const SLANG_VERSION: &str = "2026.23.1";

const SHADER_SOURCES: [&str; 4] = [
    "common.slang",
    "quad.slang",
    "geometry.slang",
    "layer.slang",
];

const D3D12_ENTRIES: [(&str, &str, &str, &str); 22] = [
    ("quad", "vs_6_2", "vs_main", "quad.vs.dxil"),
    ("quad", "ps_6_2", "ps_main", "quad.ps.dxil"),
    ("quad", "ps_6_2", "ps_quad_clip", "quad_clip.ps.dxil"),
    (
        "quad",
        "vs_6_2",
        "vs_quad_clip_interp",
        "quad_clip_interp.vs.dxil",
    ),
    (
        "quad",
        "ps_6_2",
        "ps_quad_clip_interp",
        "quad_clip_interp.ps.dxil",
    ),
    ("quad", "vs_6_2", "vs_quad_solid", "quad_solid.vs.dxil"),
    ("quad", "ps_6_2", "ps_quad_solid", "quad_solid.ps.dxil"),
    ("quad", "vs_6_2", "vs_quad_rounded", "quad_rounded.vs.dxil"),
    ("quad", "ps_6_2", "ps_quad_rounded", "quad_rounded.ps.dxil"),
    ("quad", "vs_6_2", "vs_quad_shadow", "quad_shadow.vs.dxil"),
    ("quad", "ps_6_2", "ps_quad_shadow", "quad_shadow.ps.dxil"),
    ("quad", "vs_6_2", "vs_run", "quad_run.vs.dxil"),
    ("quad", "ps_6_2", "ps_run", "quad_run.ps.dxil"),
    ("quad", "vs_6_2", "vs_run_interp", "quad_run_interp.vs.dxil"),
    ("quad", "ps_6_2", "ps_run_interp", "quad_run_interp.ps.dxil"),
    ("layer", "vs_6_2", "vs_layer", "layer.vs.dxil"),
    ("layer", "ps_6_2", "ps_layer", "layer.ps.dxil"),
    ("geometry", "vs_6_2", "vs_ui", "geometry.vs_ui.dxil"),
    (
        "geometry",
        "vs_6_2",
        "vs_textured",
        "geometry.vs_textured.dxil",
    ),
    ("geometry", "ps_6_2", "ps_ui", "geometry.ps_ui.dxil"),
    (
        "geometry",
        "ps_6_2",
        "ps_textured_image",
        "geometry.ps_textured_image.dxil",
    ),
    (
        "geometry",
        "ps_6_2",
        "ps_textured_glyph",
        "geometry.ps_textured_glyph.dxil",
    ),
];

const VULKAN_ENTRIES: [(&str, &str, &str, bool, &str); 22] = [
    ("layer", "vs_layer", "main", true, "layer.vs.spv"),
    ("layer", "ps_layer", "main", false, "layer.ps.spv"),
    ("quad", "vs_main", "main", true, "quad.vs.spv"),
    ("quad", "ps_main", "main", false, "quad.ps.spv"),
    ("quad", "ps_quad_clip", "main", false, "quad_clip.ps.spv"),
    ("quad", "vs_quad_solid", "main", true, "quad_solid.vs.spv"),
    ("quad", "ps_quad_solid", "main", false, "quad_solid.ps.spv"),
    (
        "quad",
        "vs_quad_rounded",
        "main",
        true,
        "quad_rounded.vs.spv",
    ),
    (
        "quad",
        "ps_quad_rounded",
        "main",
        false,
        "quad_rounded.ps.spv",
    ),
    ("quad", "vs_quad_shadow", "main", true, "quad_shadow.vs.spv"),
    (
        "quad",
        "ps_quad_shadow",
        "main",
        false,
        "quad_shadow.ps.spv",
    ),
    (
        "quad",
        "vs_quad_clip_interp",
        "main",
        true,
        "quad_clip_interp.vs.spv",
    ),
    (
        "quad",
        "ps_quad_clip_interp",
        "main",
        false,
        "quad_clip_interp.ps.spv",
    ),
    ("quad", "vs_run", "main", true, "quad_run.vs.spv"),
    ("quad", "ps_run", "main", false, "quad_run.ps.spv"),
    (
        "quad",
        "vs_run_interp",
        "main",
        true,
        "quad_run_interp.vs.spv",
    ),
    (
        "quad",
        "ps_run_interp",
        "main",
        false,
        "quad_run_interp.ps.spv",
    ),
    ("geometry", "vs_ui", "main", true, "geometry.vs_ui.spv"),
    (
        "geometry",
        "vs_textured",
        "main",
        true,
        "geometry.vs_textured.spv",
    ),
    ("geometry", "ps_ui", "main", false, "geometry.ps_ui.spv"),
    (
        "geometry",
        "ps_textured_image",
        "main",
        false,
        "geometry.ps_textured_image.spv",
    ),
    (
        "geometry",
        "ps_textured_glyph",
        "main",
        false,
        "geometry.ps_textured_glyph.spv",
    ),
];

const QUAD_METAL_ENTRIES: [&str; 15] = [
    "vs_main",
    "ps_main",
    "ps_quad_clip",
    "vs_quad_clip_interp",
    "ps_quad_clip_interp",
    "vs_quad_solid",
    "ps_quad_solid",
    "vs_quad_rounded",
    "ps_quad_rounded",
    "vs_quad_shadow",
    "ps_quad_shadow",
    "vs_run",
    "ps_run",
    "vs_run_interp",
    "ps_run_interp",
];

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let shader_dir = manifest.join("src/render/shaders");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("shaders");

    assert_entry_tables();
    emit_rerun(&manifest, &shader_dir);
    embed_manifest(&manifest);
    build(&shader_dir, &out_dir);
}

fn emit_rerun(manifest: &Path, shader_dir: &Path) {
    for source in SHADER_SOURCES {
        println!(
            "cargo:rerun-if-changed={}",
            shader_dir.join(source).display()
        );
    }
    for pinned in [
        "tools/shader-toolchain.toml",
        "tools/install-shader-toolchain.ps1",
        "tools/install-shader-toolchain.sh",
    ] {
        println!("cargo:rerun-if-changed={}", manifest.join(pinned).display());
    }
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("build.rs").display()
    );
    println!("cargo:rerun-if-env-changed=ui_core_SKIP_SHADERS");
    println!("cargo:rerun-if-env-changed=KYTRIX_SLANGC");
    println!("cargo:rerun-if-env-changed=KYTRIX_DXC");
    println!("cargo:rerun-if-env-changed=KYTRIX_RC");
    println!("cargo:rerun-if-env-changed=MACOSX_DEPLOYMENT_TARGET");
    println!("cargo:rerun-if-env-changed=SDKROOT");
    println!("cargo:rerun-if-env-changed=DEVELOPER_DIR");
    println!("cargo:rerun-if-env-changed=WindowsSdkDir");
    println!("cargo:rerun-if-env-changed=ProgramFiles(x86)");
    println!("cargo:rerun-if-env-changed=PATH");
}

fn build(shader_dir: &Path, out_dir: &Path) {
    if out_dir.exists() {
        fs::remove_dir_all(out_dir)
            .unwrap_or_else(|err| panic!("无法清理旧产物 {}：{err}", out_dir.display()));
    }
    fs::create_dir_all(out_dir)
        .unwrap_or_else(|err| panic!("无法创建 {}：{err}", out_dir.display()));

    let target = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if skip_requested() || target != env::consts::OS {
        placeholders(out_dir, &target);
        return;
    }

    let slangc = find_slangc();
    verify_slangc(&slangc);
    match target.as_str() {
        "windows" => build_windows(shader_dir, out_dir, &slangc),
        "macos" => build_macos(shader_dir, out_dir, &slangc),
        "linux" => build_linux(shader_dir, out_dir, &slangc),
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

fn repo_root(manifest: &Path) -> PathBuf {
    manifest
        .ancestors()
        .nth(2)
        .map(Path::to_path_buf)
        .unwrap_or_else(|| manifest.to_path_buf())
}

fn find_slangc() -> PathBuf {
    if let Some(raw) = env::var_os("KYTRIX_SLANGC") {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return path;
        }
        panic!(
            "ui_core: KYTRIX_SLANGC 指向的文件不存在：{}\n  修复：运行 tools/install-shader-toolchain.ps1/.sh 安装 pin {SLANG_VERSION}",
            path.display()
        );
    }
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let exe = if cfg!(windows) {
        "slangc.exe"
    } else {
        "slangc"
    };
    let pinned = repo_root(&manifest)
        .join("target/shader-toolchain")
        .join(format!("slang-{SLANG_VERSION}"))
        .join("bin")
        .join(exe);
    if pinned.is_file() {
        return pinned;
    }
    let on_path = PathBuf::from(exe);
    if Command::new(&on_path).arg("-version").output().is_ok() {
        return on_path;
    }
    panic!(
        "ui_core: 找不到 slangc {SLANG_VERSION}。\n  \
         已尝试：KYTRIX_SLANGC、{}、PATH\n  \
         安装（可复现，需 pin 版本）：Windows: `pwsh tools/install-shader-toolchain.ps1`；\
         macOS/Linux: `bash tools/install-shader-toolchain.sh`\n  \
         仅为跨 target 类型检查时可设 ui_core_SKIP_SHADERS=1（产物是占位符，不可运行）。",
        pinned.display()
    );
}

fn verify_slangc(slangc: &Path) {
    let output = Command::new(slangc)
        .arg("-version")
        .output()
        .unwrap_or_else(|err| panic!("ui_core: 无法启动 slangc {}：{err}", slangc.display()));
    if !output.status.success() {
        panic!(
            "ui_core: `slangc -version` 退出码非 0（{:?}）：{}\n  stdout: {}\n  stderr: {}",
            output.status.code(),
            slangc.display(),
            String::from_utf8_lossy(&output.stdout).trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if text.trim() != SLANG_VERSION {
        panic!(
            "ui_core: slangc 版本不符（要求精确 {SLANG_VERSION}）：{} 输出 {}\n  修复：运行 tools/install-shader-toolchain.ps1/.sh 重装 pin 版本",
            slangc.display(),
            text.trim()
        );
    }
    let expected = expected_slangc_sha256().to_lowercase();
    let actual = sha256_file(slangc).to_lowercase();
    if actual != expected {
        panic!(
            "ui_core: slangc 二进制 sha256 不符（pin {SLANG_VERSION}）：{}\n  期望: {expected}\n  实际: {actual}\n  修复：运行 tools/install-shader-toolchain.ps1/.sh 重装 pin 版本（不要指向自编译 slangc）",
            slangc.display()
        );
    }
}

fn find_dxc_dir() -> PathBuf {
    if let Some(raw) = env::var_os("KYTRIX_DXC") {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return path.parent().map(Path::to_path_buf).unwrap_or(path);
        }
        if path.is_dir() {
            return path;
        }
        panic!("ui_core: KYTRIX_DXC 指向的路径不存在：{}", path.display());
    }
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
        roots.push(PathBuf::from(dir).join("Windows Kits/10"));
    }
    if let Some(dir) = env::var_os("ProgramFiles") {
        roots.push(PathBuf::from(dir).join("Windows Kits/10"));
    }
    for root in roots {
        if let Some(dir) = newest_sdk_dir(&root, arch)
            && dir.join("dxcompiler.dll").is_file()
        {
            return dir;
        }
    }
    panic!(
        "ui_core: 找不到 dxcompiler.dll（Slang 的 DXIL 后端需要系统 DXC）。\n  \
         已尝试：%WindowsSdkDir%\\bin\\10.0.*\\<arch>\\、\
         %ProgramFiles(x86)%\\Windows Kits\\10\\bin\\10.0.*\\<arch>\\\n  \
         安装 Windows SDK 10.0.26100+，或设 KYTRIX_DXC=<dxc.exe 或 SDK x64 目录>。"
    );
}

fn newest_sdk_dir(root: &Path, arch: &str) -> Option<PathBuf> {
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
        .map(|(_, dir)| dir.join(arch))
        .find(|candidate| candidate.join("dxc.exe").is_file())
}

fn build_windows(shader_dir: &Path, out_dir: &Path, slangc: &Path) {
    let dxc_dir = find_dxc_dir();
    let reflect_dir = out_dir.join("reflect");
    fs::create_dir_all(&reflect_dir)
        .unwrap_or_else(|err| panic!("无法创建 {}：{err}", reflect_dir.display()));
    for (module, profile, entry, artifact) in D3D12_ENTRIES {
        let output = out_dir.join(artifact);
        let mut command = Command::new(slangc);
        command
            .args([
                "-target", "dxil", "-profile", profile, "-entry", entry, "-I",
            ])
            .arg(shader_dir)
            .arg("-dxc-path")
            .arg(&dxc_dir)
            .args(["-warnings-as-errors", "all", "-o"])
            .arg(&output);
        if entry == "vs_main" || entry == "vs_layer" || entry == "vs_ui" {
            command
                .arg("-reflection-json")
                .arg(reflect_dir.join(format!("{module}.json")));
        }
        report(
            command
                .arg(shader_dir.join(format!("{module}.slang")))
                .output(),
            &format!("slangc dxil {entry} ({module}.slang)"),
        );
        check_magic(&output, b"DXBC");
        validate_reflection(
            &reflect_dir.join(format!("{module}.json")),
            Target::Dxil,
            module,
        );
    }
}

fn build_linux(shader_dir: &Path, out_dir: &Path, slangc: &Path) {
    let reflect_dir = out_dir.join("reflect");
    fs::create_dir_all(&reflect_dir)
        .unwrap_or_else(|err| panic!("无法创建 {}：{err}", reflect_dir.display()));
    for (module, entry, _stage_entry, is_vertex, artifact) in VULKAN_ENTRIES {
        let output = out_dir.join(artifact);
        let mut command = Command::new(slangc);
        command
            .args([
                "-DKYTRIX_VULKAN",
                "-target",
                "spirv",
                "-profile",
                "spirv_1_5",
                "-entry",
                entry,
                "-I",
            ])
            .arg(shader_dir)
            .args(["-warnings-as-errors", "all"]);
        if is_vertex {
            command.arg("-fvk-invert-y");
        }
        if entry == "vs_main" || entry == "vs_layer" || entry == "vs_ui" {
            command
                .arg("-reflection-json")
                .arg(reflect_dir.join(format!("{module}.json")));
        }
        report(
            command
                .arg("-o")
                .arg(&output)
                .arg(shader_dir.join(format!("{module}.slang")))
                .output(),
            &format!("slangc spirv {entry} ({module}.slang)"),
        );
        check_magic(&output, &[0x03, 0x02, 0x23, 0x07]);
        validate_reflection(
            &reflect_dir.join(format!("{module}.json")),
            Target::Spirv,
            module,
        );
    }
    for module in ["quad", "geometry", "layer"] {
        let artifacts: Vec<PathBuf> = VULKAN_ENTRIES
            .iter()
            .filter(|entry| entry.0 == module)
            .map(|entry| out_dir.join(entry.4))
            .collect();
        validate_spirv_module_bindings(module, &artifacts);
    }
}

fn build_macos(shader_dir: &Path, out_dir: &Path, slangc: &Path) {
    require_tool(
        "xcrun",
        "安装 Xcode Command Line Tools（`xcode-select --install`）",
    );
    let reflect_dir = out_dir.join("reflect");
    fs::create_dir_all(&reflect_dir)
        .unwrap_or_else(|err| panic!("无法创建 {}：{err}", reflect_dir.display()));
    let modules: [(&str, &str, &[&str]); 3] = [
        ("quad", "quad.metallib", &QUAD_METAL_ENTRIES),
        (
            "geometry",
            "geometry.metallib",
            &[
                "vs_ui",
                "vs_textured",
                "ps_ui",
                "ps_textured_image",
                "ps_textured_glyph",
            ],
        ),
        ("layer", "layer.metallib", &["vs_layer", "ps_layer"]),
    ];
    for (module, artifact, entries) in modules {
        let metal = out_dir.join(format!("{module}.metal"));
        let air = out_dir.join(format!("{module}.air"));
        let output = out_dir.join(artifact);
        let mut command = Command::new(slangc);
        command
            .args(["-DKYTRIX_METAL", "-target", "metal", "-I"])
            .arg(shader_dir);
        for entry in entries {
            command.arg("-entry").arg(entry);
        }
        command
            .args(["-reflection-json"])
            .arg(reflect_dir.join(format!("{module}.json")));
        command
            .arg("-warnings-disable")
            .arg("39001,39029")
            .args(["-warnings-as-errors", "all", "-o"])
            .arg(&metal);
        report(
            command
                .arg(shader_dir.join(format!("{module}.slang")))
                .output(),
            &format!("slangc metal {module}.slang"),
        );
        report(
            Command::new("xcrun")
                .args(["-sdk", "macosx", "metal", "-c"])
                .arg(&metal)
                .arg("-o")
                .arg(&air)
                .output(),
            &format!("xcrun metal {module}.metal"),
        );
        report(
            Command::new("xcrun")
                .args(["-sdk", "macosx", "metallib"])
                .arg(&air)
                .arg("-o")
                .arg(&output)
                .output(),
            &format!("xcrun metallib {module}.air"),
        );
        let _ = fs::remove_file(&air);
        check_magic(&output, b"MTLB");
        validate_reflection(
            &reflect_dir.join(format!("{module}.json")),
            Target::Metal,
            module,
        );
    }
}

fn placeholders(out_dir: &Path, target: &str) {
    println!(
        "cargo:warning=ui_core: 跳过 shader 编译（ui_core_SKIP_SHADERS 或 host≠target），产物为占位符"
    );
    let names: Vec<&str> = match target {
        "windows" => D3D12_ENTRIES.iter().map(|entry| entry.3).collect(),
        "linux" => VULKAN_ENTRIES.iter().map(|entry| entry.4).collect(),
        "macos" => vec!["quad.metallib", "geometry.metallib", "layer.metallib"],
        _ => Vec::new(),
    };
    for name in names {
        fs::write(out_dir.join(name), b"KYTRIX-SHADER-SKIPPED\n")
            .unwrap_or_else(|err| panic!("无法写入占位产物：{err}"));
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

const MANIFEST_RC: &str = "src/platform/windows/ui_core_manifest.rc";
const MANIFEST_XML: &str = "src/platform/windows/ui_core.manifest.xml";
const MANIFEST_XML_ANCHORS: [&str; 2] = [">true/pm</dpiAware>", ">PerMonitorV2</dpiAwareness>"];
const MANIFEST_RC_ANCHOR: &str = "1 RT_MANIFEST";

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

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|err| panic!("无法读取 {}：{err}", path.display()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Target {
    Dxil,
    Spirv,
    Metal,
}

enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(fields) => fields
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| value),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(value) => Some(value),
            _ => None,
        }
    }

    fn as_num(&self) -> Option<f64> {
        match self {
            Json::Num(value) => Some(*value),
            _ => None,
        }
    }

    fn as_arr(&self) -> Option<&[Json]> {
        match self {
            Json::Arr(values) => Some(values),
            _ => None,
        }
    }
}

fn parse_json(text: &str) -> Json {
    let bytes = text.as_bytes();
    let mut index = 0usize;
    let value = parse_value(bytes, &mut index);
    skip_ws(bytes, &mut index);
    value
}

fn skip_ws(bytes: &[u8], index: &mut usize) {
    while *index < bytes.len() && matches!(bytes[*index], b' ' | b'\n' | b'\r' | b'\t') {
        *index += 1;
    }
}

fn parse_value(bytes: &[u8], index: &mut usize) -> Json {
    skip_ws(bytes, index);
    match bytes.get(*index) {
        Some(b'{') => {
            *index += 1;
            let mut fields = Vec::new();
            loop {
                skip_ws(bytes, index);
                if bytes.get(*index) == Some(&b'}') {
                    *index += 1;
                    break;
                }
                let key = parse_value(bytes, index);
                skip_ws(bytes, index);
                if bytes.get(*index) == Some(&b':') {
                    *index += 1;
                }
                let value = parse_value(bytes, index);
                if let Json::Str(name) = key {
                    fields.push((name, value));
                }
                skip_ws(bytes, index);
                if bytes.get(*index) == Some(&b',') {
                    *index += 1;
                }
            }
            Json::Obj(fields)
        }
        Some(b'[') => {
            *index += 1;
            let mut values = Vec::new();
            loop {
                skip_ws(bytes, index);
                if bytes.get(*index) == Some(&b']') {
                    *index += 1;
                    break;
                }
                values.push(parse_value(bytes, index));
                skip_ws(bytes, index);
                if bytes.get(*index) == Some(&b',') {
                    *index += 1;
                }
            }
            Json::Arr(values)
        }
        Some(b'"') => {
            *index += 1;
            let mut out = String::new();
            while let Some(&byte) = bytes.get(*index) {
                *index += 1;
                match byte {
                    b'"' => break,
                    b'\\' => {
                        let escaped = bytes.get(*index).copied().unwrap_or(b'"');
                        *index += 1;
                        out.push(match escaped {
                            b'n' => '\n',
                            b't' => '\t',
                            b'r' => '\r',
                            other => other as char,
                        });
                    }
                    _ => out.push(byte as char),
                }
            }
            Json::Str(out)
        }
        Some(b't') => {
            *index += 4;
            Json::Bool(true)
        }
        Some(b'f') => {
            *index += 5;
            Json::Bool(false)
        }
        Some(b'n') => {
            *index += 4;
            Json::Null
        }
        _ => {
            let start = *index;
            while *index < bytes.len()
                && !matches!(
                    bytes[*index],
                    b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t'
                )
            {
                *index += 1;
            }
            let raw = std::str::from_utf8(&bytes[start..*index]).unwrap_or("0");
            Json::Num(raw.parse().unwrap_or(0.0))
        }
    }
}

fn walk_struct_sizes(node: &Json, out: &mut Vec<(String, f64)>) {
    match node {
        Json::Obj(fields) => {
            if node.get("kind").and_then(Json::as_str) == Some("struct")
                && let (Some(name), Some(sizes)) = (
                    node.get("name").and_then(Json::as_str),
                    node.get("sizes").and_then(Json::as_arr),
                )
            {
                let uniform = sizes
                    .iter()
                    .find(|size| size.get("kind").and_then(Json::as_str) == Some("uniform"))
                    .and_then(|size| size.get("value").and_then(Json::as_num));
                if let Some(value) = uniform {
                    out.push((name.to_owned(), value));
                }
            }
            for (_, value) in fields {
                walk_struct_sizes(value, out);
            }
        }
        Json::Arr(values) => {
            for value in values {
                walk_struct_sizes(value, out);
            }
        }
        _ => {}
    }
}

fn find_parameter<'a>(json: &'a Json, name: &str) -> Option<&'a Json> {
    json.get("parameters")?
        .as_arr()?
        .iter()
        .find(|parameter| parameter.get("name").and_then(Json::as_str) == Some(name))
}

fn find_metal_binding<'a>(json: &'a Json, name: &str) -> Option<&'a Json> {
    json.get("entryPoints")?
        .as_arr()?
        .first()?
        .get("bindings")?
        .as_arr()?
        .iter()
        .find(|binding| binding.get("name").and_then(Json::as_str) == Some(name))?
        .get("bindings")?
        .as_arr()?
        .first()
}

fn validate_reflection(path: &Path, target: Target, module: &str) {
    let json = parse_json(&read(path));
    let expected_sizes: &[(&str, f64)] = match module {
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
    let mut actual_sizes = Vec::new();
    walk_struct_sizes(&json, &mut actual_sizes);
    for (name, expected) in expected_sizes {
        match actual_sizes.iter().find(|(actual, _)| actual == name) {
            Some((_, value)) if *value == *expected => {}
            Some((_, value)) => panic!(
                "ui_core: shader reflection 布局不符（{module}/{target:?}）：{name} = {value}，期望 {expected}（{}）",
                path.display()
            ),
            None => panic!(
                "ui_core: shader reflection 缺少结构体 {name}（{module}/{target:?}）：{}",
                path.display()
            ),
        }
    }

    let (expected_bindings, combined): (&[(&str, &str, u32)], bool) = match (target, module) {
        (Target::Dxil, "quad") => (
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
            false,
        ),
        (Target::Dxil, "geometry") => (
            &[
                ("root", "constantBuffer", 0),
                ("clips", "shaderResource", 1),
                ("effect_alpha", "shaderResource", 9),
                ("glyph_atlas", "shaderResource", 5),
                ("image_atlas", "shaderResource", 6),
                ("atlas_sampler", "samplerState", 0),
            ],
            false,
        ),
        (Target::Dxil, _) => (
            &[
                ("root", "constantBuffer", 0),
                ("layer_target", "shaderResource", 8),
                ("layer_alpha_table", "shaderResource", 10),
                ("layer_transform_table", "shaderResource", 11),
                ("atlas_sampler", "samplerState", 0),
            ],
            false,
        ),
        (Target::Spirv, "quad") => (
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
            true,
        ),
        (Target::Spirv, "geometry") => (
            &[
                ("root", "pushConstantBuffer", 0),
                ("clips", "descriptorTableSlot", 1),
                ("effect_alpha", "descriptorTableSlot", 8),
                ("glyph_atlas", "descriptorTableSlot", 4),
                ("image_atlas", "descriptorTableSlot", 5),
            ],
            true,
        ),
        (Target::Spirv, _) => (
            &[
                ("root", "pushConstantBuffer", 0),
                ("layer_target", "descriptorTableSlot", 7),
                ("layer_alpha_table", "descriptorTableSlot", 9),
                ("layer_transform_table", "descriptorTableSlot", 10),
            ],
            true,
        ),
        (Target::Metal, "quad") => (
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
            false,
        ),
        (Target::Metal, "geometry") => (
            &[
                ("root", "constantBuffer", 2),
                ("clips", "constantBuffer", 1),
                ("effect_alpha", "constantBuffer", 9),
                ("glyph_atlas", "shaderResource", 0),
                ("image_atlas", "shaderResource", 1),
                ("atlas_sampler", "samplerState", 0),
            ],
            false,
        ),
        (Target::Metal, _) => (
            &[
                ("root", "constantBuffer", 2),
                ("layer_target", "shaderResource", 3),
                ("layer_alpha_table", "constantBuffer", 6),
                ("layer_transform_table", "constantBuffer", 11),
                ("atlas_sampler", "samplerState", 0),
            ],
            false,
        ),
    };

    for (name, kind, index) in expected_bindings {
        let binding = match target {
            Target::Metal => find_metal_binding(&json, name),
            _ => find_parameter(&json, name).and_then(|parameter| parameter.get("binding")),
        }
        .unwrap_or_else(|| {
            panic!(
                "ui_core: shader reflection 缺少绑定参数 {name}（{module}/{target:?}）：{}",
                path.display()
            )
        });
        let actual_kind = binding.get("kind").and_then(Json::as_str).unwrap_or("");
        let actual_index = binding.get("index").and_then(Json::as_num).unwrap_or(-1.0) as i64;
        if actual_kind != *kind || actual_index != i64::from(*index) {
            panic!(
                "ui_core: shader 绑定不符（{module}/{target:?}）：{name} = {actual_kind} {actual_index}，期望 {kind} {index}（{}）",
                path.display()
            );
        }
        if combined
            && matches!(
                *name,
                "glyph_atlas" | "image_atlas" | "color_glyph_atlas" | "layer_target"
            )
        {
            let is_combined = find_parameter(&json, name)
                .and_then(|parameter| parameter.get("type"))
                .and_then(|variant| variant.get("combined"))
                .and_then(|value| match value {
                    Json::Bool(flag) => Some(*flag),
                    _ => None,
                })
                .unwrap_or(false);
            if !is_combined {
                panic!(
                    "ui_core: shader 组合采样器不符（{module}/{target:?}）：{name} 不是 combined（{}）",
                    path.display()
                );
            }
        }
    }
    if matches!(target, Target::Spirv) {
        for name in ["glyph_atlas", "image_atlas", "color_glyph_atlas"] {
            if module == "quad" && find_parameter(&json, name).is_none() {
                panic!("ui_core: SPIR-V quad 缺少 {name}（{}）", path.display());
            }
        }
        if find_parameter(&json, "atlas_sampler").is_some() {
            panic!(
                "ui_core: SPIR-V 不应存在独立 atlas_sampler 绑定（{}）",
                path.display()
            );
        }
    }
}

fn expected_slangc_sha256() -> &'static str {
    if cfg!(all(windows, target_arch = "x86_64")) {
        "D77FB39A8CB8E6B05B63DB17C3E379F8CBDA350E72F7E339FD172CE24C99BB4F"
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        "D1D9106B03B932A0F675D2BCF21A241697CAF67D0737CFA687D1DE2064AB5EC2"
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        "e7361a14a240653f2432387ba42e1403a498f17c7cda3edd702adb365432b57a"
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        "29867A73827179F98070441C1938B1E618CFAC0FFAD2E7D0F1EFC3F238903444"
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        "9ccb3a17511a451ca790ccce365fbc4a661d6342491c9b7596767c5d169c2387"
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        "6CDAA01B9FA07E8409C0FA710DA786F506E337AFA868E4170277EA5A02971034"
    } else {
        panic!(
            "ui_core: 未 pin 当前宿主平台的 slangc sha256（{} {}）；请在 tools/shader-toolchain.toml 与 build.rs 补齐",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
    }
}

fn sha256_file(path: &Path) -> String {
    let bytes = fs::read(path)
        .unwrap_or_else(|err| panic!("无法读取 {} 计算 sha256：{err}", path.display()));
    let mut state: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut message = bytes;
    let bit_len = (message.len() as u64) * 8;
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.as_chunks::<64>().0 {
        let mut words = [0u32; 64];
        for (index, slot) in words.iter_mut().take(16).enumerate() {
            let base = index * 4;
            *slot = u32::from_be_bytes([
                chunk[base],
                chunk[base + 1],
                chunk[base + 2],
                chunk[base + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = words[index - 15].rotate_right(7)
                ^ words[index - 15].rotate_right(18)
                ^ (words[index - 15] >> 3);
            let s1 = words[index - 2].rotate_right(17)
                ^ words[index - 2].rotate_right(19)
                ^ (words[index - 2] >> 10);
            words[index] = words[index - 16]
                .wrapping_add(s0)
                .wrapping_add(words[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[index])
                .wrapping_add(words[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
        state[4] = state[4].wrapping_add(e);
        state[5] = state[5].wrapping_add(f);
        state[6] = state[6].wrapping_add(g);
        state[7] = state[7].wrapping_add(h);
    }
    state.iter().map(|word| format!("{word:08X}")).collect()
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn require_tool(tool: &str, hint: &str) {
    if Command::new(tool).arg("--version").output().is_err() {
        panic!("ui_core: 找不到 {tool}。{hint}；或设 ui_core_SKIP_SHADERS=1 只做类型检查。");
    }
}

fn assert_entry_tables() {
    assert_eq!(D3D12_ENTRIES.len(), 22, "D3D12 entry 表必须 22 项");
    assert_eq!(VULKAN_ENTRIES.len(), 22, "Vulkan entry 表必须 22 项");
    let mut d3d_names: Vec<&str> = D3D12_ENTRIES.iter().map(|entry| entry.2).collect();
    let mut vulkan_names: Vec<&str> = VULKAN_ENTRIES.iter().map(|entry| entry.1).collect();
    let mut metal_names: Vec<&str> = QUAD_METAL_ENTRIES.to_vec();
    metal_names.extend([
        "vs_ui",
        "vs_textured",
        "ps_ui",
        "ps_textured_image",
        "ps_textured_glyph",
    ]);
    metal_names.extend(["vs_layer", "ps_layer"]);
    d3d_names.sort_unstable();
    d3d_names.dedup();
    vulkan_names.sort_unstable();
    vulkan_names.dedup();
    metal_names.sort_unstable();
    metal_names.dedup();
    assert_eq!(d3d_names.len(), 22, "D3D12 entry 名必须唯一");
    assert_eq!(vulkan_names.len(), 22, "Vulkan entry 名必须唯一");
    assert_eq!(metal_names.len(), 22, "Metal entry 名必须唯一");
    assert_eq!(
        d3d_names, vulkan_names,
        "D3D12 与 Vulkan entry 集合必须一致"
    );
    assert_eq!(d3d_names, metal_names, "D3D12 与 Metal entry 集合必须一致");
    let mut d3d_artifacts: Vec<&str> = D3D12_ENTRIES.iter().map(|entry| entry.3).collect();
    d3d_artifacts.sort_unstable();
    d3d_artifacts.dedup();
    assert_eq!(d3d_artifacts.len(), 22, "D3D12 产物名必须唯一");
    let mut vulkan_artifacts: Vec<&str> = VULKAN_ENTRIES.iter().map(|entry| entry.4).collect();
    vulkan_artifacts.sort_unstable();
    vulkan_artifacts.dedup();
    assert_eq!(vulkan_artifacts.len(), 22, "Vulkan 产物名必须唯一");
    for (module, entry, _stage, is_vertex, _artifact) in VULKAN_ENTRIES {
        assert_eq!(
            entry.starts_with("vs_"),
            is_vertex,
            "Vulkan 表 stage 标记与 entry 前缀不一致：{module}.{entry}"
        );
    }
    assert_eq!(QUAD_METAL_ENTRIES.len(), 15, "Metal quad 函数必须 15 个");
}

const SPIRV_BINDINGS: [&[(&str, u32, u32)]; 3] = [
    &[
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
    &[
        ("clips", 0, 1),
        ("glyph_atlas", 0, 4),
        ("image_atlas", 0, 5),
        ("effect_alpha", 0, 8),
    ],
    &[
        ("layer_target", 0, 7),
        ("layer_alpha_table", 1, 9),
        ("layer_transform_table", 1, 10),
    ],
];

fn parse_spirv_bindings(path: &Path) -> (Vec<(u32, String)>, Vec<(u32, u32)>, Vec<(u32, u32)>) {
    let bytes = fs::read(path).unwrap_or_else(|err| panic!("无法读取 {}：{err}", path.display()));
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

fn validate_spirv_module_bindings(module: &str, paths: &[PathBuf]) {
    let expected = match module {
        "quad" => SPIRV_BINDINGS[0],
        "geometry" => SPIRV_BINDINGS[1],
        _ => SPIRV_BINDINGS[2],
    };
    let mut actual: Vec<(String, u32, u32)> = Vec::new();
    for path in paths {
        let (names, sets, bindings) = parse_spirv_bindings(path);
        if names.iter().any(|(_, text)| text == "atlas_sampler") {
            panic!("ui_core: SPIR-V 不应存在独立 atlas_sampler（module={module}）");
        }
        for (id, name) in &names {
            let Some((_, set)) = sets.iter().find(|(target, _)| target == id) else {
                continue;
            };
            let Some((_, binding)) = bindings.iter().find(|(target, _)| target == id) else {
                continue;
            };
            if !actual.iter().any(|(known, _, _)| known == name) {
                actual.push((name.clone(), *set, *binding));
            }
        }
    }
    for (name, expected_set, expected_binding) in expected {
        let Some((_, set, binding)) = actual.iter().find(|(known, _, _)| known == name) else {
            panic!("ui_core: SPIR-V 缺少资源 {name}（module={module}）");
        };
        if *set != *expected_set || *binding != *expected_binding {
            panic!(
                "ui_core: SPIR-V 绑定不符（module={module}）：{name} set={set} binding={binding}，期望 set={expected_set} binding={expected_binding}"
            );
        }
    }
}
