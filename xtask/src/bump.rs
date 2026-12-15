use std::{
    fs, io,
    path::{Path, PathBuf},
};

use semver::Version;
use thiserror::Error;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BumpKind {
    Major,
    Minor,
    Patch,
}

impl BumpKind {
    pub fn from_arg(value: &str) -> Option<Self> {
        match value {
            "major" => Some(Self::Major),
            "minor" => Some(Self::Minor),
            "patch" => Some(Self::Patch),
            _ => None,
        }
    }

    pub(crate) fn apply(self, version: &Version) -> Result<Version, BumpError> {
        match self {
            Self::Major => Ok(Version::new(next_component(version.major, version)?, 0, 0)),
            Self::Minor => Ok(Version::new(
                version.major,
                next_component(version.minor, version)?,
                0,
            )),
            Self::Patch => Ok(Version::new(
                version.major,
                version.minor,
                next_component(version.patch, version)?,
            )),
        }
    }
}

#[derive(Debug)]
pub struct BumpOutcome {
    pub previous: Version,
    pub next: Version,
    pub notes_created: bool,
}

const NOTE_LANGUAGES: [&str; 2] = ["en", "zh-CN"];

pub fn run(root: &Path, kind: BumpKind) -> Result<BumpOutcome, BumpError> {
    let cargo_path = root.join("Cargo.toml");
    let packager_path = root.join("Packager.toml");

    let cargo = read_manifest(&cargo_path)?;
    let packager = read_manifest(&packager_path)?;

    let VersionLocation {
        line_index: cargo_line,
        version: cargo_version,
    } = locate_workspace_version(&cargo)?;
    let VersionLocation {
        line_index: packager_line,
        version: packager_version,
    } = locate_packager_version(&packager)?;

    if cargo_version != packager_version {
        return Err(BumpError::VersionMismatch {
            cargo: cargo_version.to_string(),
            packager: packager_version.to_string(),
        });
    }
    ensure_plain_version(&cargo_version, &cargo_path)?;

    let next = kind.apply(&cargo_version)?;
    let notes_created = create_release_notes(root, &next)?;

    let cargo_updated = replace_version(&cargo, cargo_line, &next)?;
    let packager_updated = replace_version(&packager, packager_line, &next)?;

    write_manifest(&cargo_path, &cargo_updated)?;
    write_manifest(&packager_path, &packager_updated)?;

    Ok(BumpOutcome {
        previous: cargo_version,
        next,
        notes_created,
    })
}

pub fn find_repository_root(start: &Path) -> Result<PathBuf, BumpError> {
    for ancestor in start.ancestors() {
        let cargo_path = ancestor.join("Cargo.toml");
        if !cargo_path.is_file() || !ancestor.join("Packager.toml").is_file() {
            continue;
        }

        let cargo = read_manifest(&cargo_path)?;
        if cargo.lines().any(|line| line.trim() == "[workspace]") {
            return Ok(ancestor.to_path_buf());
        }
    }

    Err(BumpError::RepositoryRootNotFound(start.to_path_buf()))
}

fn next_component(component: u64, version: &Version) -> Result<u64, BumpError> {
    component
        .checked_add(1)
        .ok_or_else(|| BumpError::VersionOverflow {
            version: version.to_string(),
        })
}

fn read_manifest(path: &Path) -> Result<String, BumpError> {
    fs::read_to_string(path).map_err(|source| BumpError::Read {
        path: path.to_path_buf(),
        source,
    })
}

fn write_manifest(path: &Path, contents: &str) -> Result<(), BumpError> {
    fs::write(path, contents).map_err(|source| BumpError::Write {
        path: path.to_path_buf(),
        source,
    })
}

