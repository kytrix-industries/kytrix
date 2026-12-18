use std::{fs, path::Path};

use tempfile::TempDir;

use crate::audit::{self, AuditError};

fn write_file(root: &Path, rel: &str, content: &str) {
    let path = root.join(rel);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent dirs");
    }
    fs::write(path, content).expect("write fixture file");
}

fn minimal_clean_workspace() -> TempDir {
    let dir = TempDir::new().expect("create tempdir");
    write_file(
        dir.path(),
        "Cargo.toml",
        "[workspace]\nmembers = [\"crates/ui\", \"crates/widget\"]\n[workspace.dependencies]\nwgpu = { version = \"1.0\", features = [\"vulkan\"] }\n",
    );
    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(dir.path(), "crates/ui/src/lib.rs", "pub fn ok() {}\n");
    write_file(
        dir.path(),
        "crates/widget/Cargo.toml",
        "[package]\nname = \"widget\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(dir.path(), "crates/widget/src/lib.rs", "pub fn ok() {}\n");
    dir
}

#[test]
fn clean_workspace_passes_all_thirteen_checks() {
    let dir = minimal_clean_workspace();
    audit::run(dir.path()).expect("clean workspace passes audit");
}

#[test]
fn upper_tokens_and_vertical_scroll_checks_enforce_rules_and_skip_cfg_test() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/widget/src/lib.rs",
        concat!(
            "pub fn clean() {\n",
            "    let _ = panel.enable_scroll(ScrollAxes::Horizontal);\n",
            "}\n",
            "#[cfg(test)]\n",
            "mod widget_tests;\n",
            "#[cfg(test)]\n",
            "fn test_only_helper() {\n",
            "    let _ = Color::hex(0x112233);\n",
            "    let _ = (venues_popover, venues_trigger, PredictionEventDialog);\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/widget/src/widget_tests.rs",
        "#[test]\nfn ok() {}\n",
    );
    write_file(
        dir.path(),
        "crates/widget/tests/integration.rs",
        "#[test]\nfn ok() { let _ = (Color::hex(0x112233), venues_popover, venues_trigger, PredictionEventDialog); }\n",
    );
    audit::run(dir.path()).expect("cfg(test) and Horizontal scroll should pass");

    write_file(
        dir.path(),
        "crates/widgets/demo/Cargo.toml",
        "[package]\nname = \"widget_demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    );
    write_file(
        dir.path(),
        "crates/widgets/demo/src/lib.rs",
        concat!(
            "pub fn bad_ui() {\n",
            "    let _ = Color::hex(0xffffff);\n",
            "    style.font_size = 12.0;\n",
            "    let _ = GlassOverlay::new();\n",
            "    let _ = UiDensity::Compact;\n",
            "    let _ = venues_popover;\n",
            "    let _ = venues_trigger;\n",
            "    let _ = PredictionEventDialog;\n",
            "    area.enable_scroll(ScrollAxes::Vertical);\n",
            "    area.enable_scroll(ScrollAxes::Both);\n",
            "}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/widgets/demo/src/hover_card_bad.rs",
        "pub fn unused() {}\n",
    );
    let err = audit::run(dir.path()).expect_err("upper tokens and vertical scroll must fail");
    assert!(matches!(err, AuditError::Violations { violations: 10 }));
}

#[test]
fn zero_comments_check_catches_rs_and_metal_comments_but_allows_strings_and_submodules() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        "pub fn urls() -> &'static str { \"https://example.com/*not_a_comment*/\" }\npub fn raw() -> &'static str { r#\"// raw literal\"# }\n",
    );
    write_file(
        dir.path(),
        "crates/ai/llama_sys/llama.cpp/ignored.rs",
        "// submodule comment is ignored\n",
    );
    write_file(
        dir.path(),
        "crates/ui/assets/phosphor-icons/ignored.rs",
        "/* submodule block comment ignored */\n",
    );
    audit::run(dir.path()).expect("strings and excluded submodules pass");

    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        "// line comment\npub fn x() {} /* nested /* block */ comment */\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/shaders/quad.metal",
        "// metal comment\nvertex void v() {}\n",
    );
    let err = audit::run(dir.path()).expect_err("comments must fail");
    assert!(matches!(err, AuditError::Violations { violations: 3 }));
}

