use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=LP_VERSION");
    let ver = std::env::var("LP_VERSION")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}-dev", env!("CARGO_PKG_VERSION")));
    println!("cargo:rustc-env=LP_VERSION={ver}");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "android" {
        let arch = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
        let abi = match arch.as_str() {
            "aarch64" => "arm64-v8a",
            "arm" => "armeabi-v7a",
            "x86_64" => "x86_64",
            "x86" => "x86",
            other => panic!("不支持的 Android 架构: {other}"),
        };
        let manifest_dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
        let repo_root = manifest_dir
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .expect("无法定位仓库根目录");
        let mpv_dir = repo_root
            .join("third_party")
            .join("libmpv")
            .join("android")
            .join(abi);
        println!("cargo:rustc-link-search=native={}", mpv_dir.display());
        println!("cargo:rustc-link-lib=dylib=mpv");
        if mpv_dir.join("libavcodec.so").is_file() {
            println!("cargo:rustc-link-lib=dylib=avcodec");
        }
        println!("cargo:rustc-link-lib=dylib=android");
        println!("cargo:rustc-link-lib=dylib=jnigraphics");
        println!("cargo:rustc-link-lib=dylib=log");
    }
}
