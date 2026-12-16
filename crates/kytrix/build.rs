fn main() {
    println!("cargo::rerun-if-changed=app.rc");
    println!("cargo::rerun-if-changed=../../assets/branding/kytrix.ico");
    println!("cargo::rustc-check-cfg=cfg(ai_translation)");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let windows_arm64 = target_os == "windows" && target_arch == "aarch64";
    let has_ai_translation = std::env::var_os("CARGO_FEATURE_AI").is_some() && !windows_arm64;
    if has_ai_translation {
        println!("cargo::rustc-cfg=ai_translation");
    }

    if target_os == "windows" && target_env == "msvc" {
        println!("cargo::rustc-link-lib=delayimp");
        println!("cargo::rustc-link-arg=/IGNORE:4199");
        println!("cargo::rustc-link-arg=/DELAYLOAD:uiautomationcore.dll");
        println!("cargo::rustc-link-arg=/DELAYLOAD:winhttp.dll");
        println!("cargo::rustc-link-arg=/DELAYLOAD:mmdevapi.dll");
        if has_ai_translation {
            println!("cargo::rustc-link-arg=/DELAYLOAD:VCOMP140.DLL");
        }
    }

    embed_resource::compile("app.rc", embed_resource::NONE)
        .manifest_required()
        .expect("failed to embed the Windows icon resource");
}
