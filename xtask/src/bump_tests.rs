use std::{fs, path::Path};

use semver::Version;
use tempfile::TempDir;

use crate::bump::{
    BumpError, BumpKind, find_repository_root, locate_packager_version, locate_workspace_version,
    replace_version, run,
};

const CARGO_MANIFEST: &str = concat!(
    "[workspace]\n",
    "resolver = \"3\"\n",
    "members = []\n",
    "\n",
    "[workspace.package]\n",
    "version = \"0.1.0\"\n",
    "edition = \"2024\"\n",
    "\n",
    "[workspace.dependencies]\n",
    "semver = \"1\"\n",
);

const PACKAGER_MANIFEST: &str = concat!(
    "# Kytrix packaging config.\n",
    "name = \"kytrix\"\n",
    "version = \"0.1.0\"\n",
    "\n",
    "[nsis]\n",
    "installMode = \"both\"\n",
);

fn fixture() -> TempDir {
    let dir = tempfile::tempdir().expect("create fixture");
    fs::create_dir(dir.path().join("release_notes")).expect("create release notes directory");
    fs::write(dir.path().join("Cargo.toml"), CARGO_MANIFEST).expect("write Cargo.toml");
    fs::write(dir.path().join("Packager.toml"), PACKAGER_MANIFEST).expect("write Packager.toml");
    dir
}

fn with_version(manifest: &str, version: &str) -> String {
    manifest.replacen(
        "version = \"0.1.0\"",
        &format!("version = \"{version}\""),
        1,
    )
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(path).expect("read file")
}

#[test]
fn major_bump_resets_minor_and_patch() {
    let version = Version::parse("1.2.3").expect("parse version");
    assert_eq!(
        BumpKind::Major.apply(&version).expect("bump version"),
        Version::new(2, 0, 0)
    );
}

#[test]
fn minor_bump_resets_patch() {
    let version = Version::parse("1.2.3").expect("parse version");
    assert_eq!(
        BumpKind::Minor.apply(&version).expect("bump version"),
        Version::new(1, 3, 0)
    );
}

#[test]
fn patch_bump_increments_patch() {
    let version = Version::parse("1.2.3").expect("parse version");
    assert_eq!(
        BumpKind::Patch.apply(&version).expect("bump version"),
        Version::new(1, 2, 4)
    );
}

#[test]
fn bump_kinds_are_parsed_from_their_cli_names() {
    assert_eq!(BumpKind::from_arg("major"), Some(BumpKind::Major));
    assert_eq!(BumpKind::from_arg("minor"), Some(BumpKind::Minor));
    assert_eq!(BumpKind::from_arg("patch"), Some(BumpKind::Patch));
    assert_eq!(BumpKind::from_arg("Minor"), None);
}

#[test]
fn a_component_overflow_is_reported() {
    let version = Version::new(u64::MAX, 0, 0);
    assert!(matches!(
        BumpKind::Major.apply(&version),
        Err(BumpError::VersionOverflow { .. })
    ));
}

#[test]
fn the_workspace_version_is_read_from_its_section() {
    let location = locate_workspace_version(CARGO_MANIFEST).expect("locate version");
    assert_eq!(location.version, Version::new(0, 1, 0));
}

#[test]
fn dependency_versions_are_not_the_workspace_version() {
    let manifest = concat!(
        "[workspace]\n",
        "[workspace.package]\n",
        "version = \"1.2.3\"\n",
        "\n",
        "[workspace.dependencies]\n",
        "version = \"9.9.9\"\n",
    );
    let location = locate_workspace_version(manifest).expect("locate version");
    assert_eq!(location.version, Version::new(1, 2, 3));
}

#[test]
fn the_packager_version_is_read_before_the_first_table() {
    let manifest = concat!(
        "# comment\n",
        "name = \"kytrix\"\n",
        "version = \"1.2.3\"\n",
        "\n",
        "[nsis]\n",
        "version = \"9.9.9\"\n",
    );
    let location = locate_packager_version(manifest).expect("locate version");
    assert_eq!(location.version, Version::new(1, 2, 3));
}

#[test]
fn replacing_the_version_preserves_comments_spacing_and_line_endings() {
    let manifest = concat!(
        "[workspace.package]\r\n",
        "# release version\r\n",
        "version = '0.1.0'  # bumped by xtask\r\n",
        "\r\n",
        "[other]\r\n",
    );
    let location = locate_workspace_version(manifest).expect("locate version");
    let updated = replace_version(manifest, location.line_index, &Version::new(0, 2, 0))
        .expect("replace version");

    assert_eq!(updated, manifest.replace("0.1.0", "0.2.0"));
    assert!(updated.contains("version = '0.2.0'  # bumped by xtask\r\n"));
}

