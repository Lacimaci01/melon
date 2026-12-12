// Embeds the application manifest (common controls v6, per-monitor DPI v2,
// supported OS list) into melon.exe through the MSVC linker.
fn main() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("res").join("melon.manifest");
    println!("cargo:rerun-if-changed={}", manifest.display());
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    if target_env == "msvc" {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
    }
}
