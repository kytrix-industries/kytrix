use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque},
    io,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("failed to execute `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("command `{command}` failed with status {status}:\n{stderr}")]
    CommandFailed {
        command: String,
        status: String,
        stderr: String,
    },
    #[error("failed to parse cargo metadata JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error on {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

#[derive(Clone, Debug)]
pub struct WorkspacePackage {
    pub id: String,
    pub name: String,
    pub manifest_dir: String,
    pub abs_dir: PathBuf,
    pub reverse_deps: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct WorkspaceGraph {
    pub packages: BTreeMap<String, WorkspacePackage>,
}

impl WorkspaceGraph {
    pub fn load(root: &Path) -> Result<Self, WorkspaceError> {
        let abs_root = std::path::absolute(root).map_err(|source| WorkspaceError::Io {
            path: root.to_path_buf(),
            source,
        })?;
        let norm_root = normalize_abs_path(&abs_root);
        let canon_root = std::fs::canonicalize(&abs_root)
            .map(|p| normalize_abs_path(&p))
            .unwrap_or_else(|_| norm_root.clone());

        let out = Command::new("cargo")
            .current_dir(&abs_root)
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .output()
            .map_err(|source| WorkspaceError::Spawn {
                program: "cargo".to_owned(),
                source,
            })?;

        if !out.status.success() {
            return Err(WorkspaceError::CommandFailed {
                command: "cargo metadata --no-deps --format-version 1".to_owned(),
                status: out.status.to_string(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            });
        }

        let meta: CargoMetadata = serde_json::from_slice(&out.stdout)?;
        let member_ids: HashSet<String> = meta.workspace_members.into_iter().collect();
        let workspace_names: HashSet<String> = meta
            .packages
            .iter()
            .filter(|pkg| member_ids.is_empty() || member_ids.contains(&pkg.id))
            .map(|pkg| pkg.name.clone())
            .collect();

        let mut packages = BTreeMap::new();
        let mut rev_map: HashMap<String, BTreeSet<String>> = HashMap::new();

        for pkg in meta.packages {
            if !member_ids.is_empty() && !member_ids.contains(&pkg.id) {
                continue;
            }

            let manifest_path = PathBuf::from(&pkg.manifest_path);
            let abs_dir = manifest_path
                .parent()
                .map_or_else(|| abs_root.clone(), Path::to_path_buf);
            let manifest_dir = relative_dir(&abs_dir, &norm_root, &canon_root);

            for dep in pkg.dependencies {
                if dep.source.is_none()
                    && dep.name != pkg.name
                    && workspace_names.contains(&dep.name)
                {
                    rev_map
                        .entry(dep.name)
                        .or_default()
                        .insert(pkg.name.clone());
                }
            }

            packages.insert(
                pkg.name.clone(),
                WorkspacePackage {
                    id: pkg.id,
                    name: pkg.name,
                    manifest_dir,
                    abs_dir,
                    reverse_deps: Vec::new(),
                },
            );
        }

        for (pkg_name, rev_set) in rev_map {
            if let Some(pkg) = packages.get_mut(&pkg_name) {
                pkg.reverse_deps = rev_set.into_iter().collect();
            }
        }

        Ok(Self { packages })
    }
}

pub fn changed_files(root: &Path, base: Option<&str>) -> Result<Vec<PathBuf>, WorkspaceError> {
    let mut files = BTreeSet::new();

    match base {
        Some(ref_name) => {
            let diff_out = Command::new("git")
                .current_dir(root)
                .args([
                    "-c",
                    "core.quotePath=false",
                    "diff",
                    "--name-only",
                    ref_name,
                ])
                .output()
                .map_err(|source| WorkspaceError::Spawn {
                    program: "git".to_owned(),
                    source,
                })?;
            if !diff_out.status.success() {
                return Err(WorkspaceError::CommandFailed {
                    command: format!("git diff --name-only {ref_name}"),
                    status: diff_out.status.to_string(),
                    stderr: String::from_utf8_lossy(&diff_out.stderr).into_owned(),
                });
            }
            for line in String::from_utf8_lossy(&diff_out.stdout).lines() {
                let norm = normalize_git_path(line);
                if !norm.is_empty() {
                    files.insert(PathBuf::from(norm));
                }
            }

            let untracked_out = Command::new("git")
                .current_dir(root)
                .args([
                    "-c",
                    "core.quotePath=false",
                    "ls-files",
                    "--others",
                    "--exclude-standard",
                ])
                .output()
                .map_err(|source| WorkspaceError::Spawn {
                    program: "git".to_owned(),
                    source,
                })?;
            if !untracked_out.status.success() {
                return Err(WorkspaceError::CommandFailed {
                    command: "git ls-files --others --exclude-standard".to_owned(),
                    status: untracked_out.status.to_string(),
                    stderr: String::from_utf8_lossy(&untracked_out.stderr).into_owned(),
                });
            }
            for line in String::from_utf8_lossy(&untracked_out.stdout).lines() {
                let norm = normalize_git_path(line);
                if !norm.is_empty() {
                    files.insert(PathBuf::from(norm));
                }
            }
        }
        None => {
            let status_out = Command::new("git")
                .current_dir(root)
                .args([
                    "-c",
                    "core.quotePath=false",
                    "status",
                    "--porcelain",
                    "-uall",
                ])
                .output()
                .map_err(|source| WorkspaceError::Spawn {
                    program: "git".to_owned(),
                    source,
                })?;
            if !status_out.status.success() {
                return Err(WorkspaceError::CommandFailed {
                    command: "git status --porcelain -uall".to_owned(),
                    status: status_out.status.to_string(),
                    stderr: String::from_utf8_lossy(&status_out.stderr).into_owned(),
                });
            }
            for line in String::from_utf8_lossy(&status_out.stdout).lines() {
                if line.len() < 4 {
                    continue;
                }
                let raw_path = &line[3..];
                if let Some((old_path, new_path)) = raw_path.split_once(" -> ") {
                    let norm_old = normalize_git_path(old_path);
                    if !norm_old.is_empty() {
                        files.insert(PathBuf::from(norm_old));
                    }
                    let norm_new = normalize_git_path(new_path);
                    if !norm_new.is_empty() {
                        files.insert(PathBuf::from(norm_new));
                    }
                } else {
                    let norm = normalize_git_path(raw_path);
                    if !norm.is_empty() {
                        files.insert(PathBuf::from(norm));
                    }
                }
            }
        }
    }

    Ok(files.into_iter().collect())
}

pub fn affected_packages(graph: &WorkspaceGraph, changed: &[PathBuf]) -> Vec<String> {
    let mut normalized_paths = Vec::with_capacity(changed.len());
    for path in changed {
        let s = normalize_rel_path(path);
        if is_global_trigger(&s) {
            return graph.packages.keys().cloned().collect();
        }
        normalized_paths.push(s);
    }

    let mut queue = VecDeque::new();
    let mut visited = BTreeSet::new();

    for path in &normalized_paths {
        let mut best_match: Option<(&str, usize)> = None;
        for pkg in graph.packages.values() {
            if pkg.manifest_dir.is_empty() {
                continue;
            }
            let matches = path == &pkg.manifest_dir
                || path
                    .strip_prefix(&pkg.manifest_dir)
                    .is_some_and(|rest| rest.starts_with('/'));
            if matches {
                let len = pkg.manifest_dir.len();
                if best_match.is_none_or(|(_, best_len)| len > best_len) {
                    best_match = Some((pkg.name.as_str(), len));
                }
            }
        }
        if let Some((pkg_name, _)) = best_match
            && visited.insert(pkg_name.to_owned())
        {
            queue.push_back(pkg_name.to_owned());
        }
    }

    while let Some(pkg_name) = queue.pop_front() {
        if let Some(pkg) = graph.packages.get(&pkg_name) {
            for rev in &pkg.reverse_deps {
                if visited.insert(rev.clone()) {
                    queue.push_back(rev.clone());
                }
            }
        }
    }

    visited.into_iter().collect()
}

fn is_global_trigger(rel: &str) -> bool {
    rel == "Cargo.toml"
        || rel == "Cargo.lock"
        || rel == ".cargo/config.toml"
        || rel == "xtask"
        || rel.starts_with("xtask/")
}

fn normalize_git_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(trimmed);
    let mut s = unquoted.replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_owned();
    }
    s
}

fn normalize_rel_path(path: &Path) -> String {
    let mut s = path.to_string_lossy().replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_owned();
    }
    s
}

