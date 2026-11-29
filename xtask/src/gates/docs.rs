use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
};

use super::{CargoCommand, GateError, Output, StreamKind};

const DESIGN_DOC: &str = ".docs/perf-redesign/design-options.md";
const BASELINE_DOC: &str = ".docs/perf-redesign/baseline.md";
const SEMANTICS_MATRIX: &str = ".docs/perf-redesign/semantics-matrix.md";
const RUSTDOC_FLAGS: (&str, &str) = ("RUSTDOCFLAGS", "-D warnings");
const GATE_SECTIONS: [&str; 8] = ["4.2.1", "4.2.2", "4.4", "4.5", "4.6", "5.2", "5.4", "7"];
const EXTERNAL_MARKERS: [&str; 3] = [".md", "AGENTS", "设计文档"];
const CITED_DOCS: [&str; 6] = [
    BASELINE_DOC,
    ".docs/perf-redesign/research-declarative.md",
    ".docs/perf-redesign/research-gpu.md",
    ".docs/perf-redesign/research-new-libs.md",
    ".docs/perf-redesign/research-node-tree.md",
    ".docs/perf-redesign/research-web.md",
];
pub(super) const SEMANTICS_MATRIX_ENTRIES: usize = 37;

pub(super) fn design_doc_path(root: &Path) -> PathBuf {
    root.join(DESIGN_DOC)
}

pub(super) fn semantics_matrix_path(root: &Path) -> PathBuf {
    root.join(SEMANTICS_MATRIX)
}

pub(super) fn cited_doc_paths(root: &Path) -> Vec<PathBuf> {
    CITED_DOCS.iter().map(|path| root.join(path)).collect()
}

pub(super) fn commands() -> Vec<CargoCommand> {
    vec![
        CargoCommand {
            label: "doc(ui_core,perf-probe)".to_owned(),
            args: [
                "doc",
                "-p",
                "ui_core",
                "--no-deps",
                "--features",
                "perf-probe",
            ]
            .iter()
            .map(|argument| (*argument).to_owned())
            .collect(),
            env: vec![(RUSTDOC_FLAGS.0.to_owned(), RUSTDOC_FLAGS.1.to_owned())],
        },
        CargoCommand {
            label: "doc(xtask)".to_owned(),
            args: ["doc", "-p", "xtask", "--no-deps"]
                .iter()
                .map(|argument| (*argument).to_owned())
                .collect(),
            env: Vec::new(),
        },
    ]
}

#[derive(Debug)]
pub(super) struct SemanticsMatrixReport {
    pub entries: usize,
    pub path: PathBuf,
}

impl SemanticsMatrixReport {
    pub(super) fn render(&self, output: &Output) {
        output.line(
            StreamKind::Stdout,
            &format!("== semantics matrix: {} ==", self.path.display()),
        );
        output.line(
            StreamKind::Stdout,
            &format!(
                "   entries: {} (expected {SEMANTICS_MATRIX_ENTRIES})",
                self.entries
            ),
        );
    }
}

pub(super) fn check_semantics_matrix(root: &Path) -> Result<SemanticsMatrixReport, GateError> {
    let path = semantics_matrix_path(root);
    let text = fs::read_to_string(&path).map_err(|source| GateError::SemanticsMatrixRead {
        path: path.clone(),
        source,
    })?;
    Ok(SemanticsMatrixReport {
        entries: text.lines().filter(|line| matrix_entry(line)).count(),
        path,
    })
}

pub(super) struct CitedDocumentReport {
    paths: Vec<PathBuf>,
}

impl CitedDocumentReport {
    pub(super) fn render(&self, output: &Output) {
        output.line(
            StreamKind::Stdout,
            &format!("== cited documents: {} committed ==", self.paths.len()),
        );
        for path in &self.paths {
            output.line(StreamKind::Stdout, &format!("   {}", path.display()));
        }
    }
}

pub(super) fn check_cited_documents(root: &Path) -> Result<CitedDocumentReport, GateError> {
    let paths = cited_doc_paths(root);
    for path in &paths {
        fs::read_to_string(path).map_err(|source| GateError::CitedDocRead {
            path: path.clone(),
            source,
        })?;
    }
    Ok(CitedDocumentReport { paths })
}

