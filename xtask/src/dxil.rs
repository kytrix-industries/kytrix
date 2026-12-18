use std::{
    ffi::OsStr,
    fmt::Write as _,
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
};

use thiserror::Error;

const WINDOWS_KITS_BIN: &str = r"C:\Program Files (x86)\Windows Kits\10\bin";
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShaderSpec {
    pub hlsl_file: &'static str,
    pub entry_point: &'static str,
    pub profile: &'static str,
    pub dxil_file: &'static str,
}

impl ShaderSpec {
    pub const fn new(
        hlsl_file: &'static str,
        entry_point: &'static str,
        profile: &'static str,
        dxil_file: &'static str,
    ) -> Self {
        Self {
            hlsl_file,
            entry_point,
            profile,
            dxil_file,
        }
    }
}

pub const SHADER_SPECS: [ShaderSpec; 17] = [
    ShaderSpec::new("quad.hlsl", "vs_quad", "vs_6_6", "vs_quad.dxil"),
    ShaderSpec::new("quad.hlsl", "fs_quad", "ps_6_6", "fs_quad.dxil"),
    ShaderSpec::new("tex.hlsl", "vs_tex", "vs_6_6", "vs_tex.dxil"),
    ShaderSpec::new("tex.hlsl", "fs_tex", "ps_6_6", "fs_tex.dxil"),
    ShaderSpec::new("chart.hlsl", "vs_chart", "vs_6_6", "vs_chart.dxil"),
    ShaderSpec::new("chart.hlsl", "fs_chart", "ps_6_6", "fs_chart.dxil"),
    ShaderSpec::new(
        "chart_glow.hlsl",
        "vs_chart_glow",
        "vs_6_6",
        "vs_chart_glow.dxil",
    ),
    ShaderSpec::new(
        "chart_glow.hlsl",
        "fs_chart_glow",
        "ps_6_6",
        "fs_chart_glow.dxil",
    ),
    ShaderSpec::new(
        "backdrop.hlsl",
        "vs_fullscreen",
        "vs_6_6",
        "vs_fullscreen.dxil",
    ),
    ShaderSpec::new("backdrop.hlsl", "fs_layer", "ps_6_6", "fs_layer.dxil"),
    ShaderSpec::new(
        "backdrop.hlsl",
        "fs_kawase_down",
        "ps_6_6",
        "fs_kawase_down.dxil",
    ),
    ShaderSpec::new(
        "backdrop.hlsl",
        "vs_backdrop_composite",
        "vs_6_6",
        "vs_backdrop_composite.dxil",
    ),
    ShaderSpec::new(
        "backdrop.hlsl",
        "fs_backdrop_composite",
        "ps_6_6",
        "fs_backdrop_composite.dxil",
    ),
    ShaderSpec::new("ambient.hlsl", "vs_ambient", "vs_6_6", "vs_ambient.dxil"),
    ShaderSpec::new("ambient.hlsl", "fs_ambient", "ps_6_6", "fs_ambient.dxil"),
    ShaderSpec::new(
        "brand_loader.hlsl",
        "vs_brand_loader",
        "vs_6_6",
        "vs_brand_loader.dxil",
    ),
    ShaderSpec::new(
        "brand_loader.hlsl",
        "fs_brand_loader",
        "ps_6_6",
        "fs_brand_loader.dxil",
    ),
];

