mod bump;
mod coverage;
mod test_inventory;

use std::{io, path::PathBuf, process::ExitCode};

use bump::{BumpKind, BumpOutcome, find_repository_root, run};
use thiserror::Error;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_usage();
        return ExitCode::SUCCESS;
    }

    run_cli(args).unwrap_or_else(|error| {
        eprintln!("error: {error}");
        ExitCode::FAILURE
    })
}

fn run_cli(args: Vec<String>) -> Result<ExitCode, CliError> {
    let mut args = args.into_iter();
    let command = args.next().ok_or(CliError::MissingCommand)?;
    match command.as_str() {
        "bump-version" => {
            run_bump(args)?;
            Ok(ExitCode::SUCCESS)
        }

        "test-inventory" => {
            run_test_inventory(args)?;
            Ok(ExitCode::SUCCESS)
        }

        "coverage" => {
            run_coverage(args)?;
            Ok(ExitCode::SUCCESS)
        }

        command => Err(CliError::UnknownCommand(command.to_owned())),
    }
}

fn run_bump(mut args: impl Iterator<Item = String>) -> Result<(), CliError> {
    let kind = args.next().ok_or(CliError::MissingKind)?;
    let kind = BumpKind::from_arg(&kind).ok_or(CliError::InvalidKind(kind))?;
    if let Some(extra) = args.next() {
        return Err(CliError::UnexpectedArgument(extra));
    }

    let root = repository_root()?;
    let outcome = run(&root, kind)?;
    print_outcome(&outcome);

    Ok(())
}

fn inventory_mode(
    mut args: impl Iterator<Item = String>,
) -> Result<test_inventory::InventoryMode, CliError> {
    let mode = match args.next().as_deref() {
        None => test_inventory::InventoryMode::Write,
        Some("--check") => test_inventory::InventoryMode::Check,
        Some(flag) => return Err(CliError::UnexpectedArgument(flag.to_owned())),
    };
    if let Some(extra) = args.next() {
        return Err(CliError::UnexpectedArgument(extra));
    }
    Ok(mode)
}

fn run_test_inventory(args: impl Iterator<Item = String>) -> Result<(), CliError> {
    let mode = inventory_mode(args)?;
    let root = repository_root()?;
    let outcome = test_inventory::run(&root, mode)?;
    let inventory = test_inventory::INVENTORY_PATH;
    let details = format!(
        "{} locations in {} scanned files",
        outcome.locations, outcome.scanned_files
    );

    match mode {
        test_inventory::InventoryMode::Write => println!("wrote {inventory} ({details})"),
        test_inventory::InventoryMode::Check => println!("{inventory} is up to date ({details})"),
    }

    Ok(())
}

fn parse_coverage_scope(
    mut args: impl Iterator<Item = String>,
) -> Result<coverage::CoverageScope, CliError> {
    match args.next().as_deref() {
        None => Ok(coverage::CoverageScope::All),
        Some("--group") => {
            let raw = args.next().ok_or(CliError::MissingCoverageArg)?;
            let group =
                coverage::CoverageGroup::from_arg(&raw).ok_or(CliError::UnexpectedArgument(raw))?;
            if let Some(extra) = args.next() {
                return Err(CliError::UnexpectedArgument(extra));
            }
            Ok(coverage::CoverageScope::Group(group))
        }
        Some("--crate") => {
            let name = args.next().ok_or(CliError::MissingCoverageArg)?;
            if let Some(extra) = args.next() {
                return Err(CliError::UnexpectedArgument(extra));
            }
            Ok(coverage::CoverageScope::Crate(name))
        }
        Some(flag) => Err(CliError::UnexpectedArgument(flag.to_owned())),
    }
}

fn run_coverage(args: impl Iterator<Item = String>) -> Result<(), CliError> {
    let scope = parse_coverage_scope(args)?;
    let root = repository_root()?;
    coverage::run(&root, scope)?;
    Ok(())
}

fn repository_root() -> Result<PathBuf, CliError> {
    let current_dir = std::env::current_dir().map_err(CliError::CurrentDirectory)?;
    Ok(find_repository_root(&current_dir)?)
}