fn matrix_entry(line: &str) -> bool {
    let Some(rest) = line.trim_start().strip_prefix('|') else {
        return false;
    };
    let cell = rest.split('|').next().unwrap_or_default().trim();
    let mut characters = cell.chars();
    let Some(kind) = characters.next() else {
        return false;
    };
    if !matches!(kind, 'M' | 'A' | 'R') {
        return false;
    }
    let mut digits = 0;
    let mut suffix = false;
    for character in characters {
        if character.is_ascii_digit() && !suffix {
            digits += 1;
        } else if matches!(character, 'a' | 'b') && digits > 0 && !suffix {
            suffix = true;
        } else {
            return false;
        }
    }
    digits > 0
}

pub(super) struct SectionReferenceReport {
    headings: usize,
    references: usize,
    unresolved: Vec<UnresolvedReference>,
    missing_gate_sections: Vec<&'static str>,
    path: PathBuf,
}

impl SectionReferenceReport {
    pub(super) fn missing_gate_sections(&self) -> &[&'static str] {
        &self.missing_gate_sections
    }

    pub(super) fn render(&self, output: &Output) {
        output.line(
            StreamKind::Stdout,
            &format!("== design doc: {} ==", self.path.display()),
        );
        output.line(
            StreamKind::Stdout,
            &format!(
                "   headings: {}, section references: {}, unresolved: {}",
                self.headings,
                self.references,
                self.unresolved.len()
            ),
        );
        for reference in &self.unresolved {
            output.line(
                StreamKind::Stdout,
                &format!(
                    "   NOTE §{} at line {}: no such heading in this document",
                    reference.number, reference.line
                ),
            );
        }
        let present = GATE_SECTIONS
            .iter()
            .filter(|anchor| !self.missing_gate_sections.contains(anchor))
            .map(|anchor| format!("§{anchor}"))
            .collect::<Vec<_>>();
        output.line(
            StreamKind::Stdout,
            &format!("   gate sections: {}", present.join(", ")),
        );
    }
}

struct UnresolvedReference {
    number: String,
    line: usize,
}

type ExternalHeadings = HashMap<String, Option<HashSet<String>>>;

pub(super) fn check_section_references(root: &Path) -> Result<SectionReferenceReport, GateError> {
    let path = design_doc_path(root);
    let text = fs::read_to_string(&path).map_err(|source| GateError::DesignDocRead {
        path: path.clone(),
        source,
    })?;
    let headings = heading_numbers(&text);
    let mut references = 0;
    let mut unresolved = Vec::new();
    let mut in_fence = false;
    let mut external_document: Option<String> = None;
    let mut external_headings = ExternalHeadings::new();
    for (index, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if heading_number(line).is_some() {
            external_document = None;
        }
        if let Some(name) = named_document(line) {
            external_document = Some(name);
        }
        let external = earliest_external_marker(line);
        for (start, number) in section_references(line) {
            if external.is_some_and(|offset| offset < start) {
                continue;
            }
            references += 1;
            if headings.contains(&number) {
                continue;
            }
            let attributed = external_document.as_deref().is_some_and(|document| {
                external_document_headings(root, document, &mut external_headings)
                    .is_some_and(|document_headings| document_headings.contains(&number))
            });
            if !attributed {
                unresolved.push(UnresolvedReference {
                    number,
                    line: index + 1,
                });
            }
        }
    }
    let missing_gate_sections = GATE_SECTIONS
        .iter()
        .copied()
        .filter(|anchor| !headings.contains(*anchor))
        .collect::<Vec<_>>();
    Ok(SectionReferenceReport {
        headings: headings.len(),
        references,
        unresolved,
        missing_gate_sections,
        path,
    })
}

fn external_document_headings<'a>(
    root: &Path,
    name: &str,
    cache: &'a mut ExternalHeadings,
) -> Option<&'a HashSet<String>> {
    cache
        .entry(name.to_owned())
        .or_insert_with(|| {
            fs::read_to_string(root.join(".docs/perf-redesign").join(name))
                .ok()
                .map(|text| heading_numbers(&text))
        })
        .as_ref()
}