fn normalize_abs_path(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    raw.strip_prefix("//?/").unwrap_or(&raw).to_owned()
}

fn relative_dir(abs_dir: &Path, norm_root: &str, canon_root: &str) -> String {
    let norm_dir = normalize_abs_path(abs_dir);
    if let Some(rel) = strip_path_prefix_case_aware(&norm_dir, norm_root) {
        return rel;
    }
    if let Ok(canon_dir) = std::fs::canonicalize(abs_dir) {
        let norm_canon_dir = normalize_abs_path(&canon_dir);
        if let Some(rel) = strip_path_prefix_case_aware(&norm_canon_dir, canon_root) {
            return rel;
        }
    }
    norm_dir
}

fn strip_path_prefix_case_aware(path: &str, prefix: &str) -> Option<String> {
    let prefix = prefix.trim_end_matches('/');
    if path.len() < prefix.len() {
        return None;
    }
    let head = &path[..prefix.len()];
    let matches = if cfg!(windows) {
        head.eq_ignore_ascii_case(prefix)
    } else {
        head == prefix
    };
    if !matches {
        return None;
    }
    let rest = &path[prefix.len()..];
    if rest.is_empty() {
        return Some(String::new());
    }
    rest.strip_prefix('/')
        .map(|s| s.trim_end_matches('/').to_owned())
}

#[derive(Deserialize)]
struct CargoMetadata {
    packages: Vec<MetaPackage>,
    #[serde(default)]
    workspace_members: Vec<String>,
}

#[derive(Deserialize)]
struct MetaPackage {
    id: String,
    name: String,
    manifest_path: String,
    dependencies: Vec<MetaDependency>,
}

#[derive(Deserialize)]
struct MetaDependency {
    name: String,
    source: Option<String>,
}
