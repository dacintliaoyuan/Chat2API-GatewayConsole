fn main() {
    // GPUI's layout tree can recurse deeply while the first frame builds; the
    // 32 MB reservation is address space only, so the committed stack stays at
    // the default. Keep it for the app binary.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        println!("cargo:rustc-link-arg-bins=/STACK:33554432,1048576");
    }
    // Match the Windows shortcut installed by deploy-local-gateway.ps1.
    println!("cargo:rerun-if-changed=../assets/UM云端控制台.ico");
    println!("cargo:rerun-if-changed=assets/app.rc");
    #[cfg(windows)]
    embed_resource::compile("assets/app.rc", embed_resource::NONE)
        .manifest_required()
        .expect("compile the Windows app icon");
}
