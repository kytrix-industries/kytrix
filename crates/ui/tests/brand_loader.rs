use std::{env, fs, path::Path, sync::Arc};

use accesskit::Role;
use accesskit_consumer::Tree as A11yTree;
use ui::{
    animation::{Easing, GpuMotionSlot, NodeMotionSnapshot, PropertyKind},
    color::Color,
    controls::feedback::BrandLoader,
    error::NodeError,
    headless::{HeadlessApp, HeadlessBackend, RgbaImage},
    kit::{context::UiContext, surface::CanvasRoot},
    math::{CornerRadii, LogicalEdges, LogicalSize, ScaleFactor, Vec2, px},
    resources::{DecodedImage, ImageContent, ImageFit, ParsedSvg, ResourceId},
    style::{Clip, LayoutStyle, VisualStyle},
    theme::{TextRole, Theme},
    tree::NodeId,
};

fn load_brand_svg(stem: &str) -> Vec<u8> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest.parent().expect("crates").parent().expect("root");
    let ext = ["s", "v", "g"].concat();
    let path = root
        .join("assets")
        .join("branding")
        .join(format!("{stem}.{ext}"));
    fs::read(&path).expect("read brand svg asset")
}

fn a11y_id(node: NodeId) -> accesskit::NodeId {
    accesskit::NodeId(node.to_bits() + 1)
}

fn is_fg(px_rgba: [u8; 4], bg_rgba: [u8; 4], tol: u8) -> bool {
    px_rgba[0].abs_diff(bg_rgba[0]) > tol
        || px_rgba[1].abs_diff(bg_rgba[1]) > tol
        || px_rgba[2].abs_diff(bg_rgba[2]) > tol
}

fn render_brand_loader_at_phase(
    size_px: f32,
    dpr: f32,
    u_phase: f64,
    reduce_motion: bool,
    bg: Color,
) -> RgbaImage {
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "brand-loader-single",
            LogicalSize::new(px(size_px), px(size_px)),
            ScaleFactor::new(dpr),
        )
        .expect("window");
    {
        let w = app.window_mut(win).expect("win");
        w.set_clear_color(bg);
        if reduce_motion {
            w.set_reduce_motion(true);
        }
        let mut ctx = UiContext::new(w, Theme::dark());
        let root = ctx.root();
        BrandLoader::new(px(size_px)).mount(&mut ctx, root);
    }
    let dt_ms = if reduce_motion { 0.0 } else { u_phase * 1800.0 };
    app.step_window(win, dt_ms).expect("step");
    app.readback(win).expect("readback")
}

fn render_svg_at_size(svg_bytes: &[u8], size_px: u32, bg: Color) -> RgbaImage {
    let parsed = ParsedSvg::parse(svg_bytes).expect("parse svg");
    let decoded = Arc::new(parsed.rasterize(size_px, size_px).expect("rasterize svg"));
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "svg-ref",
            LogicalSize::new(px(size_px as f32), px(size_px as f32)),
            ScaleFactor::ONE,
        )
        .expect("window");
    {
        let w = app.window_mut(win).expect("win");
        w.set_clear_color(bg);
        let root = w.root();
        w.create_image(
            root,
            ui::tree::ImageNodeId(701),
            LayoutStyle::default().size(px(size_px as f32), px(size_px as f32)),
            VisualStyle::default(),
            ImageContent::new(ResourceId(701), decoded).with_fit(ImageFit::Fill),
        )
        .expect("create image");
    }
    app.step_window(win, 0.0).expect("step");
    app.readback(win).expect("readback")
}

fn foreground_iou(a: &RgbaImage, b: &RgbaImage, bg: [u8; 4], tol: u8) -> f32 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    let mut inter = 0usize;
    let mut union = 0usize;
    for y in 0..a.height {
        for x in 0..a.width {
            let fa = is_fg(a.pixel_at(x, y), bg, tol);
            let fb = is_fg(b.pixel_at(x, y), bg, tol);
            if fa && fb {
                inter += 1;
            }
            if fa || fb {
                union += 1;
            }
        }
    }
    if union == 0 {
        0.0
    } else {
        inter as f32 / union as f32
    }
}

