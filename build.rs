fn main() {
    println!("cargo:rerun-if-changed=packaging/FlashNote.ico");
    println!("cargo:rerun-if-changed=packaging/icons");
    println!("cargo:rerun-if-changed=resources.rc");
    // gpui_platform embeds the process manifest (PerMonitorV2, asInvoker, common controls).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("resources.rc", embed_resource::NONE)
            .manifest_required()
            .expect("Unable to compile Windows resources");
    }
}
