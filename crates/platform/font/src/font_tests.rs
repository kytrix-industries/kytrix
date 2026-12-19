use std::collections::HashSet;

use crate::{
    api::{FontBlobRef, GenericFontRole, GlyphRasterRequest, GlyphRasterizer, SystemFontLocator},
    native::{NativeFontLocator, NativeGlyphRasterizer},
};

#[test]
fn generic_font_role_and_native_locator_contract() {
    let roles = [
        GenericFontRole::SansSerif,
        GenericFontRole::SystemUi,
        GenericFontRole::Monospace,
        GenericFontRole::Emoji,
    ];
    let set: HashSet<GenericFontRole> = roles.into_iter().collect();
    assert_eq!(set.len(), 4);

    let locator = NativeFontLocator::default();
    let trait_obj: &dyn SystemFontLocator = &locator;
    let spec = trait_obj.core_spec();
    let copy_spec = spec;
    assert_eq!(spec, copy_spec);
    let _ = format!("{spec:?}");
}

#[test]
fn native_rasterizer_rejects_invalid_requests() {
    let mut rasterizer = NativeGlyphRasterizer::default();
    let mut alpha = vec![42u8; 8];
    let dummy_bytes = [0u8; 16];

    for bad_size in [0.0_f32, -4.0, f32::NAN, f32::INFINITY] {
        let req = GlyphRasterRequest {
            font: FontBlobRef {
                id: 1,
                face_index: 0,
                bytes: &dummy_bytes,
                retain: None,
            },
            glyph_id: 1,
            size_px: bad_size,
            subpx_x: 0,
            skew_deg: 0.0,
            embolden: false,
            hint_grid: true,
            axis_values: &[],
        };
        assert!(rasterizer.rasterize(&req, &mut alpha).is_none());
    }

    let empty_req = GlyphRasterRequest {
        font: FontBlobRef {
            id: 2,
            face_index: 0,
            bytes: &[],
            retain: None,
        },
        glyph_id: 1,
        size_px: 15.0,
        subpx_x: 0,
        skew_deg: 0.0,
        embolden: false,
        hint_grid: true,
        axis_values: &[],
    };
    assert!(rasterizer.rasterize(&empty_req, &mut alpha).is_none());
}

#[cfg(target_os = "windows")]
#[test]
fn windows_font_locator_helpers_and_core_families() {
    use std::path::PathBuf;

    use crate::windows::{
        CORE_GENERIC_BINDINGS, CORE_WINDOWS_FAMILIES, WindowsFontLocator,
        collect_family_paths_with, path_from_wide_buf, resolve_core_font_paths_with,
    };

    assert_eq!(path_from_wide_buf(vec![b'a' as u16, 0]), PathBuf::from("a"));
    assert_eq!(path_from_wide_buf(vec![b'b' as u16]), PathBuf::from("b"));

    let mut fake_paths = Vec::new();
    collect_family_paths_with(
        3,
        &mut |i| match i {
            0 => None,
            _ => Some(PathBuf::from("C:\\Windows\\Fonts\\seg.ttf")),
        },
        &mut fake_paths,
    );
    assert_eq!(fake_paths.len(), 1);

    assert!(resolve_core_font_paths_with(&["Segoe UI"], &mut || None).is_empty());

    let locator = WindowsFontLocator;
    let spec = locator.core_spec();
    assert_eq!(spec.families, &CORE_WINDOWS_FAMILIES);
    assert_eq!(spec.generic_bindings, &CORE_GENERIC_BINDINGS);
    assert_eq!(spec.generic_bindings.len(), 4);

    let core_paths = locator.resolve_font_paths(&["Segoe UI", "NonExistentKytrixFamily12345"]);
    assert!(!core_paths.is_empty());
    assert!(core_paths.iter().all(|p| p.exists()));

    let all_core = locator.resolve_font_paths(spec.families);
    assert!(!all_core.is_empty());

    assert!(
        locator
            .resolve_font_paths(&["__KytrixMissingFontFamily__"])
            .is_empty()
    );
    assert!(locator.resolve_font_paths(&[]).is_empty());
}

