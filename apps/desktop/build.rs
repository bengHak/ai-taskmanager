fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/macos/top_bar.m");
        cc::Build::new()
            .file("src/macos/top_bar.m")
            .flag("-fobjc-arc")
            .compile("aitm_top_bar");
        for framework in ["AppKit", "CoreGraphics", "QuartzCore"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
