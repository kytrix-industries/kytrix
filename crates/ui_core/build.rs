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

const D3D12_ENTRIES: [(&str, &str, &str, &str); 13] = [
    ("quad", "vs_6_2", "vs_main", "quad.vs.dxil"),
    ("quad", "ps_6_2", "ps_main", "quad.ps.dxil"),
    ("quad", "vs_6_2", "vs_run", "quad_run.vs.dxil"),
    ("quad", "ps_6_2", "ps_run", "quad_run.ps.dxil"),
    ("quad", "vs_6_2", "vs_clear", "quad_clear.vs.dxil"),
    ("quad", "ps_6_2", "ps_clear", "quad_clear.ps.dxil"),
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

const QUAD_METAL_ENTRIES: [&str; 6] = [
    "vs_main", "ps_main", "vs_run", "ps_run", "vs_clear", "ps_clear",
];

const MANIFEST_RC: &str = "src/platform/windows/ui_core_manifest.rc";
const MANIFEST_XML: &str = "src/platform/windows/ui_core.manifest.xml";

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let shader_dir = manifest.join("src/render/shaders");
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("shaders");

    emit_rerun(&manifest, &shader_dir);
    embed_manifest(&manifest);
    let skipped = build(&shader_dir, &out_dir);
    emit_test_env(&out_dir, skipped);
}

fn emit_rerun(manifest: &Path, shader_dir: &Path) {
    for source in SHADER_SOURCES {
        println!(
            "cargo:rerun-if-changed={}",
            shader_dir.join(source).display()
        );
    }
    let workspace = manifest
        .parent()
        .and_then(Path::parent)
        .expect("ui_core 必须位于 workspace 的 crates/ 目录下");
    for pinned in [
        "tools/shader-toolchain.toml",
        "tools/install-shader-toolchain.ps1",
        "tools/install-shader-toolchain.sh",
    ] {
        let path = workspace.join(pinned);
        assert!(
            path.is_file(),
            "缺少 shader toolchain 固定文件 {}",
            path.display()
        );
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!(
        "cargo:rerun-if-changed={}",
        manifest.join("build.rs").display()
    );
    for variable in [
        "ui_core_SKIP_SHADERS",
        "KYTRIX_SLANGC",
        "KYTRIX_DXC",
        "KYTRIX_RC",
        "MACOSX_DEPLOYMENT_TARGET",
        "SDKROOT",
        "DEVELOPER_DIR",
        "WindowsSdkDir",
        "ProgramFiles(x86)",
        "PATH",
    ] {
        println!("cargo:rerun-if-env-changed={variable}");
    }
}

fn build(shader_dir: &Path, out_dir: &Path) -> bool {
    if out_dir.exists() {
        fs::remove_dir_all(out_dir)
            .unwrap_or_else(|err| panic!("无法清理旧产物 {}：{err}", out_dir.display()));
    }
    fs::create_dir_all(out_dir)
        .unwrap_or_else(|err| panic!("无法创建 {}：{err}", out_dir.display()));

    let target = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if skip_requested() || target != env::consts::OS {
        placeholders(out_dir, &target);
        return true;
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
            return true;
        }
    }
    false
}

fn emit_test_env(out_dir: &Path, skipped: bool) {
    println!(
        "cargo:rustc-env=UI_CORE_SHADER_OUT_DIR={}",
        out_dir.display()
    );
    println!(
        "cargo:rustc-env=UI_CORE_SHADER_SKIPPED={}",
        if skipped { "1" } else { "0" }
    );
    println!(
        "cargo:rustc-env=UI_CORE_SHADER_TARGET={}",
        env::var("CARGO_CFG_TARGET_OS").unwrap_or_default()
    );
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
            "ui_core: KYTRIX_SLANGC 指向的文件不存在：{}",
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
        "ui_core: 找不到 slangc {SLANG_VERSION}。\n  已尝试：KYTRIX_SLANGC、{}、PATH\n  安装：`pwsh tools/install-shader-toolchain.ps1` / `bash tools/install-shader-toolchain.sh`\n  仅为跨 target 类型检查时可设 ui_core_SKIP_SHADERS=1（产物为占位符，不可运行）。",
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
            "ui_core: `slangc -version` 退出码非 0（{:?}）：{}",
            output.status.code(),
            slangc.display()
        );
    }
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if text.trim() != SLANG_VERSION {
        panic!(
            "ui_core: slangc 版本不符（要求精确 {SLANG_VERSION}）：{} 输出 {}",
            slangc.display(),
            text.trim()
        );
    }
    let expected = expected_slangc_sha256().to_lowercase();
    let actual = sha256_file(slangc).to_lowercase();
    if actual != expected {
        panic!(
            "ui_core: slangc 二进制 sha256 不符（pin {SLANG_VERSION}）：{}\n  期望: {expected}\n  实际: {actual}",
            slangc.display()
        );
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
            "ui_core: 未 pin 当前宿主平台的 slangc sha256（{} {}）",
            std::env::consts::OS,
            std::env::consts::ARCH
        );
    }
}

