pub(crate) fn real_spawn_detached(program: &str, args: &[&str]) {
    let _ = std::process::Command::new(program).args(args).spawn();
}