fn create_release_notes(root: &Path, version: &Version) -> Result<bool, BumpError> {
    let notes_dir = root.join("release_notes");
    let directory = notes_dir.join(format!("v{version}"));

    fs::create_dir_all(&notes_dir).map_err(|source| BumpError::Write {
        path: notes_dir,
        source,
    })?;

    match fs::create_dir(&directory) {
        Ok(()) => {
            for language in NOTE_LANGUAGES {
                let path = directory.join(format!("{language}.md"));
                fs::write(&path, format!("# Kytrix v{version}\n"))
                    .map_err(|source| BumpError::Write { path, source })?;
            }
            Ok(true)
        }
        Err(source) if source.kind() == io::ErrorKind::AlreadyExists => {
            require_release_notes(&directory)?;
            Ok(false)
        }
        Err(source) => Err(BumpError::Write {
            path: directory,
            source,
        }),
    }
}

fn require_release_notes(directory: &Path) -> Result<(), BumpError> {
    if !directory.is_dir() {
        return Err(BumpError::NoteNotADirectory(directory.to_path_buf()));
    }

    for language in NOTE_LANGUAGES {
        let path = directory.join(format!("{language}.md"));
        if path.is_file() {
            continue;
        }
        if path.exists() {
            return Err(BumpError::NoteNotAFile(path));
        }
        return Err(BumpError::MissingNote { path });
    }

    Ok(())
}

#[derive(Debug)]
pub(crate) struct VersionLocation {
    pub line_index: usize,
    pub version: Version,
}

pub(crate) fn locate_workspace_version(contents: &str) -> Result<VersionLocation, BumpError> {
    locate_section_version(contents, "workspace.package")
}

fn locate_section_version(contents: &str, section: &str) -> Result<VersionLocation, BumpError> {
    let mut found_section = false;
    let mut found: Option<VersionLocation> = None;

    for (line_index, line) in contents.split_inclusive('\n').enumerate() {
        if is_section_header(line) {
            if found_section {
                break;
            }
            if section_name(line) == Some(section) {
                found_section = true;
            }
            continue;
        }

        if !found_section {
            continue;
        }

        let Some(version) = version_from_line(line)? else {
            continue;
        };

        if found.is_some() {
            return Err(BumpError::DuplicateVersion {
                section: section.to_owned(),
            });
        }
        found = Some(VersionLocation {
            line_index,
            version,
        });
    }

    if !found_section {
        return Err(BumpError::MissingSection {
            section: section.to_owned(),
        });
    }

    found.ok_or_else(|| BumpError::MissingVersion {
        section: section.to_owned(),
    })
}

pub(crate) fn locate_packager_version(contents: &str) -> Result<VersionLocation, BumpError> {
    let mut found: Option<VersionLocation> = None;

    for (line_index, line) in contents.split_inclusive('\n').enumerate() {
        if is_section_header(line) {
            break;
        }

        let Some(version) = version_from_line(line)? else {
            continue;
        };

        if found.is_some() {
            return Err(BumpError::DuplicatePackagerVersion);
        }
        found = Some(VersionLocation {
            line_index,
            version,
        });
    }

    found.ok_or(BumpError::MissingPackagerVersion)
}

fn is_section_header(line: &str) -> bool {
    line.trim_start().starts_with('[')
}

fn section_name(line: &str) -> Option<&str> {
    let rest = line.trim_start().strip_prefix('[')?;
    let end = rest.find(']')?;
    Some(rest[..end].trim())
}

fn version_from_line(line: &str) -> Result<Option<Version>, BumpError> {
    let code = line.trim_start();
    if code.starts_with('#') {
        return Ok(None);
    }

    let Some((key, _)) = code.split_once('=') else {
        return Ok(None);
    };
    if key.trim() != "version" {
        return Ok(None);
    }

    let raw = quoted_value(line).ok_or_else(|| malformed_version_line(line))?;
    let version = Version::parse(raw).map_err(|source| BumpError::InvalidVersion {
        value: raw.to_owned(),
        source,
    })?;
    Ok(Some(version))
}