fn print_outcome(outcome: &BumpOutcome) {
    println!("Bumped kytrix {} -> {}", outcome.previous, outcome.next);
    println!("  Cargo.toml: [workspace.package] version");
    println!("  Packager.toml: version");
    if outcome.notes_created {
        println!(
            "  release_notes/v{}/: created (en.md, zh-CN.md)",
            outcome.next
        );
    } else {
        println!(
            "  release_notes/v{}/: already exists (left unchanged)",
            outcome.next
        );
    }
    println!(
        "Next: review release_notes/v{0}/en.md and release_notes/v{0}/zh-CN.md and tag v{0}.",
        outcome.next
    );
}

fn print_usage() {
    println!(concat!(
        "Usage:\n",
        "  cargo xtask bump-version <major|minor|patch>\n",
        "  cargo xtask test-inventory [--check]\n",
        "  cargo xtask coverage [--group foundation|data|ui_kit | --crate <name>]\n",
        "\n",
        "bump-version bumps [workspace.package] version in Cargo.toml and the top-level\n",
        "version in Packager.toml, and creates release_notes/vX.Y.Z/en.md and zh-CN.md\n",
        "when the version directory is missing. A version directory that already exists\n",
        "must hold both files.\n",
        "\n",
        "test-inventory scans crates/ui_core/src and crates/ui_core/examples for feature\n",
        "gates, include_str! uses and #[ignore] attributes, then writes\n",
        "tools/test-quality-inventory.md. --check regenerates the inventory in memory\n",
        "and fails when the checked-in file differs.\n"
    ));
}

#[derive(Debug, Error)]
enum CliError {
    #[error("missing subcommand; expected `bump-version` or `test-inventory`")]
    MissingCommand,
    #[error("unknown subcommand `{0}`; expected `bump-version` or `test-inventory`")]
    UnknownCommand(String),
    #[error("missing bump kind; expected major, minor, or patch")]
    MissingKind,
    #[error("unknown bump kind `{0}`; expected major, minor, or patch")]
    InvalidKind(String),
    #[error("unexpected argument `{0}`")]
    UnexpectedArgument(String),
    #[error("could not determine the current directory: {0}")]
    CurrentDirectory(#[source] io::Error),
    #[error(transparent)]
    Bump(#[from] bump::BumpError),
    #[error("missing value for coverage filter flag")]
    MissingCoverageArg,
    #[error(transparent)]
    Inventory(#[from] test_inventory::InventoryError),
    #[error(transparent)]
    Coverage(#[from] coverage::CoverageError),
}

#[cfg(test)]
mod tests {
    use test_inventory::InventoryMode;

    use super::*;

    #[test]
    fn missing_and_unknown_subcommands_are_reported() {
        assert!(matches!(run_cli(Vec::new()), Err(CliError::MissingCommand)));
        assert!(matches!(
            run_cli(vec!["nope".to_owned()]),
            Err(CliError::UnknownCommand(command)) if command == "nope"
        ));
    }

    #[test]
    fn inventory_mode_defaults_to_writing() {
        assert_eq!(
            inventory_mode(std::iter::empty()).expect("default inventory mode"),
            InventoryMode::Write
        );
    }

    #[test]
    fn inventory_check_flag_is_parsed() {
        assert_eq!(
            inventory_mode(["--check".to_owned()].into_iter()).expect("check inventory mode"),
            InventoryMode::Check
        );
    }

    #[test]
    fn inventory_unknown_and_duplicate_arguments_are_reported() {
        assert!(matches!(
            inventory_mode(["--bogus".to_owned()].into_iter()),
            Err(CliError::UnexpectedArgument(argument)) if argument == "--bogus"
        ));
        assert!(matches!(
            inventory_mode(["--check".to_owned(), "--check".to_owned()].into_iter()),
            Err(CliError::UnexpectedArgument(argument)) if argument == "--check"
        ));
    }

    #[test]
    fn the_test_inventory_subcommand_rejects_unknown_flags_before_touching_the_filesystem() {
        assert!(matches!(
            run_cli(vec!["test-inventory".to_owned(), "--bogus".to_owned()]),
            Err(CliError::UnexpectedArgument(argument)) if argument == "--bogus"
        ));
    }
}
