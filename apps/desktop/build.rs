fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let dir = "assets/icon";
        println!("cargo:rerun-if-changed={dir}/AITM.ico");
        println!("cargo:rerun-if-changed={dir}/aitm.rc");
        embed_resource::compile(
            "assets/icon/aitm.rc",
            embed_resource::ParamsIncludeDirs([dir]),
        )
        .manifest_required()
        .expect("compile AITM executable icon");
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rerun-if-changed=src/macos/top_bar.m");
        println!("cargo:rerun-if-changed=src/macos/attention_hotkey.m");
        println!("cargo:rerun-if-changed=src/macos/background_qa.m");
        cc::Build::new()
            .file("src/macos/top_bar.m")
            .file("src/macos/attention_hotkey.m")
            .file("src/macos/background_qa.m")
            .flag("-fobjc-arc")
            .compile("aitm_top_bar");
        for framework in ["AppKit", "Carbon", "CoreGraphics", "QuartzCore"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