#[test]
fn workspace_no_test_features_rejects_banned_features_and_self_dev_deps() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/widget/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"widget\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "\n",
            "[dev-dependencies]\n",
            "tokio = {\n",
            "    workspace = true,\n",
            "    features = [\n",
            "        \"rt\"\n",
            "    ]\n",
            "}\n",
        ),
    );
    audit::run(dir.path()).expect("normal multiline dev-dep with features passes");

    write_file(
        dir.path(),
        "crates/widget/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"widget\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "\n",
            "[features]\n",
            "test-support = []\n",
            "test_utils = []\n",
            "\n",
            "[features.testing]\n",
            "\n",
            "[dev-dependencies]\n",
            "widget = { path = \".\", features = [\"extra\"] }\n",
            "multiline_self = {\n",
            "    path = \".\",\n",
            "    features = [\n",
            "        \"extra\"\n",
            "    ]\n",
            "}\n",
            "\n",
            "[target.'cfg(windows)'.dev-dependencies]\n",
            "helper = { path = \"../helper\", features = [\"test-utils\"] }\n",
            "\n",
            "[target.'cfg(target_os = \"macos\")'.dev-dependencies.helper]\n",
            "path = \"../helper\"\n",
            "features = [\"testing\"]\n",
            "\n",
            "[target.'cfg(unix)'.dev-dependencies]\n",
            "widget = {\n",
            "    path = \".\",\n",
            "    features = [\"extra\"]\n",
            "}\n",
        ),
    );
    let err = audit::run(dir.path()).expect_err("banned test features must fail");
    assert!(matches!(err, AuditError::Violations { violations: 8 }));
}

#[test]
fn no_prod_verify_fns_forbids_pub_fn_verify_but_allows_pub_crate_and_cfg_test() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        concat!(
            "pub(crate) fn verify_internal_tier() {}\n",
            "fn verify_private() {}\n",
            "#[cfg(test)]\n",
            "pub fn verify_under_cfg_test() {}\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/src/ui_tests.rs",
        "pub fn verify_in_test_file() {}\n",
    );
    audit::run(dir.path()).expect("pub(crate), private, cfg(test), and *_tests.rs pass");

    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        "pub(crate) fn verify_ok() {}\npub fn verify_leaked_public_fn() {}\n",
    );
    let err = audit::run(dir.path()).expect_err("pub fn verify_* in prod must fail");
    assert!(matches!(err, AuditError::Violations { violations: 1 }));
}

#[test]
fn src_test_module_hygiene_enforces_out_of_line_star_tests_modules_and_allows_test_seams() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        concat!(
            "#[cfg(test)]\n",
            "pub(crate) fn test_seam_constructor() {}\n",
            "#[cfg(test)]\n",
            "mod ui_tests;\n",
            "#[cfg(all(test, target_os = \"macos\"))]\n",
            "mod macos_tests;\n",
            "#[cfg(all(test, target_os = \"macos\"))]\n",
            "pub(crate) mod macos_extra_tests;\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/src/ui_tests.rs",
        "#[test]\nfn works() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/src/macos_tests.rs",
        "#[test]\nfn mac_works() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/src/macos_extra_tests.rs",
        "#[test]\nfn mac_extra_works() {}\n",
    );
    audit::run(dir.path()).expect("out-of-line *_tests and #[cfg(test)] seams pass");

    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        concat!(
            "#![cfg(test)]\n",
            "#[test]\n",
            "fn inline_test_fn() {}\n",
            "#[cfg(test)]\n",
            "mod inline_mod {}\n",
            "#[cfg(test)]\n",
            "mod wrong_name;\n",
            "#[cfg(all(test, target_os = \"macos\"))]\n",
            "mod bad_macos;\n",
        ),
    );
    let err = audit::run(dir.path()).expect_err("test module hygiene violations must fail");
    assert!(matches!(err, AuditError::Violations { violations: 5 }));
}