#[test]
fn a_missing_section_is_reported() {
    assert!(matches!(
        locate_workspace_version("[workspace]\n"),
        Err(BumpError::MissingSection { .. })
    ));
}

#[test]
fn a_missing_version_is_reported() {
    assert!(matches!(
        locate_workspace_version("[workspace.package]\nedition = \"2024\"\n"),
        Err(BumpError::MissingVersion { .. })
    ));
}

#[test]
fn a_missing_packager_version_is_reported() {
    assert!(matches!(
        locate_packager_version("[nsis]\ninstallMode = \"both\"\n"),
        Err(BumpError::MissingPackagerVersion)
    ));
}

#[test]
fn duplicate_versions_are_reported() {
    let manifest = concat!(
        "[workspace.package]\n",
        "version = \"0.1.0\"\n",
        "version = \"0.2.0\"\n",
    );
    assert!(matches!(
        locate_workspace_version(manifest),
        Err(BumpError::DuplicateVersion { .. })
    ));
}

#[test]
fn duplicate_packager_versions_are_reported() {
    let manifest = concat!("version = \"0.1.0\"\n", "version = \"0.2.0\"\n",);
    assert!(matches!(
        locate_packager_version(manifest),
        Err(BumpError::DuplicatePackagerVersion)
    ));
}

#[test]
fn a_malformed_version_line_is_reported() {
    assert!(matches!(
        locate_workspace_version("[workspace.package]\nversion = 1\n"),
        Err(BumpError::MalformedVersionLine { .. })
    ));
}

#[test]
fn an_invalid_semver_is_reported() {
    assert!(matches!(
        locate_workspace_version("[workspace.package]\nversion = \"1.2\"\n"),
        Err(BumpError::InvalidVersion { .. })
    ));
}

#[test]
fn a_patch_bump_updates_both_manifests_and_creates_the_notes() {
    let dir = fixture();
    let outcome = run(dir.path(), BumpKind::Patch).expect("bump version");

    assert_eq!(outcome.previous, Version::new(0, 1, 0));
    assert_eq!(outcome.next, Version::new(0, 1, 1));
    assert!(outcome.notes_created);
    assert_eq!(
        read(dir.path().join("Cargo.toml")),
        with_version(CARGO_MANIFEST, "0.1.1")
    );
    assert_eq!(
        read(dir.path().join("Packager.toml")),
        with_version(PACKAGER_MANIFEST, "0.1.1")
    );
    assert_eq!(
        read(dir.path().join("release_notes/v0.1.1/en.md")),
        "# Kytrix v0.1.1\n"
    );
    assert_eq!(
        read(dir.path().join("release_notes/v0.1.1/zh-CN.md")),
        "# Kytrix v0.1.1\n"
    );
}

#[test]
fn major_and_minor_bumps_zero_the_lower_components() {
    let major_dir = fixture();
    let major = run(major_dir.path(), BumpKind::Major).expect("major bump");
    assert_eq!(major.next, Version::new(1, 0, 0));
    assert!(
        major_dir
            .path()
            .join("release_notes/v1.0.0/en.md")
            .is_file()
    );
    assert!(
        major_dir
            .path()
            .join("release_notes/v1.0.0/zh-CN.md")
            .is_file()
    );
    assert!(read(major_dir.path().join("Cargo.toml")).contains("version = \"1.0.0\""));

    let minor_dir = fixture();
    let minor = run(minor_dir.path(), BumpKind::Minor).expect("minor bump");
    assert_eq!(minor.next, Version::new(0, 2, 0));
    assert!(
        minor_dir
            .path()
            .join("release_notes/v0.2.0/zh-CN.md")
            .is_file()
    );
    assert!(read(minor_dir.path().join("Packager.toml")).contains("version = \"0.2.0\""));
}

#[test]
fn existing_release_notes_are_left_unchanged() {
    let dir = fixture();
    let directory = dir.path().join("release_notes/v0.1.1");
    fs::create_dir(&directory).expect("create version directory");
    let english = directory.join("en.md");
    let chinese = directory.join("zh-CN.md");
    fs::write(&english, "# Hand-written English notes\n").expect("write English note");
    fs::write(&chinese, "# 手写中文说明\n").expect("write Chinese note");

    let outcome = run(dir.path(), BumpKind::Patch).expect("bump version");

    assert!(!outcome.notes_created);
    assert_eq!(read(english), "# Hand-written English notes\n");
    assert_eq!(read(chinese), "# 手写中文说明\n");
    assert!(read(dir.path().join("Cargo.toml")).contains("version = \"0.1.1\""));
}