fn named_document(line: &str) -> Option<String> {
    let mut found = None;
    let mut search = 0;
    while let Some(position) = line[search..].find(".md") {
        let end = search + position + 3;
        let bytes = line.as_bytes();
        let mut begin = end - 3;
        while begin > 0 {
            let character = bytes[begin - 1];
            if character.is_ascii_alphanumeric() || matches!(character, b'_' | b'-' | b'.') {
                begin -= 1;
            } else {
                break;
            }
        }
        let name = &line[begin..end];
        if name != ".md" {
            found = Some(name.to_owned());
        }
        search = end;
    }
    found
}

fn heading_numbers(text: &str) -> HashSet<String> {
    let mut headings = HashSet::new();
    let mut in_fence = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if let Some(number) = heading_number(line) {
            headings.insert(number);
        }
    }
    headings
}

fn heading_number(line: &str) -> Option<String> {
    let hashes = line
        .chars()
        .take_while(|character| *character == '#')
        .count();
    if !(1..=4).contains(&hashes) {
        return None;
    }
    let rest = line[hashes..].trim_start();
    let end = rest
        .find(|character: char| !(character.is_ascii_digit() || character == '.'))
        .unwrap_or(rest.len());
    let number = rest[..end].trim_end_matches('.');
    if number.is_empty() || number.starts_with('.') || number.contains("..") {
        return None;
    }
    let delimiter = rest[end..].chars().next().is_none_or(|character| {
        character.is_whitespace() || matches!(character, '、' | ':' | '：' | '.')
    });
    delimiter.then(|| number.to_owned())
}

fn section_references(line: &str) -> Vec<(usize, String)> {
    let mut references = Vec::new();
    let mut offset = 0;
    const MARKER: &str = "§";
    while let Some(position) = line[offset..].find(MARKER) {
        let start = offset + position;
        let rest = line[start + MARKER.len()..].trim_start();
        let end = rest
            .find(|character: char| !(character.is_ascii_digit() || character == '.'))
            .unwrap_or(rest.len());
        let number = rest[..end].trim_end_matches('.');
        if !number.is_empty() && !number.starts_with('.') && !number.contains("..") {
            references.push((start, number.to_owned()));
        }
        offset = start + MARKER.len();
    }
    references
}

fn earliest_external_marker(line: &str) -> Option<usize> {
    EXTERNAL_MARKERS
        .iter()
        .filter_map(|marker| line.find(marker))
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_doc(text: &str) -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = design_doc_path(directory.path());
        fs::create_dir_all(path.parent().expect("doc parent")).expect("create the doc directory");
        fs::write(&path, text).expect("write the design doc");
        directory
    }

    fn write_matrix(text: &str) -> tempfile::TempDir {
        let directory = tempfile::tempdir().expect("temp dir");
        let path = semantics_matrix_path(directory.path());
        fs::create_dir_all(path.parent().expect("matrix parent"))
            .expect("create the matrix directory");
        fs::write(&path, text).expect("write the semantics matrix");
        directory
    }

    fn write_cited_doc(directory: &tempfile::TempDir, name: &str, text: &str) {
        let path = directory.path().join(".docs/perf-redesign").join(name);
        fs::create_dir_all(path.parent().expect("doc parent")).expect("create the doc directory");
        fs::write(&path, text).expect("write the cited document");
    }

    const VALID_DOC: &str = "\
# 1. 结论先行

见 §4.2.2 与 §4.5 第 3 条，另见 §7 的裁决。

## 4.2 预算表

### 4.2.1 引擎原语场景

### 4.2.2 真实应用场景

## 4.4 每阶段门禁

## 4.5 测量纪律

## 4.6 门禁实现清单

## 5.2 各阶段

### 4.4.1 E 类场景

## 5.4 每阶段的「反向门禁」

# 7. 所有者裁决
";

    const VALID_MATRIX: &str = "\
# 语义矩阵

