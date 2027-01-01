//! Pulse: the retained Core Animation presentation backend is macOS only.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let file = "src/present/apple/layers.m";
        println!("cargo:rerun-if-changed={file}");
        let mut build = cc::Build::new();
        if cfg!(feature = "verify-layers") {
            build.define("PULSE_VERIFY_LAYERS", None);
        }
        build.file(file).flag("-fobjc-arc").compile("pulse_layers");
    }
}