#[test]
fn a_missing_release_notes_directory_is_created() {
    let dir = fixture();
    fs::remove_dir(dir.path().join("release_notes")).expect("remove release notes directory");

    let outcome = run(dir.path(), BumpKind::Patch).expect("bump version");

    assert!(outcome.notes_created);
    assert!(dir.path().join("release_notes/v0.1.1/en.md").is_file());
    assert!(dir.path().join("release_notes/v0.1.1/zh-CN.md").is_file());
}

#[test]
fn mismatched_manifests_are_rejected_without_changes() {
    let dir = fixture();
    fs::write(
        dir.path().join("Packager.toml"),
        with_version(PACKAGER_MANIFEST, "0.2.0"),
    )
    .expect("write Packager.toml");

    let error = run(dir.path(), BumpKind::Patch).expect_err("version mismatch");

    assert!(matches!(error, BumpError::VersionMismatch { .. }));
    assert_eq!(read(dir.path().join("Cargo.toml")), CARGO_MANIFEST);
    assert_eq!(
        read(dir.path().join("Packager.toml")),
        with_version(PACKAGER_MANIFEST, "0.2.0")
    );
    assert!(!dir.path().join("release_notes/v0.1.1").exists());
}

#[test]
fn a_prerelease_version_is_rejected_before_any_write() {
    let dir = fixture();
    fs::write(
        dir.path().join("Cargo.toml"),
        with_version(CARGO_MANIFEST, "0.1.0-beta.1"),
    )
    .expect("write Cargo.toml");
    fs::write(
        dir.path().join("Packager.toml"),
        with_version(PACKAGER_MANIFEST, "0.1.0-beta.1"),
    )
    .expect("write Packager.toml");

    let error = run(dir.path(), BumpKind::Patch).expect_err("prerelease version");

    assert!(matches!(error, BumpError::UnsupportedVersion { .. }));
    assert!(!dir.path().join("release_notes/v0.1.1").exists());
}

#[test]
fn an_existing_version_path_that_is_a_file_is_rejected() {
    let dir = fixture();
    fs::write(dir.path().join("release_notes/v0.1.1"), "not a directory")
        .expect("write version file");

    let error = run(dir.path(), BumpKind::Patch).expect_err("version path is a file");

    assert!(matches!(error, BumpError::NoteNotADirectory(_)));
    assert_eq!(read(dir.path().join("Cargo.toml")), CARGO_MANIFEST);
}

#[test]
fn a_version_directory_missing_a_language_is_rejected() {
    let dir = fixture();
    let directory = dir.path().join("release_notes/v0.1.1");
    fs::create_dir(&directory).expect("create version directory");
    fs::write(directory.join("en.md"), "# Hand-written English notes\n")
        .expect("write English note");

    let error = run(dir.path(), BumpKind::Patch).expect_err("the Chinese note is missing");

    assert!(matches!(error, BumpError::MissingNote { .. }));
    assert_eq!(read(dir.path().join("Cargo.toml")), CARGO_MANIFEST);
}

#[test]
fn a_language_path_that_is_a_directory_is_rejected() {
    let dir = fixture();
    let directory = dir.path().join("release_notes/v0.1.1");
    fs::create_dir_all(directory.join("zh-CN.md")).expect("create language directory");
    fs::write(directory.join("en.md"), "# Hand-written English notes\n")
        .expect("write English note");

    let error = run(dir.path(), BumpKind::Patch).expect_err("the Chinese path is a directory");

    assert!(matches!(error, BumpError::NoteNotAFile(_)));
    assert_eq!(read(dir.path().join("Cargo.toml")), CARGO_MANIFEST);
}

#[test]
fn the_repository_root_is_found_from_a_nested_directory() {
    let dir = fixture();
    let nested = dir.path().join("crates/nested/src");
    fs::create_dir_all(&nested).expect("create nested directory");
    fs::write(
        nested.parent().expect("crate directory").join("Cargo.toml"),
        "[package]\nname = \"nested\"\nversion = \"0.1.0\"\n",
    )
    .expect("write nested Cargo.toml");

    let root = find_repository_root(&nested).expect("find repository root");
    assert_eq!(root.as_path(), dir.path());
}

#[test]
fn the_repository_root_is_found_in_a_crlf_manifest() {
    let dir = tempfile::tempdir().expect("create temp directory");
    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\r\nmembers = []\r\n",
    )
    .expect("write Cargo.toml");
    fs::write(dir.path().join("Packager.toml"), "version = \"0.1.0\"\r\n")
        .expect("write Packager.toml");

    let root = find_repository_root(dir.path()).expect("find repository root");
    assert_eq!(root.as_path(), dir.path());
}

#[test]
fn a_directory_without_the_manifests_has_no_repository_root() {
    let dir = tempfile::tempdir().expect("create temp directory");
    assert!(matches!(
        find_repository_root(dir.path()),
        Err(BumpError::RepositoryRootNotFound(_))
    ));
}