fn sha256_file(path: &Path) -> String {
    if cfg!(windows) {
        let output = Command::new("certutil")
            .args(["-hashfile"])
            .arg(path)
            .arg("SHA256")
            .output()
            .unwrap_or_else(|err| panic!("ui_core: 无法运行 certutil 计算 sha256：{err}"));
        let text = String::from_utf8_lossy(&output.stdout);
        return text
            .lines()
            .map(|line| {
                line.chars()
                    .filter(char::is_ascii_hexdigit)
                    .collect::<String>()
            })
            .find(|hash| hash.len() == 64)
            .map(|hash| hash.to_lowercase())
            .unwrap_or_else(|| panic!("ui_core: certutil 未输出 sha256：{}", path.display()));
    }
    let (tool, args): (&str, &[&str]) =
        if Command::new("sha256sum").arg("--version").output().is_ok() {
            ("sha256sum", &[])
        } else {
            ("shasum", &["-a", "256"])
        };
    let output = Command::new(tool)
        .args(args)
        .arg(path)
        .output()
        .unwrap_or_else(|err| panic!("ui_core: 无法运行 {tool} 计算 sha256：{err}"));
    let text = String::from_utf8_lossy(&output.stdout);
    text.split_whitespace()
        .find(|word| word.len() == 64 && word.chars().all(|ch| ch.is_ascii_hexdigit()))
        .map(str::to_lowercase)
        .unwrap_or_else(|| panic!("ui_core: {tool} 未输出 sha256：{}", path.display()))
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
        if reflection_entry(entry) {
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
        if reflection_entry(entry) {
            validate_basic_layout(&reflect_dir.join(format!("{module}.json")), module);
        }
    }
}

