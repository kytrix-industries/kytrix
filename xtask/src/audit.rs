use std::{
    fs, io,
    path::{Path, PathBuf},
};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum AuditError {
    #[error("io error on {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("audit failed with {violations} violation(s)")]
    Violations { violations: usize },
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Violation {
    check: &'static str,
    path: PathBuf,
    line: usize,
    col: usize,
    detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommentKind {
    Line,
    Block,
}

#[derive(Clone, Debug)]
struct CommentSpan {
    line: usize,
    col: usize,
    kind: CommentKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TokenKind {
    Ident(String),
    StringLit(String),
    NumberLit(String),
    OtherLit,
    ColonColon,
    Dot,
    Eq,
    FatArrow,
    Amp,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Pound,
    Semi,
    Bang,
    Comma,
    OtherPunct,
}

#[derive(Clone, Debug)]
struct Token {
    kind: TokenKind,
    line: usize,
    col: usize,
}

struct LexedFile {
    comments: Vec<CommentSpan>,
    tokens: Vec<Token>,
}

#[derive(Clone, Copy)]
enum PatternAtom {
    Ident(&'static str),
    NumberLit(&'static str),
    ColonColon,
    Dot,
    Eq,
    Amp,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Semi,
}

struct BannedPattern {
    label: &'static str,
    atoms: &'static [PatternAtom],
}

const BANNED_UPPER_PATTERNS: &[BannedPattern] = &[
    BannedPattern {
        label: "Color::hex(",
        atoms: &[
            PatternAtom::Ident("Color"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("hex"),
            PatternAtom::LParen,
        ],
    },
    BannedPattern {
        label: "Color::rgb8(",
        atoms: &[
            PatternAtom::Ident("Color"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("rgb8"),
            PatternAtom::LParen,
        ],
    },
    BannedPattern {
        label: "Color::rgba8(",
        atoms: &[
            PatternAtom::Ident("Color"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("rgba8"),
            PatternAtom::LParen,
        ],
    },
    BannedPattern {
        label: "Color::srgb(",
        atoms: &[
            PatternAtom::Ident("Color"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("srgb"),
            PatternAtom::LParen,
        ],
    },
    BannedPattern {
        label: "Color::from_linear(",
        atoms: &[
            PatternAtom::Ident("Color"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("from_linear"),
            PatternAtom::LParen,
        ],
    },
    BannedPattern {
        label: ".font_size =",
        atoms: &[
            PatternAtom::Dot,
            PatternAtom::Ident("font_size"),
            PatternAtom::Eq,
        ],
    },
    BannedPattern {
        label: ".with_size(",
        atoms: &[
            PatternAtom::Dot,
            PatternAtom::Ident("with_size"),
            PatternAtom::LParen,
        ],
    },
    BannedPattern {
        label: ".font_family =",
        atoms: &[
            PatternAtom::Dot,
            PatternAtom::Ident("font_family"),
            PatternAtom::Eq,
        ],
    },
    BannedPattern {
        label: "TextStyle::default()",
        atoms: &[
            PatternAtom::Ident("TextStyle"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("default"),
            PatternAtom::LParen,
            PatternAtom::RParen,
        ],
    },
    BannedPattern {
        label: ".with_radius(px(",
        atoms: &[
            PatternAtom::Dot,
            PatternAtom::Ident("with_radius"),
            PatternAtom::LParen,
            PatternAtom::Ident("px"),
            PatternAtom::LParen,
        ],
    },
    BannedPattern {
        label: "CornerRadii::all(px(",
        atoms: &[
            PatternAtom::Ident("CornerRadii"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("all"),
            PatternAtom::LParen,
            PatternAtom::Ident("px"),
            PatternAtom::LParen,
        ],
    },
    BannedPattern {
        label: "CornerRadii::new(px(",
        atoms: &[
            PatternAtom::Ident("CornerRadii"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("new"),
            PatternAtom::LParen,
            PatternAtom::Ident("px"),
            PatternAtom::LParen,
        ],
    },
    BannedPattern {
        label: "GlassOverlay",
        atoms: &[PatternAtom::Ident("GlassOverlay")],
    },
    BannedPattern {
        label: "open_popup",
        atoms: &[PatternAtom::Ident("open_popup")],
    },
    BannedPattern {
        label: "open_owned_popup",
        atoms: &[PatternAtom::Ident("open_owned_popup")],
    },
    BannedPattern {
        label: "set_popup_root",
        atoms: &[PatternAtom::Ident("set_popup_root")],
    },
    BannedPattern {
        label: "set_focus_trap",
        atoms: &[PatternAtom::Ident("set_focus_trap")],
    },
    BannedPattern {
        label: "set_z_index",
        atoms: &[PatternAtom::Ident("set_z_index")],
    },
    BannedPattern {
        label: ".z_index(",
        atoms: &[
            PatternAtom::Dot,
            PatternAtom::Ident("z_index"),
            PatternAtom::LParen,
        ],
    },
    BannedPattern {
        label: "mono_ts",
        atoms: &[PatternAtom::Ident("mono_ts")],
    },
    BannedPattern {
        label: "Density",
        atoms: &[PatternAtom::Ident("Density")],
    },
    BannedPattern {
        label: "UiDensity",
        atoms: &[PatternAtom::Ident("UiDensity")],
    },
    BannedPattern {
        label: "mount_dropdown_trigger",
        atoms: &[PatternAtom::Ident("mount_dropdown_trigger")],
    },
    BannedPattern {
        label: "mount_dropdown_list",
        atoms: &[PatternAtom::Ident("mount_dropdown_list")],
    },
    BannedPattern {
        label: "mount_secret_field",
        atoms: &[PatternAtom::Ident("mount_secret_field")],
    },
    BannedPattern {
        label: "mount_save_error_dialog",
        atoms: &[PatternAtom::Ident("mount_save_error_dialog")],
    },
    BannedPattern {
        label: "always_visible",
        atoms: &[PatternAtom::Ident("always_visible")],
    },
    BannedPattern {
        label: "always_show_scrollbar",
        atoms: &[PatternAtom::Ident("always_show_scrollbar")],
    },
    BannedPattern {
        label: "scrollbar_width",
        atoms: &[PatternAtom::Ident("scrollbar_width")],
    },
    BannedPattern {
        label: "venues_popover",
        atoms: &[PatternAtom::Ident("venues_popover")],
    },
    BannedPattern {
        label: "venues_trigger",
        atoms: &[PatternAtom::Ident("venues_trigger")],
    },
    BannedPattern {
        label: "PredictionEventDialog",
        atoms: &[PatternAtom::Ident("PredictionEventDialog")],
    },
    BannedPattern {
        label: "SelectTone",
        atoms: &[PatternAtom::Ident("SelectTone")],
    },
    BannedPattern {
        label: "ButtonTone::Secondary",
        atoms: &[
            PatternAtom::Ident("ButtonTone"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("Secondary"),
        ],
    },
    BannedPattern {
        label: "press_scale",
        atoms: &[PatternAtom::Ident("press_scale")],
    },
    BannedPattern {
        label: "control_subtle",
        atoms: &[PatternAtom::Ident("control_subtle")],
    },
    BannedPattern {
        label: "border_subtle",
        atoms: &[PatternAtom::Ident("border_subtle")],
    },
    BannedPattern {
        label: "border_default",
        atoms: &[PatternAtom::Ident("border_default")],
    },
    BannedPattern {
        label: "border_glass_rim_strong",
        atoms: &[PatternAtom::Ident("border_glass_rim_strong")],
    },
    BannedPattern {
        label: "success_border",
        atoms: &[PatternAtom::Ident("success_border")],
    },
    BannedPattern {
        label: "warning_border",
        atoms: &[PatternAtom::Ident("warning_border")],
    },
    BannedPattern {
        label: "danger_border",
        atoms: &[PatternAtom::Ident("danger_border")],
    },
    BannedPattern {
        label: "info_border",
        atoms: &[PatternAtom::Ident("info_border")],
    },
    BannedPattern {
        label: "market_up_border",
        atoms: &[PatternAtom::Ident("market_up_border")],
    },
    BannedPattern {
        label: "market_down_border",
        atoms: &[PatternAtom::Ident("market_down_border")],
    },
];

const RAW_VERTICAL_SCROLL_AXES: &[(&str, &[PatternAtom])] = &[
    (
        "ScrollAxes::Vertical",
        &[
            PatternAtom::Ident("ScrollAxes"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("Vertical"),
        ],
    ),
    (
        "ScrollAxes::Both",
        &[
            PatternAtom::Ident("ScrollAxes"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("Both"),
        ],
    ),
];

const ALLOWED_ICON_SVG_PREFIXES: &[&str] = &[
    "../../assets/phosphor-icons/assets/regular/",
    "../../assets/chart/",
    "../../assets/branding/",
];

const BANNED_TEST_FEATURES: &[&str] = &[
    "test-support",
    "testing",
    "test-utils",
    "test_support",
    "test_utils",
];

const FFI_SHELL_ALLOWLIST_PREFIXES: &[&str] = &["crates/platform/desktop_window/src/"];

const MAX_FFI_SHELL_NON_EMPTY_LINES: usize = 150;

const FORBIDDEN_OS_SDK_CRATES: &[&str] = &[
    "windows",
    "objc2",
    "core-foundation",
    "core-foundation-sys",
    "block2",
    "dispatch2",
    "wayland-client",
    "wayland-protocols",
    "calloop",
    "calloop-wayland-source",
    "xkbcommon",
    "accesskit_windows",
    "accesskit_macos",
    "accesskit_unix",
    "keyring",
    "wgpu",
    "raw-window-handle",
    "pollster",
    "libc",
];

pub fn run(root: &Path) -> Result<(), AuditError> {
    let mut violations = Vec::new();

    check_upper_production_crates(root, &mut violations)?;
    check_workspace_zero_comments_and_svgs(root, &mut violations)?;
    check_ui_and_platform_no_features(root, &mut violations)?;
    check_win32_dcomp_invariants(root, &mut violations)?;
    check_macos_metal_invariants(root, &mut violations)?;
    check_workspace_no_test_features(root, &mut violations)?;
    check_os_sdk_boundary(root, &mut violations)?;
    check_no_prod_verify_fns(root, &mut violations)?;
    check_src_test_module_hygiene(root, &mut violations)?;
    check_ffi_shell_bounds(root, &mut violations)?;
    check_single_integration_entry(root, &mut violations)?;
    check_font_pipeline_invariants(root, &mut violations)?;
    check_kytrix_protocol_alignment(root, &mut violations)?;

    violations.sort_by(|a, b| {
        a.check
            .cmp(b.check)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.col.cmp(&b.col))
            .then_with(|| a.detail.cmp(&b.detail))
    });

    if violations.is_empty() {
        println!("[PASS] audit: 0 violation(s) across all 15 zero-allowlist checks");
        return Ok(());
    }

    for v in &violations {
        let rel = v.path.strip_prefix(root).unwrap_or(&v.path);
        eprintln!(
            "[FAIL][{}] {}:{}:{}: {}",
            v.check,
            rel.display(),
            v.line,
            v.col,
            v.detail
        );
    }

    Err(AuditError::Violations {
        violations: violations.len(),
    })
}

fn check_upper_production_crates(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let mut src_roots = Vec::new();
    for fixed in [
        root.join("crates/widget/src"),
        root.join("crates/widget_registry/src"),
        root.join("crates/kytrix/src"),
    ] {
        if fixed.is_dir() {
            src_roots.push(fixed);
        }
    }

    let widgets_dir = root.join("crates/widgets");
    if widgets_dir.is_dir() {
        for entry in read_dir_sorted(&widgets_dir)? {
            if entry.is_dir() {
                check_hover_card_files(&entry, violations)?;
                let widget_src = entry.join("src");
                if widget_src.is_dir() {
                    src_roots.push(widget_src);
                }
            }
        }
    }

    let mut rs_files = Vec::new();
    for dir in src_roots {
        collect_rs_files(&dir, &skip_upper_dir, &mut rs_files)?;
    }
    rs_files.sort();

    for path in rs_files {
        let content = read_utf8(&path)?;
        let lexed = lex_rust(&content);
        let prod_tokens = strip_cfg_test_items(&lexed.tokens);
        scan_banned_tokens(&path, &prod_tokens, violations);
        scan_raw_vertical_scroll(&path, &prod_tokens, violations);
    }

    Ok(())
}

fn check_hover_card_files(dir: &Path, violations: &mut Vec<Violation>) -> Result<(), AuditError> {
    let mut files = Vec::new();
    collect_rs_files(dir, &skip_target_dir, &mut files)?;
    for path in files {
        let is_hover_card = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.contains("hover_card"));
        if is_hover_card {
            violations.push(Violation {
                check: "upper-tokens",
                path,
                line: 1,
                col: 1,
                detail: "banned `*hover_card*.rs` file in `crates/widgets/*`".to_owned(),
            });
        }
    }
    Ok(())
}

fn skip_upper_dir(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    matches!(name, "tests" | "benches" | "target")
}

fn skip_target_dir(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name == "target")
}

fn is_excluded_submodule(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let norm = rel.to_string_lossy().replace('\\', "/");
    norm == "crates/ai/llama_sys/llama.cpp"
        || norm.starts_with("crates/ai/llama_sys/llama.cpp/")
        || norm == "crates/ui/assets/phosphor-icons"
        || norm.starts_with("crates/ui/assets/phosphor-icons/")
}

fn check_workspace_zero_comments_and_svgs(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let mut rs_files = Vec::new();
    for top in [root.join("crates"), root.join("xtask")] {
        if top.is_dir() {
            collect_rs_files(
                &top,
                &|p| skip_target_dir(p) || is_excluded_submodule(root, p),
                &mut rs_files,
            )?;
        }
    }
    rs_files.sort();

    let icon_rs = root.join("crates/ui/src/kit/icon.rs");
    let brand_rs = root.join("crates/kytrix/src/brand.rs");

    for path in rs_files {
        let content = read_utf8(&path)?;
        let lexed = lex_rust(&content);

        for comment in &lexed.comments {
            let kind_str = match comment.kind {
                CommentKind::Line => "`//` line comment",
                CommentKind::Block => "`/* ... */` block comment",
            };
            violations.push(Violation {
                check: "zero-comments",
                path: path.clone(),
                line: comment.line,
                col: comment.col,
                detail: format!("forbidden {kind_str}"),
            });
        }

        if path == icon_rs {
            check_icon_rs_svgs(&path, &lexed.tokens, violations);
        } else if path == brand_rs {
            check_brand_rs_svgs(&path, &lexed.tokens, violations);
        } else {
            check_other_rs_svgs(&path, &lexed.tokens, violations);
        }
    }

    let metal_shaders_dir = root.join("crates/platform/desktop_render/src/macos/shaders");
    if metal_shaders_dir.is_dir() {
        let mut metal_files = Vec::new();
        collect_files_with_ext(
            &metal_shaders_dir,
            "metal",
            &skip_target_dir,
            &mut metal_files,
        )?;
        metal_files.sort();
        for path in metal_files {
            let content = read_utf8(&path)?;
            let lexed = lex_rust(&content);
            for comment in &lexed.comments {
                let kind_str = match comment.kind {
                    CommentKind::Line => "`//` line comment",
                    CommentKind::Block => "`/* ... */` block comment",
                };
                violations.push(Violation {
                    check: "zero-comments",
                    path: path.clone(),
                    line: comment.line,
                    col: comment.col,
                    detail: format!("forbidden {kind_str}"),
                });
            }
        }
    }

    Ok(())
}

fn check_win32_dcomp_invariants(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let win_window_dir = root.join("crates/platform/desktop_window/src/windows");
    let window_rs = win_window_dir.join("window.rs");
    if win_window_dir.is_dir() {
        let mut rs_files = Vec::new();
        collect_rs_files(&win_window_dir, &skip_target_dir, &mut rs_files)?;
        rs_files.sort();
        for path in rs_files {
            let content = read_utf8(&path)?;
            let lexed = lex_rust(&content);
            for tok in &lexed.tokens {
                if let TokenKind::Ident(id) = &tok.kind {
                    if id == "WS_EX_NOREDIRECTIONBITMAP" {
                        violations.push(Violation {
                            check: "win32-dcomp-invariants",
                            path: path.clone(),
                            line: tok.line,
                            col: tok.col,
                            detail: "forbidden `WS_EX_NOREDIRECTIONBITMAP` in Win32 platform layer"
                                .to_owned(),
                        });
                    }
                    if path == window_rs && id == "DwmFlush" {
                        violations.push(Violation {
                            check: "win32-dcomp-invariants",
                            path: path.clone(),
                            line: tok.line,
                            col: tok.col,
                            detail: "forbidden `DwmFlush` on Win32 HWND thread (`window.rs`)"
                                .to_owned(),
                        });
                    }
                }
            }
        }
    }

    let win_render_dir = root.join("crates/platform/desktop_render/src/windows");
    let dcomp_rs = win_render_dir.join("dcomp.rs");
    if win_render_dir.is_dir() {
        let mut rs_files = Vec::new();
        collect_rs_files(&win_render_dir, &skip_target_dir, &mut rs_files)?;
        rs_files.sort();
        for path in rs_files {
            let content = read_utf8(&path)?;
            let lexed = lex_rust(&content);
            for tok in &lexed.tokens {
                if let TokenKind::Ident(id) = &tok.kind {
                    if id == "WS_EX_NOREDIRECTIONBITMAP" {
                        violations.push(Violation {
                            check: "win32-dcomp-invariants",
                            path: path.clone(),
                            line: tok.line,
                            col: tok.col,
                            detail: "forbidden `WS_EX_NOREDIRECTIONBITMAP` in Win32 render layer"
                                .to_owned(),
                        });
                    }
                    if path == dcomp_rs && (id == "IDCompositionRectangleClip" || id == "SetClip") {
                        violations.push(Violation {
                            check: "win32-dcomp-invariants",
                            path: path.clone(),
                            line: tok.line,
                            col: tok.col,
                            detail: format!("forbidden `{id}` in `dcomp.rs`"),
                        });
                    }
                }
            }
        }
    }

    Ok(())
}

fn check_macos_metal_invariants(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let root_cargo = root.join("Cargo.toml");
    if root_cargo.is_file() {
        let content = read_utf8(&root_cargo)?;
        let mut in_workspace_deps = false;
        let mut in_wgpu_spec = false;
        let mut brace_depth = 0usize;
        let mut bracket_depth = 0usize;
        for (idx, raw_line) in content.lines().enumerate() {
            let code = strip_toml_line_comment(raw_line).trim();
            if code.is_empty() {
                continue;
            }
            if brace_depth == 0
                && bracket_depth == 0
                && let Some(inner) = code.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            {
                let norm: String = inner.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                in_workspace_deps = norm == "workspace.dependencies";
                in_wgpu_spec = false;
                continue;
            }
            if !in_workspace_deps {
                continue;
            }
            let scan_slice = if !in_wgpu_spec
                && brace_depth == 0
                && bracket_depth == 0
                && let Some((key, rest)) = parse_toml_table_key(code)
                && key == "wgpu"
                && let Some(after_eq) = rest.trim_start().strip_prefix('=')
            {
                in_wgpu_spec = true;
                after_eq
            } else if in_wgpu_spec {
                code
            } else {
                update_toml_depths(code, &mut brace_depth, &mut bracket_depth);
                continue;
            };
            if toml_contains_string_literal(scan_slice, "metal") {
                violations.push(Violation {
                    check: "macos-metal-invariants",
                    path: root_cargo.clone(),
                    line: idx + 1,
                    col: 1,
                    detail: "forbidden `\"metal\"` feature on `wgpu` in `Cargo.toml`".to_owned(),
                });
            }
            update_toml_depths(code, &mut brace_depth, &mut bracket_depth);
            if brace_depth == 0 && bracket_depth == 0 {
                in_wgpu_spec = false;
            }
        }
    }

    for rel_manifest in [
        "crates/ui/Cargo.toml",
        "crates/platform/desktop_window/Cargo.toml",
        "crates/platform/desktop_render/Cargo.toml",
    ] {
        let manifest_path = root.join(rel_manifest);
        if !manifest_path.is_file() {
            continue;
        }
        let content = read_utf8(&manifest_path)?;
        let mut in_macos_deps = false;
        let mut brace_depth = 0usize;
        let mut bracket_depth = 0usize;
        for (idx, raw_line) in content.lines().enumerate() {
            let code = strip_toml_line_comment(raw_line).trim();
            if code.is_empty() {
                continue;
            }
            if brace_depth == 0
                && bracket_depth == 0
                && let Some(inner) = parse_toml_table_header(code)
            {
                in_macos_deps = toml_table_applies_to_macos_deps(inner);
                if let Some(sub_dep) = toml_subtable_dep_for_macos(inner)
                    && matches!(sub_dep, "wgpu" | "raw-window-handle" | "pollster")
                {
                    violations.push(Violation {
                        check: "macos-metal-invariants",
                        path: manifest_path.clone(),
                        line: idx + 1,
                        col: 1,
                        detail: format!(
                            "forbidden macOS dependency `{sub_dep}` in `{rel_manifest}`"
                        ),
                    });
                }
                continue;
            }
            if in_macos_deps
                && brace_depth == 0
                && bracket_depth == 0
                && let Some((key, rest)) = parse_toml_table_key(code)
                && rest.trim_start().starts_with('=')
                && matches!(key, "wgpu" | "raw-window-handle" | "pollster")
            {
                violations.push(Violation {
                    check: "macos-metal-invariants",
                    path: manifest_path.clone(),
                    line: idx + 1,
                    col: 1,
                    detail: format!("forbidden macOS dependency `{key}` in `{rel_manifest}`"),
                });
            }
            update_toml_depths(code, &mut brace_depth, &mut bracket_depth);
        }
    }

    for dir in [
        root.join("crates/platform/desktop_window/src/macos"),
        root.join("crates/platform/desktop_render/src/macos"),
    ] {
        if !dir.is_dir() {
            continue;
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&dir, &skip_target_dir, &mut rs_files)?;
        rs_files.sort();
        for path in rs_files {
            let content = read_utf8(&path)?;
            let lexed = lex_rust(&content);
            for tok in &lexed.tokens {
                if let TokenKind::Ident(id) = &tok.kind
                    && matches!(
                        id.as_str(),
                        "wgpu"
                            | "raw_window_handle"
                            | "pollster"
                            | "CVDisplayLink"
                            | "presentDrawable_atTime"
                            | "presentAtTime"
                    )
                {
                    violations.push(Violation {
                        check: "macos-metal-invariants",
                        path: path.clone(),
                        line: tok.line,
                        col: tok.col,
                        detail: format!("forbidden `{id}` reference in macOS native/Metal layer"),
                    });
                }
            }
        }
    }

    Ok(())
}

struct PendingInlineDevDep {
    start_line: usize,
    is_self_name: bool,
    has_dot_path: bool,
    has_features: bool,
}

fn check_workspace_no_test_features(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let manifests = collect_workspace_manifests(root)?;
    for path in manifests {
        let content = read_utf8(&path)?;
        let pkg_name = parse_toml_package_name(&content);
        let mut section = TomlSection::Other;
        let mut brace_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut pending_inline_dev_dep: Option<PendingInlineDevDep> = None;

        for (idx, raw_line) in content.lines().enumerate() {
            let code = strip_toml_line_comment(raw_line).trim();
            if code.is_empty() {
                continue;
            }
            if brace_depth == 0
                && bracket_depth == 0
                && let Some(inner) = parse_toml_table_header(code)
            {
                pending_inline_dev_dep = None;
                section = classify_toml_section(inner);
                if let TomlSection::FeaturesSub(sub_key) = &section
                    && BANNED_TEST_FEATURES.contains(&sub_key.as_str())
                {
                    violations.push(Violation {
                        check: "workspace-no-test-features",
                        path: path.clone(),
                        line: idx + 1,
                        col: 1,
                        detail: format!("forbidden `[features.{sub_key}]` test feature"),
                    });
                }
                continue;
            }

            match &section {
                TomlSection::Features => {
                    if brace_depth == 0
                        && bracket_depth == 0
                        && let Some((key, rest)) = parse_toml_table_key(code)
                        && rest.trim_start().starts_with('=')
                        && BANNED_TEST_FEATURES.contains(&key)
                    {
                        violations.push(Violation {
                            check: "workspace-no-test-features",
                            path: path.clone(),
                            line: idx + 1,
                            col: 1,
                            detail: format!("forbidden `{key}` feature in `[features]`"),
                        });
                    }
                }
                TomlSection::DevDeps | TomlSection::DevDepTable(_) => {
                    for banned in BANNED_TEST_FEATURES {
                        if toml_contains_string_literal(code, banned) {
                            violations.push(Violation {
                                check: "workspace-no-test-features",
                                path: path.clone(),
                                line: idx + 1,
                                col: 1,
                                detail: format!(
                                    "forbidden test feature `{banned}` enabled in dev-dependencies"
                                ),
                            });
                        }
                    }
                    match &section {
                        TomlSection::DevDeps => {
                            if brace_depth == 0 && bracket_depth == 0 {
                                if let Some((key, rest)) = parse_toml_table_key(code)
                                    && let Some(after_eq) = rest.trim_start().strip_prefix('=')
                                {
                                    pending_inline_dev_dep = Some(PendingInlineDevDep {
                                        start_line: idx + 1,
                                        is_self_name: pkg_name.as_deref() == Some(key),
                                        has_dot_path: toml_assigns_key_with_literal(
                                            after_eq, "path", ".",
                                        ),
                                        has_features: toml_assigns_key(after_eq, "features"),
                                    });
                                }
                            } else if brace_depth == 1
                                && bracket_depth == 0
                                && let Some(pending) = &mut pending_inline_dev_dep
                            {
                                if toml_assigns_key_with_literal(code, "path", ".") {
                                    pending.has_dot_path = true;
                                }
                                if toml_assigns_key(code, "features") {
                                    pending.has_features = true;
                                }
                            }
                        }
                        TomlSection::DevDepTable(dep_name) => {
                            let is_self_dep_table = pkg_name.as_deref() == Some(dep_name.as_str())
                                && parse_toml_table_key(code)
                                    .is_some_and(|(k, _)| k == "features" || k == "path");
                            if is_self_dep_table {
                                violations.push(Violation {
                                    check: "workspace-no-test-features",
                                    path: path.clone(),
                                    line: idx + 1,
                                    col: 1,
                                    detail: "forbidden self dev-dependency enabling features"
                                        .to_owned(),
                                });
                            }
                        }
                        TomlSection::Features
                        | TomlSection::FeaturesSub(_)
                        | TomlSection::Other => {}
                    }
                }
                TomlSection::FeaturesSub(_) | TomlSection::Other => {}
            }

            update_toml_depths(code, &mut brace_depth, &mut bracket_depth);
            if brace_depth == 0
                && bracket_depth == 0
                && let Some(pending) = pending_inline_dev_dep.take()
                && (pending.is_self_name || pending.has_dot_path)
                && pending.has_features
            {
                violations.push(Violation {
                    check: "workspace-no-test-features",
                    path: path.clone(),
                    line: pending.start_line,
                    col: 1,
                    detail: "forbidden self dev-dependency enabling features".to_owned(),
                });
            }
        }
    }
    Ok(())
}

fn toml_assigns_key(code: &str, target_key: &str) -> bool {
    find_toml_key_value(code, target_key).is_some()
}

fn toml_assigns_key_with_literal(code: &str, target_key: &str, expected_lit: &str) -> bool {
    find_toml_key_value(code, target_key)
        .is_some_and(|val| toml_contains_string_literal(val, expected_lit))
}

fn find_toml_key_value<'a>(code: &'a str, target_key: &str) -> Option<&'a str> {
    let bytes = code.as_bytes();
    let mut idx = 0usize;
    let mut expect_key = true;
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    while idx < bytes.len() {
        let b = bytes[idx];
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            idx += 1;
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            idx += 1;
            continue;
        }
        if b.is_ascii_whitespace() {
            idx += 1;
            continue;
        }
        if expect_key
            && bracket_depth == 0
            && brace_depth <= 1
            && let Some((key, rest)) = parse_toml_table_key(&code[idx..])
            && let Some(after_eq) = rest.trim_start().strip_prefix('=')
        {
            if key == target_key {
                return Some(slice_toml_value(after_eq));
            }
            expect_key = false;
            idx = code.len() - after_eq.len();
            continue;
        }
        expect_key = false;
        match b {
            b'"' => in_double = true,
            b'\'' => in_single = true,
            b'{' => {
                brace_depth += 1;
                expect_key = true;
            }
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b',' if bracket_depth == 0 && brace_depth <= 1 => {
                expect_key = true;
            }
            _ => {}
        }
        idx += 1;
    }
    None
}

fn slice_toml_value(val: &str) -> &str {
    let bytes = val.as_bytes();
    let mut brace_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for (idx, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            continue;
        }
        match b {
            b'"' => in_double = true,
            b'\'' => in_single = true,
            b'{' => brace_depth += 1,
            b'}' => {
                if brace_depth == 0 && bracket_depth == 0 {
                    return &val[..idx];
                }
                brace_depth = brace_depth.saturating_sub(1);
            }
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b',' if brace_depth == 0 && bracket_depth == 0 => return &val[..idx],
            _ => {}
        }
    }
    val
}

fn check_no_prod_verify_fns(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let crates_dir = root.join("crates");
    if !crates_dir.is_dir() {
        return Ok(());
    }
    let mut rs_files = Vec::new();
    collect_rs_files(
        &crates_dir,
        &|p| skip_target_dir(p) || is_excluded_submodule(root, p),
        &mut rs_files,
    )?;
    rs_files.sort();

    for path in rs_files {
        if !is_under_crate_src(root, &path) {
            continue;
        }
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if file_name.ends_with("_tests.rs")
            || file_name == "tests.rs"
            || file_name.ends_with("_ffi.rs")
        {
            continue;
        }

        let content = read_utf8(&path)?;
        let lexed = lex_rust(&content);
        let prod_tokens = strip_cfg_test_items(&lexed.tokens);
        for idx in 0..prod_tokens.len().saturating_sub(2) {
            if matches!(&prod_tokens[idx].kind, TokenKind::Ident(id) if id == "pub")
                && matches!(&prod_tokens[idx + 1].kind, TokenKind::Ident(id) if id == "fn")
                && let TokenKind::Ident(fn_name) = &prod_tokens[idx + 2].kind
                && fn_name.starts_with("verify_")
            {
                let tok = &prod_tokens[idx];
                violations.push(Violation {
                    check: "no-prod-verify-fns",
                    path: path.clone(),
                    line: tok.line,
                    col: tok.col,
                    detail: format!(
                        "forbidden production `pub fn {fn_name}` (move tests into `*_tests.rs`)"
                    ),
                });
            }
        }
    }

    Ok(())
}

fn check_src_test_module_hygiene(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let mut rs_files = Vec::new();
    for top in [root.join("crates"), root.join("xtask")] {
        if top.is_dir() {
            collect_rs_files(
                &top,
                &|p| skip_target_dir(p) || is_excluded_submodule(root, p),
                &mut rs_files,
            )?;
        }
    }
    rs_files.sort();

    for path in rs_files {
        if !is_under_crate_src(root, &path) {
            continue;
        }
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if file_name.ends_with("_tests.rs") || file_name == "tests.rs" {
            continue;
        }

        let content = read_utf8(&path)?;
        let lexed = lex_rust(&content);
        let tokens = &lexed.tokens;
        let mut idx = 0usize;
        while idx < tokens.len() {
            if let Some(attr) = parse_cfg_attribute(tokens, idx, true) {
                if attr.is_test {
                    let tok = &tokens[idx];
                    if attr.is_inner {
                        violations.push(Violation {
                            check: "src-test-module-hygiene",
                            path: path.clone(),
                            line: tok.line,
                            col: tok.col,
                            detail:
                                "forbidden inner `#![cfg(...test...)]` in production source file"
                                    .to_owned(),
                        });
                    } else {
                        let item_idx = skip_outer_attributes(tokens, attr.end);
                        if let Some((mod_name, ends_with_semi)) = parse_mod_decl(tokens, item_idx)
                            && !(ends_with_semi && mod_name.ends_with("_tests"))
                        {
                            let detail = if ends_with_semi {
                                format!(
                                    "forbidden `#[cfg(...test...)] mod {mod_name};` (must be named `*_tests`)"
                                )
                            } else {
                                format!(
                                    "forbidden inline `#[cfg(...test...)] mod {mod_name} {{ ... }}` (move to out-of-line `*_tests.rs`)"
                                )
                            };
                            violations.push(Violation {
                                check: "src-test-module-hygiene",
                                path: path.clone(),
                                line: tok.line,
                                col: tok.col,
                                detail,
                            });
                        }
                    }
                }
                idx = attr.end;
                continue;
            }

            if let Some(attr_end) = parse_test_attribute(tokens, idx) {
                let tok = &tokens[idx];
                violations.push(Violation {
                    check: "src-test-module-hygiene",
                    path: path.clone(),
                    line: tok.line,
                    col: tok.col,
                    detail: "forbidden `#[test]` outside `*_tests.rs` / `tests.rs`".to_owned(),
                });
                idx = attr_end;
                continue;
            }

            idx += 1;
        }
    }

    Ok(())
}

fn check_ffi_shell_bounds(root: &Path, violations: &mut Vec<Violation>) -> Result<(), AuditError> {
    let crates_dir = root.join("crates");
    if !crates_dir.is_dir() {
        return Ok(());
    }
    let mut rs_files = Vec::new();
    collect_rs_files(
        &crates_dir,
        &|p| skip_target_dir(p) || is_excluded_submodule(root, p),
        &mut rs_files,
    )?;
    rs_files.sort();

    for path in rs_files {
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if !file_name.ends_with("_ffi.rs") {
            continue;
        }
        let rel_norm = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if !FFI_SHELL_ALLOWLIST_PREFIXES
            .iter()
            .any(|prefix| rel_norm.starts_with(prefix))
        {
            violations.push(Violation {
                check: "ffi-shell-bounds",
                path: path.clone(),
                line: 1,
                col: 1,
                detail: format!("`*_ffi.rs` file `{rel_norm}` is outside allowed FFI shell paths"),
            });
        }

        let content = read_utf8(&path)?;
        let non_empty_lines = content.lines().filter(|l| !l.trim().is_empty()).count();
        if non_empty_lines > MAX_FFI_SHELL_NON_EMPTY_LINES {
            violations.push(Violation {
                check: "ffi-shell-bounds",
                path: path.clone(),
                line: 1,
                col: 1,
                detail: format!(
                    "`*_ffi.rs` has {non_empty_lines} non-empty lines (max {MAX_FFI_SHELL_NON_EMPTY_LINES})"
                ),
            });
        }
    }

    Ok(())
}

fn check_single_integration_entry(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let manifests = collect_workspace_manifests(root)?;
    for manifest_path in manifests {
        let Some(crate_dir) = manifest_path.parent() else {
            continue;
        };
        let tests_dir = crate_dir.join("tests");
        if !tests_dir.is_dir() {
            continue;
        }

        let manifest_content = read_utf8(&manifest_path)?;
        let harness_false = parse_harness_false_tests(&manifest_content);

        let mut entries = Vec::new();
        for item in read_dir_sorted(&tests_dir)? {
            if item.is_file() && item.extension().and_then(|e| e.to_str()) == Some("rs") {
                let stem = item
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_owned();
                let rel = format!(
                    "tests/{}",
                    item.file_name().and_then(|s| s.to_str()).unwrap_or("")
                );
                entries.push((item, stem, rel));
            } else if item.is_dir() {
                let main_rs = item.join("main.rs");
                if main_rs.is_file() {
                    let dir_name = item
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_owned();
                    let rel = format!("tests/{dir_name}/main.rs");
                    entries.push((main_rs, dir_name, rel));
                }
            }
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        let mut regular_entries = Vec::new();
        for (entry_path, stem, rel) in entries {
            let is_harness_false = harness_false.iter().any(|spec| {
                if let Some(p) = &spec.path {
                    p == &rel
                } else {
                    spec.name.as_deref() == Some(stem.as_str())
                }
            });
            if is_harness_false {
                continue;
            }
            let content = read_utf8(&entry_path)?;
            let lexed = lex_rust(&content);
            if has_global_allocator_attr(&lexed.tokens) {
                continue;
            }
            regular_entries.push(entry_path);
        }

        if regular_entries.len() > 1 {
            let total = regular_entries.len();
            for extra in regular_entries.into_iter().skip(1) {
                violations.push(Violation {
                    check: "single-integration-entry",
                    path: extra,
                    line: 1,
                    col: 1,
                    detail: format!(
                        "crate has {total} regular integration test entries (max 1 allowed; consolidate into a single `tests/integration/main.rs` or `tests/integration.rs`)"
                    ),
                });
            }
        }
    }

    Ok(())
}

fn collect_workspace_manifests(root: &Path) -> Result<Vec<PathBuf>, AuditError> {
    let mut manifests = Vec::new();
    for top in [root.join("crates"), root.join("xtask")] {
        if top.is_dir() {
            collect_crate_manifests(&top, root, &mut manifests)?;
        }
    }
    manifests.sort();
    Ok(manifests)
}

fn collect_crate_manifests(
    dir: &Path,
    root: &Path,
    out: &mut Vec<PathBuf>,
) -> Result<(), AuditError> {
    if skip_target_dir(dir) || is_excluded_submodule(root, dir) {
        return Ok(());
    }
    let manifest = dir.join("Cargo.toml");
    if manifest.is_file() {
        let content = read_utf8(&manifest)?;
        if has_package_section(&content) {
            out.push(manifest);
        }
    }
    for entry in read_dir_sorted(dir)? {
        if entry.is_dir() {
            collect_crate_manifests(&entry, root, out)?;
        }
    }
    Ok(())
}

fn has_package_section(toml: &str) -> bool {
    toml.lines()
        .map(|l| strip_toml_line_comment(l).trim())
        .any(|l| l == "[package]")
}

fn parse_toml_package_name(toml: &str) -> Option<String> {
    let mut in_package = false;
    for raw in toml.lines() {
        let code = strip_toml_line_comment(raw).trim();
        if code.is_empty() {
            continue;
        }
        if let Some(inner) = parse_toml_table_header(code) {
            let norm: String = inner.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            in_package = norm == "package";
            continue;
        }
        if in_package
            && let Some((key, rest)) = parse_toml_table_key(code)
            && key == "name"
            && let Some(after_eq) = rest.trim_start().strip_prefix('=')
        {
            let val = after_eq.trim().trim_matches('"').trim_matches('\'');
            if !val.is_empty() {
                return Some(val.to_owned());
            }
        }
    }
    None
}

enum TomlSection {
    Features,
    FeaturesSub(String),
    DevDeps,
    DevDepTable(String),
    Other,
}

fn parse_toml_table_header(code: &str) -> Option<&str> {
    let mut inner = code.strip_prefix('[')?.strip_suffix(']')?.trim();
    if let Some(arr) = inner.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        inner = arr.trim();
    }
    Some(inner)
}

fn classify_toml_section(header: &str) -> TomlSection {
    if let Some((first, rest)) = parse_toml_table_key(header) {
        let rest = rest.trim();
        if first == "features" {
            if rest.is_empty() {
                return TomlSection::Features;
            }
            if let Some(sub) = rest.strip_prefix('.')
                && let Some((sub_key, _)) = parse_toml_table_key(sub)
            {
                return TomlSection::FeaturesSub(sub_key.to_owned());
            }
        }
        if first == "dev-dependencies" {
            if rest.is_empty() {
                return TomlSection::DevDeps;
            }
            if let Some(sub) = rest.strip_prefix('.')
                && let Some((dep_key, _)) = parse_toml_table_key(sub)
            {
                return TomlSection::DevDepTable(dep_key.to_owned());
            }
        }
    }
    let norm: String = header
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if let Some(rest) = norm.strip_prefix("target.") {
        if rest.ends_with(".dev-dependencies") {
            return TomlSection::DevDeps;
        }
        if let Some((_, dep_part)) = rest.split_once(".dev-dependencies.") {
            let dep_key = dep_part.split('.').next().unwrap_or("");
            if !dep_key.is_empty() {
                return TomlSection::DevDepTable(
                    dep_key.trim_matches('"').trim_matches('\'').to_owned(),
                );
            }
        }
    }
    TomlSection::Other
}

struct HarnessFalseSpec {
    name: Option<String>,
    path: Option<String>,
}

fn parse_harness_false_tests(toml: &str) -> Vec<HarnessFalseSpec> {
    let mut specs = Vec::new();
    let mut in_test_array = false;
    let mut cur_name: Option<String> = None;
    let mut cur_path: Option<String> = None;
    let mut cur_harness: Option<bool> = None;

    let flush = |specs: &mut Vec<HarnessFalseSpec>,
                 name: &mut Option<String>,
                 path: &mut Option<String>,
                 harness: &mut Option<bool>| {
        if *harness == Some(false) {
            specs.push(HarnessFalseSpec {
                name: name.take(),
                path: path.take(),
            });
        } else {
            *name = None;
            *path = None;
        }
        *harness = None;
    };

    for raw in toml.lines() {
        let code = strip_toml_line_comment(raw).trim();
        if code.is_empty() {
            continue;
        }
        if code.starts_with('[') && code.ends_with(']') {
            if in_test_array {
                flush(&mut specs, &mut cur_name, &mut cur_path, &mut cur_harness);
            }
            let norm: String = code.chars().filter(|c| !c.is_ascii_whitespace()).collect();
            in_test_array = norm == "[[test]]";
            continue;
        }
        if !in_test_array {
            continue;
        }
        if let Some((key, rest)) = parse_toml_table_key(code)
            && let Some(after_eq) = rest.trim_start().strip_prefix('=')
        {
            let val = after_eq.trim();
            match key {
                "name" => {
                    let cleaned = val.trim_matches('"').trim_matches('\'');
                    if !cleaned.is_empty() {
                        cur_name = Some(cleaned.to_owned());
                    }
                }
                "path" => {
                    let cleaned = val.trim_matches('"').trim_matches('\'').replace('\\', "/");
                    let cleaned = cleaned.strip_prefix("./").unwrap_or(&cleaned).to_owned();
                    if !cleaned.is_empty() {
                        cur_path = Some(cleaned);
                    }
                }
                "harness" => {
                    if val == "false" {
                        cur_harness = Some(false);
                    } else if val == "true" {
                        cur_harness = Some(true);
                    }
                }
                _ => {}
            }
        }
    }
    if in_test_array {
        flush(&mut specs, &mut cur_name, &mut cur_path, &mut cur_harness);
    }
    specs
}

fn has_global_allocator_attr(tokens: &[Token]) -> bool {
    tokens.windows(4).any(|w| {
        matches!(w[0].kind, TokenKind::Pound)
            && matches!(w[1].kind, TokenKind::LBracket)
            && matches!(&w[2].kind, TokenKind::Ident(id) if id == "global_allocator")
            && matches!(w[3].kind, TokenKind::RBracket)
    })
}

fn is_under_crate_src(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let mut saw_src = false;
    for comp in rel.components() {
        if comp.as_os_str() == "src" {
            saw_src = true;
            break;
        }
    }
    saw_src
}

fn skip_outer_attributes(tokens: &[Token], mut idx: usize) -> usize {
    while idx < tokens.len()
        && matches!(tokens[idx].kind, TokenKind::Pound)
        && matches!(
            tokens.get(idx + 1).map(|t| &t.kind),
            Some(TokenKind::LBracket)
        )
    {
        if let Some(end) = find_matching_bracket(tokens, idx + 1) {
            idx = end + 1;
        } else {
            break;
        }
    }
    idx
}

fn parse_mod_decl(tokens: &[Token], mut idx: usize) -> Option<(&str, bool)> {
    if matches!(tokens.get(idx).map(|t| &t.kind), Some(TokenKind::Ident(id)) if id == "pub") {
        idx += 1;
        if matches!(tokens.get(idx).map(|t| &t.kind), Some(TokenKind::LParen)) {
            idx = find_matching_paren(tokens, idx)? + 1;
        }
    }
    if !matches!(tokens.get(idx).map(|t| &t.kind), Some(TokenKind::Ident(id)) if id == "mod") {
        return None;
    }
    let TokenKind::Ident(name) = &tokens.get(idx + 1)?.kind else {
        return None;
    };
    let ends_with_semi = matches!(tokens.get(idx + 2).map(|t| &t.kind), Some(TokenKind::Semi));
    Some((name.as_str(), ends_with_semi))
}

fn parse_test_attribute(tokens: &[Token], start: usize) -> Option<usize> {
    if !matches!(tokens.get(start).map(|t| &t.kind), Some(TokenKind::Pound)) {
        return None;
    }
    if !matches!(
        tokens.get(start + 1).map(|t| &t.kind),
        Some(TokenKind::LBracket)
    ) {
        return None;
    }
    let bracket_end = find_matching_bracket(tokens, start + 1)?;
    let inner = &tokens[start + 2..bracket_end];
    let is_test = if inner.len() == 1 {
        matches!(&inner[0].kind, TokenKind::Ident(id) if id == "test")
    } else {
        inner.len() >= 3
            && matches!(inner[inner.len() - 2].kind, TokenKind::ColonColon)
            && matches!(&inner[inner.len() - 1].kind, TokenKind::Ident(id) if id == "test")
    };
    if is_test { Some(bracket_end + 1) } else { None }
}

fn toml_table_applies_to_macos_deps(header: &str) -> bool {
    let norm: String = header
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    if matches!(
        norm.as_str(),
        "dependencies" | "dev-dependencies" | "build-dependencies"
    ) {
        return true;
    }
    let Some(rest) = norm.strip_prefix("target.") else {
        return false;
    };
    let Some(cfg) = rest
        .strip_suffix(".dependencies")
        .or_else(|| rest.strip_suffix(".dev-dependencies"))
        .or_else(|| rest.strip_suffix(".build-dependencies"))
    else {
        return false;
    };
    let lower = cfg.to_ascii_lowercase();
    if lower.contains("macos") || lower.contains("apple-darwin") {
        return true;
    }
    if lower.contains("not(") {
        return true;
    }
    !(lower.contains("windows")
        || lower.contains("linux")
        || lower.contains("android")
        || lower.contains("ios"))
}

fn toml_contains_string_literal(code: &str, needle: &str) -> bool {
    let bytes = code.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let q = bytes[i];
        if q == b'"' || q == b'\'' {
            let start = i + 1;
            i += 1;
            let mut escaped = false;
            while i < bytes.len() {
                let b = bytes[i];
                if q == b'"' && escaped {
                    escaped = false;
                } else if q == b'"' && b == b'\\' {
                    escaped = true;
                } else if b == q {
                    if &code[start..i] == needle {
                        return true;
                    }
                    break;
                }
                i += 1;
            }
        }
        i += 1;
    }
    false
}

fn update_toml_depths(code: &str, brace_depth: &mut usize, bracket_depth: &mut usize) {
    let bytes = code.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for &b in bytes {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else {
            match b {
                b'"' => in_double = true,
                b'\'' => in_single = true,
                b'{' => *brace_depth += 1,
                b'}' => *brace_depth = brace_depth.saturating_sub(1),
                b'[' => *bracket_depth += 1,
                b']' => *bracket_depth = bracket_depth.saturating_sub(1),
                _ => {}
            }
        }
    }
}

fn toml_subtable_dep_for_macos(header: &str) -> Option<&str> {
    let parts = split_toml_key_path(header)?;
    if parts.len() == 2 && is_toml_dep_table_name(parts[0]) {
        return Some(parts[1]);
    }
    if parts.len() == 4
        && parts[0] == "target"
        && is_toml_dep_table_name(parts[2])
        && target_cfg_applies_to_macos(parts[1])
    {
        return Some(parts[3]);
    }
    None
}

fn target_cfg_applies_to_macos(cfg: &str) -> bool {
    let lower: String = cfg
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if lower.contains("macos") || lower.contains("apple-darwin") {
        return true;
    }
    if lower.contains("not(") {
        return true;
    }
    !(lower.contains("windows")
        || lower.contains("linux")
        || lower.contains("android")
        || lower.contains("ios"))
}

fn is_toml_dep_table_name(name: &str) -> bool {
    matches!(
        name,
        "dependencies" | "dev-dependencies" | "build-dependencies"
    )
}

fn split_toml_key_path(mut s: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    loop {
        let (key, rest) = parse_toml_table_key(s)?;
        parts.push(key);
        let rest = rest.trim_start();
        if rest.is_empty() {
            return Some(parts);
        }
        s = rest.strip_prefix('.')?;
    }
}

fn parse_toml_kv_assignment(code: &str) -> Option<(Vec<&str>, &str)> {
    let mut s = code;
    let mut keys = Vec::new();
    loop {
        let (key, rest) = parse_toml_table_key(s)?;
        keys.push(key);
        let rest = rest.trim_start();
        if let Some(after_eq) = rest.strip_prefix('=') {
            return Some((keys, after_eq));
        }
        s = rest.strip_prefix('.')?;
    }
}

fn extract_toml_string_literal(val: &str) -> Option<String> {
    let trimmed = val.trim_start();
    let bytes = trimmed.as_bytes();
    let q = *bytes.first()?;
    if q == b'"' {
        let mut i = 1usize;
        let mut escaped = false;
        let mut out = String::new();
        while i < bytes.len() {
            let b = bytes[i];
            if escaped {
                out.push(b as char);
                escaped = false;
                i += 1;
            } else if b == b'\\' {
                escaped = true;
                i += 1;
            } else if b == b'"' {
                return Some(out);
            } else {
                let ch = trimmed[i..].chars().next()?;
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        None
    } else if q == b'\'' {
        let end = trimmed[1..].find('\'')?;
        Some(trimmed[1..1 + end].to_owned())
    } else {
        None
    }
}

fn is_forbidden_os_sdk_pkg(name: &str) -> bool {
    let norm = name.replace('-', "_");
    if norm.starts_with("objc2_") {
        return true;
    }
    FORBIDDEN_OS_SDK_CRATES
        .iter()
        .any(|forbidden| forbidden.replace('-', "_") == norm)
}

enum OsBoundarySection {
    DepTable,
    DepSubTable {
        dep_key: String,
        package: Option<String>,
        start_line: usize,
    },
    Other,
}

struct PendingOsDepEntry {
    start_line: usize,
    key: String,
    package: Option<String>,
}

fn classify_os_boundary_section(header: &str, start_line: usize) -> OsBoundarySection {
    let Some(parts) = split_toml_key_path(header) else {
        return OsBoundarySection::Other;
    };
    if parts.len() == 1 && is_toml_dep_table_name(parts[0]) {
        return OsBoundarySection::DepTable;
    }
    if parts.len() >= 2 && is_toml_dep_table_name(parts[0]) {
        return OsBoundarySection::DepSubTable {
            dep_key: parts[1].to_owned(),
            package: None,
            start_line,
        };
    }
    if parts.len() == 3 && parts[0] == "target" && is_toml_dep_table_name(parts[2]) {
        return OsBoundarySection::DepTable;
    }
    if parts.len() >= 4 && parts[0] == "target" && is_toml_dep_table_name(parts[2]) {
        return OsBoundarySection::DepSubTable {
            dep_key: parts[3].to_owned(),
            package: None,
            start_line,
        };
    }
    OsBoundarySection::Other
}

fn check_os_sdk_dep_name(
    path: &Path,
    line: usize,
    effective_pkg: &str,
    violations: &mut Vec<Violation>,
) {
    if is_forbidden_os_sdk_pkg(effective_pkg) {
        violations.push(Violation {
            check: "os-sdk-boundary",
            path: path.to_path_buf(),
            line,
            col: 1,
            detail: format!(
                "forbidden OS SDK dependency `{effective_pkg}` outside `crates/platform/*` and `crates/ai/llama_sys`"
            ),
        });
    }
}

fn check_os_sdk_boundary(root: &Path, violations: &mut Vec<Violation>) -> Result<(), AuditError> {
    let manifests = collect_workspace_manifests(root)?;
    for path in manifests {
        let rel_norm = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        if rel_norm.starts_with("crates/platform/") || rel_norm == "crates/ai/llama_sys/Cargo.toml"
        {
            continue;
        }

        let content = read_utf8(&path)?;
        let mut section = OsBoundarySection::Other;
        let mut brace_depth = 0usize;
        let mut bracket_depth = 0usize;
        let mut pending_dep: Option<PendingOsDepEntry> = None;

        for (idx, raw_line) in content.lines().enumerate() {
            let code = strip_toml_line_comment(raw_line).trim();
            if code.is_empty() {
                continue;
            }
            if brace_depth == 0
                && bracket_depth == 0
                && let Some(inner) = parse_toml_table_header(code)
            {
                if let Some(pending) = pending_dep.take() {
                    let effective = pending.package.as_deref().unwrap_or(pending.key.as_str());
                    check_os_sdk_dep_name(&path, pending.start_line, effective, violations);
                }
                if let OsBoundarySection::DepSubTable {
                    dep_key,
                    package,
                    start_line,
                } = section
                {
                    let effective = package.as_deref().unwrap_or(dep_key.as_str());
                    check_os_sdk_dep_name(&path, start_line, effective, violations);
                }
                section = classify_os_boundary_section(inner, idx + 1);
                continue;
            }

            match &mut section {
                OsBoundarySection::DepTable => {
                    if brace_depth == 0 && bracket_depth == 0 {
                        if let Some((keys, after_eq)) = parse_toml_kv_assignment(code) {
                            if keys.len() == 1 {
                                let package = find_toml_key_value(after_eq, "package")
                                    .and_then(extract_toml_string_literal);
                                pending_dep = Some(PendingOsDepEntry {
                                    start_line: idx + 1,
                                    key: keys[0].to_owned(),
                                    package,
                                });
                            } else if keys.len() >= 2 {
                                if keys[1] == "package" {
                                    if let Some(pkg) = extract_toml_string_literal(after_eq) {
                                        check_os_sdk_dep_name(&path, idx + 1, &pkg, violations);
                                    }
                                } else {
                                    check_os_sdk_dep_name(&path, idx + 1, keys[0], violations);
                                }
                            }
                        }
                    } else if brace_depth == 1
                        && bracket_depth == 0
                        && let Some(pending) = &mut pending_dep
                        && let Some(pkg) = find_toml_key_value(code, "package")
                            .and_then(extract_toml_string_literal)
                    {
                        pending.package = Some(pkg);
                    }
                }
                OsBoundarySection::DepSubTable { package, .. } => {
                    if brace_depth == 0
                        && bracket_depth == 0
                        && let Some((keys, after_eq)) = parse_toml_kv_assignment(code)
                        && keys.len() == 1
                        && keys[0] == "package"
                        && let Some(pkg) = extract_toml_string_literal(after_eq)
                    {
                        *package = Some(pkg);
                    }
                }
                OsBoundarySection::Other => {}
            }

            update_toml_depths(code, &mut brace_depth, &mut bracket_depth);
            if brace_depth == 0
                && bracket_depth == 0
                && let Some(pending) = pending_dep.take()
            {
                let effective = pending.package.as_deref().unwrap_or(pending.key.as_str());
                check_os_sdk_dep_name(&path, pending.start_line, effective, violations);
            }
        }

        if let Some(pending) = pending_dep.take() {
            let effective = pending.package.as_deref().unwrap_or(pending.key.as_str());
            check_os_sdk_dep_name(&path, pending.start_line, effective, violations);
        }
        if let OsBoundarySection::DepSubTable {
            dep_key,
            package,
            start_line,
        } = section
        {
            let effective = package.as_deref().unwrap_or(dep_key.as_str());
            check_os_sdk_dep_name(&path, start_line, effective, violations);
        }
    }

    Ok(())
}

fn check_ui_and_platform_no_features(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let mut manifests = vec![root.join("crates/ui/Cargo.toml")];
    let platform_dir = root.join("crates/platform");
    if platform_dir.is_dir() {
        for entry in read_dir_sorted(&platform_dir)? {
            if entry.is_dir() {
                manifests.push(entry.join("Cargo.toml"));
            }
        }
    }
    for cargo_toml in manifests {
        if !cargo_toml.is_file() {
            continue;
        }
        let rel = cargo_toml
            .strip_prefix(root)
            .unwrap_or(&cargo_toml)
            .to_string_lossy()
            .replace('\\', "/");
        let content = read_utf8(&cargo_toml)?;
        for (idx, raw_line) in content.lines().enumerate() {
            let trimmed = raw_line.trim();
            if trimmed.starts_with('#') {
                continue;
            }
            let code = strip_toml_line_comment(trimmed).trim();
            if is_toml_features_table_header(code) {
                violations.push(Violation {
                    check: "ui-and-platform-no-features",
                    path: cargo_toml.clone(),
                    line: idx + 1,
                    col: 1,
                    detail: format!("forbidden `{code}` table in `{rel}`"),
                });
            }
        }
    }
    Ok(())
}

fn is_toml_features_table_header(code: &str) -> bool {
    let Some(mut inner) = code.strip_prefix('[').and_then(|s| s.strip_suffix(']')) else {
        return false;
    };
    inner = inner.trim();
    if let Some(array_inner) = inner.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
        inner = array_inner.trim();
    }
    let Some((first_key, rest)) = parse_toml_table_key(inner) else {
        return false;
    };
    if first_key != "features" {
        return false;
    }
    let rest = rest.trim_start();
    rest.is_empty() || rest.starts_with('.')
}

fn parse_toml_table_key(s: &str) -> Option<(&str, &str)> {
    let s = s.trim_start();
    let bytes = s.as_bytes();
    let first = *bytes.first()?;
    if first == b'"' {
        let mut idx = 1usize;
        let mut escaped = false;
        while idx < bytes.len() {
            let b = bytes[idx];
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                return Some((&s[1..idx], &s[idx + 1..]));
            }
            idx += 1;
        }
        return None;
    }
    if first == b'\'' {
        let end = s[1..].find('\'')? + 1;
        return Some((&s[1..end], &s[end + 1..]));
    }
    let end = s
        .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'))
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    Some((&s[..end], &s[end..]))
}

fn strip_toml_line_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, &b) in bytes.iter().enumerate() {
        if in_double {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
        } else if in_single {
            if b == b'\'' {
                in_single = false;
            }
        } else if b == b'"' {
            in_double = true;
        } else if b == b'\'' {
            in_single = true;
        } else if b == b'#' {
            return &line[..i];
        }
    }
    line
}

fn scan_banned_tokens(path: &Path, tokens: &[Token], violations: &mut Vec<Violation>) {
    for idx in 0..tokens.len() {
        for pat in BANNED_UPPER_PATTERNS {
            if matches_pattern(&tokens[idx..], pat.atoms) {
                let tok = &tokens[idx];
                violations.push(Violation {
                    check: "upper-tokens",
                    path: path.to_path_buf(),
                    line: tok.line,
                    col: tok.col,
                    detail: format!("banned pattern `{}`", pat.label),
                });
            }
        }
    }
}

fn scan_raw_vertical_scroll(path: &Path, tokens: &[Token], violations: &mut Vec<Violation>) {
    let call_atoms = [
        PatternAtom::Dot,
        PatternAtom::Ident("enable_scroll"),
        PatternAtom::LParen,
    ];
    for idx in 0..tokens.len() {
        if matches_pattern(&tokens[idx..], &call_atoms)
            && let Some(close_idx) = find_matching_paren(tokens, idx + 2)
        {
            let args = &tokens[idx + 3..close_idx];
            for arg_idx in 0..args.len() {
                for (label, atoms) in RAW_VERTICAL_SCROLL_AXES {
                    if matches_pattern(&args[arg_idx..], atoms) {
                        let tok = &args[arg_idx];
                        violations.push(Violation {
                            check: "upper-raw-vertical-scroll",
                            path: path.to_path_buf(),
                            line: tok.line,
                            col: tok.col,
                            detail: format!(
                                "forbidden `{label}` inside `.enable_scroll(...)` (use `ScrollArea`, `VirtualList`, `DataGrid`, or `OverlayScrollbar`)"
                            ),
                        });
                    }
                }
            }
        }
    }
}

fn matches_pattern(tokens: &[Token], atoms: &[PatternAtom]) -> bool {
    if tokens.len() < atoms.len() {
        return false;
    }
    for (tok, atom) in tokens.iter().zip(atoms.iter()) {
        let ok = match (atom, &tok.kind) {
            (PatternAtom::Ident(expected), TokenKind::Ident(actual)) => actual == expected,
            (PatternAtom::NumberLit(expected), TokenKind::NumberLit(actual)) => actual == expected,
            (PatternAtom::ColonColon, TokenKind::ColonColon) => true,
            (PatternAtom::Dot, TokenKind::Dot) => true,
            (PatternAtom::Eq, TokenKind::Eq) => true,
            (PatternAtom::Amp, TokenKind::Amp) => true,
            (PatternAtom::LParen, TokenKind::LParen) => true,
            (PatternAtom::RParen, TokenKind::RParen) => true,
            (PatternAtom::LBracket, TokenKind::LBracket) => true,
            (PatternAtom::RBracket, TokenKind::RBracket) => true,
            (PatternAtom::Semi, TokenKind::Semi) => true,
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

const MASK_ATLAS_FORBIDDEN_FORMATS: &[(&str, &[PatternAtom])] = &[
    (
        "DXGI_FORMAT_R8G8B8A8_UNORM",
        &[PatternAtom::Ident("DXGI_FORMAT_R8G8B8A8_UNORM")],
    ),
    (
        "DXGI_FORMAT_R8G8B8A8_UNORM_SRGB",
        &[PatternAtom::Ident("DXGI_FORMAT_R8G8B8A8_UNORM_SRGB")],
    ),
    (
        "MTLPixelFormat::RGBA8Unorm",
        &[
            PatternAtom::Ident("MTLPixelFormat"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("RGBA8Unorm"),
        ],
    ),
    (
        "MTLPixelFormat::RGBA8Unorm_sRGB",
        &[
            PatternAtom::Ident("MTLPixelFormat"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("RGBA8Unorm_sRGB"),
        ],
    ),
    (
        "TextureFormat::Rgba8Unorm",
        &[
            PatternAtom::Ident("TextureFormat"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("Rgba8Unorm"),
        ],
    ),
    (
        "TextureFormat::Rgba8UnormSrgb",
        &[
            PatternAtom::Ident("TextureFormat"),
            PatternAtom::ColonColon,
            PatternAtom::Ident("Rgba8UnormSrgb"),
        ],
    ),
];

const ATLAS_FORBIDDEN_EMPTY_COORDS: &[(&str, &[PatternAtom])] = &[
    (
        "[0i16; 0]",
        &[
            PatternAtom::LBracket,
            PatternAtom::NumberLit("0i16"),
            PatternAtom::Semi,
            PatternAtom::NumberLit("0"),
            PatternAtom::RBracket,
        ],
    ),
    (
        "normalized_coords(&[])",
        &[
            PatternAtom::Ident("normalized_coords"),
            PatternAtom::LParen,
            PatternAtom::Amp,
            PatternAtom::LBracket,
            PatternAtom::RBracket,
            PatternAtom::RParen,
        ],
    ),
    (
        "normalized_coords([])",
        &[
            PatternAtom::Ident("normalized_coords"),
            PatternAtom::LParen,
            PatternAtom::LBracket,
            PatternAtom::RBracket,
            PatternAtom::RParen,
        ],
    ),
    (
        "normalized_coords(&[0; 0])",
        &[
            PatternAtom::Ident("normalized_coords"),
            PatternAtom::LParen,
            PatternAtom::Amp,
            PatternAtom::LBracket,
            PatternAtom::NumberLit("0"),
            PatternAtom::Semi,
            PatternAtom::NumberLit("0"),
            PatternAtom::RBracket,
            PatternAtom::RParen,
        ],
    ),
    (
        "normalized_coords([0; 0])",
        &[
            PatternAtom::Ident("normalized_coords"),
            PatternAtom::LParen,
            PatternAtom::LBracket,
            PatternAtom::NumberLit("0"),
            PatternAtom::Semi,
            PatternAtom::NumberLit("0"),
            PatternAtom::RBracket,
            PatternAtom::RParen,
        ],
    ),
];

fn check_font_pipeline_invariants(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let ui_text_dir = root.join("crates/ui/src/text");
    if ui_text_dir.is_dir() {
        let mut rs_files = Vec::new();
        collect_rs_files(&ui_text_dir, &skip_target_dir, &mut rs_files)?;
        rs_files.sort();
        for path in rs_files {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name.ends_with("_tests.rs") || file_name == "tests.rs" {
                continue;
            }
            let content = read_utf8(&path)?;
            let lexed = lex_rust(&content);
            let prod_tokens = strip_cfg_test_items(&lexed.tokens);
            for tok in &prod_tokens {
                if matches!(&tok.kind, TokenKind::Ident(id) if id == "DARKEN_LUT") {
                    violations.push(Violation {
                        check: "font-pipeline-invariants",
                        path: path.clone(),
                        line: tok.line,
                        col: tok.col,
                        detail: "forbidden `DARKEN_LUT` in `crates/ui/src/text` (coverage contrast belongs in GPU shader)".to_owned(),
                    });
                }
            }
        }
    }

    let desktop_render_src = root.join("crates/platform/desktop_render/src");
    if desktop_render_src.is_dir() {
        let mut rs_files = Vec::new();
        collect_rs_files(&desktop_render_src, &skip_target_dir, &mut rs_files)?;
        rs_files.sort();
        for path in rs_files {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name.ends_with("_tests.rs") || file_name == "tests.rs" {
                continue;
            }
            let content = read_utf8(&path)?;
            let lexed = lex_rust(&content);
            let prod_tokens = strip_cfg_test_items(&lexed.tokens);
            scan_mask_atlas_format_mapping(&path, &prod_tokens, violations);
        }
    }

    let atlas_rs = root.join("crates/ui/src/text/atlas.rs");
    if atlas_rs.is_file() {
        let content = read_utf8(&atlas_rs)?;
        let lexed = lex_rust(&content);
        let prod_tokens = strip_cfg_test_items(&lexed.tokens);
        for idx in 0..prod_tokens.len() {
            for (label, atoms) in ATLAS_FORBIDDEN_EMPTY_COORDS {
                if matches_pattern(&prod_tokens[idx..], atoms) {
                    let tok = &prod_tokens[idx];
                    violations.push(Violation {
                        check: "font-pipeline-invariants",
                        path: atlas_rs.clone(),
                        line: tok.line,
                        col: tok.col,
                        detail: format!(
                            "forbidden hardcoded empty `{label}` in `crates/ui/src/text/atlas.rs`"
                        ),
                    });
                }
            }
        }
    }

    let settings_modal_rs = root.join("crates/kytrix/src/settings/modal.rs");
    if settings_modal_rs.is_file() {
        let content = read_utf8(&settings_modal_rs)?;
        let lexed = lex_rust(&content);
        let prod_tokens = strip_cfg_test_items(&lexed.tokens);
        for tok in &prod_tokens {
            if matches!(&tok.kind, TokenKind::Ident(id) if id == "detail_title_node") {
                violations.push(Violation {
                    check: "font-pipeline-invariants",
                    path: settings_modal_rs.clone(),
                    line: tok.line,
                    col: tok.col,
                    detail:
                        "forbidden `detail_title_node` in `crates/kytrix/src/settings/modal.rs`"
                            .to_owned(),
                });
            }
        }
    }

    Ok(())
}

fn scan_mask_atlas_format_mapping(path: &Path, tokens: &[Token], violations: &mut Vec<Violation>) {
    let mask_atoms = [
        PatternAtom::Ident("AtlasKind"),
        PatternAtom::ColonColon,
        PatternAtom::Ident("Mask"),
    ];
    for idx in 0..tokens.len() {
        if !matches_pattern(&tokens[idx..], &mask_atoms) {
            continue;
        }
        let body_start = idx + mask_atoms.len();
        let body_end = find_mask_arm_or_branch_end(tokens, body_start);
        let arm_tokens = &tokens[body_start..body_end];
        for k in 0..arm_tokens.len() {
            for (label, fmt_atoms) in MASK_ATLAS_FORBIDDEN_FORMATS {
                if matches_pattern(&arm_tokens[k..], fmt_atoms) {
                    let tok = &arm_tokens[k];
                    violations.push(Violation {
                        check: "font-pipeline-invariants",
                        path: path.to_path_buf(),
                        line: tok.line,
                        col: tok.col,
                        detail: format!(
                            "forbidden `AtlasKind::Mask` mapping to RGBA8 format `{label}` (must use R8Unorm / DXGI_FORMAT_R8_UNORM)"
                        ),
                    });
                }
            }
        }
    }
}

fn looks_like_tuple_pattern_before_fat_arrow(tokens: &[Token]) -> bool {
    let mut paren_depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate() {
        match tok.kind {
            TokenKind::LParen => paren_depth += 1,
            TokenKind::RParen => {
                if paren_depth == 0 {
                    return matches!(
                        tokens.get(idx + 1).map(|t| &t.kind),
                        Some(TokenKind::FatArrow)
                    ) || matches!(
                        tokens.get(idx + 1).map(|t| &t.kind),
                        Some(TokenKind::Ident(id)) if id == "if"
                    );
                }
                paren_depth -= 1;
            }
            TokenKind::LBrace | TokenKind::RBrace | TokenKind::Semi | TokenKind::FatArrow => {
                return false;
            }
            _ => {}
        }
    }
    false
}

fn find_mask_arm_or_branch_end(tokens: &[Token], start: usize) -> usize {
    let mut brace_depth = 0usize;
    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut saw_top_brace = false;
    let mut idx = start;
    while idx < tokens.len() {
        match &tokens[idx].kind {
            TokenKind::LBrace => {
                brace_depth += 1;
                saw_top_brace = true;
            }
            TokenKind::RBrace => {
                if brace_depth == 0 {
                    return idx;
                }
                brace_depth -= 1;
                if brace_depth == 0 && saw_top_brace {
                    return idx + 1;
                }
            }
            TokenKind::LParen => paren_depth += 1,
            TokenKind::RParen => {
                if paren_depth == 0 {
                    let continues = matches!(
                        tokens.get(idx + 1).map(|t| &t.kind),
                        Some(TokenKind::LBrace | TokenKind::FatArrow | TokenKind::OtherPunct)
                    ) || matches!(
                        tokens.get(idx + 1).map(|t| &t.kind),
                        Some(TokenKind::Ident(id)) if id == "if"
                    );
                    if !continues {
                        return idx;
                    }
                } else {
                    paren_depth -= 1;
                }
            }
            TokenKind::LBracket => bracket_depth += 1,
            TokenKind::RBracket => {
                if bracket_depth == 0 {
                    return idx;
                }
                bracket_depth -= 1;
            }
            TokenKind::Comma if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                if !looks_like_tuple_pattern_before_fat_arrow(&tokens[idx + 1..]) {
                    return idx;
                }
            }
            TokenKind::Semi if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                return idx;
            }
            TokenKind::Ident(id) if brace_depth == 0 && id == "else" => {
                return idx;
            }
            _ => {}
        }
        idx += 1;
    }
    tokens.len()
}

struct CfgAttribute {
    end: usize,
    is_inner: bool,
    is_test: bool,
}

fn strip_cfg_test_items(tokens: &[Token]) -> Vec<Token> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut idx = 0usize;
    while idx < tokens.len() {
        if let Some(attr) = parse_cfg_attribute(tokens, idx, false) {
            if attr.is_test {
                idx = if attr.is_inner {
                    skip_enclosing_block(tokens, attr.end)
                } else {
                    skip_annotated_item(tokens, attr.end)
                };
                continue;
            }
            out.extend_from_slice(&tokens[idx..attr.end]);
            idx = attr.end;
            continue;
        }
        out.push(tokens[idx].clone());
        idx += 1;
    }
    out
}

fn parse_cfg_attribute(
    tokens: &[Token],
    start: usize,
    flag_any_branch: bool,
) -> Option<CfgAttribute> {
    if !matches!(tokens.get(start).map(|t| &t.kind), Some(TokenKind::Pound)) {
        return None;
    }
    let (is_inner, bracket_idx) = match tokens.get(start + 1).map(|t| &t.kind) {
        Some(TokenKind::LBracket) => (false, start + 1),
        Some(TokenKind::Bang)
            if matches!(
                tokens.get(start + 2).map(|t| &t.kind),
                Some(TokenKind::LBracket)
            ) =>
        {
            (true, start + 2)
        }
        _ => return None,
    };
    let attr_name = match tokens.get(bracket_idx + 1).map(|t| &t.kind) {
        Some(TokenKind::Ident(name)) if name == "cfg" || name == "cfg_attr" => name.as_str(),
        _ => return None,
    };
    let bracket_end = find_matching_bracket(tokens, bracket_idx)?;
    let inner = &tokens[bracket_idx + 2..bracket_end];
    if !matches!(inner.first().map(|t| &t.kind), Some(TokenKind::LParen)) {
        return Some(CfgAttribute {
            end: bracket_end + 1,
            is_inner,
            is_test: false,
        });
    }
    let paren_end = find_matching_paren(inner, 0)?;
    let pred_tokens = &inner[1..paren_end];
    let is_test = if attr_name == "cfg_attr" {
        let first_arg = split_top_level_commas(pred_tokens)
            .into_iter()
            .next()
            .unwrap_or(&[]);
        cfg_predicate_is_test(first_arg, flag_any_branch)
    } else {
        cfg_predicate_is_test(pred_tokens, flag_any_branch)
    };
    Some(CfgAttribute {
        end: bracket_end + 1,
        is_inner,
        is_test,
    })
}

fn skip_enclosing_block(tokens: &[Token], mut idx: usize) -> usize {
    let mut brace_depth = 0usize;
    while idx < tokens.len() {
        match tokens[idx].kind {
            TokenKind::LBrace => brace_depth += 1,
            TokenKind::RBrace => {
                if brace_depth == 0 {
                    return idx;
                }
                brace_depth -= 1;
            }
            _ => {}
        }
        idx += 1;
    }
    tokens.len()
}

fn cfg_predicate_is_test(tokens: &[Token], flag_any_branch: bool) -> bool {
    if tokens.len() == 1 {
        return matches!(&tokens[0].kind, TokenKind::Ident(id) if id == "test");
    }
    let Some(TokenKind::Ident(head)) = tokens.first().map(|t| &t.kind) else {
        return false;
    };
    if !matches!(tokens.get(1).map(|t| &t.kind), Some(TokenKind::LParen)) {
        return false;
    }
    let Some(end) = find_matching_paren(tokens, 1) else {
        return false;
    };
    let args = split_top_level_commas(&tokens[2..end]);
    match head.as_str() {
        "all" => args
            .into_iter()
            .any(|arg| cfg_predicate_is_test(arg, flag_any_branch)),
        "any" => {
            !args.is_empty()
                && if flag_any_branch {
                    args.into_iter()
                        .any(|arg| cfg_predicate_is_test(arg, flag_any_branch))
                } else {
                    args.into_iter()
                        .all(|arg| cfg_predicate_is_test(arg, flag_any_branch))
                }
        }
        _ => false,
    }
}

fn split_top_level_commas(tokens: &[Token]) -> Vec<&[Token]> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (idx, tok) in tokens.iter().enumerate() {
        match tok.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace => depth += 1,
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Comma if depth == 0 => {
                parts.push(&tokens[start..idx]);
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

fn skip_annotated_item(tokens: &[Token], mut idx: usize) -> usize {
    while idx < tokens.len()
        && matches!(tokens[idx].kind, TokenKind::Pound)
        && matches!(
            tokens.get(idx + 1).map(|t| &t.kind),
            Some(TokenKind::LBracket)
        )
    {
        if let Some(end) = find_matching_bracket(tokens, idx + 1) {
            idx = end + 1;
        } else {
            return tokens.len();
        }
    }

    let mut paren_depth = 0usize;
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;

    while idx < tokens.len() {
        match tokens[idx].kind {
            TokenKind::LParen => paren_depth += 1,
            TokenKind::RParen => paren_depth = paren_depth.saturating_sub(1),
            TokenKind::LBracket => bracket_depth += 1,
            TokenKind::RBracket => bracket_depth = bracket_depth.saturating_sub(1),
            TokenKind::LBrace => brace_depth += 1,
            TokenKind::RBrace => {
                brace_depth = brace_depth.saturating_sub(1);
                if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 {
                    return idx + 1;
                }
            }
            TokenKind::Semi if brace_depth == 0 && paren_depth == 0 && bracket_depth == 0 => {
                return idx + 1;
            }
            _ => {}
        }
        idx += 1;
    }
    tokens.len()
}

fn find_matching_paren(tokens: &[Token], open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate().skip(open_idx) {
        match tok.kind {
            TokenKind::LParen => depth += 1,
            TokenKind::RParen => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn find_matching_bracket(tokens: &[Token], open_idx: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (idx, tok) in tokens.iter().enumerate().skip(open_idx) {
        match tok.kind {
            TokenKind::LBracket => depth += 1,
            TokenKind::RBracket => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(idx);
                }
            }
            _ => {}
        }
    }
    None
}

fn is_svg_path_literal(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.strip_suffix("svg").is_some_and(|p| p.ends_with('.'))
}

fn is_svg_extension_only(value: &str) -> bool {
    value.len() == 4 && value.starts_with('.') && value[1..].eq_ignore_ascii_case("svg")
}

fn is_allowed_icon_prefix(value: &str) -> bool {
    let norm = value.replace('\\', "/");
    ALLOWED_ICON_SVG_PREFIXES.iter().any(|prefix| {
        norm.strip_prefix(prefix)
            .is_some_and(|rest| !rest.split('/').any(|seg| seg == ".."))
    })
}

fn check_icon_rs_svgs(path: &Path, tokens: &[Token], violations: &mut Vec<Violation>) {
    for_each_include_macro(tokens, |macro_tok, args| {
        let mut saw_prefix = false;
        let mut bad_literal = false;
        for tok in args {
            if let TokenKind::StringLit(lit) = &tok.kind {
                if is_allowed_icon_prefix(lit) {
                    saw_prefix = true;
                } else if !is_svg_extension_only(lit)
                    && (lit.contains('/')
                        || lit.contains('\\')
                        || lit.contains("..")
                        || is_svg_path_literal(lit))
                {
                    bad_literal = true;
                }
            }
        }
        if !saw_prefix || bad_literal {
            violations.push(Violation {
                check: "svg-assets",
                path: path.to_path_buf(),
                line: macro_tok.line,
                col: macro_tok.col,
                detail: "icon.rs `include_str!`/`include_bytes!` must load only from `assets/phosphor-icons/assets/regular/`, `assets/chart/`, or `assets/branding/`".to_owned(),
            });
        }
    });

    for tok in tokens {
        if let TokenKind::StringLit(lit) = &tok.kind {
            let norm = lit.replace('\\', "/");
            if (norm.contains("assets/") || is_svg_path_literal(&norm))
                && !is_svg_extension_only(&norm)
                && !is_allowed_icon_prefix(&norm)
            {
                violations.push(Violation {
                    check: "svg-assets",
                    path: path.to_path_buf(),
                    line: tok.line,
                    col: tok.col,
                    detail: format!("forbidden asset/svg literal `{lit}` in `icon.rs`"),
                });
            }
        }
    }
}

fn is_allowed_brand_svg_path(value: &str) -> bool {
    let norm = value.replace('\\', "/");
    let Some(rest) = norm.strip_prefix("../../../assets/branding/") else {
        return false;
    };
    !rest.contains('/')
        && !rest.contains("..")
        && rest.starts_with("kytrix_")
        && is_svg_path_literal(rest)
}

fn check_brand_rs_svgs(path: &Path, tokens: &[Token], violations: &mut Vec<Violation>) {
    for_each_include_macro(tokens, |macro_tok, args| {
        let literals: Vec<&str> = args
            .iter()
            .filter_map(|t| match &t.kind {
                TokenKind::StringLit(s) => Some(s.as_str()),
                _ => None,
            })
            .collect();
        let valid = literals.len() == 1 && is_allowed_brand_svg_path(literals[0]);
        if !valid {
            violations.push(Violation {
                check: "svg-assets",
                path: path.to_path_buf(),
                line: macro_tok.line,
                col: macro_tok.col,
                detail: "brand.rs `include_str!`/`include_bytes!` must load only `assets/branding/kytrix_*.svg`".to_owned(),
            });
        }
    });

    for tok in tokens {
        if let TokenKind::StringLit(lit) = &tok.kind
            && (is_svg_path_literal(lit) || lit.replace('\\', "/").contains("assets/"))
            && !is_allowed_brand_svg_path(lit)
        {
            violations.push(Violation {
                check: "svg-assets",
                path: path.to_path_buf(),
                line: tok.line,
                col: tok.col,
                detail: format!("forbidden svg/asset literal `{lit}` in `brand.rs`"),
            });
        }
    }
}

fn check_other_rs_svgs(path: &Path, tokens: &[Token], violations: &mut Vec<Violation>) {
    for_each_include_macro(tokens, |macro_tok, args| {
        let has_svg = args.iter().any(|t| match &t.kind {
            TokenKind::StringLit(s) => is_svg_path_literal(s),
            _ => false,
        });
        if has_svg {
            violations.push(Violation {
                check: "svg-assets",
                path: path.to_path_buf(),
                line: macro_tok.line,
                col: macro_tok.col,
                detail: "forbidden `.svg` include outside `icon.rs` / `brand.rs`".to_owned(),
            });
        }
    });

    for tok in tokens {
        if let TokenKind::StringLit(lit) = &tok.kind
            && is_svg_path_literal(lit)
        {
            violations.push(Violation {
                check: "svg-assets",
                path: path.to_path_buf(),
                line: tok.line,
                col: tok.col,
                detail: format!("forbidden `.svg` path literal `{lit}`"),
            });
        }
    }
}

fn for_each_include_macro(tokens: &[Token], mut visitor: impl FnMut(&Token, &[Token])) {
    let mut idx = 0usize;
    while idx + 2 < tokens.len() {
        let is_include = matches!(
            &tokens[idx].kind,
            TokenKind::Ident(id) if id == "include_str" || id == "include_bytes"
        );
        if is_include
            && matches!(tokens[idx + 1].kind, TokenKind::Bang)
            && matches!(tokens[idx + 2].kind, TokenKind::LParen)
            && let Some(end) = find_matching_paren(tokens, idx + 2)
        {
            visitor(&tokens[idx], &tokens[idx + 3..end]);
            idx = end + 1;
            continue;
        }
        idx += 1;
    }
}

fn read_dir_sorted(dir: &Path) -> Result<Vec<PathBuf>, AuditError> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).map_err(|source| AuditError::Io {
        path: dir.to_path_buf(),
        source,
    })? {
        let entry = entry.map_err(|source| AuditError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        entries.push(entry.path());
    }
    entries.sort();
    Ok(entries)
}

fn collect_rs_files(
    dir: &Path,
    skip_dir: &dyn Fn(&Path) -> bool,
    out: &mut Vec<PathBuf>,
) -> Result<(), AuditError> {
    collect_files_with_ext(dir, "rs", skip_dir, out)
}

fn collect_files_with_ext(
    dir: &Path,
    ext: &str,
    skip_dir: &dyn Fn(&Path) -> bool,
    out: &mut Vec<PathBuf>,
) -> Result<(), AuditError> {
    for path in read_dir_sorted(dir)? {
        if path.is_dir() {
            if !skip_dir(&path) {
                collect_files_with_ext(&path, ext, skip_dir, out)?;
            }
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(path);
        }
    }
    Ok(())
}

fn read_utf8(path: &Path) -> Result<String, AuditError> {
    fs::read_to_string(path).map_err(|source| AuditError::Io {
        path: path.to_path_buf(),
        source,
    })
}

struct Cursor<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    line: usize,
    col: usize,
}

impl<'a> Cursor<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            line: 1,
            col: 1,
        }
    }

    fn is_eof(&self) -> bool {
        self.pos >= self.bytes.len()
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn bump_byte(&mut self) -> Option<u8> {
        let b = self.bytes.get(self.pos).copied()?;
        self.pos += 1;
        if b == b'\n' {
            self.line += 1;
            self.col = 1;
        } else {
            self.col += 1;
        }
        Some(b)
    }

    fn bump_char(&mut self) -> Option<char> {
        let rest = &self.src[self.pos..];
        let ch = rest.chars().next()?;
        let len = ch.len_utf8();
        for _ in 0..len {
            self.bump_byte();
        }
        Some(ch)
    }
}

fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_alphabetic()
}

fn is_ident_continue(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

fn lex_rust(src: &str) -> LexedFile {
    let mut cursor = Cursor::new(src);
    let mut comments = Vec::new();
    let mut tokens = Vec::new();

    while !cursor.is_eof() {
        let line = cursor.line;
        let col = cursor.col;
        let Some(b) = cursor.peek() else {
            break;
        };

        if b.is_ascii_whitespace() {
            cursor.bump_byte();
            continue;
        }

        if b == b'/' && cursor.peek_at(1) == Some(b'/') {
            comments.push(CommentSpan {
                line,
                col,
                kind: CommentKind::Line,
            });
            cursor.bump_byte();
            cursor.bump_byte();
            while let Some(next_b) = cursor.peek() {
                if next_b == b'\n' {
                    break;
                }
                cursor.bump_byte();
            }
            continue;
        }

        if b == b'/' && cursor.peek_at(1) == Some(b'*') {
            comments.push(CommentSpan {
                line,
                col,
                kind: CommentKind::Block,
            });
            cursor.bump_byte();
            cursor.bump_byte();
            let mut depth = 1usize;
            while !cursor.is_eof() && depth > 0 {
                if cursor.peek() == Some(b'/') && cursor.peek_at(1) == Some(b'*') {
                    cursor.bump_byte();
                    cursor.bump_byte();
                    depth += 1;
                } else if cursor.peek() == Some(b'*') && cursor.peek_at(1) == Some(b'/') {
                    cursor.bump_byte();
                    cursor.bump_byte();
                    depth -= 1;
                } else {
                    cursor.bump_byte();
                }
            }
            continue;
        }

        if let Some(lit) = try_lex_raw_string(&mut cursor) {
            tokens.push(Token {
                kind: TokenKind::StringLit(lit),
                line,
                col,
            });
            continue;
        }

        if (b == b'b' || b == b'c') && cursor.peek_at(1) == Some(b'"') {
            cursor.bump_byte();
            let lit = lex_quoted_string(&mut cursor);
            tokens.push(Token {
                kind: TokenKind::StringLit(lit),
                line,
                col,
            });
            continue;
        }

        if b == b'"' {
            let lit = lex_quoted_string(&mut cursor);
            tokens.push(Token {
                kind: TokenKind::StringLit(lit),
                line,
                col,
            });
            continue;
        }

        if b == b'b' && cursor.peek_at(1) == Some(b'\'') {
            cursor.bump_byte();
            lex_char_or_lifetime(&mut cursor);
            tokens.push(Token {
                kind: TokenKind::OtherLit,
                line,
                col,
            });
            continue;
        }

        if b == b'\'' {
            let is_char = lex_char_or_lifetime(&mut cursor);
            tokens.push(Token {
                kind: if is_char {
                    TokenKind::OtherLit
                } else {
                    TokenKind::OtherPunct
                },
                line,
                col,
            });
            continue;
        }

        if b.is_ascii_digit() {
            let start = cursor.pos;
            while let Some(next_b) = cursor.peek() {
                if next_b.is_ascii_alphanumeric() || next_b == b'_' {
                    cursor.bump_byte();
                } else {
                    break;
                }
            }
            tokens.push(Token {
                kind: TokenKind::NumberLit(cursor.src[start..cursor.pos].to_owned()),
                line,
                col,
            });
            continue;
        }

        if b == b'r'
            && cursor.peek_at(1) == Some(b'#')
            && cursor
                .src
                .get(cursor.pos + 2..)
                .and_then(|s| s.chars().next())
                .is_some_and(is_ident_start)
        {
            cursor.bump_byte();
            cursor.bump_byte();
            let ident = lex_ident(&mut cursor);
            tokens.push(Token {
                kind: TokenKind::Ident(ident),
                line,
                col,
            });
            continue;
        }

        let rest = &cursor.src[cursor.pos..];
        if let Some(first_ch) = rest.chars().next()
            && is_ident_start(first_ch)
        {
            let ident = lex_ident(&mut cursor);
            tokens.push(Token {
                kind: TokenKind::Ident(ident),
                line,
                col,
            });
            continue;
        }

        let kind = match b {
            b':' if cursor.peek_at(1) == Some(b':') => {
                cursor.bump_byte();
                cursor.bump_byte();
                TokenKind::ColonColon
            }
            b'.' if cursor.peek_at(1) == Some(b'.') => {
                cursor.bump_byte();
                cursor.bump_byte();
                if cursor.peek() == Some(b'=') {
                    cursor.bump_byte();
                }
                TokenKind::OtherPunct
            }
            b'.' => {
                cursor.bump_byte();
                TokenKind::Dot
            }
            b'=' if cursor.peek_at(1) == Some(b'=') => {
                cursor.bump_byte();
                cursor.bump_byte();
                TokenKind::OtherPunct
            }
            b'=' if cursor.peek_at(1) == Some(b'>') => {
                cursor.bump_byte();
                cursor.bump_byte();
                TokenKind::FatArrow
            }
            b'=' => {
                cursor.bump_byte();
                TokenKind::Eq
            }
            b'&' if cursor.peek_at(1) == Some(b'&') => {
                cursor.bump_byte();
                cursor.bump_byte();
                TokenKind::OtherPunct
            }
            b'&' => {
                cursor.bump_byte();
                TokenKind::Amp
            }
            b'!' if cursor.peek_at(1) == Some(b'=') => {
                cursor.bump_byte();
                cursor.bump_byte();
                TokenKind::OtherPunct
            }
            b'!' => {
                cursor.bump_byte();
                TokenKind::Bang
            }
            b'(' => {
                cursor.bump_byte();
                TokenKind::LParen
            }
            b')' => {
                cursor.bump_byte();
                TokenKind::RParen
            }
            b'{' => {
                cursor.bump_byte();
                TokenKind::LBrace
            }
            b'}' => {
                cursor.bump_byte();
                TokenKind::RBrace
            }
            b'[' => {
                cursor.bump_byte();
                TokenKind::LBracket
            }
            b']' => {
                cursor.bump_byte();
                TokenKind::RBracket
            }
            b'#' => {
                cursor.bump_byte();
                TokenKind::Pound
            }
            b';' => {
                cursor.bump_byte();
                TokenKind::Semi
            }
            b',' => {
                cursor.bump_byte();
                TokenKind::Comma
            }
            _ => {
                cursor.bump_char();
                TokenKind::OtherPunct
            }
        };

        tokens.push(Token { kind, line, col });
    }

    LexedFile { comments, tokens }
}

fn try_lex_raw_string(cursor: &mut Cursor<'_>) -> Option<String> {
    let prefix_len = match (cursor.peek(), cursor.peek_at(1)) {
        (Some(b'b'), Some(b'r')) | (Some(b'c'), Some(b'r')) => 2usize,
        (Some(b'r'), _) => 1usize,
        _ => return None,
    };

    let mut hashes = 0usize;
    while cursor.peek_at(prefix_len + hashes) == Some(b'#') {
        hashes += 1;
    }
    if cursor.peek_at(prefix_len + hashes) != Some(b'"') {
        return None;
    }

    for _ in 0..(prefix_len + hashes + 1) {
        cursor.bump_byte();
    }

    let content_start = cursor.pos;
    while !cursor.is_eof() {
        if cursor.peek() == Some(b'"') {
            let mut matched = 0usize;
            while matched < hashes && cursor.peek_at(1 + matched) == Some(b'#') {
                matched += 1;
            }
            if matched == hashes {
                let content_end = cursor.pos;
                for _ in 0..(1 + hashes) {
                    cursor.bump_byte();
                }
                return Some(cursor.src[content_start..content_end].to_owned());
            }
        }
        cursor.bump_byte();
    }

    Some(cursor.src[content_start..].to_owned())
}

fn lex_quoted_string(cursor: &mut Cursor<'_>) -> String {
    cursor.bump_byte();
    let content_start = cursor.pos;
    let mut escaped = false;
    while let Some(b) = cursor.peek() {
        if escaped {
            escaped = false;
            cursor.bump_byte();
        } else if b == b'\\' {
            escaped = true;
            cursor.bump_byte();
        } else if b == b'"' {
            let content_end = cursor.pos;
            cursor.bump_byte();
            return cursor.src[content_start..content_end].to_owned();
        } else {
            cursor.bump_byte();
        }
    }
    cursor.src[content_start..].to_owned()
}

fn lex_char_or_lifetime(cursor: &mut Cursor<'_>) -> bool {
    cursor.bump_byte();
    let Some(next_b) = cursor.peek() else {
        return false;
    };
    if next_b == b'\\' {
        cursor.bump_byte();
        cursor.bump_char();
        while let Some(b) = cursor.peek() {
            if b == b'\n' || b == b'\r' {
                break;
            }
            if b == b'\'' {
                cursor.bump_byte();
                break;
            }
            cursor.bump_byte();
        }
        return true;
    }

    let rest = &cursor.src[cursor.pos..];
    if let Some(ch) = rest.chars().next()
        && ch != '\''
        && ch != '\n'
        && ch != '\r'
        && cursor.peek_at(ch.len_utf8()) == Some(b'\'')
    {
        cursor.bump_char();
        cursor.bump_byte();
        return true;
    }

    false
}

fn lex_ident(cursor: &mut Cursor<'_>) -> String {
    let start = cursor.pos;
    while let Some(ch) = cursor.src[cursor.pos..].chars().next() {
        if is_ident_continue(ch) {
            cursor.bump_char();
        } else {
            break;
        }
    }
    cursor.src[start..cursor.pos].to_owned()
}

const PROST_FORBIDDEN_CRATES: &[&str] = &[
    "crates/data/kytrix_client",
    "crates/data/kytrix_model",
    "crates/kytrix",
];

const BANNED_LEGACY_PROTOCOL_SYMBOLS: &[&str] = &[
    "WalletKind",
    "AccountWalletKind",
    "CopyWalletAddress",
    "TopicLimitExceeded",
    "financial_index_topic_limit",
    "entitlement_catalog",
    "financial_indices",
    "cryptocurrency_etf",
    "financial_calendar",
    "global_shipping_chokepoint",
    "ethereum_wallet_monitoring",
    "solana_wallet_monitoring",
    "coin_market_cap_fear_and_greed_index",
];

const PUSH_UPGRADED_WIDGET_SRC_DIRS: &[&str] = &[
    "crates/widgets/crypto_etf/src",
    "crates/widgets/economic_calendar/src",
    "crates/widgets/fear_and_greed/src",
    "crates/widgets/pentagon_pizza_index/src",
    "crates/widgets/market_indices/src",
];

fn contains_word(haystack: &str, needle: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0usize;
    while let Some(offset) = haystack[start..].find(needle) {
        let pos = start + offset;
        let end = pos + needle.len();
        let left_ok =
            pos == 0 || !(bytes[pos - 1].is_ascii_alphanumeric() || bytes[pos - 1] == b'_');
        let right_ok =
            end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if left_ok && right_ok {
            return true;
        }
        start = pos + 1;
        while start < bytes.len() && !haystack.is_char_boundary(start) {
            start += 1;
        }
    }
    false
}

fn check_kytrix_protocol_alignment(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), AuditError> {
    let mut manifests = Vec::new();
    let root_manifest = root.join("Cargo.toml");
    if root_manifest.is_file() {
        manifests.push(root_manifest);
    }
    manifests.extend(collect_workspace_manifests(root)?);
    for manifest in manifests {
        let content = read_utf8(&manifest)?;
        for (idx, raw_line) in content.lines().enumerate() {
            let code = strip_toml_line_comment(raw_line).trim();
            if !code.is_empty() && contains_word(code, "kytrix_proto") {
                violations.push(Violation {
                    check: "kytrix-protocol-alignment",
                    path: manifest.clone(),
                    line: idx + 1,
                    col: 1,
                    detail: "forbidden `kytrix_proto` reference in `Cargo.toml`".to_owned(),
                });
            }
        }
    }

    for rel_dir in PROST_FORBIDDEN_CRATES {
        let crate_dir = root.join(rel_dir);
        if !crate_dir.is_dir() {
            continue;
        }
        let manifest = crate_dir.join("Cargo.toml");
        if manifest.is_file() {
            let content = read_utf8(&manifest)?;
            for (idx, raw_line) in content.lines().enumerate() {
                let code = strip_toml_line_comment(raw_line).trim();
                if !code.is_empty() && contains_word(code, "prost") {
                    violations.push(Violation {
                        check: "kytrix-protocol-alignment",
                        path: manifest.clone(),
                        line: idx + 1,
                        col: 1,
                        detail: format!("forbidden `prost` reference in `{rel_dir}/Cargo.toml`"),
                    });
                }
            }
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&crate_dir, &skip_target_dir, &mut rs_files)?;
        rs_files.sort();
        for path in rs_files {
            let content = read_utf8(&path)?;
            let lexed = lex_rust(&content);
            for tok in &lexed.tokens {
                if matches!(&tok.kind, TokenKind::Ident(id) if id == "prost") {
                    violations.push(Violation {
                        check: "kytrix-protocol-alignment",
                        path: path.clone(),
                        line: tok.line,
                        col: tok.col,
                        detail: format!("forbidden `prost` reference in `{rel_dir}`"),
                    });
                }
            }
        }
    }

    let crates_dir = root.join("crates");
    if crates_dir.is_dir() {
        let mut rs_files = Vec::new();
        collect_rs_files(
            &crates_dir,
            &|p| skip_target_dir(p) || is_excluded_submodule(root, p),
            &mut rs_files,
        )?;
        rs_files.sort();
        for path in rs_files {
            if !is_under_crate_src(root, &path) {
                continue;
            }
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name.ends_with("_tests.rs") || file_name == "tests.rs" {
                continue;
            }
            let content = read_utf8(&path)?;
            let lexed = lex_rust(&content);
            let prod_tokens = strip_cfg_test_items(&lexed.tokens);
            for tok in &prod_tokens {
                match &tok.kind {
                    TokenKind::Ident(id)
                        if BANNED_LEGACY_PROTOCOL_SYMBOLS.contains(&id.as_str()) =>
                    {
                        violations.push(Violation {
                            check: "kytrix-protocol-alignment",
                            path: path.clone(),
                            line: tok.line,
                            col: tok.col,
                            detail: format!("forbidden legacy protocol symbol `{id}`"),
                        });
                    }
                    TokenKind::StringLit(lit) => {
                        for sym in BANNED_LEGACY_PROTOCOL_SYMBOLS {
                            if contains_word(lit, sym) {
                                violations.push(Violation {
                                    check: "kytrix-protocol-alignment",
                                    path: path.clone(),
                                    line: tok.line,
                                    col: tok.col,
                                    detail: format!(
                                        "forbidden legacy protocol symbol `{sym}` in string literal"
                                    ),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let client_src = root.join("crates/data/kytrix_client/src");
    if client_src.is_dir() {
        let mut rs_files = Vec::new();
        collect_rs_files(&client_src, &skip_target_dir, &mut rs_files)?;
        rs_files.sort();
        for path in rs_files {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name.ends_with("_tests.rs") || file_name == "tests.rs" {
                continue;
            }
            let content = read_utf8(&path)?;
            let lexed = lex_rust(&content);
            let prod_tokens = strip_cfg_test_items(&lexed.tokens);
            for idx in 0..prod_tokens.len() {
                let tok = &prod_tokens[idx];
                if let TokenKind::StringLit(lit) = &tok.kind {
                    if lit.contains("/dashboard#") {
                        violations.push(Violation {
                            check: "kytrix-protocol-alignment",
                            path: path.clone(),
                            line: tok.line,
                            col: tok.col,
                            detail: "forbidden `/dashboard#` legacy handoff URL in `crates/data/kytrix_client/src`".to_owned(),
                        });
                    }
                    if lit.contains("resource=") {
                        violations.push(Violation {
                            check: "kytrix-protocol-alignment",
                            path: path.clone(),
                            line: tok.line,
                            col: tok.col,
                            detail: "forbidden `resource=` legacy OAuth parameter in `crates/data/kytrix_client/src`".to_owned(),
                        });
                    }
                }
                if idx + 2 < prod_tokens.len()
                    && matches!(prod_tokens[idx].kind, TokenKind::LParen)
                    && matches!(&prod_tokens[idx + 1].kind, TokenKind::StringLit(lit) if lit == "resource")
                    && matches!(prod_tokens[idx + 2].kind, TokenKind::Comma)
                {
                    violations.push(Violation {
                        check: "kytrix-protocol-alignment",
                        path: path.clone(),
                        line: tok.line,
                        col: tok.col,
                        detail: "forbidden `\"resource\"` legacy OAuth query/form pair in `crates/data/kytrix_client/src`".to_owned(),
                    });
                }
            }
        }
    }

    for rel_dir in PUSH_UPGRADED_WIDGET_SRC_DIRS {
        let dir = root.join(rel_dir);
        if !dir.is_dir() {
            continue;
        }
        let mut rs_files = Vec::new();
        collect_rs_files(&dir, &skip_target_dir, &mut rs_files)?;
        rs_files.sort();
        for path in rs_files {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if file_name.ends_with("_tests.rs") || file_name == "tests.rs" {
                continue;
            }
            let content = read_utf8(&path)?;
            let lexed = lex_rust(&content);
            let prod_tokens = strip_cfg_test_items(&lexed.tokens);
            for tok in &prod_tokens {
                if matches!(&tok.kind, TokenKind::Ident(id) if id == "REFRESH_INTERVAL") {
                    violations.push(Violation {
                        check: "kytrix-protocol-alignment",
                        path: path.clone(),
                        line: tok.line,
                        col: tok.col,
                        detail: format!(
                            "forbidden `REFRESH_INTERVAL` in push-upgraded widget `{rel_dir}`"
                        ),
                    });
                }
            }
        }
    }

    Ok(())
}