#[derive(Debug, Error)]
pub enum DxilError {
    #[error("could not locate `dxc.exe` on PATH or under `{kits_dir}`")]
    DxcNotFound { kits_dir: String },
    #[error("failed to execute `{program}`: {source}")]
    Spawn {
        program: String,
        #[source]
        source: io::Error,
    },
    #[error("dxc failed for `{hlsl}` ({entry} / {profile}) with status {status}:\n{stderr}")]
    CompileFailed {
        hlsl: String,
        entry: String,
        profile: String,
        status: String,
        stderr: String,
    },
    #[error("io error on {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("dxil consistency check failed for {count} shader(s):\n{detail}")]
    Mismatch { count: usize, detail: String },
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn create(prefix: &str) -> Result<Self, DxilError> {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{seq}", std::process::id()));
        if path.exists() {
            let _ = fs::remove_dir_all(&path);
        }
        fs::create_dir_all(&path).map_err(|source| DxilError::Io {
            path: path.clone(),
            source,
        })?;
        Ok(Self { path })
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

pub fn shader_dir(root: &Path) -> PathBuf {
    root.join("crates/platform/desktop_render/src/windows/shaders")
}

pub fn locate_dxc() -> Result<PathBuf, DxilError> {
    let path_env = std::env::var_os("PATH");
    find_dxc_in_paths_and_kits(path_env.as_deref(), Path::new(WINDOWS_KITS_BIN))
}

pub(crate) fn find_dxc_in_paths_and_kits(
    path_env: Option<&OsStr>,
    kits_bin_dir: &Path,
) -> Result<PathBuf, DxilError> {
    if let Some(raw_path) = path_env {
        for dir in std::env::split_paths(raw_path) {
            let candidate = dir.join("dxc.exe");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }

    if kits_bin_dir.is_dir()
        && let Ok(entries) = fs::read_dir(kits_bin_dir)
    {
        let mut versions: Vec<(Vec<u32>, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            let Some(ver) = parse_sdk_version(name) else {
                continue;
            };
            let candidate = path.join("x64").join("dxc.exe");
            if candidate.is_file() {
                versions.push((ver, candidate));
            }
        }
        versions.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some((_, best)) = versions.into_iter().next() {
            return Ok(best);
        }
    }

    Err(DxilError::DxcNotFound {
        kits_dir: kits_bin_dir.display().to_string(),
    })
}

pub(crate) fn parse_sdk_version(name: &str) -> Option<Vec<u32>> {
    let mut parts = Vec::new();
    for seg in name.split('.') {
        if seg.is_empty() || !seg.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(seg.parse::<u32>().ok()?);
    }
    if parts.is_empty() { None } else { Some(parts) }
}

pub(crate) fn first_diff_offset(a: &[u8], b: &[u8]) -> Option<usize> {
    a.iter()
        .zip(b.iter())
        .position(|(x, y)| x != y)
        .or_else(|| (a.len() != b.len()).then_some(a.len().min(b.len())))
}

pub fn run(root: &Path) -> Result<usize, DxilError> {
    let dxc = locate_dxc()?;
    let dir = shader_dir(root);
    let temp = TempDirGuard::create("kytrix-verify-dxil")?;

    let mut mismatches = 0usize;
    let mut detail = String::new();

    for spec in SHADER_SPECS {
        let hlsl_path = dir.join(spec.hlsl_file);
        let committed_path = dir.join(spec.dxil_file);
        let compiled_path = temp.path.join(spec.dxil_file);

        let out = Command::new(&dxc)
            .args([
                "-HV",
                "2021",
                "-O3",
                "-WX",
                "-Ges",
                "-Qstrip_reflect",
                "-Qstrip_debug",
                "-T",
                spec.profile,
                "-E",
                spec.entry_point,
                "-Fo",
            ])
            .arg(&compiled_path)
            .arg(&hlsl_path)
            .output()
            .map_err(|source| DxilError::Spawn {
                program: dxc.display().to_string(),
                source,
            })?;

        if !out.status.success() {
            let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
            combined.push_str(&String::from_utf8_lossy(&out.stderr));
            return Err(DxilError::CompileFailed {
                hlsl: spec.hlsl_file.to_owned(),
                entry: spec.entry_point.to_owned(),
                profile: spec.profile.to_owned(),
                status: out.status.to_string(),
                stderr: combined,
            });
        }

        let compiled = fs::read(&compiled_path).map_err(|source| DxilError::Io {
            path: compiled_path.clone(),
            source,
        })?;
        let committed = fs::read(&committed_path).map_err(|source| DxilError::Io {
            path: committed_path.clone(),
            source,
        })?;

        if let Some(offset) = first_diff_offset(&compiled, &committed) {
            mismatches += 1;
            let _ = writeln!(
                detail,
                "  {} ({} / {} -> {}): compiled={} bytes, committed={} bytes, first_diff_offset={}",
                spec.dxil_file,
                spec.hlsl_file,
                spec.entry_point,
                spec.profile,
                compiled.len(),
                committed.len(),
                offset
            );
        }
    }

    if mismatches > 0 {
        return Err(DxilError::Mismatch {
            count: mismatches,
            detail,
        });
    }

    println!(
        "Verified {} DXIL shader binaries via {}",
        SHADER_SPECS.len(),
        dxc.display()
    );
    Ok(SHADER_SPECS.len())
}