fn luma(px_rgba: [u8; 4]) -> f32 {
    0.2126 * px_rgba[0] as f32 + 0.7152 * px_rgba[1] as f32 + 0.0722 * px_rgba[2] as f32
}

#[test]
fn brand_loader_static_svg_parity_standard_and_small() {
    let theme = Theme::dark();
    let bg = theme.palette.canvas;
    let bg_u8 = bg.to_srgb_u8();

    let standard_svg = load_brand_svg("kytrix_symbol");
    let small_svg = load_brand_svg("kytrix_symbol_small");

    for (size_px, svg_bytes, label) in [
        (64u32, standard_svg.as_slice(), "standard-64"),
        (24u32, small_svg.as_slice(), "small-24"),
    ] {
        let gpu_img = render_brand_loader_at_phase(size_px as f32, 1.0, 0.0, true, bg);
        let svg_img = render_svg_at_size(svg_bytes, size_px, bg);

        let iou = foreground_iou(&gpu_img, &svg_img, bg_u8, 6);
        let diff = gpu_img.diff(&svg_img, 4).expect("diff");
        assert!(
            iou >= 0.96,
            "{label}: expected foreground IoU >= 0.96, got {iou:.4}"
        );
        assert!(
            diff.mean_abs_diff <= 4.0,
            "{label}: expected mean_abs_diff <= 4.0, got {:.4}",
            diff.mean_abs_diff
        );

        let green_pt = (
            (180.0 / 256.0 * size_px as f32).round() as u32,
            (50.0 / 256.0 * size_px as f32).round() as u32,
        );
        let gp = gpu_img.pixel_at(green_pt.0, green_pt.1);
        assert!(
            gp[1] > gp[0] && gp[1] > gp[2],
            "{label}: expected emerald green zone at {green_pt:?}, got {gp:?}"
        );

        let gray_pt = (
            (70.0 / 256.0 * size_px as f32).round() as u32,
            (50.0 / 256.0 * size_px as f32).round() as u32,
        );
        let dp = gpu_img.pixel_at(gray_pt.0, gray_pt.1);
        assert!(
            is_fg(dp, bg_u8, 8) && dp[2] > dp[0],
            "{label}: expected graphite gray-blue zone at {gray_pt:?}, got {dp:?}"
        );
    }

    let img64 = render_brand_loader_at_phase(64.0, 1.0, 0.0, true, bg);
    let img64_gray_only = render_brand_loader_at_phase(64.0, 1.0, 0.63, false, bg);
    let shadowed_gray = img64.pixel_at(27, 40);
    let unshadowed_gray = img64_gray_only.pixel_at(27, 40);
    assert!(
        is_fg(shadowed_gray, bg_u8, 8)
            && is_fg(unshadowed_gray, bg_u8, 8)
            && luma(shadowed_gray) < luma(unshadowed_gray),
        "expected weave depth shadow at (27,40) to darken below gray-only phase: shadowed={shadowed_gray:?} unshadowed={unshadowed_gray:?}"
    );
}

