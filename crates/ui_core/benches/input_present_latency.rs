#[cfg(feature = "test-support")]
compile_error!("bench 不得带 test-support");

#[cfg(windows)]
mod present;

#[cfg(not(windows))]
fn main() {
    println!(
        "# S3 SKIP: 端到端 present 延迟只能在真实窗口 + D3D12 swapchain + 真实 vsync 上测（design §3.6.4）；本平台没有该路径，离屏/虚拟时钟不得用于 S3"
    );
}

#[cfg(windows)]
fn main() {
    std::process::exit(present::run());
}
