//! Puts the assets that **Export Game** embeds into the program.

fn main() {
    const PACK: &str = "BEVY_EDITOR_EMBEDDED_PACK";
    println!("cargo::rustc-check-cfg=cfg(embedded_pack)");
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-env-changed={PACK}");
    if let Ok(path) = std::env::var(PACK) {
        println!("cargo::rerun-if-changed={path}");
        println!("cargo::rustc-cfg=embedded_pack");
    }
}