#[test]
fn brand_loader_full_cycle_36_frames_and_dynamic_weave_shadow() {
    let theme = Theme::dark();
    let bg = theme.palette.canvas;
    let bg_u8 = bg.to_srgb_u8();

    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "brand-loader-cycle",
            LogicalSize::new(px(64.0), px(64.0)),
            ScaleFactor::ONE,
        )
        .expect("window");
    let loader_node = {
        let w = app.window_mut(win).expect("win");
        w.set_clear_color(bg);
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = ctx.root();
        BrandLoader::new(px(64.0)).mount(&mut ctx, root)
    };

    app.step_window(win, 0.0).expect("t=0");
    let frame_0 = app.readback(win).expect("readback 0");
    let stats_0 = frame_0.region_stats(0, 0, 64, 64, bg_u8, 4);
    assert!(stats_0.non_bg_pixels > 0);

    let center_0 = frame_0.pixel_at(21, 32);
    assert!(
        center_0[1] > center_0[0] && center_0[1] > center_0[2],
        "expected green-over-gray center dominance at u=0.0, got {center_0:?}"
    );

    let mut frame_gray_only: Option<RgbaImage> = None;
    let mut frame_end = frame_0.clone();

    for step in 1..=36 {
        let out = app.step_window(win, 50.0).expect("step 50ms");
        assert!(out.motion_only_update);
        assert!(!out.did_layout);
        assert!(!out.did_paint);
        let img = app.readback(win).expect("readback step");
        let st = img.region_stats(0, 0, 64, 64, bg_u8, 4);
        assert!(
            st.non_bg_pixels > 0,
            "frame {step} (50ms * {step}) must have non-empty foreground"
        );
        if step == 23 {
            frame_gray_only = Some(img.clone());
        }
        if step == 36 {
            frame_end = img;
        }
    }

    let phase_end = app
        .window(win)
        .expect("win")
        .node_motion(loader_node)
        .custom_scalar
        .expect("custom_scalar");
    assert!(phase_end.is_finite());

    let diff_cycle = frame_0.diff(&frame_end, 0).expect("cycle diff");
    assert_eq!(
        diff_cycle.max_channel_diff, 0,
        "u=0.0 vs u=1.0 must match identically, got max_channel_diff={}",
        diff_cycle.max_channel_diff
    );

    let gray_only = frame_gray_only.expect("frame at step 23");
    let px_with_green = frame_0.pixel_at(27, 40);
    let px_gray_only = gray_only.pixel_at(27, 40);
    assert!(
        is_fg(px_with_green, bg_u8, 8)
            && is_fg(px_gray_only, bg_u8, 8)
            && luma(px_with_green) < luma(px_gray_only),
        "dynamic weave shadow must darken gray ribbon when green is active: with_green={px_with_green:?} gray_only={px_gray_only:?}"
    );
}