fn build_linux(shader_dir: &Path, out_dir: &Path, slangc: &Path) {
    let reflect_dir = out_dir.join("reflect");
    fs::create_dir_all(&reflect_dir)
        .unwrap_or_else(|err| panic!("无法创建 {}：{err}", reflect_dir.display()));
    for (module, entry, is_vertex, artifact) in VULKAN_ENTRIES {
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
        if reflection_entry(entry) {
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
        if reflection_entry(entry) {
            validate_basic_layout(&reflect_dir.join(format!("{module}.json")), module);
        }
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
    for (module, entries) in metal_modules() {
        let metal = out_dir.join(format!("{module}.metal"));
        let air = out_dir.join(format!("{module}.air"));
        let output = out_dir.join(format!("{module}.metallib"));
        let mut command = Command::new(slangc);
        command
            .args(["-DKYTRIX_METAL", "-target", "metal", "-I"])
            .arg(shader_dir);
        for entry in entries {
            command.arg("-entry").arg(entry);
        }
        command
            .args(["-reflection-json"])
            .arg(reflect_dir.join(format!("{module}.json")))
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
        validate_basic_layout(&reflect_dir.join(format!("{module}.json")), module);
    }
}

fn metal_modules() -> [(&'static str, &'static [&'static str]); 3] {
    [
        ("quad", &QUAD_METAL_ENTRIES),
        (
            "geometry",
            &[
                "vs_ui",
                "vs_textured",
                "ps_ui",
                "ps_textured_image",
                "ps_textured_glyph",
            ],
        ),
        ("layer", &["vs_layer", "ps_layer"]),
    ]
}

fn reflection_entry(entry: &str) -> bool {
    entry == "vs_main" || entry == "vs_layer" || entry == "vs_ui"
}

fn validate_basic_layout(path: &Path, module: &str) {
    let text =
        fs::read_to_string(path).unwrap_or_else(|err| panic!("无法读取 {}：{err}", path.display()));
    let expected: &[(&str, u32)] = match module {
        "quad" => &[
            ("GpuPrimitive", 144),
            ("ClipEntry", 48),
            ("GpuGlyphRun", 48),
            ("GpuGlyphQuad", 20),
            ("RootUniform", 112),
            ("FrameUniform", 32),
            ("GeometryDrawUniform", 80),
        ],
        "geometry" => &[
            ("RootUniform", 112),
            ("FrameUniform", 32),
            ("GeometryDrawUniform", 80),
            ("ClipEntry", 48),
        ],
        _ => &[
            ("LayerPush", 128),
            ("FrameUniform", 32),
            ("LayerUniform", 96),
        ],
    };
    for (name, size) in expected {
        assert!(
            text.contains(&format!("\"name\": \"{name}\"")),
            "ui_core: reflection 缺少结构体 {name}（{module}）：{}",
            path.display()
        );
        assert!(
            text.contains(&format!("\"value\": {size}")),
            "ui_core: reflection 布局不符（{module}）：{name} 期望 {size} B"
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
    if let Some(dir) = sdk_tool_dir("dxc.exe")
        && dir.join("dxcompiler.dll").is_file()
    {
        return dir;
    }
    panic!(
        "ui_core: 找不到 dxcompiler.dll（Slang 的 DXIL 后端需要系统 DXC）。\n  \
         已尝试：%WindowsSdkDir%\\bin\\10.0.*\\<arch>\\、\
         %ProgramFiles(x86)%\\Windows Kits\\10\\bin\\10.0.*\\<arch>\\\n  \
         安装 Windows SDK 10.0.26100+，或设 KYTRIX_DXC=<dxc.exe 或 SDK x64 目录>。"
    );
}

fn find_rc() -> Option<PathBuf> {
    if let Some(raw) = env::var_os("KYTRIX_RC") {
        let path = PathBuf::from(raw);
        if path.is_file() {
            return Some(path);
        }
        panic!("ui_core: KYTRIX_RC 指向的文件不存在：{}", path.display());
    }
    if let Some(dir) = sdk_tool_dir("rc.exe") {
        return Some(dir.join("rc.exe"));
    }
    let on_path = PathBuf::from("rc.exe");
    Command::new(&on_path)
        .arg("/?")
        .output()
        .is_ok()
        .then_some(on_path)
}

fn sdk_tool_dir(tool: &str) -> Option<PathBuf> {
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
    roots.into_iter().find_map(|root| {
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
            .find(|candidate| candidate.join(tool).is_file())
    })
}

fn embed_manifest(project: &Path) {
    if env::var("CARGO_CFG_TARGET_OS").unwrap_or_default() != "windows" {
        return;
    }
    if env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default() != "msvc" {
        panic!(
            "ui_core: 进程清单只支持 MSVC 目标（需要 rc.exe）。\n  \
             当前 CARGO_CFG_TARGET_ENV 不是 msvc；请改用 *-pc-windows-msvc 目标。"
        );
    }
    let rc_file = project.join(MANIFEST_RC);
    println!("cargo:rerun-if-changed={}", rc_file.display());
    println!(
        "cargo:rerun-if-changed={}",
        project.join(MANIFEST_XML).display()
    );
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let artifact = out_dir.join("ui_core_manifest.lib");
    let rc_tool = find_rc().unwrap_or_else(|| {
        panic!(
            "ui_core: 找不到 rc.exe（把进程清单编进 exe）。\n  \
             已尝试：%WindowsSdkDir%\\bin\\10.0.*\\<arch>\\rc.exe、\
             %ProgramFiles(x86)%\\Windows Kits\\10\\bin\\10.0.*\\<arch>\\rc.exe、PATH\n  \
             安装 Windows SDK 10.0.26100+，或设置 KYTRIX_RC=<rc.exe 的绝对路径>。"
        )
    });
    report(
        Command::new(&rc_tool)
            .args(["/nologo", "/fo"])
            .arg(&artifact)
            .arg("/I")
            .arg(project.join("src/platform/windows"))
            .arg(&rc_file)
            .current_dir(project)
            .output(),
        "rc.exe（进程清单）",
    );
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

fn require_tool(tool: &str, hint: &str) {
    if Command::new(tool).arg("--version").output().is_err() {
        panic!("ui_core: 找不到 {tool}。{hint}；或设 ui_core_SKIP_SHADERS=1 只做类型检查。");
    }
}

fn placeholders(out_dir: &Path, target: &str) {
    println!(
        "cargo:warning=ui_core: 跳过 shader 编译（ui_core_SKIP_SHADERS 或 host≠target），产物为占位符"
    );
    let names: Vec<&str> = match target {
        "windows" => D3D12_ENTRIES.iter().map(|entry| entry.3).collect(),
        "linux" => VULKAN_ENTRIES.iter().map(|entry| entry.3).collect(),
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