#[test]
fn ffi_shell_bounds_checks_allowlist_prefixes_and_150_non_empty_line_limit() {
    let dir = minimal_clean_workspace();
    let mut exact_150 = String::new();
    for i in 0..150 {
        exact_150.push_str(&format!("pub(crate) fn f{i}() {{}}\n\n"));
    }
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/windows/window_ffi.rs",
        &exact_150,
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/macos/window_ffi.rs",
        "pub(crate) fn ok() {}\n",
    );
    audit::run(dir.path()).expect("allowlisted <=150 non-empty lines pass");

    let mut over_limit = exact_150;
    over_limit.push_str("pub(crate) fn f150() {}\n");
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/windows/window_ffi.rs",
        &over_limit,
    );
    write_file(
        dir.path(),
        "crates/ui/src/platform/windows/window_ffi.rs",
        "pub(crate) fn bad_ui_platform() {}\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/d3d12_ffi.rs",
        "pub(crate) fn bad_render() {}\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/config/src/keyring_ffi.rs",
        "pub(crate) fn bad_config() {}\n",
    );
    write_file(
        dir.path(),
        "crates/foundation/transport/src/proxy/os_windows_ffi.rs",
        "pub(crate) fn bad_transport() {}\n",
    );
    write_file(
        dir.path(),
        "crates/widget/src/forbidden_ffi.rs",
        "pub(crate) fn bad_location() {}\n",
    );
    let err = audit::run(dir.path()).expect_err("over-limit and outside-allowlist ffi must fail");
    assert!(matches!(err, AuditError::Violations { violations: 6 }));
}

#[test]
fn single_integration_entry_enforces_one_regular_entry_with_harness_false_and_global_allocator_exemptions()
 {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"ui\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "\n",
            "[[test]]\n",
            "name = \"desktop_platform\"\n",
            "harness = false\n",
            "\n",
            "[[test]]\n",
            "name = \"custom_alias\"\n",
            "path = \"tests/custom_harness.rs\"\n",
            "harness = false\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/ui/tests/integration/main.rs",
        "#[test]\nfn regular() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/tests/desktop_platform.rs",
        "fn main() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/tests/custom_harness.rs",
        "fn main() {}\n",
    );
    write_file(
        dir.path(),
        "crates/ui/tests/zero_alloc.rs",
        "#[global_allocator]\nstatic A: () = ();\n#[test]\nfn alloc() {}\n",
    );
    audit::run(dir.path()).expect("1 regular + harness=false + global_allocator must pass");

    write_file(
        dir.path(),
        "crates/ui/tests/extra_entry.rs",
        "#[test]\nfn extra() {}\n",
    );
    let err = audit::run(dir.path()).expect_err("2 regular integration entries must fail");
    assert!(matches!(err, AuditError::Violations { violations: 1 }));
}

#[test]
fn ui_and_platform_no_features_svg_assets_win32_and_macos_invariants_reject_forbidden_items() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = []\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/Cargo.toml",
        "[package]\nname = \"platform_desktop_window\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\ndefault = []\n[dependencies]\nwgpu = \"1.0\"\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/Cargo.toml",
        "[package]\nname = \"platform_desktop_render\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features.metal]\n[target.'cfg(target_os = \"macos\")'.dependencies]\npollster = \"1.0\"\n",
    );
    write_file(
        dir.path(),
        "crates/platform/keyring/Cargo.toml",
        "[package]\nname = \"platform_keyring\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[features]\nextra = []\n",
    );
    write_file(
        dir.path(),
        "crates/ui/src/lib.rs",
        "pub const BAD: &str = \"bad/path.svg\";\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/windows/window.rs",
        "pub fn win() { let _ = (WS_EX_NOREDIRECTIONBITMAP, DwmFlush); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/windows/dcomp.rs",
        "pub fn dc() { let _ = (WS_EX_NOREDIRECTIONBITMAP, IDCompositionRectangleClip, SetClip); }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/src/macos/renderer.rs",
        "pub fn mac() { let _ = presentAtTime; }\n",
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_window/src/macos/window.rs",
        "pub fn mac_win() { let _ = CVDisplayLink; }\n",
    );
    let err = audit::run(dir.path()).expect_err("ui/platform/svg invariants must fail");
    assert!(matches!(err, AuditError::Violations { violations: 14 }));
}