#[test]
fn brand_loader_optical_variant_dpi_clip_opacity_phase_sync_and_a11y() {
    let theme = Theme::dark();
    let bg = theme.palette.canvas;
    let bg_u8 = bg.to_srgb_u8();

    let mut ratios = Vec::new();
    for sz in [24.0f32, 25.0f32] {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let win = app
            .create_window(
                "variant-check",
                LogicalSize::new(px(sz), px(sz)),
                ScaleFactor::ONE,
            )
            .expect("win");
        {
            let w = app.window_mut(win).expect("w");
            w.set_clear_color(bg);
            w.set_reduce_motion(true);
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = ctx.root();
            BrandLoader::new(px(sz)).mount(&mut ctx, root);
        }
        app.step_window(win, 0.0).expect("step");
        let img = app.readback(win).expect("rb");
        let st = img.region_stats(0, 0, sz as u32, sz as u32, bg_u8, 6);
        ratios.push(st.non_bg_ratio());
    }
    assert!(
        ratios[0] > ratios[1],
        "Small optical variant (<=24px) must have higher foreground coverage than Standard (>24px): small={} std={}",
        ratios[0],
        ratios[1]
    );

    for dpr in [1.0f32, 1.5, 2.0] {
        let img = render_brand_loader_at_phase(32.0, dpr, 0.0, true, bg);
        let expected_px = (32.0 * dpr).round() as u32;
        assert_eq!((img.width, img.height), (expected_px, expected_px));
        let st = img.region_stats(0, 0, expected_px, expected_px, bg_u8, 6);
        assert!(st.non_bg_pixels > 0);
    }

    {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let win = app
            .create_window(
                "clip-rounded",
                LogicalSize::new(px(64.0), px(64.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        {
            let w = app.window_mut(win).expect("w");
            w.set_clear_color(bg);
            w.set_reduce_motion(true);
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = ctx.root();
            let clipped = ctx.mount_box(
                root,
                LayoutStyle::default()
                    .size(px(40.0), px(40.0))
                    .clip(Clip::Rounded(CornerRadii::all(px(14.0)))),
                VisualStyle::default().with_radius(px(14.0)),
            );
            BrandLoader::new(px(64.0)).mount(&mut ctx, clipped);
        }
        app.step_window(win, 0.0).expect("step");
        let img = app.readback(win).expect("rb");
        assert!(!is_fg(img.pixel_at(1, 1), bg_u8, 2));
        assert!(!is_fg(img.pixel_at(55, 55), bg_u8, 2));
        let inner = img.region_stats(8, 8, 24, 24, bg_u8, 6);
        assert!(inner.non_bg_pixels > 0);
    }

    let img_full_op = {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let win = app
            .create_window(
                "op-full",
                LogicalSize::new(px(64.0), px(64.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        {
            let w = app.window_mut(win).expect("w");
            w.set_clear_color(bg);
            w.set_reduce_motion(true);
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = ctx.root();
            let holder = ctx.mount_box(
                root,
                LayoutStyle::default().size(px(64.0), px(64.0)),
                VisualStyle::default().with_opacity(1.0),
            );
            BrandLoader::new(px(64.0)).mount(&mut ctx, holder);
        }
        app.step_window(win, 0.0).expect("step");
        app.readback(win).expect("rb")
    };
    let img_low_op = {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let win = app
            .create_window(
                "op-low",
                LogicalSize::new(px(64.0), px(64.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        {
            let w = app.window_mut(win).expect("w");
            w.set_clear_color(bg);
            w.set_reduce_motion(true);
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root = ctx.root();
            let holder = ctx.mount_box(
                root,
                LayoutStyle::default().size(px(64.0), px(64.0)),
                VisualStyle::default().with_opacity(0.35),
            );
            BrandLoader::new(px(64.0)).mount(&mut ctx, holder);
        }
        app.step_window(win, 0.0).expect("step");
        app.readback(win).expect("rb")
    };
    let full_mean = img_full_op.region_stats(0, 0, 64, 64, bg_u8, 4).mean_rgba;
    let low_mean = img_low_op.region_stats(0, 0, 64, 64, bg_u8, 4).mean_rgba;
    assert!(
        low_mean[1] < full_mean[1],
        "parent opacity 0.35 must dim BrandLoader vs 1.0: low={low_mean:?} full={full_mean:?}"
    );

    {
        let mut app = HeadlessApp::new(HeadlessBackend::Auto);
        let win = app
            .create_window(
                "phase-sync-a11y",
                LogicalSize::new(px(200.0), px(120.0)),
                ScaleFactor::ONE,
            )
            .expect("win");
        let (root_box, loader_a) = {
            let w = app.window_mut(win).expect("w");
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            let root =
                CanvasRoot::mount(&mut ctx, LayoutStyle::default().row().gap(px(8.0), px(0.0)));
            let la = BrandLoader::new(px(8.0)).mount(&mut ctx, root);
            (root, la)
        };
        app.step_window(win, 300.0).expect("step 300ms");

        let loader_b = {
            let w = app.window_mut(win).expect("w");
            let mut ctx = UiContext::new(w, Arc::clone(&theme));
            BrandLoader::new(px(32.0)).mount(&mut ctx, root_box)
        };
        app.step_window(win, 16.0).expect("step 16ms");

        {
            let w = app.window(win).expect("w");
            let phase_a = w.node_motion(loader_a).custom_scalar.expect("phase a");
            let phase_b = w.node_motion(loader_b).custom_scalar.expect("phase b");
            assert!(
                (phase_a - phase_b).abs() < 1e-5,
                "cross-mount phase sync failed: a={phase_a} b={phase_b}"
            );

            let rect_clamped = w.node_screen_rect(loader_a);
            assert_eq!(rect_clamped.size.width, px(16.0));
            assert_eq!(rect_clamped.size.height, px(16.0));
        }

        {
            let w = app.window_mut(win).expect("w");
            assert_eq!(
                w.create_box(loader_a, LayoutStyle::default(), VisualStyle::default()),
                Err(NodeError::LeafParent)
            );
            let orphan = w
                .create_box(root_box, LayoutStyle::default(), VisualStyle::default())
                .expect("orphan");
            assert_eq!(w.reparent(orphan, loader_a), Err(NodeError::LeafParent));
        }

        let dom = app.dump_dom(win);
        let bl_entry = dom
            .iter()
            .find(|n| n.id == loader_a)
            .expect("loader_a in dom");
        assert_eq!(bl_entry.kind, "BrandLoader");

        app.activate_a11y(win);
        let upd = app.take_a11y_update(win).expect("a11y update");
        let a11y_tree = A11yTree::new(upd, true);
        let node_a11y = a11y_tree
            .state()
            .node_by_tree_local_id(a11y_id(loader_a), accesskit::TreeId::ROOT)
            .expect("a11y node");
        assert_eq!(node_a11y.role(), Role::ProgressIndicator);
        assert_eq!(node_a11y.label().as_deref(), Some("loading"));
    }
}

fn extract_shader_float_tokens(src: &str, is_wgsl: bool) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        let prev = if i > 0 { bytes[i - 1] as char } else { ' ' };
        let is_ident_prev = prev.is_ascii_alphanumeric() || prev == '_';
        if !is_ident_prev
            && (ch.is_ascii_digit()
                || (ch == '-' && i + 1 < bytes.len() && (bytes[i + 1] as char).is_ascii_digit()))
        {
            let start = i;
            if ch == '-' {
                i += 1;
            }
            let mut has_dot_or_exp = false;
            while i < bytes.len() {
                let c = bytes[i] as char;
                if c.is_ascii_digit() {
                    i += 1;
                } else if c == '.' {
                    has_dot_or_exp = true;
                    i += 1;
                } else if (c == 'e' || c == 'E')
                    && i + 1 < bytes.len()
                    && ((bytes[i + 1] as char).is_ascii_digit()
                        || bytes[i + 1] == b'-'
                        || bytes[i + 1] == b'+')
                {
                    has_dot_or_exp = true;
                    i += 2;
                } else {
                    break;
                }
            }
            let raw = &src[start..i];
            if has_dot_or_exp && let Ok(val) = raw.parse::<f64>() {
                out.push((raw.to_owned(), val));
            }
            if is_wgsl && i < bytes.len() && bytes[i] == b'u' {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

fn extract_fn_body<'a>(src: &'a str, fn_marker: &str) -> &'a str {
    let start = src.find(fn_marker).expect("fn marker");
    let rest = &src[start..];
    let brace_start = rest.find('{').expect("fn open brace");
    let mut depth = 0usize;
    for (idx, ch) in rest[brace_start..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return &rest[..brace_start + idx + 1];
                }
            }
            _ => {}
        }
    }
    panic!("unclosed function body for {fn_marker}");
}

#[test]
fn brand_loader_wgsl_hlsl_constant_parity() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let wgsl = fs::read_to_string(manifest.join("src/render/shaders/brand_loader.wgsl"))
        .expect("read brand_loader.wgsl");
    let hlsl = fs::read_to_string(manifest.join("src/render/d3d12/shaders/brand_loader.hlsl"))
        .expect("read brand_loader.hlsl");

    for (wgsl_fn, hlsl_fn) in [
        ("fn eval_ribbon_window", "eval_ribbon_window("),
        ("fn vs_brand_loader", "vs_brand_loader("),
        ("fn eval_desc_gradient", "eval_desc_gradient("),
        ("fn eval_asc_gradient", "eval_asc_gradient("),
        ("fn fs_brand_loader", "fs_brand_loader("),
    ] {
        let wb = extract_fn_body(&wgsl, wgsl_fn);
        let hb = extract_fn_body(&hlsl, hlsl_fn);
        let mut wf = extract_shader_float_tokens(wb, true);
        let mut hf = extract_shader_float_tokens(hb, false);
        if wgsl_fn == "fn fs_brand_loader" {
            assert!(wf.iter().any(|(_, v)| *v == 0.0));
            assert!(hf.iter().any(|(_, v)| *v == 0.0));
            wf.retain(|(_, v)| *v != 0.0);
            hf.retain(|(_, v)| *v != 0.0);
            wf.sort_by(|a, b| a.1.total_cmp(&b.1));
            hf.sort_by(|a, b| a.1.total_cmp(&b.1));
        }
        assert_eq!(
            wf.len(),
            hf.len(),
            "float literal count mismatch in {wgsl_fn}: wgsl={} hlsl={}",
            wf.len(),
            hf.len()
        );
        for (idx, ((ws, wv), (hs, hv))) in wf.iter().zip(hf.iter()).enumerate() {
            assert!(
                (wv - hv).abs() <= 1e-8,
                "constant mismatch in {wgsl_fn} at #{idx}: wgsl={ws} ({wv}) hlsl={hs} ({hv})"
            );
        }
    }

    let w_sd = extract_fn_body(&wgsl, "fn eval_ribbon_sd");
    let h_sd = extract_fn_body(&hlsl, "eval_ribbon_sd(");
    let mut w_sd_vals: Vec<f64> = extract_shader_float_tokens(w_sd, true)
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    let mut h_sd_vals: Vec<f64> = extract_shader_float_tokens(h_sd, false)
        .into_iter()
        .map(|(_, v)| v)
        .collect();
    w_sd_vals.sort_by(f64::total_cmp);
    h_sd_vals.sort_by(f64::total_cmp);
    assert_eq!(w_sd_vals.len(), h_sd_vals.len());
    for (idx, (wv, hv)) in w_sd_vals.iter().zip(h_sd_vals.iter()).enumerate() {
        assert!(
            (wv - hv).abs() <= 1e-8,
            "eval_ribbon_sd sorted constant mismatch at #{idx}: wgsl={wv} hlsl={hv}"
        );
    }
}

#[test]
fn brand_loader_coverage_edge_paths_and_motion_slots() {
    assert_eq!(std::mem::size_of::<GpuMotionSlot>(), 96);
    let snap = NodeMotionSnapshot {
        custom_scalar: Some(0.42),
        ..NodeMotionSnapshot::IDENTITY
    };
    assert!(!snap.is_effective_identity());
    assert!(NodeMotionSnapshot::IDENTITY.is_effective_identity());
    let slot = GpuMotionSlot::from_snapshot_scaled(snap, Vec2::ZERO, 1.0);
    assert!((slot.custom_scalar() - 0.42).abs() < 1e-6);
    assert_eq!(slot.without_paint_overrides().custom_scalar(), 0.0);
    assert_eq!(slot.without_opacity_and_overrides().custom_scalar(), 0.0);

    let theme = Theme::dark();
    let mut app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = app
        .create_window(
            "brand-loader-cov-edges",
            LogicalSize::new(px(320.0), px(200.0)),
            ScaleFactor::ONE,
        )
        .expect("win");
    let (unanimated, zero_loader, child_box) = {
        let w = app.window_mut(win).expect("w");
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(&mut ctx, LayoutStyle::default().row().gap(px(4.0), px(0.0)));

        let unanimated = ctx
            .window
            .mount_brand_loader(root, LayoutStyle::default().size(px(28.0), px(28.0)))
            .expect("unanimated");

        let zero_loader = ctx
            .window
            .mount_brand_loader(root, LayoutStyle::default().size(px(0.0), px(0.0)))
            .expect("zero loader");
        ctx.window.animate_scalar_phase_locked(
            Some(zero_loader),
            PropertyKind::CustomScalar,
            0.0,
            1.0,
            1.8,
            Easing::Linear,
        );

        let adj_row = ctx.mount_box(
            root,
            LayoutStyle::default().row().gap(px(4.0), px(0.0)),
            VisualStyle::default(),
        );
        BrandLoader::new(px(24.0)).mount(&mut ctx, adj_row);
        BrandLoader::new(px(32.0)).mount(&mut ctx, adj_row);

        let offscreen = ctx
            .window
            .mount_brand_loader(
                root,
                LayoutStyle::default()
                    .absolute()
                    .inset_xy(px(5000.0), px(5000.0))
                    .size(px(32.0), px(32.0)),
            )
            .expect("offscreen");
        let _ = offscreen;

        let parent_scalar = ctx.mount_box(
            root,
            LayoutStyle::default().size(px(20.0), px(20.0)),
            VisualStyle::default(),
        );
        ctx.window.animate_scalar_phase_locked(
            Some(parent_scalar),
            PropertyKind::CustomScalar,
            0.0,
            1.0,
            1.8,
            Easing::Linear,
        );
        let child_box = ctx.mount_box(
            parent_scalar,
            LayoutStyle::default().size(px(10.0), px(10.0)),
            VisualStyle::default(),
        );

        (unanimated, zero_loader, child_box)
    };

    let out = app.step_window(win, 16.0).expect("step");
    assert!(out.did_render);
    assert!(app.window(win).unwrap().is_alive(zero_loader));

    let scene = app.inspect_scene(win).expect("scene");
    assert_eq!(scene.brand_loader_count, 3);

    let dom = app.dump_dom(win);
    let bl_nodes: Vec<_> = dom.iter().filter(|n| n.kind == "BrandLoader").collect();
    assert_eq!(bl_nodes.len(), 5);

    {
        let w = app.window(win).unwrap();
        let child_slot = w.node_motion(child_box);
        assert!(child_slot.custom_scalar.is_none());
    }

    app.activate_a11y(win);
    let upd = app.take_a11y_update(win).expect("a11y");
    let a11y_tree = A11yTree::new(upd, true);
    let unanim_a11y = a11y_tree
        .state()
        .node_by_tree_local_id(a11y_id(unanimated), accesskit::TreeId::ROOT)
        .expect("unanimated a11y");
    assert_eq!(unanim_a11y.role(), Role::ProgressIndicator);
}

#[test]
fn brand_loader_keyframe_sheet_and_optional_export() {
    let theme = Theme::dark();
    let bg = theme.palette.canvas;
    let card_bg = theme.palette.input_well;
    let border_col = theme.palette.border_subtle;
    let phases: [f64; 6] = [0.00, 0.15, 0.30, 0.45, 0.63, 0.80];
    let sizes: [u32; 3] = [24, 36, 64];

    let standard_svg = load_brand_svg("kytrix_symbol");
    let small_svg = load_brand_svg("kytrix_symbol_small");
    let mut cell_images: Vec<Vec<(u32, Arc<DecodedImage>)>> = Vec::with_capacity(sizes.len());
    for &sz in &sizes {
        let mut row = Vec::with_capacity(phases.len() + 1);
        for &u in &phases {
            let img = render_brand_loader_at_phase(sz as f32, 1.0, u, false, Color::TRANSPARENT);
            assert!(!img.pixels.is_empty());
            row.push((
                sz,
                Arc::new(DecodedImage::from_srgb_rgba8(
                    img.width, img.height, img.pixels,
                )),
            ));
        }
        let svg_bytes = if sz <= 24 {
            small_svg.as_slice()
        } else {
            standard_svg.as_slice()
        };
        let svg_decoded = Arc::new(
            ParsedSvg::parse(svg_bytes)
                .expect("svg parse")
                .rasterize(sz, sz)
                .expect("svg raster"),
        );
        row.push((sz, svg_decoded));
        cell_images.push(row);
    }

    let col_w = 88.0f32;
    let header_h = 34.0f32;
    let label_w = 72.0f32;
    let pad = 16.0f32;
    let row_heights = [52.0f32, 64.0f32, 92.0f32];
    let sheet_w = pad * 2.0 + label_w + col_w * 7.0;
    let sheet_h = pad * 2.0 + header_h + row_heights.iter().sum::<f32>() + 16.0;

    let mut sheet_app = HeadlessApp::new(HeadlessBackend::Auto);
    let win = sheet_app
        .create_window(
            "brand-loader-keyframes",
            LogicalSize::new(px(sheet_w), px(sheet_h)),
            ScaleFactor::ONE,
        )
        .expect("sheet win");
    {
        let w = sheet_app.window_mut(win).expect("w");
        w.set_clear_color(bg);
        let mut ctx = UiContext::new(w, Arc::clone(&theme));
        let root = CanvasRoot::mount(
            &mut ctx,
            LayoutStyle::default()
                .column()
                .padding(LogicalEdges::all(px(pad)))
                .gap(px(0.0), px(8.0)),
        );

        let hdr_row = ctx.mount_box(
            root,
            LayoutStyle::default()
                .row()
                .height(px(header_h))
                .align_center(),
            VisualStyle::default(),
        );
        ctx.mount_box(
            hdr_row,
            LayoutStyle::default().width(px(label_w)).height(px(20.0)),
            VisualStyle::default(),
        );
        for title in [
            "u = 0.00",
            "u = 0.15",
            "u = 0.30",
            "u = 0.45",
            "u = 0.63",
            "u = 0.80",
            "Static SVG",
        ] {
            let hdr_cell = ctx.mount_box(
                hdr_row,
                LayoutStyle::default()
                    .row()
                    .width(px(col_w))
                    .height(px(header_h))
                    .justify_center()
                    .align_center(),
                VisualStyle::default(),
            );
            ctx.mount_text(
                hdr_cell,
                title,
                TextRole::Meta,
                theme.palette.text_secondary,
                LayoutStyle::default(),
            );
        }

        let mut res_id = 9000u32;
        for (r_idx, row_imgs) in cell_images.into_iter().enumerate() {
            let rh = row_heights[r_idx];
            let sz = sizes[r_idx];
            let row_node = ctx.mount_box(
                root,
                LayoutStyle::default().row().height(px(rh)).align_center(),
                VisualStyle::default(),
            );
            let lbl_cell = ctx.mount_box(
                row_node,
                LayoutStyle::default()
                    .row()
                    .width(px(label_w))
                    .height(px(rh))
                    .align_center(),
                VisualStyle::default(),
            );
            let row_label = if sz <= 24 {
                format!("{sz}px (S)")
            } else {
                format!("{sz}px")
            };
            ctx.mount_text(
                lbl_cell,
                row_label,
                TextRole::Meta,
                theme.palette.text_primary,
                LayoutStyle::default(),
            );
            for (c_sz, dec) in row_imgs {
                let cell = ctx.mount_box(
                    row_node,
                    LayoutStyle::default()
                        .row()
                        .width(px(col_w))
                        .height(px(rh))
                        .justify_center()
                        .align_center(),
                    VisualStyle::default(),
                );
                let frame = ctx.mount_box(
                    cell,
                    LayoutStyle::default()
                        .row()
                        .size(px(c_sz as f32 + 16.0), px(c_sz as f32 + 16.0))
                        .justify_center()
                        .align_center(),
                    VisualStyle::default()
                        .with_background(card_bg)
                        .with_border(px(1.0), border_col)
                        .with_radius(px(6.0)),
                );
                res_id += 1;
                ctx.window
                    .create_image(
                        frame,
                        ui::tree::ImageNodeId(res_id),
                        LayoutStyle::default().size(px(c_sz as f32), px(c_sz as f32)),
                        VisualStyle::default(),
                        ImageContent::new(ResourceId(res_id), dec).with_fit(ImageFit::Fill),
                    )
                    .expect("cell image");
            }
        }
    }
    sheet_app.step_window(win, 0.0).expect("render sheet");
    let sheet_img = sheet_app.readback(win).expect("sheet readback");
    assert_eq!(
        (sheet_img.width, sheet_img.height),
        (sheet_w.round() as u32, sheet_h.round() as u32)
    );
    let bg_u8 = bg.to_srgb_u8();
    let sheet_stats = sheet_img.region_stats(0, 0, sheet_img.width, sheet_img.height, bg_u8, 4);
    assert!(sheet_stats.non_bg_pixels > 100);

    if let Some(out_path) = env::var_os("KYTRIX_EXPORT_BRAND_LOADER_KEYFRAMES") {
        sheet_img.save_png(out_path).expect("save keyframe sheet");
    }
}