| id | 语义 |
|---|---|
| M1 | 两层各 0.5 的重叠区 = 0.25 |
| A6b | Windows / mac-Linux |
| R1 | 反向门禁 |

正文里的 M9 不是表格行。
";

    #[test]
    fn a_document_whose_gate_sections_and_references_exist_passes() {
        let directory = write_doc(VALID_DOC);
        let report = check_section_references(directory.path()).expect("check the references");
        assert!(report.unresolved.is_empty());
        assert!(report.missing_gate_sections().is_empty());
        assert_eq!(report.references, 3);
        assert_eq!(report.headings, 11);
    }

    #[test]
    fn a_missing_gate_section_is_named() {
        let directory = write_doc(&VALID_DOC.replace("## 5.4 每阶段的「反向门禁」\n", ""));
        let report = check_section_references(directory.path()).expect("check the references");
        assert_eq!(report.missing_gate_sections(), ["5.4"]);
    }

    #[test]
    fn a_reference_without_a_heading_is_reported_but_not_a_gate_section() {
        let directory = write_doc(&format!("{VALID_DOC}\n详见 §9.9。\n"));
        let report = check_section_references(directory.path()).expect("check the references");
        assert_eq!(report.unresolved.len(), 1);
        assert_eq!(report.unresolved[0].line, 25);
        assert!(report.missing_gate_sections().is_empty());
    }

    #[test]
    fn references_to_another_document_are_skipped() {
        let directory = write_doc(&format!(
            "{VALID_DOC}\n见 `baseline.md` §9.2 与 AGENTS §1.5，设计文档 §2.10 同口径。\n"
        ));
        let report = check_section_references(directory.path()).expect("check the references");
        assert!(
            report.unresolved.is_empty(),
            "unexpected unresolved references: {:?}",
            report
                .unresolved
                .iter()
                .map(|reference| (&reference.number, reference.line))
                .collect::<Vec<_>>()
        );
        assert_eq!(report.references, 3);
    }

    #[test]
    fn a_reference_on_a_following_line_is_attributed_to_the_named_document() {
        let directory = write_doc(&format!(
            "{VALID_DOC}\n> 数值出处：`baseline.md` §2.1、§9.9\n\n| B1 | 证据（§9.8） |\n"
        ));
        write_cited_doc(&directory, "baseline.md", "## 2.1 实测\n\n## 9.8 热点\n");
        let report = check_section_references(directory.path()).expect("check the references");
        assert!(
            report.unresolved.is_empty(),
            "unexpected unresolved references: {:?}",
            report
                .unresolved
                .iter()
                .map(|reference| (&reference.number, reference.line))
                .collect::<Vec<_>>()
        );
        assert_eq!(report.references, 4);
    }

    #[test]
    fn a_cross_line_reference_must_exist_in_the_named_document() {
        let directory = write_doc(&format!(
            "{VALID_DOC}\n> 数值出处：`baseline.md` §2.1\n\n| B1 | 证据（§9.8） |\n"
        ));
        write_cited_doc(&directory, "baseline.md", "## 2.1 实测\n");
        let report = check_section_references(directory.path()).expect("check the references");
        assert_eq!(report.unresolved.len(), 1);
        assert_eq!(report.unresolved[0].number, "9.8");
    }

    #[test]
    fn a_heading_ends_the_external_document_context() {
        let directory = write_doc(&format!(
            "{VALID_DOC}\n> 见 `baseline.md` §9.9\n\n## 5.5 附录\n\n见 §9.8。\n"
        ));
        write_cited_doc(&directory, "baseline.md", "## 9.9 热点\n");
        let report = check_section_references(directory.path()).expect("check the references");
        assert_eq!(report.unresolved.len(), 1);
        assert_eq!(report.unresolved[0].number, "9.8");
        assert_eq!(report.unresolved[0].line, 29);
    }

    #[test]
    fn the_cited_documents_must_be_committed() {
        let directory = tempfile::tempdir().expect("temp dir");
        for path in cited_doc_paths(directory.path()) {
            fs::create_dir_all(path.parent().expect("doc parent"))
                .expect("create the doc directory");
            fs::write(&path, "# cited\n").expect("write the cited document");
        }
        let report = check_cited_documents(directory.path()).expect("read the cited documents");
        assert_eq!(report.paths.len(), 6);
        fs::remove_file(&report.paths[0]).expect("remove one cited document");
        assert!(matches!(
            check_cited_documents(directory.path()),
            Err(GateError::CitedDocRead { path, .. }) if path.ends_with("baseline.md")
        ));
    }

    #[test]
    fn the_real_cited_documents_are_present() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        if !design_doc_path(&root).is_file() {
            return;
        }
        let report = check_cited_documents(&root).expect("read the committed cited documents");
        assert_eq!(report.paths.len(), 6);
    }

    #[test]
    fn headings_and_references_inside_a_code_fence_are_ignored() {
        let directory = write_doc(&format!(
            "{VALID_DOC}\n```text\n## 9.9 fenced\n见 §9.9\n```\n"
        ));
        let report = check_section_references(directory.path()).expect("check the references");
        assert!(report.unresolved.is_empty());
        assert_eq!(report.references, 3);
        assert_eq!(report.headings, 11);
    }

    #[test]
    fn the_real_design_document_keeps_every_gate_section() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        if !design_doc_path(&root).is_file() {
            return;
        }
        let report = check_section_references(&root).expect("check the real design document");
        assert!(
            report.unresolved.is_empty(),
            "the design document has unresolved section references: {:?}",
            report
                .unresolved
                .iter()
                .map(|reference| (&reference.number, reference.line))
                .collect::<Vec<_>>()
        );
        assert!(
            report.missing_gate_sections().is_empty(),
            "the design document lost a gate section: {:?}",
            report.missing_gate_sections()
        );
        assert!(
            report.headings > 100,
            "the real design document parsed only {} headings",
            report.headings
        );
    }

    #[test]
    fn the_matrix_counter_only_counts_the_registered_rows() {
        let directory = write_matrix(VALID_MATRIX);
        let report = check_semantics_matrix(directory.path()).expect("check the matrix");
        assert_eq!(report.entries, 3);
        assert_eq!(report.path, semantics_matrix_path(directory.path()));
    }

    #[test]
    fn a_missing_semantics_matrix_names_the_committed_path() {
        let directory = tempfile::tempdir().expect("temp dir");
        let error =
            check_semantics_matrix(directory.path()).expect_err("a missing matrix is an error");
        assert!(error.to_string().contains("semantics-matrix.md"), "{error}");
    }

    #[test]
    fn the_real_semantics_matrix_keeps_its_entry_count() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        if !semantics_matrix_path(&root).is_file() {
            return;
        }
        let report = check_semantics_matrix(&root).expect("check the real semantics matrix");
        assert_eq!(report.entries, SEMANTICS_MATRIX_ENTRIES);
    }

    #[test]
    fn the_docs_step_documents_ui_core_with_the_probe_feature_and_xtask() {
        let commands = commands();
        assert_eq!(
            commands
                .iter()
                .map(|command| command.render())
                .collect::<Vec<_>>(),
            [
                "RUSTDOCFLAGS='-D warnings' cargo doc -p ui_core --no-deps --features perf-probe",
                "cargo doc -p xtask --no-deps",
            ]
        );
        assert_eq!(commands[0].label, "doc(ui_core,perf-probe)");
        assert_eq!(commands[1].label, "doc(xtask)");
    }

    #[test]
    fn a_heading_number_needs_a_delimiter() {
        assert_eq!(heading_number("## 4.2 预算表"), Some("4.2".to_owned()));
        assert_eq!(heading_number("# 1. 结论先行"), Some("1".to_owned()));
        assert_eq!(
            heading_number("### 4.2.2 真实应用场景"),
            Some("4.2.2".to_owned())
        );
        assert_eq!(heading_number("## 附录 A"), None);
        assert_eq!(heading_number("## 4.2预算表"), None);
        assert_eq!(heading_number("正文 4.2"), None);
    }
}