pub(crate) fn replace_version(
    contents: &str,
    line_index: usize,
    version: &Version,
) -> Result<String, BumpError> {
    let mut updated = String::with_capacity(contents.len() + 8);

    for (index, line) in contents.split_inclusive('\n').enumerate() {
        if index == line_index {
            updated.push_str(&replace_quoted_value(line, version)?);
        } else {
            updated.push_str(line);
        }
    }

    Ok(updated)
}

fn replace_quoted_value(line: &str, version: &Version) -> Result<String, BumpError> {
    let value = version.to_string();
    let equals = line.find('=').ok_or_else(|| malformed_version_line(line))?;
    let after_equals = &line[equals + 1..];
    let quote_offset = after_equals
        .find(['"', '\''])
        .ok_or_else(|| malformed_version_line(line))?;
    let quote = after_equals[quote_offset..]
        .chars()
        .next()
        .ok_or_else(|| malformed_version_line(line))?;
    let value_start = equals + 1 + quote_offset + quote.len_utf8();
    let value_end = line[value_start..]
        .find(quote)
        .ok_or_else(|| malformed_version_line(line))?
        + value_start;

    let mut updated = String::with_capacity(line.len() + value.len());
    updated.push_str(&line[..value_start]);
    updated.push_str(&value);
    updated.push_str(&line[value_end..]);
    Ok(updated)
}

fn quoted_value(line: &str) -> Option<&str> {
    let equals = line.find('=')?;
    let after_equals = &line[equals + 1..];
    let quote_offset = after_equals.find(['"', '\''])?;
    let quote = after_equals[quote_offset..].chars().next()?;
    let value_start = equals + 1 + quote_offset + quote.len_utf8();
    let value_end = line[value_start..].find(quote)?;
    Some(&line[value_start..value_start + value_end])
}

fn malformed_version_line(line: &str) -> BumpError {
    BumpError::MalformedVersionLine {
        line: line.trim().to_owned(),
    }
}

fn ensure_plain_version(version: &Version, path: &Path) -> Result<(), BumpError> {
    if version.pre.as_str().is_empty() && version.build.as_str().is_empty() {
        Ok(())
    } else {
        Err(BumpError::UnsupportedVersion {
            path: path.to_path_buf(),
            version: version.to_string(),
        })
    }
}

#[derive(Debug, Error)]
pub enum BumpError {
    #[error("failed to read {path:?}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to write {path:?}: {source}")]
    Write {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("no ancestor of {0:?} contains a [workspace] Cargo.toml and a Packager.toml")]
    RepositoryRootNotFound(PathBuf),
    #[error("Cargo.toml has no [{section}] section")]
    MissingSection { section: String },
    #[error("[{section}] has no version key")]
    MissingVersion { section: String },
    #[error("Packager.toml has no top-level version key")]
    MissingPackagerVersion,
    #[error("[{section}] defines more than one version key")]
    DuplicateVersion { section: String },
    #[error("Packager.toml defines more than one top-level version key")]
    DuplicatePackagerVersion,
    #[error("version line is malformed: {line}")]
    MalformedVersionLine { line: String },
    #[error("`{value}` is not a valid semantic version: {source}")]
    InvalidVersion {
        value: String,
        #[source]
        source: semver::Error,
    },
    #[error("{path:?} uses version {version}, which is not a plain MAJOR.MINOR.PATCH version")]
    UnsupportedVersion { path: PathBuf, version: String },
    #[error("Cargo.toml version {cargo} does not match Packager.toml version {packager}")]
    VersionMismatch { cargo: String, packager: String },
    #[error("version {version} cannot be incremented because a component is at its maximum")]
    VersionOverflow { version: String },
    #[error("{0:?} exists but is not a directory")]
    NoteNotADirectory(PathBuf),
    #[error("{0:?} exists but is not a file")]
    NoteNotAFile(PathBuf),
    #[error("{path:?} is missing; every release needs en.md and zh-CN.md")]
    MissingNote { path: PathBuf },
}
