mod bump;
mod gates;

use std::{io, path::PathBuf, process::ExitCode};

use bump::{BumpKind, BumpOutcome, find_repository_root, run};
use thiserror::Error;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print_usage();
        return ExitCode::SUCCESS;
    }

    match run_cli(args) {
        Ok(exit_code) => exit_code,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_cli(args: Vec<String>) -> Result<ExitCode, CliError> {
    let mut args = args.into_iter();
    let command = args.next().ok_or(CliError::MissingCommand)?;
    match command.as_str() {
        "bump-version" => {
            run_bump(args)?;
            Ok(ExitCode::SUCCESS)
        }
        "gates" => run_gates(args),
        command => Err(CliError::UnknownCommand(command.to_owned())),
    }
}

fn run_gates(args: impl Iterator<Item = String>) -> Result<ExitCode, CliError> {
    let config = gates::parse_args(args)?;
    let root = repository_root()?;

    if gates::run(&root, &config)? {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::FAILURE)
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
        "  cargo xtask gates --platform <win|mac|linux|all> --scope <crate,...|all>\n",
        "                    --step <fast|quick|layer|release|bench|docs|startup|accept|all>\n",
        "                    [--log <path>] [--remote-dir <name>] [--lock-timeout-secs <n>]\n",
        "                    [--record] [--dry-run] [--runs <n>] [--note <text>]\n",
        "\n",
        "bump-version bumps [workspace.package] version in Cargo.toml and the top-level\n",
        "version in Packager.toml, and creates release_notes/vX.Y.Z/en.md and zh-CN.md\n",
        "when the version directory is missing. A version directory that already exists\n",
        "must hold both files.\n",
        "\n",
        "gates runs the three-platform gate set for the crates named by --scope. For every\n",
        "crate in scope it runs the same commands the P1/P2 gate scripts ran by hand:\n",
        "\n",
        "  fast     local Windows only: `cargo +nightly fmt --check`, `cargo +nightly\n",
        "           clippy --all-targets -- -D warnings`, `cargo test`. When `ui_core` is\n",
        "           in scope it also runs the feature-enabled suite with\n",
        "           `--features hud,test-support`, clippy with `--all-features` (the\n",
        "           P1/P2 baseline coverage) and the pixel `--test snapshot` suite.\n",
        "  quick    remote only (mac, linux): `cargo check --all-targets` over ssh, on a\n",
        "           clean scratch checkout sharing the host's compiled-target cache.\n",
        "           `ui_core` is checked with `--all-features` because its unit tests use\n",
        "           `test-support` APIs, which a default-feature `--all-targets` build\n",
        "           cannot compile on any platform.\n",
        "  layer    every selected platform: the `fast` command set, plus the ignored\n",
        "           `gui_smoke` suite when `ui_core` is in scope. `gui_smoke` is offscreen\n",
        "           on all three hosts (D3D12/WARP on Windows, Metal on macOS, Vulkan via\n",
        "           lavapipe on Linux) and the P1/P2 logs show it passing on mac and\n",
        "           linux, so layer runs it on every platform, not just Windows. The\n",
        "           snapshot and gui_smoke suites run with `--features test-support`, the\n",
        "           P1/P2 script feature set; the `test` step keeps `hud,test-support`.\n",
        "           A layer run with `kytrix` in scope also runs\n",
        "           `cargo build -p kytrix --release` (plan §2.4).\n",
        "  release  every selected platform: `cargo build --release` for the scope\n",
        "           (`ui_core` with `--all-features`, matching .review/p1-gates.ps1).\n",
        "           On the local Windows host it also scans the `ui_core` sources for\n",
        "           the sealed synchronous submit (`window/frame.rs` only, the call\n",
        "           inside `fn inline_submit`, the cfg attribute directly on it, and\n",
        "           no wait/fence/present token) and the production release rlib for\n",
        "           the `Renderer::publish`/`WindowRenderer::publish` symbols, and it\n",
        "           runs the release-mode scroll-frame CPU gate\n",
        "           (`scroll_motion_tests::a_compositor_scrolled_frame_costs_the_ui_no_more_than_two_microseconds`)\n",
        "           whose p50/p95 <= 2 us assertion only exists in a release test\n",
        "           build. It runs no bench, so it is the CI-safe gate for the\n",
        "           synchronous submit contract and the release-only CPU budget.\n",
        "  bench    local Windows only, strictly serial: run `cargo bench -p ui_core\n",
        "           --no-default-features --bench perf -- --save-baseline p0-anchor` as\n",
        "           the no-feature criterion anchor, the same bench with `--features\n",
        "           perf-probe -- --baseline p0-anchor` as the probe build, then `scenes`,\n",
        "           `input_latency` (headless T composition probes, `--features\n",
        "           perf-probe,automation`), `input_present_latency` (the real S3 rows,\n",
        "           same features), `input_present_latency -- --refresh 120` (the 120 Hz\n",
        "           S3/S3b rows, or `SKIP 120HZ` when the panel cannot run at 110..=130 Hz),\n",
        "           `first_frame`, `memory`, `window_bench` with `--features\n",
        "           perf-probe` (`window_bench` also with `fake-second-window`) and\n",
        "           `multi_window` with `--features perf-probe,automation` (the\n",
        "           W1/W1b/W2/W2a CPU absolute gates and their per-window\n",
        "           `resubmitted` chunk counters), then\n",
        "           `gpu_gate -- --warp` (WARP relative regression) and `gpu_gate`\n",
        "           without `--warp` (E15 non-WARP hardware absolute GPU timestamps;\n",
        "           `SKIP E15-HW` when no non-WARP device or timestamp is available).\n",
        "           Without `--record` every section is compared\n",
        "           with the committed `.review/perf-baseline.json` of this checkout: a\n",
        "           missing or null section fails, p50/p95 regressions over +10% fail\n",
        "           (over +3% are explained), a p99 regression over +25% fails, a\n",
        "           frame_class change fails, a scene allocation count over +20% is\n",
        "           explained until P3a (a count of 0 is a legal recorded value: 0 -> 0\n",
        "           passes, 0 -> n is explained, n -> 0 improves), static gpu\n",
        "           bytes_px/coverage_px must match\n",
        "           exactly, the gpu adapter_name must match, gpu p50/p95 keep the\n",
        "           +/-10% budget, rows below 8 samples can only be explained, and the\n",
        "           startup section must be recorded. The `frame_full_10k` probe\n",
        "           overhead is sampled separately from the full perf rounds: both\n",
        "           the compare and the `--record` run alternate anchor/probe pairs of\n",
        "           that benchmark with a per-pair `--save-baseline`/`--baseline` tag\n",
        "           (`cargo bench -p ui_core --no-default-features [--features\n",
        "           perf-probe] --bench perf -- frame_full_10k ...`), a compare run\n",
        "           samples 9 pairs and `--record` 15 pairs, and both judge the\n",
        "           paired median of criterion's change point estimates against\n",
        "           +/-5%. A pair whose change row cannot be parsed contributes its\n",
        "           p50 ratio instead, and the gate reports every pair, the median,\n",
        "           the range, the standard error and the sampling time.\n",
        "           A compare run and a `--record` run both measure `--runs <n>`\n",
        "           independent bench rounds (default 3): every bench target runs\n",
        "           serially once per round, the criterion/criterion_probe/scenes/\n",
        "           memory/gpu measurements are merged per name into the median of the\n",
        "           rounds (the scene `samples` field is summed), and the merged values\n",
        "           are compared or written. `--runs` is accepted only by `--step\n",
        "           bench`; the log names the round count, every round's elapsed time\n",
        "           and the merge rule, and the overhead pairs are sampled once after\n",
        "           the rounds instead of per round. `--record` keeps the startup\n",
        "           section of the previous baseline and refuses to run without it.\n",
        "           `--note <text>` (repeatable, bench `--record` only) appends every\n",
        "           text to the baseline meta notes after the generated bench notes, so\n",
        "           a recording can carry the environment load and the A/B attribution;\n",
        "           a compare run ignores the notes, and a later recording replaces the\n",
        "           notes of the previous baseline instead of appending duplicates.\n",
        "           `--dry-run` prints the command list and the mode without running\n",
        "           anything. `--record` and `--dry-run` are mutually exclusive, and\n",
        "           `--dry-run` is bench-only. The scene bench prints `SCENE <name>\n",
        "           p50_ns=... p95_ns=... p99_ns=... frame_class=<class|null>\n",
        "           uploaded_bytes=<null|n> allocs=<null|n> scanned=<null|n>\n",
        "           emitted=<null|n> fanout=<null|n> epochs=<null|n> pending=<null|n>\n",
        "           complete=<null|n> instances=<null|n> runs=<null|n> quads=<null|n>\n",
        "           quadB=<null|n> geometry=<null|n> styles_ns=<null|n> samples=<n>` and the\n",
        "           real S3 rows additionally export `period_ns` (measured refresh\n",
        "           period), `input_submit_ns` (real input frame submit cost T p95),\n",
        "           `input_action_ns` (application work p95) and `residual_ns` (p95\n",
        "           |flip - vsync grid|); `scanned`/`emitted` are the\n",
        "           FrameProfile paint count of the timed frame, `fanout`/`epochs` the\n",
        "           atlas-epoch fanout and epoch bumps of the scene window, and\n",
        "           `pending`/`complete` the text nodes still waiting for glyphs and the\n",
        "           worst five-frame text completeness percentage, `instances`/`runs`/\n",
        "           `quads` the drawn 128 B instances + glyph runs and the drawn glyph\n",
        "           quads, and `quadB`/`geometry` the glyph-quad and geometry bytes\n",
        "           uploaded by the timed frame; every one of those\n",
        "           optional fields is null when the scene has no producer. The memory\n",
        "           bench one `MEMORY <json>` line (whose text scenarios also export\n",
        "           `text_bytes_per_node`), the GPU gate one `gpu_gate.v1` JSON object\n",
        "           with `adapter`/`adapter_name`/`adapter_warp`/`measured_frames` and a\n",
        "           `samples` per record, and\n",
        "           the criterion `[lower point upper]` row maps point -> p50 and\n",
        "           upper -> p95.\n",
        "           After the baseline comparison the same step gates the P1 absolute\n",
        "           budgets: E1 p50 <=3/3.5/4 us for 1k/10k/50k, the E1 slope\n",
        "           (t_50k - t_1k)/49 000 <=0.05 ns/node, E5 p50 <=10 us, and E1\n",
        "           paint_scanned <=2x dirty when the SCENE row exports it (a missing\n",
        "           count is a NOTE). Those rows count as gate failures. E2 is gated\n",
        "           only relative to the P0 baseline (+/-10%); the absolute <=1.5 ms\n",
        "           target belongs to P3b (design §4.4.1), not to this step.\n",
        "           The step also gates the P2a text budgets absolutely: E7 p50 <=1.0 ms,\n",
        "           E8a <=3.5 ms, E8b <=2.5 ms, E4b <=10 ms with the SCENE `complete`\n",
        "           field >=90%, E17a/E17b p50 <= the measured E8b x1.5 with fanout,\n",
        "           epochs and scanned exactly 1000/1/1000 (the worse of the in-place\n",
        "           rebuild and the real page eviction wins, AD-016), text memory\n",
        "           <=614.4 B/node with |1k->5k growth| <=5%, TextSlot <=104 B, and frame\n",
        "           upload <=0.8 MB from the renderer-backed SCENE rows; the two WARP\n",
        "           offscreen probes E8b_upload_warp (1k text / 19k glyphs) and\n",
        "           E8b_upload_warp_2k (2k text / 36k glyphs) additionally require\n",
        "           instances == runs, runs == 1000/2000, quads == 19000/36000, quad\n",
        "           stride == 20 B and uploaded_bytes == runs x 40 + quads x 20 +\n",
        "           geometry as integer identities, so a 48 B run or 24 B quad layout\n",
        "           cannot pass. A missing row or field fails the step. E2 is gated only\n",
        "           relative to the P0 baseline. E10 is hard-gated at p50 <=3.0 ms\n",
        "           (AD-024, P2b measured 2.88 ms) next to its relative row; the\n",
        "           original <=1.7 ms design target belongs to P3b.\n",
        "           S3b is judged from the real S3 rows of `input_present_latency`:\n",
        "           every S3 row's `input_submit_ns` (T p95, application work excluded\n",
        "           and exported as `input_action_ns`) must be <=0.8 ms with >=1000\n",
        "           injected input frames; the headless `S3b_*` rows only split T into\n",
        "           its segments and are never the conclusion gate. S3 itself is gated\n",
        "           on the same rows at p95 <= the measured `period_ns`, p99 <= 2x\n",
        "           `period_ns`, and `residual_ns` <=100 us (flip evidence must be\n",
        "           at/after the GPU completion and presented_at must not be later than\n",
        "           the flip, otherwise the sample is dropped and counted). A missing\n",
        "           60 Hz S3 row is a hard failure; an explicit `SKIP S3` line is only\n",
        "           a NOTE and is never a pass. The 120 Hz S3 row is gated at p95 <=8.3 ms\n",
        "           and the S3b 120 Hz row at `input_submit_ns` p95 <=0.4 ms when the\n",
        "           panel runs at 110..=130 Hz; `SKIP 120HZ` is only a NOTE and is never\n",
        "           a pass. The E15 hardware row is gated absolutely at p95 <=8 ms on a\n",
        "           non-WARP hardware GPU; `SKIP E15-HW` (no non-WARP device or no\n",
        "           timestamp) is only a NOTE and is never a pass.\n",
        "           A scene recording must cover every expected prefix group (E1-E18\n",
        "           except the gpu-only E15, G1-G8, S1, W0) and the first_frame/\n",
        "           window_bench/multi_window extra rows; a missing group fails the\n",
        "           recording.\n",
        "  docs     every selected platform: `RUSTDOCFLAGS=-D warnings cargo doc -p\n",
        "           ui_core --no-deps --features perf-probe` and `cargo doc -p xtask\n",
        "           --no-deps`, plus a text check that `.docs/perf-redesign/\n",
        "           design-options.md` still has the gate section anchors (§4.2.1,\n",
        "           §4.2.2, §4.4, §4.5, §4.6, §5.2, §5.4, §7), that\n",
        "           `.docs/perf-redesign/semantics-matrix.md` registers exactly 37\n",
        "           entries, and that `.docs/perf-redesign/baseline.md` plus the five\n",
        "           `.docs/perf-redesign/research-*.md` reports the design cites are\n",
        "           committed. A section reference that does not resolve inside the\n",
        "           design document is attributed to the last named sibling report\n",
        "           (`baseline.md`, `research-*.md`) when that report has the heading;\n",
        "           other unresolved references are reported without failing the run,\n",
        "           and a missing committed document fails with the path named.\n",
        "  startup  local Windows only: build `crates/ui_core/examples/startup_probe` in\n",
        "           the release gate build and spawn 1 cold + 30 warm fresh processes,\n",
        "           passing the spawn time as `--t0-ns`; every failed sample is retried\n",
        "           twice and a run with fewer than 30 valid warm samples fails. Each\n",
        "           process prints one JSON line with t0/t1/submit/t2 in UNIX-epoch\n",
        "           nanoseconds, a null-or-real presented_ns and the first-frame glyph\n",
        "           counts. `submit_ns` (= t1) backs TTID and `presented_ns` backs\n",
        "           TTFP; the step records submit p50/p95 over every sample and\n",
        "           presented p50/p95 over the present samples only, the present/submit\n",
        "           counts, samples_ok/samples_failed and the first-frame glyph counts\n",
        "           under `subject: ui_core_example_proxy`. Without `--record` the step\n",
        "           only prints its measurements; `--record` writes the startup section\n",
        "           of `.review/perf-baseline.json` in this checkout. `present_basis`\n",
        "           is decided per sample (`present` carries a real first present,\n",
        "           `submit` only a first-submit lower bound), so a mixed run is valid.\n",
        "           The example is a proxy for the product because `kytrix` links\n",
        "           llama_sys, which the perf gate must not build.\n",
        "  accept   every selected platform: run the `ui_core` acceptance harness in its\n",
        "           headless CPU mode (`cargo run --release -p ui_core --example\n",
        "           acceptance -- cpu`, matching .review/p1-remote.ps1's acceptance-cpu).\n",
        "           `bench`, `docs`, `startup` and `accept` need `ui_core` in --scope; the\n",
        "           manual three-platform windowed acceptance of plan §2.4 M6/M7 stays a\n",
        "           human step.\n",
        "  all      `quick` plus `layer`: on the remote hosts the cheap `check` first\n",
        "           and then the `layer` set; on Windows the `layer` set. `release`,\n",
        "           `bench`, `docs`, `startup` and `accept` are separate steps, not part\n",
        "           of `all`.\n",
        "\n",
        "`--platform` selects the hosts and each step runs only where it has work:\n",
        "`fast`, `bench` and `startup` on win (the local perf machine), `quick` on mac and\n",
        "linux, and `layer`, `release`, `docs`, `accept` and `all` on all three.\n",
        "`--platform all` therefore runs `quick` on both remote hosts and `layer`\n",
        "everywhere; a selection that leaves the step nothing to run is an error rather\n",
        "than a silent no-op. A selected host that is also the host this process runs\n",
        "on executes its plan locally instead of over ssh, which is how a Linux CI\n",
        "runner runs `--platform linux --step docs`.\n",
        "\n",
        "`--scope` takes a comma separated crate list (names are validated against\n",
        "[a-z0-9_-]) or `all`, which selects every workspace member (`--workspace`, and\n",
        "`--all` for `cargo fmt`). Repeating an option is a usage error instead of a\n",
        "silent last-wins overwrite, except `--note`, which may repeat and keeps every\n",
        "text in the order it was given.\n",
        "\n",
        "A remote run force-pushes HEAD to the host's bare mirror `~/kytrix-p1.git` under\n",
        "the branch `mig-<name>` (a leading `mig-` in <name> is not doubled), resets\n",
        "`~/kytrix-mig-src-<name>` to that branch, touches `crates/ui_core/build.rs` so no\n",
        "build script can be reused across commits, and holds the same mkdir lock\n",
        "(`/tmp/kytrix-p1-remote.lock`) as `.review/p1-remote.ps1` while it runs, because\n",
        "the target directory is shared. `--remote-dir` names the scratch branch and\n",
        "directory (at most 64 characters from `a-z0-9._-`, starting with a letter or\n",
        "digit); by default the name is the current branch with everything outside\n",
        "`a-z0-9._-` replaced by `-`. ssh runs with `BatchMode=yes`, `ConnectTimeout=15`\n",
        "and a two-minute server-alive window.\n",
        "\n",
        "Every command is echoed with its exit code and elapsed time. `--log` writes the\n",
        "run log to <path>, overwriting an existing file so one run's evidence is never\n",
        "mixed with another's (default `.review/mig-gates-<unix-seconds>-<platform>.log`\n",
        "of the main checkout). `--lock-timeout-secs` bounds the wait for the remote lock\n",
        "(default 1800). A failed command does not stop the remaining commands of its\n",
        "host; when any command fails the process exits non-zero and the failed commands\n",
        "are listed last."
    ));
}

#[derive(Debug, Error)]
enum CliError {
    #[error("missing subcommand; expected `bump-version` or `gates`")]
    MissingCommand,
    #[error("unknown subcommand `{0}`; expected `bump-version` or `gates`")]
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
    #[error(transparent)]
    Gates(#[from] gates::GateError),
}
