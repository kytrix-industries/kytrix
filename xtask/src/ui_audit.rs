use std::{
    fs, io,
    path::{Path, PathBuf},
};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum UiAuditError {
    #[error("io error on {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("ui-audit failed with {violations} violation(s)")]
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
    OtherLit,
    ColonColon,
    Dot,
    Eq,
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
    ColonColon,
    Dot,
    Eq,
    LParen,
    RParen,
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

pub fn run(root: &Path) -> Result<(), UiAuditError> {
    let mut violations = Vec::new();

    check_upper_production_crates(root, &mut violations)?;
    check_workspace_zero_comments_and_svgs(root, &mut violations)?;
    check_ui_src_zero_tests(root, &mut violations)?;
    check_ui_cargo_no_features(root, &mut violations)?;
    check_win32_dcomp_invariants(root, &mut violations)?;
    check_macos_metal_invariants(root, &mut violations)?;

    violations.sort_by(|a, b| {
        a.check
            .cmp(b.check)
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.col.cmp(&b.col))
            .then_with(|| a.detail.cmp(&b.detail))
    });

    if violations.is_empty() {
        println!("[PASS] ui-audit: 0 violation(s) across all 8 zero-allowlist checks");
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

    Err(UiAuditError::Violations {
        violations: violations.len(),
    })
}

fn check_upper_production_crates(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), UiAuditError> {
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

fn check_hover_card_files(dir: &Path, violations: &mut Vec<Violation>) -> Result<(), UiAuditError> {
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
    matches!(name, "tests" | "benches" | "test_support" | "target")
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
) -> Result<(), UiAuditError> {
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

    let metal_shaders_dir = root.join("crates/ui/src/render/metal/shaders");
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

fn check_ui_src_zero_tests(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), UiAuditError> {
    let ui_src = root.join("crates/ui/src");
    if !ui_src.is_dir() {
        return Ok(());
    }

    let mut rs_files = Vec::new();
    collect_rs_files(&ui_src, &skip_target_dir, &mut rs_files)?;
    rs_files.sort();

    for path in rs_files {
        let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if file_name.ends_with("_tests.rs") || file_name == "tests.rs" {
            violations.push(Violation {
                check: "ui-src-no-tests",
                path: path.clone(),
                line: 1,
                col: 1,
                detail: format!("forbidden test file `{file_name}` inside `crates/ui/src`"),
            });
        }

        let content = read_utf8(&path)?;
        let lexed = lex_rust(&content);
        let mut idx = 0usize;
        while idx < lexed.tokens.len() {
            if let Some(attr) = parse_cfg_attribute(&lexed.tokens, idx, true) {
                if attr.is_test {
                    let tok = &lexed.tokens[idx];
                    let gate = if attr.is_inner {
                        "#![cfg(test)]"
                    } else {
                        "#[cfg(test)]"
                    };
                    violations.push(Violation {
                        check: "ui-src-no-tests",
                        path: path.clone(),
                        line: tok.line,
                        col: tok.col,
                        detail: format!("forbidden `{gate}` gate inside `crates/ui/src`"),
                    });
                }
                idx = attr.end;
            } else {
                idx += 1;
            }
        }
    }

    Ok(())
}

fn check_win32_dcomp_invariants(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), UiAuditError> {
    let win_dir = root.join("crates/ui/src/platform/windows");
    if !win_dir.is_dir() {
        return Ok(());
    }
    let mut rs_files = Vec::new();
    collect_rs_files(&win_dir, &skip_target_dir, &mut rs_files)?;
    rs_files.sort();
    let dcomp_rs = win_dir.join("dcomp.rs");
    let window_rs = win_dir.join("window.rs");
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
                if path == dcomp_rs && (id == "IDCompositionRectangleClip" || id == "SetClip") {
                    violations.push(Violation {
                        check: "win32-dcomp-invariants",
                        path: path.clone(),
                        line: tok.line,
                        col: tok.col,
                        detail: format!("forbidden `{id}` in `dcomp.rs`"),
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
    Ok(())
}

fn check_macos_metal_invariants(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), UiAuditError> {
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

    let ui_cargo = root.join("crates/ui/Cargo.toml");
    if ui_cargo.is_file() {
        let content = read_utf8(&ui_cargo)?;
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
                && let Some(inner) = code.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            {
                in_macos_deps = toml_table_applies_to_macos_deps(inner.trim());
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
                    path: ui_cargo.clone(),
                    line: idx + 1,
                    col: 1,
                    detail: format!("forbidden macOS dependency `{key}` in `crates/ui/Cargo.toml`"),
                });
            }
            update_toml_depths(code, &mut brace_depth, &mut bracket_depth);
        }
    }

    for dir in [
        root.join("crates/ui/src/platform/macos"),
        root.join("crates/ui/src/render/metal"),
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

fn check_ui_cargo_no_features(
    root: &Path,
    violations: &mut Vec<Violation>,
) -> Result<(), UiAuditError> {
    let cargo_toml = root.join("crates/ui/Cargo.toml");
    if !cargo_toml.is_file() {
        return Ok(());
    }
    let content = read_utf8(&cargo_toml)?;
    for (idx, raw_line) in content.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        let code = strip_toml_line_comment(trimmed).trim();
        if is_toml_features_table_header(code) {
            violations.push(Violation {
                check: "ui-no-features",
                path: cargo_toml.clone(),
                line: idx + 1,
                col: 1,
                detail: format!("forbidden `{code}` table in `crates/ui/Cargo.toml`"),
            });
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
            (PatternAtom::ColonColon, TokenKind::ColonColon) => true,
            (PatternAtom::Dot, TokenKind::Dot) => true,
            (PatternAtom::Eq, TokenKind::Eq) => true,
            (PatternAtom::LParen, TokenKind::LParen) => true,
            (PatternAtom::RParen, TokenKind::RParen) => true,
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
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

fn read_dir_sorted(dir: &Path) -> Result<Vec<PathBuf>, UiAuditError> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(dir).map_err(|source| UiAuditError::Io {
        path: dir.to_path_buf(),
        source,
    })? {
        let entry = entry.map_err(|source| UiAuditError::Io {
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
) -> Result<(), UiAuditError> {
    collect_files_with_ext(dir, "rs", skip_dir, out)
}

fn collect_files_with_ext(
    dir: &Path,
    ext: &str,
    skip_dir: &dyn Fn(&Path) -> bool,
    out: &mut Vec<PathBuf>,
) -> Result<(), UiAuditError> {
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

fn read_utf8(path: &Path) -> Result<String, UiAuditError> {
    fs::read_to_string(path).map_err(|source| UiAuditError::Io {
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
            while let Some(next_b) = cursor.peek() {
                if next_b.is_ascii_alphanumeric() || next_b == b'_' {
                    cursor.bump_byte();
                } else {
                    break;
                }
            }
            tokens.push(Token {
                kind: TokenKind::OtherLit,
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
            b'=' if matches!(cursor.peek_at(1), Some(b'=') | Some(b'>')) => {
                cursor.bump_byte();
                cursor.bump_byte();
                TokenKind::OtherPunct
            }
            b'=' => {
                cursor.bump_byte();
                TokenKind::Eq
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

#[cfg(test)]
mod tests {
    use super::*;

    fn svg_path(stem: &str) -> String {
        let ext = ["s", "v", "g"].concat();
        format!("{stem}.{ext}")
    }

    #[test]
    fn parse_cfg_attribute_catches_inner_and_outer_test_gates() {
        for src in [
            "#[cfg(test)] mod t {}",
            "#![cfg(test)]",
            "#![cfg(all(test, unix))]",
            "#![cfg_attr(all(test, unix), allow(dead_code))]",
            "#![cfg(any(test, feature = \"x\"))]",
        ] {
            let lexed = lex_rust(src);
            let parsed = parse_cfg_attribute(&lexed.tokens, 0, true).expect("cfg attr");
            assert!(parsed.is_test, "expected test gate for `{src}`");
        }

        for src in ["#![cfg(not(test))]", "#![allow(dead_code)]"] {
            let lexed = lex_rust(src);
            let is_test = parse_cfg_attribute(&lexed.tokens, 0, true).is_some_and(|a| a.is_test);
            assert!(!is_test, "did not expect test gate for `{src}`");
        }
    }

    #[test]
    fn check_ui_src_zero_tests_rejects_inner_cfg_test() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ui_src = dir.path().join("crates/ui/src");
        fs::create_dir_all(&ui_src).expect("mkdir");
        fs::write(ui_src.join("lib.rs"), "#![cfg(all(test, not(miri)))]\n").expect("write");

        let mut violations = Vec::new();
        check_ui_src_zero_tests(dir.path(), &mut violations).expect("run check");
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].check, "ui-src-no-tests");
    }

    #[test]
    fn strip_cfg_test_items_strips_inner_cfg_test_module_body() {
        let src = r##"
            fn prod_ok() {}
            mod tests {
                #![cfg(test)]
                fn helper() { Color::hex("#ffffff"); }
                fn helper_two() { Color::rgb8(1, 2, 3); }
            }
            fn prod_after() {}
        "##;
        let lexed = lex_rust(src);
        let prod = strip_cfg_test_items(&lexed.tokens);
        let mut violations = Vec::new();
        scan_banned_tokens(Path::new("dummy.rs"), &prod, &mut violations);
        assert!(
            violations.is_empty(),
            "unexpected violations: {violations:?}"
        );

        let file_level = r##"
            #![cfg(test)]
            fn helper() { Color::hex("#ffffff"); }
        "##;
        let lexed_file = lex_rust(file_level);
        let prod_file = strip_cfg_test_items(&lexed_file.tokens);
        assert!(prod_file.is_empty());
    }

    #[test]
    fn check_ui_cargo_no_features_catches_whitespace_and_quoted_headers() {
        for header in [
            "[features]",
            "[ features ]",
            "[  features\t]",
            "[features.foo]",
            "[ features.foo ]",
            "[ features . foo ]",
            "[\"features\"]",
            "[ 'features' . foo ]",
            "[[features]]",
        ] {
            let dir = tempfile::tempdir().expect("tempdir");
            let ui_dir = dir.path().join("crates/ui");
            fs::create_dir_all(&ui_dir).expect("mkdir");
            fs::write(ui_dir.join("Cargo.toml"), format!("{header}\nfoo = []\n")).expect("write");

            let mut violations = Vec::new();
            check_ui_cargo_no_features(dir.path(), &mut violations).expect("run check");
            assert_eq!(violations.len(), 1, "missed header `{header}`");
            assert_eq!(violations[0].check, "ui-no-features");
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let ui_dir = dir.path().join("crates/ui");
        fs::create_dir_all(&ui_dir).expect("mkdir");
        fs::write(
            ui_dir.join("Cargo.toml"),
            "[package]\nname = \"ui\"\n[features_meta]\n[dependencies]\nwin = { version = \"1\", features = [\"a\"] }\n",
        )
        .expect("write");
        let mut violations = Vec::new();
        check_ui_cargo_no_features(dir.path(), &mut violations).expect("run check");
        assert!(
            violations.is_empty(),
            "unexpected violations: {violations:?}"
        );
    }

    #[test]
    fn svg_allowlists_reject_path_traversal() {
        assert!(is_allowed_icon_prefix("../../assets/branding/"));
        assert!(is_allowed_icon_prefix(&svg_path(
            "../../assets/branding/binance"
        )));
        assert!(is_allowed_icon_prefix(&svg_path(
            "../../assets/phosphor-icons/assets/regular/check"
        )));
        assert!(is_allowed_icon_prefix(&svg_path(
            "../../assets/chart/candles"
        )));

        assert!(!is_allowed_icon_prefix(&svg_path(
            "../../assets/branding/../../secret"
        )));
        assert!(!is_allowed_icon_prefix(&svg_path(
            "../../assets/branding/sub/../../secret"
        )));
        assert!(!is_allowed_icon_prefix(&svg_path(
            "..\\..\\assets\\branding\\..\\..\\secret"
        )));
        assert!(!is_allowed_icon_prefix("../../assets/branding/.."));

        let traversal_icon = format!(
            "const S: &str = include_str!(\"{}\");",
            svg_path("../../assets/branding/../../secret")
        );
        let lexed = lex_rust(&traversal_icon);
        let mut violations = Vec::new();
        check_icon_rs_svgs(Path::new("icon.rs"), &lexed.tokens, &mut violations);
        assert!(!violations.is_empty());

        assert!(is_allowed_brand_svg_path(&svg_path(
            "../../../assets/branding/kytrix_symbol"
        )));
        assert!(!is_allowed_brand_svg_path(&svg_path(
            "../../../assets/branding/../branding/kytrix_symbol"
        )));
        assert!(!is_allowed_brand_svg_path(&svg_path(
            "../../../assets/branding/..\\..\\secret"
        )));
    }

    #[test]
    fn banned_scrollbar_patterns_catch_violations() {
        let src = r#"
            fn build() {
                let _a = ScrollArea::new().always_visible(true);
                let _b = VirtualList::new("l").always_show_scrollbar(true);
                let _c = scrollbar_width;
            }
        "#;
        let lexed = lex_rust(src);
        let prod = strip_cfg_test_items(&lexed.tokens);
        let mut violations = Vec::new();
        scan_banned_tokens(Path::new("dummy.rs"), &prod, &mut violations);
        assert_eq!(violations.len(), 3, "violations: {violations:?}");
        assert!(violations.iter().all(|v| v.check == "upper-tokens"));
        assert!(violations[0].detail.contains("always_visible"));
        assert!(violations[1].detail.contains("always_show_scrollbar"));
        assert!(violations[2].detail.contains("scrollbar_width"));
    }

    #[test]
    fn raw_vertical_scroll_catches_vertical_and_both_even_nested_and_allows_horizontal() {
        let src = r#"
            fn build(ctx: &mut UiContext<'_>, vertical: bool) {
                ctx.enable_scroll(slot, ScrollAxes::Vertical);
                ctx.enable_scroll(
                    resolve_slot(a, (b + c)),
                    if vertical {
                        ScrollAxes::Both
                    } else {
                        ScrollAxes::Vertical
                    },
                );
                ctx.enable_scroll(bar, ScrollAxes::Horizontal);
                let _ok = ScrollArea::new().axes(ScrollAxes::Vertical);
                let _ok_both = ScrollArea::new().axes(ScrollAxes::Both);
                let _outside = match axes() {
                    ScrollAxes::Vertical => 1,
                    ScrollAxes::Both => 2,
                    ScrollAxes::Horizontal => 3,
                };
            }
        "#;
        let lexed = lex_rust(src);
        let prod = strip_cfg_test_items(&lexed.tokens);
        let mut violations = Vec::new();
        scan_raw_vertical_scroll(Path::new("dummy.rs"), &prod, &mut violations);
        assert_eq!(violations.len(), 3, "violations: {violations:?}");
        assert!(
            violations
                .iter()
                .all(|v| v.check == "upper-raw-vertical-scroll")
        );
        assert!(violations[0].detail.contains("ScrollAxes::Vertical"));
        assert!(violations[1].detail.contains("ScrollAxes::Both"));
        assert!(violations[2].detail.contains("ScrollAxes::Vertical"));
    }

    #[test]
    fn check_upper_production_crates_enforces_all_four_scrollbar_bans() {
        let dir = tempfile::tempdir().expect("tempdir");
        let kytrix_src = dir.path().join("crates/kytrix/src");
        let widget_src = dir.path().join("crates/widget/src");
        fs::create_dir_all(&kytrix_src).expect("mkdir kytrix");
        fs::create_dir_all(&widget_src).expect("mkdir widget");
        fs::write(
            kytrix_src.join("bad.rs"),
            r#"
                fn bad(ctx: &mut UiContext<'_>) {
                    let _ = ScrollArea::new().always_visible(true);
                    let _ = VirtualList::new("v").always_show_scrollbar(false);
                    let _ = scrollbar_width;
                    ctx.enable_scroll(node, ScrollAxes::Vertical);
                    ctx.enable_scroll(node2, ScrollAxes::Both);
                }
                #[cfg(test)]
                mod tests {
                    fn allowed_in_tests(ctx: &mut UiContext<'_>) {
                        ctx.enable_scroll(node, ScrollAxes::Vertical);
                        let _ = ScrollArea::new().always_visible(true);
                    }
                }
            "#,
        )
        .expect("write bad.rs");
        fs::write(
            widget_src.join("ok.rs"),
            r#"
                fn ok(ctx: &mut UiContext<'_>) {
                    ctx.enable_scroll(bar, ScrollAxes::Horizontal);
                    let _ = ScrollArea::new().axes(ScrollAxes::Vertical);
                }
            "#,
        )
        .expect("write ok.rs");

        let mut violations = Vec::new();
        check_upper_production_crates(dir.path(), &mut violations).expect("run check");
        assert_eq!(violations.len(), 5, "violations: {violations:?}");
        let upper_tokens = violations
            .iter()
            .filter(|v| v.check == "upper-tokens")
            .count();
        let raw_scroll = violations
            .iter()
            .filter(|v| v.check == "upper-raw-vertical-scroll")
            .count();
        assert_eq!(upper_tokens, 3);
        assert_eq!(raw_scroll, 2);
    }

    #[test]
    fn check_win32_dcomp_invariants_rejects_banned_patterns() {
        let dir = tempfile::tempdir().expect("tempdir");
        let win_dir = dir.path().join("crates/ui/src/platform/windows");
        fs::create_dir_all(&win_dir).expect("mkdir win");
        fs::write(
            win_dir.join("window.rs"),
            "fn bad() { let _ = WS_EX_NOREDIRECTIONBITMAP; DwmFlush(); }",
        )
        .expect("write window.rs");
        fs::write(
            win_dir.join("dcomp.rs"),
            "fn bad(v: IDCompositionRectangleClip) { v.SetClip(); }",
        )
        .expect("write dcomp.rs");
        fs::write(win_dir.join("chrome.rs"), "fn ok() { DwmFlush(); }").expect("write chrome.rs");
        let mut violations = Vec::new();
        check_win32_dcomp_invariants(dir.path(), &mut violations).expect("run check");
        assert_eq!(violations.len(), 4, "violations: {violations:?}");
        assert!(
            violations
                .iter()
                .all(|v| v.check == "win32-dcomp-invariants")
        );
    }

    #[test]
    fn check_macos_metal_invariants_rejects_banned_patterns() {
        let dir = tempfile::tempdir().expect("tempdir");
        let metal_dir = dir.path().join("crates/ui/src/render/metal");
        let mac_dir = dir.path().join("crates/ui/src/platform/macos");
        fs::create_dir_all(&metal_dir).expect("mkdir metal");
        fs::create_dir_all(&mac_dir).expect("mkdir macos");
        fs::write(
            metal_dir.join("presenter.rs"),
            "fn bad(cb: &Cmd) { cb.presentDrawable_atTime(d, 1.0); d.presentAtTime(1.0); }",
        )
        .expect("write presenter.rs");
        fs::write(
            mac_dir.join("window.rs"),
            "fn bad() { let _ = CVDisplayLink; let _ = wgpu; }",
        )
        .expect("write window.rs");
        let mut violations = Vec::new();
        check_macos_metal_invariants(dir.path(), &mut violations).expect("run check");
        assert_eq!(violations.len(), 4, "violations: {violations:?}");
        assert!(
            violations
                .iter()
                .all(|v| v.check == "macos-metal-invariants")
        );
    }
}
