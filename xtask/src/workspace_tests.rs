use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use tempfile::TempDir;

use crate::workspace::{
    WorkspaceError, WorkspaceGraph, WorkspacePackage, affected_packages, changed_files,
};

fn pkg(name: &str, manifest_dir: &str, reverse_deps: &[&str]) -> (String, WorkspacePackage) {
    (
        name.to_owned(),
        WorkspacePackage {
            id: format!("path+file:///repo/{manifest_dir}#{name}@0.0.1"),
            name: name.to_owned(),
            manifest_dir: manifest_dir.to_owned(),
            abs_dir: PathBuf::from(manifest_dir),
            reverse_deps: reverse_deps.iter().map(|s| (*s).to_owned()).collect(),
        },
    )
}

fn synthetic_graph() -> WorkspaceGraph {
    let packages = BTreeMap::from([
        pkg("core", "crates/core", &["runtime", "ui"]),
        pkg("runtime", "crates/runtime", &["app", "widget"]),
        pkg("ui", "crates/ui", &["app", "ui_extra", "widget"]),
        pkg("ui_extra", "crates/ui_extra", &["app"]),
        pkg("widget", "crates/widget", &["app"]),
        pkg("app", "crates/app", &[]),
        pkg("standalone", "crates/standalone", &[]),
    ]);
    WorkspaceGraph { packages }
}

fn run_git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn affected_packages_computes_reverse_transitive_closure_and_longest_prefix() {
    let graph = synthetic_graph();

    let from_core = affected_packages(&graph, &[PathBuf::from("crates/core/src/lib.rs")]);
    assert_eq!(
        from_core,
        vec!["app", "core", "runtime", "ui", "ui_extra", "widget"]
    );

    let from_ui_extra = affected_packages(&graph, &[PathBuf::from("crates/ui_extra/src/lib.rs")]);
    assert_eq!(from_ui_extra, vec!["app", "ui_extra"]);

    let from_exact_dir = affected_packages(&graph, &[PathBuf::from("crates/app")]);
    assert_eq!(from_exact_dir, vec!["app"]);

    let from_windows_rel =
        affected_packages(&graph, &[PathBuf::from("./crates\\runtime\\src\\mod.rs")]);
    assert_eq!(from_windows_rel, vec!["app", "runtime", "widget"]);

    let unrelated = affected_packages(&graph, &[PathBuf::from("docs/README.md")]);
    assert!(unrelated.is_empty());
}

#[test]
fn affected_packages_falls_back_to_all_workspace_packages_on_global_triggers() {
    let graph = synthetic_graph();
    let all_expected: Vec<String> = graph.packages.keys().cloned().collect();

    for trigger in [
        "Cargo.toml",
        "Cargo.lock",
        ".cargo/config.toml",
        "xtask",
        "xtask/src/main.rs",
    ] {
        let affected = affected_packages(&graph, &[PathBuf::from(trigger)]);
        assert_eq!(affected, all_expected, "trigger `{trigger}`");
    }
}

