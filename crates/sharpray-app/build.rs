fn main() {
    println!("cargo:rerun-if-changed=../../windows/app.rc");
    println!("cargo:rerun-if-changed=../../windows/AppIcon.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let _ = embed_resource::compile("../../windows/app.rc", embed_resource::NONE)
            .manifest_optional();
    }
}
