fn main() {
    println!("cargo:rerun-if-changed=src/panel_mac.m");
    println!("cargo:rerun-if-changed=src/audio_mac.m");
    println!("cargo:rustc-link-lib=framework=AppKit");
    println!("cargo:rustc-link-lib=framework=CoreText");
    println!("cargo:rustc-link-lib=framework=CoreAudio");
    println!("cargo:rustc-link-lib=framework=AudioToolbox");
    println!("cargo:rustc-link-lib=framework=Carbon");
    println!("cargo:rustc-link-lib=framework=Foundation");
    cc::Build::new()
        .file("src/panel_mac.m")
        .file("src/audio_mac.m")
        .flag("-fobjc-arc")
        .compile("panel_mac");
}