#[cfg(target_os = "windows")]
fn windows_lookup_glyph_id(bytes: &[u8], face_index: u32, ch: char) -> u16 {
    use windows::{
        Win32::Graphics::DirectWrite::{
            DWRITE_FACTORY_TYPE_ISOLATED, DWRITE_FONT_SIMULATIONS_NONE, DWriteCreateFactory,
            IDWriteFactory, IDWriteFactory5, IDWriteFactory6,
        },
        core::Interface,
    };

    let factory6: IDWriteFactory6 =
        unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_ISOLATED) }.unwrap();
    let factory5: IDWriteFactory5 = factory6.cast().unwrap();
    let factory: IDWriteFactory = factory6.cast().unwrap();
    let loader = unsafe { factory5.CreateInMemoryFontFileLoader() }.unwrap();
    unsafe { factory.RegisterFontFileLoader(&loader) }.unwrap();
    let file = unsafe {
        loader.CreateInMemoryFontFileReference(
            &factory,
            bytes.as_ptr().cast(),
            u32::try_from(bytes.len()).unwrap(),
            None,
        )
    }
    .unwrap();
    let resource = unsafe { factory6.CreateFontResource(&file, face_index) }.unwrap();
    let face = unsafe { resource.CreateFontFace(DWRITE_FONT_SIMULATIONS_NONE, &[]) }.unwrap();
    let cp = ch as u32;
    let mut gid = 0u16;
    unsafe { face.GetGlyphIndices(&cp, 1, &mut gid) }.unwrap();
    let _ = unsafe { factory.UnregisterFontFileLoader(&loader) };
    gid
}

#[cfg(target_os = "windows")]
fn x_centroid_for_rows(alpha: &[u8], width: usize, row_range: std::ops::Range<usize>) -> f64 {
    let mut weighted_x = 0.0_f64;
    let mut mass = 0.0_f64;
    for y in row_range {
        for x in 0..width {
            let v = f64::from(alpha[y * width + x]);
            weighted_x += (x as f64) * v;
            mass += v;
        }
    }
    weighted_x / mass
}

#[cfg(target_os = "windows")]
#[test]
fn windows_msyh_fan_15px_bottom_stroke_is_continuous() {
    use std::path::Path;

    use crate::windows::WindowsGlyphRasterizer;

    let msyh_path = Path::new(r"C:\Windows\Fonts\msyh.ttc");
    assert!(msyh_path.exists());
    let bytes = std::fs::read(msyh_path).unwrap();
    let gid = windows_lookup_glyph_id(&bytes, 1, '翻');
    assert_ne!(gid, 0);

    let mut rasterizer = WindowsGlyphRasterizer::default();
    let mut alpha = Vec::new();
    let req = GlyphRasterRequest {
        font: FontBlobRef {
            id: 1001,
            face_index: 1,
            bytes: &bytes,
            retain: None,
        },
        glyph_id: gid,
        size_px: 15.0,
        subpx_x: 0,
        skew_deg: 0.0,
        embolden: false,
        hint_grid: true,
        axis_values: &[],
    };
    let metrics = rasterizer.rasterize(&req, &mut alpha).unwrap();
    assert!(metrics.width >= 10);
    assert!(metrics.height >= 10);
    assert!(metrics.bearing_y > 0);
    assert_eq!(
        alpha.len(),
        usize::from(metrics.width) * usize::from(metrics.height)
    );

    let w = usize::from(metrics.width);
    let h = usize::from(metrics.height);
    let left_half = w / 2;
    let mut has_continuous_bottom_stroke = false;
    for y in (h / 2)..h {
        let mut run = 0usize;
        let mut max_run = 0usize;
        for x in 0..left_half {
            if alpha[y * w + x] >= 128 {
                run += 1;
                max_run = max_run.max(run);
            } else {
                run = 0;
            }
        }
        if max_run >= 4 {
            has_continuous_bottom_stroke = true;
            break;
        }
    }
    assert!(has_continuous_bottom_stroke);
}

