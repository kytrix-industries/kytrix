use std::{collections::BTreeSet, fs, path::Path};

use tempfile::TempDir;

use crate::dxil::{
    DxilError, SHADER_SPECS, find_dxc_in_paths_and_kits, first_diff_offset, parse_sdk_version,
    shader_dir,
};

#[test]
fn shader_specs_cover_all_17_pipeline_entries_uniquely() {
    assert_eq!(SHADER_SPECS.len(), 17);

    let mut entries = BTreeSet::new();
    let mut outputs = BTreeSet::new();
    for spec in SHADER_SPECS {
        assert!(spec.hlsl_file.ends_with(".hlsl"));
        assert!(spec.dxil_file.ends_with(".dxil"));
        let expected_profile = if spec.entry_point.starts_with("vs_") {
            "vs_6_6"
        } else {
            "ps_6_6"
        };
        assert_eq!(spec.profile, expected_profile);
        assert!(entries.insert(spec.entry_point));
        assert!(outputs.insert(spec.dxil_file));
    }

    assert!(entries.contains("vs_brand_loader"));
    assert!(entries.contains("fs_brand_loader"));
    assert!(outputs.contains("vs_brand_loader.dxil"));
    assert!(outputs.contains("fs_brand_loader.dxil"));

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = manifest_dir.parent().expect("workspace root");
    let dir = shader_dir(root);
    for spec in SHADER_SPECS {
        assert!(
            dir.join(spec.hlsl_file).is_file(),
            "missing {}",
            spec.hlsl_file
        );
        assert!(
            dir.join(spec.dxil_file).is_file(),
            "missing {}",
            spec.dxil_file
        );
    }
}

#[test]
fn find_dxc_prefers_path_then_highest_windows_kits_version() {
    let dir = TempDir::new().expect("tempdir");
    let path_bin = dir.path().join("path_bin");
    let kits_bin = dir.path().join("kits_bin");
    fs::create_dir_all(&path_bin).expect("mkdir path");
    fs::create_dir_all(kits_bin.join("10.0.22621.0/x64")).expect("mkdir old sdk");
    fs::create_dir_all(kits_bin.join("10.0.26100.0/x64")).expect("mkdir new sdk");
    fs::create_dir_all(kits_bin.join("not-a-version/x64")).expect("mkdir non-ver");

    let old_dxc = kits_bin.join("10.0.22621.0/x64/dxc.exe");
    let new_dxc = kits_bin.join("10.0.26100.0/x64/dxc.exe");
    let bad_dxc = kits_bin.join("not-a-version/x64/dxc.exe");
    fs::write(&old_dxc, b"old").expect("write old");
    fs::write(&new_dxc, b"new").expect("write new");
    fs::write(&bad_dxc, b"bad").expect("write bad");

    let from_kits = find_dxc_in_paths_and_kits(None, &kits_bin).expect("should select highest sdk");
    assert_eq!(from_kits, new_dxc);

    let path_dxc = path_bin.join("dxc.exe");
    fs::write(&path_dxc, b"path").expect("write path dxc");
    let from_path =
        find_dxc_in_paths_and_kits(Some(path_bin.as_os_str()), &kits_bin).expect("should use PATH");
    assert_eq!(from_path, path_dxc);

    let empty_kits = dir.path().join("empty_kits");
    assert!(matches!(
        find_dxc_in_paths_and_kits(None, &empty_kits),
        Err(DxilError::DxcNotFound { .. })
    ));
}

#[test]
fn parse_sdk_version_and_first_diff_offset_handle_edge_cases() {
    assert_eq!(
        parse_sdk_version("10.0.26100.0"),
        Some(vec![10, 0, 26100, 0])
    );
    assert_eq!(parse_sdk_version("10.0.x64"), None);
    assert_eq!(parse_sdk_version(""), None);
    assert_eq!(parse_sdk_version("10..0"), None);

    assert_eq!(first_diff_offset(b"", b""), None);
    assert_eq!(first_diff_offset(b"abc", b"abc"), None);
    assert_eq!(first_diff_offset(b"abc", b"axc"), Some(1));
    assert_eq!(first_diff_offset(b"abc", b"abcd"), Some(3));
    assert_eq!(first_diff_offset(b"abcd", b"abc"), Some(3));

    let mismatch_msg = DxilError::Mismatch {
        count: 1,
        detail: "  vs_quad.dxil".to_owned(),
    }
    .to_string();
    assert!(mismatch_msg.contains("1 shader"));
    assert!(mismatch_msg.contains("vs_quad.dxil"));
}
