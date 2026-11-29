use std::process::ExitCode;

#[cfg(all(windows, feature = "perf-probe"))]
mod gate;

#[cfg(all(windows, feature = "perf-probe"))]
fn main() -> ExitCode {
    gate::main()
}

#[cfg(not(all(windows, feature = "perf-probe")))]
fn main() -> ExitCode {
    if cfg!(windows) {
        eprintln!(
            "gpu_gate: 需要门禁构建（--features perf-probe）才有 GPU timestamp 与 typed JSON：cargo run -p ui_core --release --no-default-features --features perf-probe --example gpu_gate -- --warp"
        );
    } else {
        eprintln!(
            "gpu_gate: UnsupportedPlatform —— 4K fill sweep 只在 Windows/D3D12 上运行（当前 {}）；非 Windows 构建不编译 gate 模块",
            std::env::consts::OS
        );
    }
    ExitCode::FAILURE
}
