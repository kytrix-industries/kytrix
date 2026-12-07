use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::{Path, PathBuf},
};

use thiserror::Error;

pub const INVENTORY_PATH: &str = "tools/test-quality-inventory.md";

const SOURCE_ROOT: &str = "crates/ui_core/src";
const EXAMPLES_ROOT: &str = "crates/ui_core/examples";
const EXAMPLES_PREFIX: &str = "crates/ui_core/examples/";
const HIGH_DENSITY_THRESHOLD: usize = 20;
const TOP_FILE_LIMIT: usize = 10;

#[derive(Clone, Copy)]
enum MatchKind {
    Feature(&'static str),
    IncludeStr,
    Ignore,
}

impl MatchKind {
    fn occurrences(self, line: &str) -> usize {
        match self {
            Self::Feature(name) => feature_references(line, name),
            Self::IncludeStr => line.matches("include_str!").count(),
            Self::Ignore => line.matches("#[ignore").count(),
        }
    }
}

#[derive(Clone, Copy)]
struct CategorySpec {
    kind: MatchKind,
}

const CATEGORY_SPECS: [CategorySpec; 6] = [
    CategorySpec {
        kind: MatchKind::Feature("test-support"),
    },
    CategorySpec {
        kind: MatchKind::Feature("perf-probe"),
    },
    CategorySpec {
        kind: MatchKind::Feature("automation"),
    },
    CategorySpec {
        kind: MatchKind::Feature("hud"),
    },
    CategorySpec {
        kind: MatchKind::IncludeStr,
    },
    CategorySpec {
        kind: MatchKind::Ignore,
    },
];

const CATEGORY_COUNT: usize = CATEGORY_SPECS.len();

impl CategorySpec {
    fn label(self) -> String {
        match self.kind {
            MatchKind::Feature(name) => format!("cfg(feature = \"{name}\")"),
            MatchKind::IncludeStr => "include_str!".to_owned(),
            MatchKind::Ignore => "#[ignore]".to_owned(),
        }
    }
}

struct Location {
    file: String,
    line: usize,
}

struct Category {
    spec: CategorySpec,
    locations: Vec<Location>,
}

struct Inventory {
    source_files: usize,
    examples_files: usize,
    categories: Vec<Category>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InventoryMode {
    Write,
    Check,
}

#[derive(Debug)]
pub struct InventoryOutcome {
    pub scanned_files: usize,
    pub locations: usize,
}

pub fn run(root: &Path, mode: InventoryMode) -> Result<InventoryOutcome, InventoryError> {
    let inventory = Inventory::scan(root)?;
    let generated = inventory.render();
    let path = root.join(INVENTORY_PATH);

    match mode {
        InventoryMode::Write => {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|source| InventoryError::Write {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            fs::write(&path, generated.as_bytes()).map_err(|source| InventoryError::Write {
                path: path.clone(),
                source,
            })?;
        }
        InventoryMode::Check => check_inventory(&path, &generated)?,
    }

    Ok(InventoryOutcome {
        scanned_files: inventory.scanned_files(),
        locations: inventory.total_locations(),
    })
}

impl Inventory {
    fn scan(root: &Path) -> Result<Self, InventoryError> {
        let source_root = root.join(SOURCE_ROOT);
        if !source_root.is_dir() {
            return Err(InventoryError::MissingSourceRoot(source_root));
        }

        let mut files = Vec::new();
        collect_rust_files(root, &source_root, &mut files)?;
        let source_files = files.len();

        let examples_root = root.join(EXAMPLES_ROOT);
        let mut examples_files = 0;
        if examples_root.is_dir() {
            let mut example_files = Vec::new();
            collect_rust_files(root, &examples_root, &mut example_files)?;
            examples_files = example_files.len();
            files.extend(example_files);
        }
        files.sort();

        let mut categories: Vec<Category> = CATEGORY_SPECS
            .iter()
            .map(|spec| Category {
                spec: *spec,
                locations: Vec::new(),
            })
            .collect();

        for (relative, path) in &files {
            let contents = fs::read_to_string(path).map_err(|source| InventoryError::Read {
                path: path.clone(),
                source,
            })?;
            for (index, line) in contents.lines().enumerate() {
                let line_number = index + 1;
                for category in &mut categories {
                    for _ in 0..category.spec.kind.occurrences(line) {
                        category.locations.push(Location {
                            file: relative.clone(),
                            line: line_number,
                        });
                    }
                }
            }
        }

        Ok(Self {
            source_files,
            examples_files,
            categories,
        })
    }

    fn scanned_files(&self) -> usize {
        self.source_files + self.examples_files
    }

    fn total_locations(&self) -> usize {
        self.categories
            .iter()
            .map(|category| category.locations.len())
            .sum()
    }

    fn render(&self) -> String {
        let mut out = String::with_capacity(128 * 1024);
        out.push_str("# ui_core 测试质量清单\n\n");
        out.push_str("> 本文件由 `cargo xtask test-inventory` 生成，请勿手工编辑。\n");
        out.push_str(
            "> 复现比对：`cargo xtask test-inventory --check`（不一致时退出码为 1）；本阶段未接入 CI 阻断（PLAN M0 退出标准）。\n",
        );
        out.push_str(
            "> 清单反映生成时工作树的内容：`crates/ui_core` 改动后必须重新生成，否则 `--check` 会失败。\n",
        );
        out.push_str(
            "> 用途：PLAN M0-02 / Q-01 / D20 的测试质量清点——实现锁定测试、cfg 插桩与协议假设；本阶段只清点分类，不删除测试、不改行为。\n\n",
        );
        self.push_rules(&mut out);
        self.push_limits(&mut out);
        self.push_summary(&mut out);
        self.push_priority_files(&mut out);
        for (index, category) in self.categories.iter().enumerate() {
            self.push_category(&mut out, index + 1, category);
        }
        out
    }

    fn push_rules(&self, out: &mut String) {
        out.push_str("## 生成规则\n\n");
        let scanned = if self.examples_files == 0 {
            format!("本次共 {} 个。", self.scanned_files())
        } else {
            format!(
                "本次共 {} 个（src {}、examples {}）。",
                self.scanned_files(),
                self.source_files,
                self.examples_files
            )
        };
        out.push_str(&format!(
            "- 扫描范围：`{SOURCE_ROOT}` 与（存在时）`{EXAMPLES_ROOT}` 下全部 `.rs` 文件，{scanned}\n"
        ));
        out.push_str(
            "- 匹配方式：逐行文本匹配，不解析语法；每个匹配记一处，位置为仓库相对路径与 1 起行号。\n",
        );
        out.push_str(
            "- 确定性：文件按相对路径字典序、行号升序；路径统一使用 `/`；输出无时间戳、无绝对路径、无主机信息。\n",
        );
        out.push_str(
            "- `cfg(feature = \"X\")`：统计 `feature = \"X\"` 的出现处，覆盖 `cfg`、`cfg!`、`cfg_attr` 以及 `all`/`any`/`not` 组合，等价空白写法也计入。\n",
        );
        out.push_str(
            "- `include_str!`：统计全部出现处（PLAN 将其视为实现锁定与协议假设的候选来源）。\n",
        );
        out.push_str("- `#[ignore]`：统计 `#[ignore` 的出现处，含 `#[ignore = \"...\"]`。\n");
        out.push_str(&format!(
            "- 阈值：单文件同一类别出现 {HIGH_DENSITY_THRESHOLD} 处及以上标记为高密度文件（用于优先审查，不改变统计口径）；重点文件表取全部类别合计不低于阈值的前 {TOP_FILE_LIMIT} 个文件。\n\n"
        ));
    }

    fn push_limits(&self, out: &mut String) {
        out.push_str("## 口径与限制\n\n");
        out.push_str(&format!(
            "- 计数口径：汇总、分文件计数与出现位置默认同时包含 `{SOURCE_ROOT}` 与 `{EXAMPLES_ROOT}`；汇总表的 `其中 src`/`其中 examples` 两列给出拆分，examples 归属按路径前缀 `{EXAMPLES_PREFIX}` 判定。高密度阈值按合计计；与两份审查报告对齐时使用 `其中 src` 列。\n"
        ));
        out.push_str(
            "- `cfg(feature = \"X\")` 限制：`feature` 必须是独立标识符且后接 `=` 与精确引号名（容忍空白差异）；feature 别名或宏间接生成的配置不会被识别，`cfg` 之外的 feature 名单文本也不计入。\n",
        );
        out.push_str(
            "- `include_str!` 限制：只匹配连续字面文本 `include_str!`；`include_str !(...)`（token 间有空白）、宏别名或宏转发等写法会漏计。\n",
        );
        out.push_str(
            "- `#[ignore]` 限制：只匹配连续字面文本 `#[ignore`；`# [ ignore ]`、`#[cfg_attr(..., ignore)]` 或第三方测试框架的忽略机制会漏计。\n",
        );
        out.push_str(
            "- 上述变体若将来被引入，本清单会漏计；应在同一提交内更新匹配规则并重新生成（`--check` 会因文件过期而失败）。\n\n",
        );
    }

    fn push_summary(&self, out: &mut String) {
        out.push_str("## 汇总\n\n");
        out.push_str(
            "| 编号 | 类别 | 出现处 | 其中 src | 其中 examples | 涉及文件 | 高密度文件（单文件 ≥ 20 处） |\n",
        );
        out.push_str("| --- | --- | ---: | ---: | ---: | ---: | ---: |\n");

        for (index, category) in self.categories.iter().enumerate() {
            let counts = file_counts(&category.locations);
            let (source, examples) = root_split(&category.locations);
            out.push_str(&format!(
                "| {} | `{}` | {} | {} | {} | {} | {} |\n",
                index + 1,
                category.spec.label(),
                category.locations.len(),
                source,
                examples,
                counts.len(),
                dense_file_count(&[category])
            ));
        }

        let feature_categories: Vec<&Category> = self
            .categories
            .iter()
            .filter(|category| matches!(category.spec.kind, MatchKind::Feature(_)))
            .collect();
        let feature_locations: usize = feature_categories
            .iter()
            .map(|category| category.locations.len())
            .sum();
        let (feature_source, feature_examples) = split_total(&feature_categories);
        out.push_str(&format!(
            "| — | cfg 插桩合计（四个 feature） | {feature_locations} | {feature_source} | {feature_examples} | {} | {} |\n",
            distinct_file_count(&feature_categories),
            dense_file_count(&feature_categories)
        ));

        let all_categories: Vec<&Category> = self.categories.iter().collect();
        let (all_source, all_examples) = split_total(&all_categories);
        out.push_str(&format!(
            "| — | 全部类别合计 | {} | {all_source} | {all_examples} | {} | {} |\n\n",
            self.total_locations(),
            distinct_file_count(&all_categories),
            dense_file_count(&all_categories)
        ));
    }

    fn push_priority_files(&self, out: &mut String) {
        let mut rows: BTreeMap<&str, [usize; CATEGORY_COUNT]> = BTreeMap::new();
        for (index, category) in self.categories.iter().enumerate() {
            for location in &category.locations {
                rows.entry(location.file.as_str())
                    .or_insert([0; CATEGORY_COUNT])[index] += 1;
            }
        }

        let mut rows: Vec<(&str, [usize; CATEGORY_COUNT])> = rows.into_iter().collect();
        rows.sort_by(|left, right| {
            right
                .1
                .iter()
                .sum::<usize>()
                .cmp(&left.1.iter().sum::<usize>())
                .then_with(|| left.0.cmp(right.0))
        });
        rows.retain(|(_, counts)| counts.iter().sum::<usize>() >= HIGH_DENSITY_THRESHOLD);
        rows.truncate(TOP_FILE_LIMIT);

        out.push_str("## 重点文件\n\n");
        out.push_str(&format!(
            "全部类别合计不低于 {HIGH_DENSITY_THRESHOLD} 处的前 {TOP_FILE_LIMIT} 个文件（合计降序、路径升序）。\n\n"
        ));

        if rows.is_empty() {
            out.push_str("（无）\n\n");
            return;
        }

        out.push_str("| 文件 | test-support | perf-probe | automation | hud | include_str! | #[ignore] | 合计 |\n");
        out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n");
        for (file, counts) in rows {
            out.push_str(&format!("| `{file}` |"));
            for count in counts {
                out.push_str(&format!(" {count} |"));
            }
            out.push_str(&format!(" {} |\n", counts.iter().sum::<usize>()));
        }
        out.push('\n');
    }

    fn push_category(&self, out: &mut String, index: usize, category: &Category) {
        let counts = file_counts(&category.locations);
        let (source, examples) = root_split(&category.locations);
        out.push_str(&format!("## {index}. `{}`\n\n", category.spec.label()));
        out.push_str(&format!(
            "- 出现处：{}（其中 src {source}、examples {examples}）\n",
            category.locations.len()
        ));
        out.push_str(&format!("- 涉及文件：{}\n", counts.len()));
        out.push_str(&format!(
            "- 高密度文件（单文件 ≥ {HIGH_DENSITY_THRESHOLD} 处）：{}\n\n",
            dense_file_count(&[category])
        ));

        out.push_str("### 分文件计数\n\n");
        if counts.is_empty() {
            out.push_str("（无）\n\n");
        } else {
            out.push_str("| 文件 | 出现处 |\n| --- | ---: |\n");
            for (file, count) in &counts {
                out.push_str(&format!("| `{file}` | {count} |\n"));
            }
            out.push('\n');
        }

        out.push_str("### 出现位置\n\n");
        if category.locations.is_empty() {
            out.push_str("（无）\n\n");
            return;
        }
        for location in &category.locations {
            out.push_str(&format!("- `{}:{}`\n", location.file, location.line));
        }
        out.push('\n');
    }
}

fn collect_rust_files(
    root: &Path,
    directory: &Path,
    files: &mut Vec<(String, PathBuf)>,
) -> Result<(), InventoryError> {
    let entries = fs::read_dir(directory).map_err(|source| InventoryError::ReadDirectory {
        path: directory.to_path_buf(),
        source,
    })?;

    for entry in entries {
        let entry = entry.map_err(|source| InventoryError::ReadDirectory {
            path: directory.to_path_buf(),
            source,
        })?;
        let file_type = entry
            .file_type()
            .map_err(|source| InventoryError::ReadDirectory {
                path: entry.path(),
                source,
            })?;
        let path = entry.path();

        if file_type.is_dir() {
            collect_rust_files(root, &path, files)?;
        } else if file_type.is_file() && path.extension().is_some_and(|extension| extension == "rs")
        {
            let relative = path
                .strip_prefix(root)
                .map_err(|_| InventoryError::OutsideRepository(path.clone()))?;
            files.push((relative_string(relative), path));
        }
    }

    Ok(())
}

fn relative_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn feature_references(line: &str, feature: &str) -> usize {
    let mut count = 0;
    let mut offset = 0;

    while let Some(found) = line[offset..].find("feature") {
        let start = offset + found;
        let boundary = line[..start]
            .chars()
            .next_back()
            .is_none_or(|previous| !(previous.is_alphanumeric() || previous == '_'));
        if boundary {
            let tail = line[start + "feature".len()..].trim_start();
            if let Some(tail) = tail.strip_prefix('=') {
                let tail = tail.trim_start();
                if let Some(tail) = tail.strip_prefix('"')
                    && let Some(tail) = tail.strip_prefix(feature)
                    && tail.starts_with('"')
                {
                    count += 1;
                }
            }
        }
        offset = start + "feature".len();
    }

    count
}

fn file_counts(locations: &[Location]) -> Vec<(&str, usize)> {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for location in locations {
        *counts.entry(location.file.as_str()).or_insert(0) += 1;
    }

    let mut counts: Vec<(&str, usize)> = counts.into_iter().collect();
    counts.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| left.0.cmp(right.0)));
    counts
}

fn root_split(locations: &[Location]) -> (usize, usize) {
    let examples = locations
        .iter()
        .filter(|location| location.file.starts_with(EXAMPLES_PREFIX))
        .count();
    (locations.len() - examples, examples)
}

fn split_total(categories: &[&Category]) -> (usize, usize) {
    let mut source = 0;
    let mut examples = 0;
    for category in categories {
        let (category_source, category_examples) = root_split(&category.locations);
        source += category_source;
        examples += category_examples;
    }
    (source, examples)
}

fn distinct_file_count(categories: &[&Category]) -> usize {
    let mut files: BTreeSet<&str> = BTreeSet::new();
    for category in categories {
        for location in &category.locations {
            files.insert(location.file.as_str());
        }
    }
    files.len()
}

fn dense_file_count(categories: &[&Category]) -> usize {
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for category in categories {
        for location in &category.locations {
            *counts.entry(location.file.as_str()).or_insert(0) += 1;
        }
    }
    counts
        .values()
        .filter(|count| **count >= HIGH_DENSITY_THRESHOLD)
        .count()
}

fn check_inventory(path: &Path, generated: &str) -> Result<(), InventoryError> {
    let existing = match fs::read_to_string(path) {
        Ok(existing) => existing,
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            return Err(InventoryError::MissingInventory {
                path: path.to_path_buf(),
            });
        }
        Err(source) => {
            return Err(InventoryError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };

    if existing.replace("\r\n", "\n") == generated {
        return Ok(());
    }

    Err(InventoryError::OutdatedInventory {
        path: path.to_path_buf(),
        line: first_difference_line(&existing.replace("\r\n", "\n"), generated),
    })
}

fn first_difference_line(existing: &str, generated: &str) -> usize {
    let existing_lines: Vec<&str> = existing.lines().collect();
    let generated_lines: Vec<&str> = generated.lines().collect();
    let common = existing_lines.len().min(generated_lines.len());

    for index in 0..common {
        if existing_lines[index] != generated_lines[index] {
            return index + 1;
        }
    }

    common + 1
}

#[derive(Debug, Error)]
pub enum InventoryError {
    #[error("{0:?} is not a directory; expected a kytrix checkout")]
    MissingSourceRoot(PathBuf),
    #[error("failed to read {path:?}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("failed to read directory {path:?}: {source}")]
    ReadDirectory {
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
    #[error("{path:?} is missing; run `cargo xtask test-inventory` to generate it")]
    MissingInventory { path: PathBuf },
    #[error(
        "{path:?} is out of date (first difference at line {line}); run `cargo xtask test-inventory` to regenerate it"
    )]
    OutdatedInventory { path: PathBuf, line: usize },
    #[error("{0:?} is not inside the repository root")]
    OutsideRepository(PathBuf),
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use tempfile::TempDir;

    use super::*;

    const ALPHA_SOURCE: &str = concat!(
        "#[cfg(feature = \"test-support\")]\n",
        "fn first() {}\n",
        "\n",
        "#[cfg(feature = \"test-support\")]\n",
        "fn second() {}\n",
        "\n",
        "#[cfg(any(\n",
        "    feature = \"perf-probe\",\n",
        "    feature = \"automation\",\n",
        "))]\n",
        "fn probe() {}\n",
    );

    const BETA_SOURCE: &str = concat!(
        "#[cfg(feature = \"test-support\")]\n",
        "#[ignore = \"needs a real window\"]\n",
        "const SELF: &str = include_str!(\"beta.rs\");\n",
    );

    const EXAMPLE_SOURCE: &str = concat!(
        "#[cfg(feature = \"hud\")]\n",
        "fn hud() {}\n",
        "\n",
        "#[cfg(feature = \"hud\")]\n",
        "fn hud_off() {}\n",
    );

    fn fixture() -> TempDir {
        let dir = tempfile::tempdir().expect("create fixture");
        let source = dir.path().join("crates/ui_core/src");
        let examples = dir.path().join("crates/ui_core/examples");
        fs::create_dir_all(source.join("nested")).expect("create source root");
        fs::create_dir_all(&examples).expect("create examples root");
        fs::write(source.join("alpha.rs"), ALPHA_SOURCE).expect("write alpha");
        fs::write(source.join("nested").join("beta.rs"), BETA_SOURCE).expect("write beta");
        fs::write(examples.join("demo.rs"), EXAMPLE_SOURCE).expect("write example");
        fs::write(
            source.join("notes.txt"),
            "#[cfg(feature = \"test-support\")]\n",
        )
        .expect("write non-rust file");
        dir
    }

    fn category_count(inventory: &Inventory, label: &str) -> usize {
        inventory
            .categories
            .iter()
            .find(|category| category.spec.label() == label)
            .expect("category is present")
            .locations
            .len()
    }

    #[test]
    fn scanning_counts_every_category() {
        let dir = fixture();
        let inventory = Inventory::scan(dir.path()).expect("scan fixture");

        assert_eq!(inventory.scanned_files(), 3);
        assert_eq!(inventory.source_files, 2);
        assert_eq!(inventory.examples_files, 1);
        assert_eq!(
            category_count(&inventory, "cfg(feature = \"test-support\")"),
            3
        );
        assert_eq!(
            category_count(&inventory, "cfg(feature = \"perf-probe\")"),
            1
        );
        assert_eq!(
            category_count(&inventory, "cfg(feature = \"automation\")"),
            1
        );
        assert_eq!(category_count(&inventory, "cfg(feature = \"hud\")"), 2);
        assert_eq!(category_count(&inventory, "include_str!"), 1);
        assert_eq!(category_count(&inventory, "#[ignore]"), 1);
        assert_eq!(inventory.total_locations(), 9);
    }

    #[test]
    fn rendering_is_deterministic_and_uses_relative_paths() {
        let dir = fixture();
        let first = Inventory::scan(dir.path()).expect("scan fixture").render();
        let second = Inventory::scan(dir.path()).expect("scan fixture").render();

        assert_eq!(first, second);
        assert!(first.ends_with('\n'));
        assert!(first.contains("本次共 3 个（src 2、examples 1）"));
        assert!(first.contains("## 口径与限制"));
        assert!(first.contains("include_str !(...)"));
        assert!(first.contains("| — | 全部类别合计 | 9 | 7 | 2 | 3 | 0 |"));
        assert!(first.contains("- 出现处：2（其中 src 0、examples 2）"));
        assert!(!first.contains(dir.path().to_string_lossy().as_ref()));
        assert!(!first.contains("notes.txt"));
        assert!(first.contains("`crates/ui_core/src/nested/beta.rs:1`"));
        assert!(first.contains("`crates/ui_core/src/alpha.rs:8`"));
        assert!(first.contains("`crates/ui_core/examples/demo.rs:1`"));
        let before_second_category = first
            .split("## 2. `cfg(feature = \"perf-probe\")`")
            .next()
            .expect("the first category section");
        let alpha = before_second_category
            .find("crates/ui_core/src/alpha.rs:1`")
            .expect("first alpha location");
        let beta = before_second_category
            .find("crates/ui_core/src/nested/beta.rs:1`")
            .expect("first beta location");
        assert!(alpha < beta);
    }

    #[test]
    fn feature_references_require_the_exact_quoted_name() {
        assert_eq!(feature_references("cfg(feature = \"hud\")", "hud"), 1);
        assert_eq!(
            feature_references("cfg(feature=\"perf-probe\")", "perf-probe"),
            1
        );
        assert_eq!(
            feature_references("cfg(feature = \"test-support-extra\")", "test-support"),
            0
        );
        assert_eq!(feature_references("my_feature = \"hud\"", "hud"), 0);
        assert_eq!(
            feature_references("cfg(any(feature = \"hud\",feature = \"hud\"))", "hud"),
            2
        );
    }

    #[test]
    fn writing_then_checking_succeeds() {
        let dir = fixture();
        let outcome = run(dir.path(), InventoryMode::Write).expect("write inventory");

        assert_eq!(outcome.scanned_files, 3);
        assert_eq!(outcome.locations, 9);
        assert!(dir.path().join(INVENTORY_PATH).is_file());
        run(dir.path(), InventoryMode::Check).expect("inventory is up to date");
    }

    #[test]
    fn checking_a_missing_inventory_fails() {
        let dir = fixture();
        assert!(matches!(
            run(dir.path(), InventoryMode::Check),
            Err(InventoryError::MissingInventory { .. })
        ));
    }

    #[test]
    fn checking_a_modified_inventory_reports_the_exact_first_differing_line() {
        let dir = fixture();
        run(dir.path(), InventoryMode::Write).expect("write inventory");
        let path = dir.path().join(INVENTORY_PATH);
        let generated = fs::read_to_string(&path).expect("read inventory");

        let appended_line = generated.lines().count() + 1;
        let mut appended = generated.clone();
        appended.push_str("手工追加的一行\n");
        fs::write(&path, appended).expect("write appended inventory");
        assert_eq!(outdated_line(dir.path()), appended_line);

        run(dir.path(), InventoryMode::Write).expect("regenerate inventory");
        let summary_line = generated
            .lines()
            .position(|line| line == "## 汇总")
            .expect("the summary heading")
            + 1;
        let edited = generated.replacen("## 汇总", "## 汇总（已编辑）", 1);
        fs::write(&path, edited).expect("write edited inventory");
        assert_eq!(outdated_line(dir.path()), summary_line);

        run(dir.path(), InventoryMode::Write).expect("regenerate inventory");
        fs::write(&path, "").expect("write empty inventory");
        assert_eq!(outdated_line(dir.path()), 1);

        run(dir.path(), InventoryMode::Write).expect("regenerate inventory");
        run(dir.path(), InventoryMode::Check).expect("regenerated inventory is up to date");
    }

    #[test]
    fn checking_after_a_source_change_fails() {
        let dir = fixture();
        run(dir.path(), InventoryMode::Write).expect("write inventory");

        let alpha = dir.path().join("crates/ui_core/src/alpha.rs");
        let mut contents = fs::read_to_string(&alpha).expect("read alpha");
        contents.push_str("#[cfg(feature = \"automation\")]\n");
        fs::write(&alpha, contents).expect("write changed alpha");

        assert!(matches!(
            run(dir.path(), InventoryMode::Check),
            Err(InventoryError::OutdatedInventory { .. })
        ));
    }

    #[test]
    fn checking_accepts_crlf_checkouts() {
        let dir = fixture();
        run(dir.path(), InventoryMode::Write).expect("write inventory");
        let path = dir.path().join(INVENTORY_PATH);
        let contents = fs::read_to_string(&path).expect("read inventory");
        fs::write(&path, contents.replace('\n', "\r\n")).expect("write crlf inventory");

        run(dir.path(), InventoryMode::Check).expect("crlf inventory is up to date");
    }

    #[test]
    fn scanning_without_the_examples_root_uses_source_files_only() {
        let dir = fixture();
        fs::remove_dir_all(dir.path().join(EXAMPLES_ROOT)).expect("remove examples root");

        let inventory = Inventory::scan(dir.path()).expect("scan fixture");

        assert_eq!(inventory.scanned_files(), 2);
        assert_eq!(inventory.source_files, 2);
        assert_eq!(inventory.examples_files, 0);
        assert_eq!(category_count(&inventory, "cfg(feature = \"hud\")"), 0);
        let rendered = inventory.render();
        assert!(rendered.contains("本次共 2 个。"));
        assert!(rendered.contains("- 出现处：0（其中 src 0、examples 0）"));
    }

    #[test]
    fn scanning_a_non_utf8_source_file_is_reported() {
        let dir = fixture();
        let broken = dir.path().join(SOURCE_ROOT).join("broken.rs");
        fs::write(&broken, [0xFF_u8, 0xFE, 0xFD]).expect("write non-utf8 source");

        match Inventory::scan(dir.path()) {
            Err(InventoryError::Read { path, .. }) => assert_eq!(path, broken),
            Err(other) => panic!("expected a read error, got {other:?}"),
            Ok(_) => panic!("expected a read error, got a successful scan"),
        }
    }

    #[test]
    fn scanning_without_the_ui_core_source_root_fails() {
        let dir = tempfile::tempdir().expect("create fixture");
        assert!(matches!(
            Inventory::scan(dir.path()),
            Err(InventoryError::MissingSourceRoot(_))
        ));
    }

    fn outdated_line(root: &Path) -> usize {
        match run(root, InventoryMode::Check) {
            Err(InventoryError::OutdatedInventory { line, .. }) => line,
            Err(other) => panic!("expected an outdated inventory, got {other:?}"),
            Ok(_) => panic!("expected an outdated inventory, but the check succeeded"),
        }
    }
}