#[test]
fn workspace_graph_load_builds_manifest_dirs_and_reverse_deps() {
    let dir = TempDir::new().expect("create tempdir");
    fs::create_dir_all(dir.path().join("crates/a/src")).expect("mkdir a");
    fs::create_dir_all(dir.path().join("crates/b/src")).expect("mkdir b");
    fs::create_dir_all(dir.path().join("crates/c/src")).expect("mkdir c");

    fs::write(
        dir.path().join("Cargo.toml"),
        "[workspace]\nresolver = \"3\"\nmembers = [\"crates/a\", \"crates/b\", \"crates/c\"]\n",
    )
    .expect("write root Cargo.toml");

    fs::write(
        dir.path().join("crates/a/Cargo.toml"),
        "[package]\nname = \"a\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .expect("write a Cargo.toml");
    fs::write(dir.path().join("crates/a/src/lib.rs"), "pub fn a() {}\n").expect("write a lib.rs");

    fs::write(
        dir.path().join("crates/b/Cargo.toml"),
        "[package]\nname = \"b\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\na = { path = \"../a\" }\n",
    )
    .expect("write b Cargo.toml");
    fs::write(dir.path().join("crates/b/src/lib.rs"), "pub fn b() {}\n").expect("write b lib.rs");

    fs::write(
        dir.path().join("crates/c/Cargo.toml"),
        "[package]\nname = \"c\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[dependencies]\nb = { path = \"../b\" }\n",
    )
    .expect("write c Cargo.toml");
    fs::write(dir.path().join("crates/c/src/lib.rs"), "pub fn c() {}\n").expect("write c lib.rs");

    let graph = WorkspaceGraph::load(dir.path()).expect("load workspace graph");
    assert_eq!(graph.packages.len(), 3);
    assert_eq!(graph.packages["a"].manifest_dir, "crates/a");
    assert_eq!(graph.packages["b"].manifest_dir, "crates/b");
    assert_eq!(graph.packages["c"].manifest_dir, "crates/c");
    assert_eq!(graph.packages["a"].reverse_deps, vec!["b"]);
    assert_eq!(graph.packages["b"].reverse_deps, vec!["c"]);
    assert!(graph.packages["c"].reverse_deps.is_empty());

    let closure = affected_packages(&graph, &[PathBuf::from("crates/a/src/lib.rs")]);
    assert_eq!(closure, vec!["a", "b", "c"]);
}

#[test]
fn changed_files_reads_working_tree_renames_untracked_and_base_ref() {
    let dir = TempDir::new().expect("create tempdir");
    run_git(dir.path(), &["init"]);
    run_git(dir.path(), &["config", "user.name", "Test"]);
    run_git(dir.path(), &["config", "user.email", "test@example.com"]);

    fs::create_dir_all(dir.path().join("crates/a/src")).expect("mkdir a");
    fs::create_dir_all(dir.path().join("crates/b/src")).expect("mkdir b");
    fs::write(dir.path().join("crates/a/src/lib.rs"), "pub fn a() {}\n").expect("write a");
    fs::write(dir.path().join("crates/b/src/lib.rs"), "pub fn b() {}\n").expect("write b");

    run_git(dir.path(), &["add", "."]);
    run_git(dir.path(), &["commit", "-m", "initial"]);

    fs::write(
        dir.path().join("crates/a/src/lib.rs"),
        "pub fn a() -> u32 { 1 }\n",
    )
    .expect("modify a");
    run_git(
        dir.path(),
        &["mv", "crates/b/src/lib.rs", "crates/b/src/renamed.rs"],
    );
    fs::create_dir_all(dir.path().join("crates/c/src")).expect("mkdir c");
    fs::write(dir.path().join("crates/c/src/new.rs"), "pub fn c() {}\n").expect("write c");

    let status_changed = changed_files(dir.path(), None).expect("status changed");
    assert!(status_changed.contains(&PathBuf::from("crates/a/src/lib.rs")));
    assert!(status_changed.contains(&PathBuf::from("crates/b/src/lib.rs")));
    assert!(status_changed.contains(&PathBuf::from("crates/b/src/renamed.rs")));
    assert!(status_changed.contains(&PathBuf::from("crates/c/src/new.rs")));

    let base_changed = changed_files(dir.path(), Some("HEAD")).expect("base changed");
    assert!(base_changed.contains(&PathBuf::from("crates/a/src/lib.rs")));
    assert!(base_changed.contains(&PathBuf::from("crates/b/src/renamed.rs")));
    assert!(base_changed.contains(&PathBuf::from("crates/c/src/new.rs")));

    let err = changed_files(dir.path(), Some("nonexistent-ref-xyz")).expect_err("bad ref");
    assert!(matches!(err, WorkspaceError::CommandFailed { .. }));
}