#[test]
fn os_sdk_boundary_forbids_os_sdks_outside_platform_and_llama_sys() {
    let dir = minimal_clean_workspace();
    write_file(
        dir.path(),
        "crates/platform/desktop_window/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"platform_desktop_window\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "[target.'cfg(windows)'.dependencies]\n",
            "windows = \"0.62\"\n",
            "accesskit_windows = \"0.35\"\n",
            "[target.'cfg(target_os = \"macos\")'.dependencies]\n",
            "objc2-app-kit = \"0.3\"\n",
            "accesskit_macos = \"0.27\"\n",
            "[target.'cfg(target_os = \"linux\")'.dependencies]\n",
            "accesskit_unix = \"0.24\"\n",
            "calloop = \"0.14\"\n",
            "calloop-wayland-source = \"0.4\"\n",
            "libc = \"0.2\"\n",
            "wayland-client = \"0.31\"\n",
            "wayland-protocols = \"0.32\"\n",
            "xkbcommon = \"0.9\"\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/platform/desktop_render/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"platform_desktop_render\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "[target.'cfg(target_os = \"macos\")'.dependencies]\n",
            "block2 = \"0.6\"\n",
            "[target.'cfg(target_os = \"linux\")'.dependencies]\n",
            "pollster = \"1.0\"\n",
            "raw-window-handle = \"0.6\"\n",
            "wgpu = \"31.0\"\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/platform/keyring/Cargo.toml",
        "[package]\nname = \"platform_keyring\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nkeyring = \"4.2\"\n",
    );
    write_file(
        dir.path(),
        "crates/ai/llama_sys/Cargo.toml",
        "[package]\nname = \"llama_sys\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nlibc = \"0.2\"\n",
    );
    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        "[package]\nname = \"ui\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\naccesskit = \"0.25\"\nplatform_desktop_window = { workspace = true }\n",
    );
    audit::run(dir.path()).expect("platform crates and llama_sys are exempt");

    write_file(
        dir.path(),
        "crates/ui/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"ui\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "[dependencies]\n",
            "windows = \"0.62\"\n",
            "alias_cf = { package = \"core-foundation\", version = \"0.10\" }\n",
            "multiline_objc = {\n",
            "    package = \"objc2-foundation\",\n",
            "    version = \"0.3\",\n",
            "}\n",
            "[dev-dependencies]\n",
            "dispatch2 = \"0.3\"\n",
            "[build-dependencies]\n",
            "libc = \"0.2\"\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/foundation/transport/Cargo.toml",
        concat!(
            "[package]\n",
            "name = \"transport\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n",
            "[target.'cfg(target_os = \"macos\")'.dependencies]\n",
            "core-foundation-sys = \"0.8\"\n",
            "[target.'cfg(windows)'.dev-dependencies.win_alias]\n",
            "package = \"windows\"\n",
            "[dependencies.keyring]\n",
            "workspace = true\n",
        ),
    );
    write_file(
        dir.path(),
        "crates/widget/Cargo.toml",
        "[package]\nname = \"widget\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nwgpu = \"1.0\"\nraw-window-handle = \"0.6\"\npollster = \"1.0\"\n",
    );
    write_file(
        dir.path(),
        "xtask/Cargo.toml",
        "[package]\nname = \"xtask\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[dependencies]\nobjc2 = \"0.6\"\n",
    );
    let err = audit::run(dir.path()).expect_err("upper crates and xtask must reject OS SDK deps");
    assert!(matches!(err, AuditError::Violations { violations: 12 }));
}