#[cfg(target_os = "windows")]
#[test]
fn windows_rasterizer_embolden_skew_retain_subpx_empty_and_ttc() {
    use std::{
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use crate::windows::WindowsGlyphRasterizer;

    let msyh_bytes = Arc::new(std::fs::read(Path::new(r"C:\Windows\Fonts\msyh.ttc")).unwrap());
    let segoe_bytes = Arc::new(std::fs::read(Path::new(r"C:\Windows\Fonts\segoeui.ttf")).unwrap());

    let gid_h = windows_lookup_glyph_id(&segoe_bytes, 0, 'H');
    let gid_a = windows_lookup_glyph_id(&segoe_bytes, 0, 'A');
    let gid_b = windows_lookup_glyph_id(&segoe_bytes, 0, 'B');
    let gid_space = windows_lookup_glyph_id(&segoe_bytes, 0, ' ');
    let gid_msyh_f0 = windows_lookup_glyph_id(&msyh_bytes, 0, '中');
    let gid_msyh_f1 = windows_lookup_glyph_id(&msyh_bytes, 1, '中');
    assert_ne!(gid_h, 0);
    assert_ne!(gid_msyh_f0, 0);
    assert_ne!(gid_msyh_f1, 0);

    let retain_calls = Arc::new(AtomicUsize::new(0));
    let retain_blob: Arc<dyn AsRef<[u8]> + Send + Sync> = segoe_bytes.clone();
    let retain_counter = retain_calls.clone();
    let retain_fn = move || -> Arc<dyn AsRef<[u8]> + Send + Sync> {
        retain_counter.fetch_add(1, Ordering::SeqCst);
        retain_blob.clone()
    };

    let mut rasterizer = WindowsGlyphRasterizer::default();
    let mut normal_alpha = Vec::new();
    let normal_req = GlyphRasterRequest {
        font: FontBlobRef {
            id: 2001,
            face_index: 0,
            bytes: segoe_bytes.as_slice(),
            retain: Some(&retain_fn),
        },
        glyph_id: gid_h,
        size_px: 20.0,
        subpx_x: 0,
        skew_deg: 0.0,
        embolden: false,
        hint_grid: true,
        axis_values: &[],
    };
    let normal_metrics = rasterizer
        .rasterize(&normal_req, &mut normal_alpha)
        .unwrap();
    assert!(normal_metrics.bearing_y > 0);
    assert_eq!(retain_calls.load(Ordering::SeqCst), 1);

    let mut other_alpha = Vec::new();
    for gid in [gid_a, gid_b] {
        let req = GlyphRasterRequest {
            font: FontBlobRef {
                id: 2001,
                face_index: 0,
                bytes: segoe_bytes.as_slice(),
                retain: Some(&retain_fn),
            },
            glyph_id: gid,
            size_px: 20.0,
            subpx_x: 0,
            skew_deg: 0.0,
            embolden: false,
            hint_grid: true,
            axis_values: &[],
        };
        assert!(rasterizer.rasterize(&req, &mut other_alpha).is_some());
    }
    assert_eq!(retain_calls.load(Ordering::SeqCst), 1);

    let mut bold_alpha = Vec::new();
    let bold_req = GlyphRasterRequest {
        font: FontBlobRef {
            id: 2001,
            face_index: 0,
            bytes: segoe_bytes.as_slice(),
            retain: Some(&retain_fn),
        },
        glyph_id: gid_h,
        size_px: 20.0,
        subpx_x: 0,
        skew_deg: 0.0,
        embolden: true,
        hint_grid: true,
        axis_values: &[],
    };
    let bold_metrics = rasterizer.rasterize(&bold_req, &mut bold_alpha).unwrap();
    let normal_mass: u64 = normal_alpha.iter().map(|&v| u64::from(v)).sum();
    let bold_mass: u64 = bold_alpha.iter().map(|&v| u64::from(v)).sum();
    assert!(bold_mass > normal_mass);
    assert!(bold_metrics.width >= normal_metrics.width);

    let mut skew_alpha = Vec::new();
    let skew_req = GlyphRasterRequest {
        font: FontBlobRef {
            id: 2001,
            face_index: 0,
            bytes: segoe_bytes.as_slice(),
            retain: Some(&retain_fn),
        },
        glyph_id: gid_h,
        size_px: 28.0,
        subpx_x: 0,
        skew_deg: 14.0,
        embolden: false,
        hint_grid: false,
        axis_values: &[],
    };
    let skew_metrics = rasterizer.rasterize(&skew_req, &mut skew_alpha).unwrap();
    let sw = usize::from(skew_metrics.width);
    let sh = usize::from(skew_metrics.height);
    let upper_cx = x_centroid_for_rows(&skew_alpha, sw, 0..(sh / 2));
    let lower_cx = x_centroid_for_rows(&skew_alpha, sw, (sh / 2)..sh);
    assert!(upper_cx > lower_cx + 1.0);

    let mut subpx0 = Vec::new();
    let mut subpx2 = Vec::new();
    let subpx_req0 = GlyphRasterRequest {
        font: FontBlobRef {
            id: 2001,
            face_index: 0,
            bytes: segoe_bytes.as_slice(),
            retain: None,
        },
        glyph_id: gid_h,
        size_px: 16.0,
        subpx_x: 0,
        skew_deg: 0.0,
        embolden: false,
        hint_grid: false,
        axis_values: &[],
    };
    let subpx_req2 = GlyphRasterRequest {
        font: FontBlobRef {
            id: 2001,
            face_index: 0,
            bytes: segoe_bytes.as_slice(),
            retain: None,
        },
        glyph_id: gid_h,
        size_px: 16.0,
        subpx_x: 2,
        skew_deg: 0.0,
        embolden: false,
        hint_grid: false,
        axis_values: &[],
    };
    assert!(rasterizer.rasterize(&subpx_req0, &mut subpx0).is_some());
    assert!(rasterizer.rasterize(&subpx_req2, &mut subpx2).is_some());
    assert_ne!(subpx0, subpx2);

    let mut space_alpha = vec![99u8; 16];
    let space_req = GlyphRasterRequest {
        font: FontBlobRef {
            id: 2001,
            face_index: 0,
            bytes: segoe_bytes.as_slice(),
            retain: None,
        },
        glyph_id: gid_space,
        size_px: 16.0,
        subpx_x: 0,
        skew_deg: 0.0,
        embolden: false,
        hint_grid: true,
        axis_values: &[],
    };
    let space_metrics = rasterizer.rasterize(&space_req, &mut space_alpha).unwrap();
    assert_eq!(
        space_metrics,
        crate::api::RasterizedGlyphMetrics {
            width: 0,
            height: 0,
            bearing_x: 0,
            bearing_y: 0,
        }
    );
    assert!(space_alpha.is_empty());

    let mut f0_alpha = Vec::new();
    let mut f1_alpha = Vec::new();
    assert!(
        rasterizer
            .rasterize(
                &GlyphRasterRequest {
                    font: FontBlobRef {
                        id: 2002,
                        face_index: 0,
                        bytes: msyh_bytes.as_slice(),
                        retain: None,
                    },
                    glyph_id: gid_msyh_f0,
                    size_px: 16.0,
                    subpx_x: 0,
                    skew_deg: 0.0,
                    embolden: false,
                    hint_grid: true,
                    axis_values: &[],
                },
                &mut f0_alpha,
            )
            .is_some()
    );
    assert!(
        rasterizer
            .rasterize(
                &GlyphRasterRequest {
                    font: FontBlobRef {
                        id: 2002,
                        face_index: 1,
                        bytes: msyh_bytes.as_slice(),
                        retain: None,
                    },
                    glyph_id: gid_msyh_f1,
                    size_px: 16.0,
                    subpx_x: 0,
                    skew_deg: 0.0,
                    embolden: false,
                    hint_grid: true,
                    axis_values: &[],
                },
                &mut f1_alpha,
            )
            .is_some()
    );

    let seguivar_path = Path::new(r"C:\Windows\Fonts\SegUIVar.ttf");
    if seguivar_path.exists() {
        let var_bytes = std::fs::read(seguivar_path).unwrap();
        let gid_var = windows_lookup_glyph_id(&var_bytes, 0, 'W');
        let wght = u32::from_be_bytes(*b"wght");
        let mut light_alpha = Vec::new();
        let mut heavy_alpha = Vec::new();
        assert!(
            rasterizer
                .rasterize(
                    &GlyphRasterRequest {
                        font: FontBlobRef {
                            id: 2003,
                            face_index: 0,
                            bytes: &var_bytes,
                            retain: None,
                        },
                        glyph_id: gid_var,
                        size_px: 20.0,
                        subpx_x: 0,
                        skew_deg: 0.0,
                        embolden: false,
                        hint_grid: true,
                        axis_values: &[(wght, 300.0)],
                    },
                    &mut light_alpha,
                )
                .is_some()
        );
        assert!(
            rasterizer
                .rasterize(
                    &GlyphRasterRequest {
                        font: FontBlobRef {
                            id: 2003,
                            face_index: 0,
                            bytes: &var_bytes,
                            retain: None,
                        },
                        glyph_id: gid_var,
                        size_px: 20.0,
                        subpx_x: 0,
                        skew_deg: 0.0,
                        embolden: false,
                        hint_grid: true,
                        axis_values: &[(wght, 700.0)],
                    },
                    &mut heavy_alpha,
                )
                .is_some()
        );
        let light_mass: u64 = light_alpha.iter().map(|&v| u64::from(v)).sum();
        let heavy_mass: u64 = heavy_alpha.iter().map(|&v| u64::from(v)).sum();
        assert!(heavy_mass > light_mass);
    }

    drop(rasterizer);
    drop(retain_fn);
    assert_eq!(Arc::strong_count(&segoe_bytes), 2);
}

#[cfg(target_os = "windows")]
#[test]
fn windows_blob_com_owner_refcount_and_qi() {
    use std::{ffi::c_void, sync::Arc};

    use windows::{
        Win32::Foundation::{E_NOINTERFACE, E_POINTER, S_OK},
        core::{GUID, IUnknown, Interface},
    };

    use crate::windows::BlobComOwner;

    let backing = Arc::new(vec![1u8, 2, 3, 4]);
    let blob: Arc<dyn AsRef<[u8]> + Send + Sync> = backing.clone();
    let unk = BlobComOwner::into_unknown(blob);
    assert_eq!(Arc::strong_count(&backing), 2);

    let cloned = unk.clone();
    let mut out_ptr: *mut c_void = std::ptr::null_mut();
    let qi_ok =
        unsafe { (unk.vtable().QueryInterface)(unk.as_raw(), &IUnknown::IID, &mut out_ptr) };
    assert_eq!(qi_ok, S_OK);
    assert_eq!(out_ptr, unk.as_raw());
    let qi_unk = unsafe { IUnknown::from_raw(out_ptr) };

    let bad_iid = GUID::from_u128(0x11111111_2222_3333_4444_555555555555);
    let mut bad_ptr = unk.as_raw();
    let qi_fail = unsafe { (unk.vtable().QueryInterface)(unk.as_raw(), &bad_iid, &mut bad_ptr) };
    assert_eq!(qi_fail, E_NOINTERFACE);
    assert!(bad_ptr.is_null());

    let qi_null_iid =
        unsafe { (unk.vtable().QueryInterface)(unk.as_raw(), std::ptr::null(), &mut out_ptr) };
    assert_eq!(qi_null_iid, E_NOINTERFACE);

    let qi_null_out = unsafe {
        (unk.vtable().QueryInterface)(unk.as_raw(), &IUnknown::IID, std::ptr::null_mut())
    };
    assert_eq!(qi_null_out, E_POINTER);

    drop(qi_unk);
    drop(cloned);
    assert_eq!(Arc::strong_count(&backing), 2);
    drop(unk);
    assert_eq!(Arc::strong_count(&backing), 1);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_font_locator_helpers_and_core_families() {
    use std::path::PathBuf;

    use objc2_core_foundation::{CFNumber, CFRetained, CFType};

    use crate::macos::{
        CORE_GENERIC_BINDINGS, CORE_MACOS_FAMILIES, MacOsFontLocator, collect_family_paths_with,
        match_family_descriptors, path_from_cf_value, resolve_core_font_paths_with,
    };

    let cf_num = CFNumber::new_i32(7);
    let cf_type: CFRetained<CFType> = unsafe { CFRetained::cast_unchecked(cf_num) };
    assert!(path_from_cf_value(cf_type).is_none());

    let mut paths = Vec::new();
    collect_family_paths_with(
        3,
        &mut |i| match i {
            0 => Some(PathBuf::from(
                "/System/Library/Fonts/Supplemental/Arial.ttf",
            )),
            1 => Some(PathBuf::from(
                "/System/Library/Fonts/Supplemental/Arial.ttf",
            )),
            _ => None,
        },
        &mut paths,
    );
    assert_eq!(paths.len(), 1);

    let _ = match_family_descriptors("__KytrixMissingFontFamily__");
    let empty_paths = resolve_core_font_paths_with(&["A", "B"], &mut |_| None);
    assert!(empty_paths.is_empty());

    let locator = MacOsFontLocator;
    let spec = locator.core_spec();
    assert_eq!(spec.families, &CORE_MACOS_FAMILIES);
    assert_eq!(spec.generic_bindings, &CORE_GENERIC_BINDINGS);
    assert_eq!(spec.generic_bindings.len(), 4);

    let resolved = locator.resolve_font_paths(&["Helvetica Neue", "Menlo"]);
    assert!(!resolved.is_empty());
    assert!(resolved.iter().all(|p| p.exists()));

    let all_core = locator.resolve_font_paths(spec.families);
    assert!(!all_core.is_empty());

    assert!(
        locator
            .resolve_font_paths(&["__KytrixMissingFontFamily__"])
            .is_empty()
    );
    assert!(locator.resolve_font_paths(&[]).is_empty());
}

#[cfg(target_os = "macos")]
fn macos_lookup_glyph_id(bytes: &[u8], face_index: usize, ch: char) -> u16 {
    use std::ptr::NonNull;

    use objc2_core_foundation::{CFArray, CFData, CFRetained};
    use objc2_core_graphics::CGGlyph;
    use objc2_core_text::{CTFont, CTFontDescriptor, CTFontManagerCreateFontDescriptorsFromData};

    let cf_data = CFData::from_bytes(bytes);
    let raw = unsafe { CTFontManagerCreateFontDescriptorsFromData(&cf_data) };
    let descs: CFRetained<CFArray<CTFontDescriptor>> = unsafe { CFRetained::cast_unchecked(raw) };
    let desc = descs.get(face_index).unwrap();
    let font = unsafe { CTFont::with_font_descriptor(&desc, 16.0, std::ptr::null()) };
    let mut utf16 = [0u16; 2];
    let slice = ch.encode_utf16(&mut utf16);
    let mut glyphs = [0 as CGGlyph; 2];
    let ok = unsafe {
        font.glyphs_for_characters(
            NonNull::from(&mut slice[0]),
            NonNull::from(&mut glyphs[0]),
            slice.len() as isize,
        )
    };
    assert!(ok);
    glyphs[0]
}

#[cfg(target_os = "macos")]
#[test]
fn macos_rasterizer_ttc_embolden_skew_retain_and_empty_glyph() {
    use std::{
        path::Path,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    use crate::macos::MacOsGlyphRasterizer;

    let pingfang_path = Path::new("/System/Library/Fonts/PingFang.ttc");
    let font_path = if pingfang_path.exists() {
        pingfang_path
    } else {
        Path::new("/System/Library/Fonts/Helvetica.ttc")
    };
    assert!(font_path.exists());
    let font_bytes = Arc::new(std::fs::read(font_path).unwrap());

    let gid_h_f0 = macos_lookup_glyph_id(&font_bytes, 0, 'H');
    let gid_h_f1 = macos_lookup_glyph_id(&font_bytes, 1, 'H');
    let gid_space = macos_lookup_glyph_id(&font_bytes, 0, ' ');
    assert_ne!(gid_h_f0, 0);
    assert_ne!(gid_h_f1, 0);

    let retain_calls = Arc::new(AtomicUsize::new(0));
    let retain_blob: Arc<dyn AsRef<[u8]> + Send + Sync> = font_bytes.clone();
    let retain_counter = retain_calls.clone();
    let retain_fn = move || -> Arc<dyn AsRef<[u8]> + Send + Sync> {
        retain_counter.fetch_add(1, Ordering::SeqCst);
        retain_blob.clone()
    };

    let mut rasterizer = MacOsGlyphRasterizer::default();
    let mut normal_alpha = Vec::new();
    let normal_metrics = rasterizer
        .rasterize(
            &GlyphRasterRequest {
                font: FontBlobRef {
                    id: 3001,
                    face_index: 0,
                    bytes: font_bytes.as_slice(),
                    retain: Some(&retain_fn),
                },
                glyph_id: gid_h_f0,
                size_px: 20.0,
                subpx_x: 0,
                skew_deg: 0.0,
                embolden: false,
                hint_grid: true,
                axis_values: &[],
            },
            &mut normal_alpha,
        )
        .unwrap();
    assert!(normal_metrics.width > 0 && normal_metrics.height > 0);
    assert!(normal_metrics.bearing_y > 0);
    assert_eq!(
        normal_alpha.len(),
        usize::from(normal_metrics.width) * usize::from(normal_metrics.height)
    );
    assert_eq!(retain_calls.load(Ordering::SeqCst), 1);

    let mut face1_alpha = Vec::new();
    let face1_metrics = rasterizer
        .rasterize(
            &GlyphRasterRequest {
                font: FontBlobRef {
                    id: 3001,
                    face_index: 1,
                    bytes: font_bytes.as_slice(),
                    retain: Some(&retain_fn),
                },
                glyph_id: gid_h_f1,
                size_px: 20.0,
                subpx_x: 0,
                skew_deg: 0.0,
                embolden: false,
                hint_grid: true,
                axis_values: &[],
            },
            &mut face1_alpha,
        )
        .unwrap();
    assert!(face1_metrics.width > 0);
    assert_eq!(retain_calls.load(Ordering::SeqCst), 1);

    let mut bold_alpha = Vec::new();
    let bold_metrics = rasterizer
        .rasterize(
            &GlyphRasterRequest {
                font: FontBlobRef {
                    id: 3001,
                    face_index: 0,
                    bytes: font_bytes.as_slice(),
                    retain: None,
                },
                glyph_id: gid_h_f0,
                size_px: 20.0,
                subpx_x: 0,
                skew_deg: 0.0,
                embolden: true,
                hint_grid: true,
                axis_values: &[],
            },
            &mut bold_alpha,
        )
        .unwrap();
    let normal_mass: u64 = normal_alpha.iter().map(|&v| u64::from(v)).sum();
    let bold_mass: u64 = bold_alpha.iter().map(|&v| u64::from(v)).sum();
    assert!(bold_mass > normal_mass);
    assert!(bold_metrics.width >= normal_metrics.width);

    let mut skew_alpha = Vec::new();
    let skew_metrics = rasterizer
        .rasterize(
            &GlyphRasterRequest {
                font: FontBlobRef {
                    id: 3001,
                    face_index: 0,
                    bytes: font_bytes.as_slice(),
                    retain: None,
                },
                glyph_id: gid_h_f0,
                size_px: 28.0,
                subpx_x: 0,
                skew_deg: 14.0,
                embolden: false,
                hint_grid: false,
                axis_values: &[],
            },
            &mut skew_alpha,
        )
        .unwrap();
    let sw = usize::from(skew_metrics.width);
    let sh = usize::from(skew_metrics.height);
    let centroid = |rows: std::ops::Range<usize>| -> f64 {
        let mut wx = 0.0_f64;
        let mut m = 0.0_f64;
        for y in rows {
            for x in 0..sw {
                let v = f64::from(skew_alpha[y * sw + x]);
                wx += (x as f64) * v;
                m += v;
            }
        }
        wx / m
    };
    assert!(centroid(0..(sh / 2)) > centroid((sh / 2)..sh) + 1.0);

    let mut space_alpha = vec![7u8; 12];
    let space_metrics = rasterizer
        .rasterize(
            &GlyphRasterRequest {
                font: FontBlobRef {
                    id: 3001,
                    face_index: 0,
                    bytes: font_bytes.as_slice(),
                    retain: None,
                },
                glyph_id: gid_space,
                size_px: 20.0,
                subpx_x: 0,
                skew_deg: 0.0,
                embolden: false,
                hint_grid: true,
                axis_values: &[],
            },
            &mut space_alpha,
        )
        .unwrap();
    assert_eq!(space_metrics.width, 0);
    assert_eq!(space_metrics.height, 0);
    assert!(space_alpha.is_empty());

    let mut huge_alpha = Vec::new();
    let huge_metrics = rasterizer
        .rasterize(
            &GlyphRasterRequest {
                font: FontBlobRef {
                    id: 3001,
                    face_index: 0,
                    bytes: font_bytes.as_slice(),
                    retain: None,
                },
                glyph_id: gid_h_f0,
                size_px: 180.0,
                subpx_x: 0,
                skew_deg: 0.0,
                embolden: false,
                hint_grid: true,
                axis_values: &[],
            },
            &mut huge_alpha,
        )
        .unwrap();
    assert!(huge_metrics.width > 128 || huge_metrics.height > 128);
}

#[cfg(target_os = "linux")]
#[test]
fn linux_font_locator_and_rasterizer_contract() {
    use crate::linux::{LinuxFontLocator, LinuxGlyphRasterizer};

    let locator = LinuxFontLocator;
    let spec = locator.core_spec();
    assert!(spec.families.is_empty());
    assert!(spec.generic_bindings.is_empty());
    assert!(
        locator
            .resolve_font_paths(&["Sans", "Monospace"])
            .is_empty()
    );

    let mut rasterizer = LinuxGlyphRasterizer::default();
    let mut alpha = Vec::new();
    let dummy = [1u8; 32];
    let req = GlyphRasterRequest {
        font: FontBlobRef {
            id: 1,
            face_index: 0,
            bytes: &dummy,
            retain: None,
        },
        glyph_id: 1,
        size_px: 16.0,
        subpx_x: 0,
        skew_deg: 0.0,
        embolden: false,
        hint_grid: true,
        axis_values: &[],
    };
    assert!(rasterizer.rasterize(&req, &mut alpha).is_none());
}
