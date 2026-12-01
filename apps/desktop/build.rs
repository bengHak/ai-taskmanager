fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/macos/top_bar.m");
        println!("cargo:rerun-if-changed=src/macos/attention_hotkey.m");
        cc::Build::new()
            .file("src/macos/top_bar.m")
            .file("src/macos/attention_hotkey.m")
            .flag("-fobjc-arc")
            .compile("aitm_top_bar");
        for framework in ["AppKit", "Carbon", "CoreGraphics", "QuartzCore"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
